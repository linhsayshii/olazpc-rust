//! The `transfer-sync-v2` cipher, compatible with VNG's `libzproto` WASM.
//!
//! Algorithm and layouts follow `crates/zalo-core/src/sync/zproto.rs` of
//! <https://github.com/todo-laterx/zalux-r> (GPL-3.0-only, see `NOTICE.md`), rewritten on `ring`. Checked against the
//! official WASM in both directions: `tests/fixtures/zproto_golden.json` and `tests/js/gen_zproto_fixtures.js verify`.
//!
//! The phone sends one *metadata* record, sealed to our identity key `ik` and one-time key `ek` by a 3-DH and signed
//! by the phone (XEdDSA). Opening it yields the session that opens the *message* records.

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::montgomery::MontgomeryPoint;
use curve25519_dalek::scalar::Scalar;
use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};
use ring::digest::{Context, SHA256, SHA512};

use crate::SyncError;
use crate::pb::{Reader, Value, Writer};
use crate::seal::{hkdf32, open, random};

/// First byte of a 33-byte public key (`0x05 || u`).
const KEY_TYPE: u8 = 5;
const VERSION: u8 = 1;
const SIGNATURE_PREFIX: [u8; 2] = [0x06, 0x03];
const WRAP_AAD: &[u8] = b"\x01ZaloTrustedSync";
const SESSION_LABEL: &[u8] = b"ZaloSyncKey";
const MESSAGE_LABEL: &[u8] = b"ZaloSyncMsgSecure";
/// Wrapped session secret: salt(32) || version(1) || one-time key(32) || sealed secret(12 + 32 + 16).
const WRAP_LEN: usize = 32 + 1 + 32 + 12 + 32 + 16;

/// A Curve25519 key pair in the shape the protocol sends: `0x05 || u` and the clamped scalar.
#[derive(Clone)]
pub struct KeyPair {
    pub public: [u8; 33],
    pub private: [u8; 32],
}

impl KeyPair {
    pub fn generate() -> Result<Self, SyncError> {
        let mut private = random::<32>()?;
        private[0] &= 248;
        private[31] = (private[31] & 127) | 64;
        Ok(Self::from_private(private))
    }

    pub fn from_private(private: [u8; 32]) -> Self {
        let mut public = [KEY_TYPE; 33];
        public[1..].copy_from_slice(&u_of(&private));
        Self { public, private }
    }
}

/// An opened metadata record.
pub struct Metadata {
    pub plain: Vec<u8>,
    /// Opaque session record for [`decrypt_message`], byte for byte the official `sessionRecord`.
    pub session: Vec<u8>,
}

/// Opens a metadata record (`batchType` 2).
pub fn decrypt_metadata(
    record: &[u8],
    ik: &KeyPair,
    ek_private: &[u8; 32],
) -> Result<Metadata, SyncError> {
    let meta = MetadataRecord::parse(record).ok_or(SyncError("not a metadata record"))?;
    if meta.version != u64::from(VERSION) || meta.wrap.len() != WRAP_LEN || meta.wrap[32] != VERSION
    {
        return Err(SyncError("unknown metadata version"));
    }
    let sender_ik = public_u(meta.sender_ik)?;
    verify(
        &sender_ik,
        &signed_part(meta.seed, meta.wrap),
        meta.signature,
    )?;

    let sender_ek = array32(&meta.wrap[33..65])?;
    let own_ik = public_u(&ik.public)?;
    let own_ek = u_of(ek_private);
    let master = sha256(&[
        &agree(ek_private, &sender_ik)?,
        &agree(&ik.private, &sender_ik)?,
        &agree(ek_private, &sender_ek)?,
    ]);
    let id = sha256(&[&sender_ik, &own_ik, &own_ek]);
    if !meta.session_id.is_empty() && meta.session_id != id {
        return Err(SyncError("session id mismatch"));
    }
    let (salt_1, salt_2) = seed_words(meta.seed);
    let wrap_key = wrap_key(&master, &sender_ik, &own_ik, &own_ek, &sender_ek, salt_1)?;
    let secret = open(&wrap_key, &meta.wrap[65..], WRAP_AAD)?;
    let key = hkdf32(&meta.wrap[..32], &secret, SESSION_LABEL)?;
    let plain = open(&key, meta.sealed, &session_aad(&id, salt_2))?;
    let session = Session {
        id,
        key,
        seed: meta.seed,
    };
    Ok(Metadata {
        plain,
        session: session.encode(),
    })
}

/// Opens a message record (`batchType` 1) with the session of its request.
pub fn decrypt_message(record: &[u8], session: &[u8]) -> Result<Vec<u8>, SyncError> {
    let session = Session::parse(session).ok_or(SyncError("bad session"))?;
    let (salt, sealed) = record
        .split_at_checked(32)
        .ok_or(SyncError("ciphertext too short"))?;
    let key = hkdf32(salt, &session.key, MESSAGE_LABEL)?;
    let mut aad = session_aad(&session.id, session.seed);
    aad.extend_from_slice(salt);
    open(&key, sealed, &aad)
}

struct Session {
    id: [u8; 32],
    key: [u8; 32],
    seed: u64,
}

impl Session {
    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(1, &self.id);
        w.bytes(2, &self.key);
        w.nonzero(3, self.seed);
        w.out
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let (mut id, mut key, mut seed) = (None, None, 0);
        let mut r = Reader::new(bytes);
        while let Some(field) = r.next().ok()? {
            match field {
                (1, Value::Bytes(v)) => id = v.try_into().ok(),
                (2, Value::Bytes(v)) => key = v.try_into().ok(),
                (3, Value::Varint(v)) => seed = v,
                _ => {}
            }
        }
        Some(Self {
            id: id?,
            key: key?,
            seed,
        })
    }
}

#[derive(Default)]
struct MetadataRecord<'a> {
    session_id: &'a [u8],
    wrap: &'a [u8],
    signature: &'a [u8],
    sender_ik: &'a [u8],
    sealed: &'a [u8],
    version: u64,
    seed: u64,
}

impl<'a> MetadataRecord<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut out = Self::default();
        let mut r = Reader::new(bytes);
        while let Some(field) = r.next().ok()? {
            match field {
                (1, Value::Bytes(v)) => out.session_id = v,
                (2, Value::Bytes(v)) => out.wrap = v,
                (3, Value::Bytes(v)) => out.signature = v,
                (4, Value::Bytes(v)) => out.sender_ik = v,
                (5, Value::Bytes(v)) => out.sealed = v,
                (6, Value::Varint(v)) => out.version = v,
                (7, Value::Varint(v)) => out.seed = v,
                _ => {}
            }
        }
        Some(out)
    }
}

/// The two numbers both sides derive from the record's seed.
fn seed_words(seed: u64) -> (u64, u64) {
    let mut rng = ChaCha20Rng::seed_from_u64(seed);
    (rng.next_u64(), rng.next_u64())
}

fn signed_part(seed: u64, wrap: &[u8]) -> Vec<u8> {
    [&SIGNATURE_PREFIX[..], &seed.to_le_bytes(), wrap].concat()
}

fn session_aad(id: &[u8; 32], word: u64) -> Vec<u8> {
    [&id[..], &word.to_le_bytes(), &[VERSION]].concat()
}

fn wrap_key(
    master: &[u8; 32],
    sender_ik: &[u8; 32],
    receiver_ik: &[u8; 32],
    receiver_ek: &[u8; 32],
    sender_ek: &[u8; 32],
    word: u64,
) -> Result<[u8; 32], SyncError> {
    let info = [
        &[VERSION][..],
        sender_ik,
        receiver_ik,
        receiver_ek,
        sender_ek,
        &word.to_le_bytes(),
    ]
    .concat();
    hkdf32(&[0u8; 32], master, &info)
}

fn array32(bytes: &[u8]) -> Result<[u8; 32], SyncError> {
    bytes.try_into().map_err(|_| SyncError("bad key length"))
}

fn public_u(key: &[u8]) -> Result<[u8; 32], SyncError> {
    match key.split_first() {
        Some((&KEY_TYPE, u)) => array32(u),
        _ => Err(SyncError("bad public key")),
    }
}

fn u_of(private: &[u8; 32]) -> [u8; 32] {
    EdwardsPoint::mul_base_clamped(*private)
        .to_montgomery()
        .to_bytes()
}

fn agree(private: &[u8; 32], public: &[u8; 32]) -> Result<[u8; 32], SyncError> {
    let shared = MontgomeryPoint(*public).mul_clamped(*private).to_bytes();
    if shared == [0; 32] {
        return Err(SyncError("weak public key"));
    }
    Ok(shared)
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut ctx = Context::new(&SHA256);
    parts.iter().for_each(|p| ctx.update(p));
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn sha512_scalar(parts: &[&[u8]]) -> Scalar {
    let mut wide = [0u8; 64];
    let mut ctx = Context::new(&SHA512);
    parts.iter().for_each(|p| ctx.update(p));
    wide.copy_from_slice(ctx.finish().as_ref());
    Scalar::from_bytes_mod_order_wide(&wide)
}

/// XEdDSA (Signal): an Ed25519 check with a Curve25519 key; the key's sign bit travels in the signature's last bit.
fn verify(public: &[u8; 32], message: &[u8], signature: &[u8]) -> Result<(), SyncError> {
    const BAD: SyncError = SyncError("bad signature");
    let (r, s) = signature.split_at_checked(32).ok_or(BAD)?;
    let (r, mut s) = (array32(r)?, array32(s)?);
    let sign = s[31] >> 7;
    s[31] &= 0x7f;
    // `to_edwards` reduces the coordinate, so a second encoding of the same key is refused here.
    let key = MontgomeryPoint(*public).to_edwards(sign).ok_or(BAD)?;
    if key.to_montgomery().to_bytes() != *public {
        return Err(BAD);
    }
    let s = Option::<Scalar>::from(Scalar::from_canonical_bytes(s)).ok_or(BAD)?;
    let k = sha512_scalar(&[&r, key.compress().as_bytes(), message]);
    let expected = EdwardsPoint::vartime_double_scalar_mul_basepoint(&-k, &key, &s);
    if expected.compress() == CompressedEdwardsY(r) {
        Ok(())
    } else {
        Err(BAD)
    }
}

/// The phone's side of the cipher.
#[cfg(any(test, feature = "fake-phone"))]
pub mod phone {
    use super::*;
    use crate::seal::seal;

    /// Seals a metadata record for the holder of `receiver_ik` / `receiver_ek`. Returns it with the session.
    pub fn encrypt_metadata(
        plain: &[u8],
        sender_ik: &KeyPair,
        receiver_ik: &[u8],
        receiver_ek: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), SyncError> {
        let (their_ik, their_ek) = (public_u(receiver_ik)?, public_u(receiver_ek)?);
        let own_ik = public_u(&sender_ik.public)?;
        let one_time = KeyPair::generate()?;
        let own_ek = u_of(&one_time.private);
        let seed = u64::from_le_bytes(random()?);
        let (word_1, word_2) = seed_words(seed);

        let master = sha256(&[
            &agree(&sender_ik.private, &their_ek)?,
            &agree(&sender_ik.private, &their_ik)?,
            &agree(&one_time.private, &their_ek)?,
        ]);
        let id = sha256(&[&own_ik, &their_ik, &their_ek]);
        let (salt, secret) = (random::<32>()?, random::<32>()?);
        let wrap_key = wrap_key(&master, &own_ik, &their_ik, &their_ek, &own_ek, word_1)?;
        let wrap = [
            &salt[..],
            &[VERSION],
            &own_ek,
            &seal(&wrap_key, &secret, WRAP_AAD)?,
        ]
        .concat();
        let key = hkdf32(&salt, &secret, SESSION_LABEL)?;

        let mut w = Writer::default();
        w.bytes(1, &id);
        w.bytes(2, &wrap);
        w.bytes(3, &sign(&sender_ik.private, &signed_part(seed, &wrap))?);
        w.bytes(4, &sender_ik.public);
        w.bytes(5, &seal(&key, plain, &session_aad(&id, word_2))?);
        w.uint(6, u64::from(VERSION));
        w.nonzero(7, seed);
        Ok((w.out, Session { id, key, seed }.encode()))
    }

    /// Seals a message record with the session [`encrypt_metadata`] returned.
    pub fn encrypt_message(plain: &[u8], session: &[u8]) -> Result<Vec<u8>, SyncError> {
        let session = Session::parse(session).ok_or(SyncError("bad session"))?;
        let salt = random::<32>()?;
        let key = hkdf32(&salt, &session.key, MESSAGE_LABEL)?;
        let mut aad = session_aad(&session.id, session.seed);
        aad.extend_from_slice(&salt);
        Ok([&salt[..], &seal(&key, plain, &aad)?].concat())
    }

    fn sign(private: &[u8; 32], message: &[u8]) -> Result<[u8; 64], SyncError> {
        let a = Scalar::from_bytes_mod_order(*private);
        let public = EdwardsPoint::mul_base(&a).compress().to_bytes();
        let r = Scalar::from_bytes_mod_order_wide(&random()?);
        let big_r = EdwardsPoint::mul_base(&r).compress().to_bytes();
        let s = sha512_scalar(&[&big_r, &public, message]) * a + r;
        let mut out = [0u8; 64];
        out[..32].copy_from_slice(&big_r);
        out[32..].copy_from_slice(s.as_bytes());
        out[63] |= public[31] & 0x80;
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use super::phone::{encrypt_message, encrypt_metadata};
    use super::*;
    use crate::batch::{OpenedBatch, open_batch};

    pub(crate) fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Batches sealed by the official WASM (`tests/js/gen_zproto_fixtures.js`).
    #[test]
    fn opens_what_the_official_module_sealed() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/zproto_golden.json")).unwrap();
        for case in cases {
            let get = |key: &str| unhex(case[key].as_str().unwrap());
            let ik = KeyPair::from_private(get("ikPriv").try_into().unwrap());
            assert_eq!(ik.public.to_vec(), get("ikPub"));
            let ek = KeyPair::from_private(get("ekPriv").try_into().unwrap());
            assert_eq!(ek.public.to_vec(), get("ekPub"));

            let batch = get("batch");
            let opened = open_batch(&batch, &ik, &ek.private, None);
            let plain: Vec<Vec<u8>> = case["plain"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| unhex(p.as_str().unwrap()))
                .collect();
            let expected = OpenedBatch {
                session: Some(get("session")),
                records: plain.clone(),
                metadata_count: 1,
                message_count: 1,
                failed_count: 0,
            };
            assert_eq!(opened, expected);

            // A flipped bit may close a record, never change its text.
            for at in (4..batch.len()).step_by(7) {
                let mut bad = batch.clone();
                bad[at] ^= 0x10;
                let bad = open_batch(&bad, &ik, &ek.private, None);
                assert!(bad.records.iter().all(|r| plain.contains(r)), "byte {at}");
            }
        }
    }

    /// Seals with our own phone side. With `OLAZ_ZPROTO_VECTORS` set, writes the cases there for the reverse check
    /// (`node tests/js/gen_zproto_fixtures.js <wasm> verify <file>`).
    #[test]
    fn opens_what_the_phone_side_sealed() {
        let mut cases = Vec::new();
        for text in ["", "xin chào", &"dài ".repeat(5000)] {
            let (sender, ik) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
            let ek = KeyPair::generate().unwrap();
            let (meta, session) =
                encrypt_metadata(b"meta", &sender, &ik.public, &ek.public).unwrap();
            let message = encrypt_message(text.as_bytes(), &session).unwrap();
            let batch = [&meta, &message]
                .map(|r| [&(r.len() as u32).to_le_bytes()[..], r].concat())
                .concat();
            let opened = open_batch(&batch, &ik, &ek.private, None);
            assert_eq!(opened.records, [b"meta", text.as_bytes()]);
            assert_eq!(opened.session.as_ref(), Some(&session));

            // A record of another request's session stays shut.
            let other = KeyPair::generate().unwrap();
            assert_eq!(open_batch(&meta, &ik, &other.private, None).failed_count, 1);
            cases.push(json!({
                "ikPub": hex(&ik.public), "ikPriv": hex(&ik.private), "ekPriv": hex(&ek.private),
                "batch": hex(&batch), "session": hex(&session),
                "plain": [hex(b"meta"), hex(text.as_bytes())],
            }));
        }
        if let Some(path) = std::env::var_os("OLAZ_ZPROTO_VECTORS") {
            std::fs::write(path, Value::Array(cases).to_string()).unwrap();
        }
    }
}
