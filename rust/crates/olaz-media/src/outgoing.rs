//! Reads a file for the chunk upload (ADR-035): checksum of the plaintext, and one LINEAR AES-256-GCM stream over the
//! whole file for an E2EE chat. Blocking.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use md5::{Digest, Md5};

use crate::secure::{GcmEncryptStream, e2ee_session_token};

struct Seal {
    key: [u8; 32],
    iv: [u8; 12],
    stream: Option<GcmEncryptStream>,
    tag: Option<[u8; 16]>,
}

/// One pass over an outgoing file. A restarted upload opens a new one, with a new key.
pub struct OutgoingFile {
    file: File,
    md5: Md5,
    seal: Option<Seal>,
    total: u64,
    read: u64,
}

impl OutgoingFile {
    /// `total` is the size announced to the server; `seal` is a fresh random key and IV for an E2EE chat.
    ///
    /// # Errors
    /// When the file cannot be opened.
    pub fn open(path: &Path, total: u64, seal: Option<([u8; 32], [u8; 12])>) -> io::Result<Self> {
        let seal = seal.map(|(key, iv)| {
            let stream = GcmEncryptStream::new(&key, &iv).ok();
            Seal {
                key,
                iv,
                stream,
                tag: None,
            }
        });
        Ok(Self {
            file: File::open(path)?,
            md5: Md5::new(),
            seal,
            total,
            read: 0,
        })
    }

    /// The next `count` chunks of `chunk_size` bytes, encrypted for an E2EE chat; the last may be shorter.
    ///
    /// # Errors
    /// When the file cannot be read or is shorter than announced.
    pub fn read_chunks(&mut self, count: u64, chunk_size: u64) -> io::Result<Vec<Vec<u8>>> {
        let mut chunks = Vec::new();
        for _ in 0..count {
            let want = chunk_size.min(self.total.saturating_sub(self.read));
            if want == 0 {
                break;
            }
            let mut buf = vec![0_u8; usize::try_from(want).map_err(io::Error::other)?];
            self.file.read_exact(&mut buf)?;
            self.md5.update(&buf);
            if let Some(seal) = &mut self.seal {
                let stream = seal
                    .stream
                    .as_mut()
                    .ok_or_else(|| io::Error::other("no cipher"))?;
                stream.update(&mut buf);
            }
            self.read += want;
            chunks.push(buf);
        }
        if self.read == self.total
            && let Some(seal) = &mut self.seal
            && let Some(stream) = seal.stream.take()
        {
            seal.tag = Some(stream.finish());
        }
        Ok(chunks)
    }

    /// The MD5 of the plaintext (hex) and the 60-byte `e2esession` token, once everything was read.
    #[must_use]
    pub fn finished(&self) -> Option<(String, Option<Vec<u8>>)> {
        use std::fmt::Write as _;
        if self.read != self.total {
            return None;
        }
        let token = match &self.seal {
            Some(seal) => Some(e2ee_session_token(&seal.key, &seal.iv, &seal.tag?)),
            None => None,
        };
        let mut hex = String::with_capacity(32);
        for b in self.md5.clone().finalize() {
            let _ = write!(hex, "{b:02x}");
        }
        Some((hex, token))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn parts_make_one_gcm_stream_and_the_checksum_is_of_the_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        let plain: Vec<u8> = (0..10_000_u32).map(|i| (i * 13 % 256) as u8).collect();
        std::fs::write(&path, &plain).unwrap();
        let (key, iv) = ([7; 32], [9; 12]);
        let mut file = OutgoingFile::open(&path, 10_000, Some((key, iv))).unwrap();
        let mut cipher = Vec::new();
        // Parts of 3 chunks of 1500 bytes: 4500 + 4500 + 1000.
        for _ in 0..3 {
            assert!(file.finished().is_none());
            cipher.extend(file.read_chunks(3, 1500).unwrap().concat());
        }
        let (one_shot, token) = crate::encrypt_e2ee_file(&plain, &key, &iv).unwrap();
        assert_eq!(cipher, one_shot);
        let (md5, sealed) = file.finished().unwrap();
        assert_eq!(sealed, Some(token));

        let mut open = OutgoingFile::open(&path, 10_000, None).unwrap();
        assert_eq!(open.read_chunks(100, 1500).unwrap().concat(), plain);
        assert_eq!(open.finished(), Some((md5, None)));
    }

    #[test]
    fn a_file_shorter_than_announced_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        std::fs::write(&path, [1_u8; 100]).unwrap();
        let mut file = OutgoingFile::open(&path, 200, None).unwrap();
        assert!(file.read_chunks(2, 64).is_err());
        assert!(file.finished().is_none());
    }

    #[test]
    fn the_checksum_is_md5() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        std::fs::write(&path, b"abc").unwrap();
        let mut file = OutgoingFile::open(&path, 3, None).unwrap();
        file.read_chunks(1, 9).unwrap();
        assert_eq!(
            file.finished().unwrap().0,
            "900150983cd24fb0d6963f7d28e17f72"
        );
    }
}
