//! ChaCha20-Poly1305 and HKDF-SHA256, the two primitives both Zalo sync formats use.

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};

use crate::SyncError;

pub(crate) const NONCE_LEN: usize = 12;
pub(crate) const TAG_LEN: usize = 16;

fn aead(key: &[u8; 32]) -> Result<LessSafeKey, SyncError> {
    UnboundKey::new(&CHACHA20_POLY1305, key)
        .map(LessSafeKey::new)
        .map_err(|_| SyncError("bad key"))
}

/// Opens `nonce(12) || ciphertext || tag(16)`.
pub(crate) fn open(key: &[u8; 32], sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, SyncError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(SyncError("ciphertext too short"));
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| SyncError("bad nonce"))?;
    let mut buf = body.to_vec();
    let len = aead(key)?
        .open_in_place(nonce, Aad::from(aad), &mut buf)
        .map_err(|_| SyncError("decryption failed"))?
        .len();
    buf.truncate(len);
    Ok(buf)
}

/// Seals to `nonce(12) || ciphertext || tag(16)` with a random nonce.
pub(crate) fn seal(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, SyncError> {
    let nonce = random::<NONCE_LEN>()?;
    let mut body = plain.to_vec();
    aead(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut body,
        )
        .map_err(|_| SyncError("encryption failed"))?;
    let mut out = nonce.to_vec();
    out.append(&mut body);
    Ok(out)
}

pub(crate) fn hkdf32(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<[u8; 32], SyncError> {
    let mut out = [0u8; 32];
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(ikm)
        .expand(&[info], hkdf::HKDF_SHA256)
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| SyncError("key derivation failed"))?;
    Ok(out)
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], SyncError> {
    let mut out = [0u8; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| SyncError("no randomness"))?;
    Ok(out)
}
