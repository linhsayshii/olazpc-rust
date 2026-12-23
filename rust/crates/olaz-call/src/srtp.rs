//! SRTP of a 1-1 call: AES-128 counter mode with HMAC-SHA1 tags (RFC 3711), keyed by the first
//! 30 bytes of the call's key string.
//!
//! Ported from zalux-r `zalo-core/src/call/srtp.rs` (GPL-3.0-only, see NOTICE.md).

use aes::Aes128;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

use crate::rtp;

type Aes128Ctr = ctr::Ctr128BE<Aes128>;

/// Master key (16 bytes) and master salt (14 bytes).
pub const KEY_LEN: usize = 30;

/// Length of the authentication tag. Zalo uses 80 bits; 32 is accepted when the peer sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagLen {
    Bits80,
    Bits32,
}

impl TagLen {
    fn bytes(self) -> usize {
        match self {
            Self::Bits80 => 10,
            Self::Bits32 => 4,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SrtpKey {
    enc: [u8; 16],
    auth: [u8; 20],
    salt: [u8; 14],
}

/// Never prints key bytes.
impl std::fmt::Debug for SrtpKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SrtpKey(..)")
    }
}

impl SrtpKey {
    /// The first [`KEY_LEN`] bytes of `blob` are the key; `None` when it is shorter.
    pub fn new(blob: &[u8]) -> Option<Self> {
        let master: &[u8; 16] = blob.get(..16)?.try_into().ok()?;
        let salt = blob.get(16..KEY_LEN)?;
        let derive = |label: u8, out: &mut [u8]| {
            let mut iv = [0u8; 16];
            iv[..14].copy_from_slice(salt);
            iv[7] ^= label;
            Aes128Ctr::new(master.into(), (&iv).into()).apply_keystream(out);
        };
        let mut key = Self {
            enc: [0; 16],
            auth: [0; 20],
            salt: [0; 14],
        };
        derive(0, &mut key.enc);
        derive(1, &mut key.auth);
        derive(2, &mut key.salt);
        Some(key)
    }

    /// The key when `blob` is base64 of at least [`KEY_LEN`] bytes.
    pub fn from_base64(blob: &str) -> Option<Self> {
        let blob = blob.trim();
        [blob.get(..40).unwrap_or(blob), blob]
            .into_iter()
            .flat_map(|s| {
                [
                    STANDARD.decode(s),
                    URL_SAFE.decode(s),
                    URL_SAFE_NO_PAD.decode(s),
                ]
            })
            .flatten()
            .find_map(|bytes| Self::new(&bytes))
    }

    /// Encrypts or decrypts the payload in place (counter mode is its own inverse). `seq` are the
    /// two bytes that stand for the packet's number.
    fn apply(&self, packet: &mut [u8], header_len: usize, roc: u32, seq: [u8; 2]) {
        let mut iv = [0u8; 16];
        iv[..14].copy_from_slice(&self.salt);
        // RFC 3711 4.1.1: (salt << 16) ^ (ssrc << 64) ^ (index << 16), index = roc || seq.
        for (i, b) in packet[8..12].iter().enumerate() {
            iv[4 + i] ^= b;
        }
        for (i, b) in roc.to_be_bytes().iter().enumerate() {
            iv[8 + i] ^= b;
        }
        iv[12] ^= seq[0];
        iv[13] ^= seq[1];
        Aes128Ctr::new((&self.enc).into(), (&iv).into()).apply_keystream(&mut packet[header_len..]);
    }

    fn mac(&self, body: &[u8], roc: u32) -> Option<Hmac<Sha1>> {
        let mut mac = Hmac::<Sha1>::new_from_slice(&self.auth).ok()?;
        mac.update(body);
        mac.update(&roc.to_be_bytes());
        Some(mac)
    }

    /// RTP to SRTP. `None` when `packet` is not RTP.
    pub fn protect(&self, packet: &[u8], roc: u32, tag: TagLen) -> Option<Vec<u8>> {
        let header_len = rtp::header_len(packet)?;
        let mut out = packet.to_vec();
        self.apply(&mut out, header_len, roc, [packet[2], packet[3]]);
        let mac = self.mac(&out, roc)?.finalize().into_bytes();
        out.extend_from_slice(&mac[..tag.bytes()]);
        Some(out)
    }

    /// SRTP to RTP. `None` when the packet is malformed or its tag is wrong.
    pub fn unprotect(&self, packet: &[u8], roc: u32, tag: TagLen) -> Option<Vec<u8>> {
        let (body, sent_tag) = packet.split_at_checked(packet.len().checked_sub(tag.bytes())?)?;
        let header_len = rtp::header_len(body)?;
        self.mac(body, roc)?.verify_truncated_left(sent_tag).ok()?;
        let mut out = body.to_vec();
        self.apply(&mut out, header_len, roc, [body[2], body[3]]);
        Some(out)
    }

    /// Encrypts or decrypts a packet of a group call, where Zalo leaves out both the packet's
    /// number and the tag (`srtpNoSeq`): nothing tells a wrong key but what comes out.
    pub fn apply_group(&self, packet: &[u8], roc: u32) -> Option<Vec<u8>> {
        let header_len = rtp::header_len(packet)?;
        let mut out = packet.to_vec();
        self.apply(&mut out, header_len, roc, [0; 2]);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdefghijklmnopqrst";
    const RTP: &str =
        "907000010000000011223344bede00015100010068656c6c6f2d6f7075732d7061796c6f6164";
    const SRTP: &str = "907000010000000011223344bede0001510001003ccabb7dfd448f10d504202fac33c6375092953ecefc13ccac39ec13";

    #[test]
    fn matches_the_reference_vectors() {
        let key = SrtpKey::new(KEY).unwrap();
        assert_eq!(hex::encode(key.enc), "c783957b095650efb316d543a3576cfa");
        assert_eq!(
            hex::encode(key.auth),
            "a4250f3c85fe6eec6ccb572dc456b50d250d594c"
        );
        assert_eq!(hex::encode(key.salt), "b09e1335bbda82a3696548531def");
        let rtp = hex::decode(RTP).unwrap();
        assert_eq!(
            hex::encode(key.protect(&rtp, 0, TagLen::Bits80).unwrap()),
            SRTP
        );
    }

    /// RFC 3711 appendix B.3 key derivation.
    #[test]
    fn matches_the_rfc_key_derivation() {
        let master = hex::decode("e1f97a0d3e018be0d64fa32c06de4139").unwrap();
        let salt = hex::decode("0ec675ad498afeebb6960b3aabe6").unwrap();
        let key = SrtpKey::new(&[master, salt].concat()).unwrap();
        assert_eq!(hex::encode(key.enc), "c61e7a93744f39ee10734afe3ff7a087");
        assert_eq!(hex::encode(key.salt), "30cbbc08863d8c85d49db34a9ae1");
        assert_eq!(
            hex::encode(key.auth),
            "cebe321f6ff7716b6fd4ab49af256a156d38baa4"
        );
    }

    #[test]
    fn round_trips_and_rejects_tampering() {
        let key = SrtpKey::new(KEY).unwrap();
        let rtp = hex::decode(RTP).unwrap();
        for tag in [TagLen::Bits80, TagLen::Bits32] {
            let srtp = key.protect(&rtp, 7, tag).unwrap();
            assert_eq!(key.unprotect(&srtp, 7, tag).unwrap(), rtp);
            assert_eq!(key.unprotect(&srtp, 8, tag), None, "wrong rollover counter");
            for i in 0..srtp.len() {
                let mut bad = srtp.clone();
                bad[i] ^= 1;
                assert_eq!(key.unprotect(&bad, 7, tag), None, "byte {i}");
            }
        }
        for len in 0..24 {
            assert_eq!(key.unprotect(&rtp[..len], 0, TagLen::Bits80), None);
        }
    }

    #[test]
    fn reads_plain_and_base64_keys() {
        assert_eq!(SrtpKey::new(&KEY[..29]), None);
        let b64 = STANDARD.encode(KEY);
        assert_eq!(SrtpKey::from_base64(&b64), SrtpKey::new(KEY));
        assert_eq!(SrtpKey::from_base64("not base64!"), None);
        assert!(!format!("{:?}", SrtpKey::new(KEY)).contains("48"));
    }
}
