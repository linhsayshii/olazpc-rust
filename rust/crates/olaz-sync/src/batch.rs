//! One downloaded batch: `[u32 LE length][record]*`, each record a metadata or message ciphertext
//! ([`crate::zproto`]) whose text is a zstd frame of a protobuf chunk.

use std::io::Read as _;

use crate::zproto::{self, KeyPair};

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// A chunk may not unpack to more than this.
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;

/// What a batch held. Mirrors the result of `ZaloZprotoSync.decryptBatch` (`zalo-zproto-sync.js`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenedBatch {
    /// The session after this batch: the one passed in, or the one its metadata record carried.
    pub session: Option<Vec<u8>>,
    /// The opened records in order, still compressed.
    pub records: Vec<Vec<u8>>,
    pub metadata_count: usize,
    pub message_count: usize,
    pub failed_count: usize,
}

/// Opens every record. A record of the wrong kind for the moment is tried as the other kind, then counted as failed.
pub fn open_batch(
    blob: &[u8],
    ik: &KeyPair,
    ek_private: &[u8; 32],
    session: Option<Vec<u8>>,
) -> OpenedBatch {
    let mut out = OpenedBatch {
        session,
        ..OpenedBatch::default()
    };
    for record in split_records(blob) {
        let message = |session: &Option<Vec<u8>>| {
            let session = session.as_deref()?;
            zproto::decrypt_message(record, session).ok()
        };
        if let Some(plain) = message(&out.session) {
            out.records.push(plain);
            out.message_count += 1;
        } else if let Ok(meta) = zproto::decrypt_metadata(record, ik, ek_private) {
            out.session = Some(meta.session);
            out.records.push(meta.plain);
            out.metadata_count += 1;
        } else {
            out.failed_count += 1;
        }
    }
    out
}

/// The records of a blob. A blob that does not split exactly is one record without a length.
fn split_records(blob: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut rest = blob;
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let len = u32::from_le_bytes(*len) as usize;
        match tail.split_at_checked(len) {
            Some((record, tail)) if len > 0 => {
                out.push(record);
                rest = tail;
            }
            _ => break,
        }
    }
    if rest.is_empty() && !out.is_empty() {
        out
    } else {
        vec![blob]
    }
}

/// Unpacks a record; one without the zstd magic is returned as it is. `None`: broken frame or over the size cap.
pub fn unpack(record: Vec<u8>) -> Option<Vec<u8>> {
    if !record.starts_with(&ZSTD_MAGIC) {
        return Some(record);
    }
    let mut out = Vec::new();
    let decoder = zstd::stream::read::Decoder::with_buffer(&record[..]).ok()?;
    decoder.take(MAX_UNPACKED + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_UNPACKED).then_some(out)
}
