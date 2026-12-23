//! Reads a zip, for "Nhập dữ liệu": the archives written by [`zip_folder`](crate::zip_folder) and by macOS `ditto`.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::DeflateDecoder;

/// The largest list of files that is read into memory.
const MAX_LIST: u64 = 256 << 20;

/// Unpacks `archive` into the folder `into`. Nothing is written before every name is known to stay inside it. Links in
/// the archive are left out.
///
/// # Errors
/// `InvalidData` for a file that is no zip, a damaged one, or one with a name that leaves the folder; else what the
/// disk said.
pub fn unzip(archive: &Path, into: &Path) -> io::Result<()> {
    let mut file = File::open(archive)?;
    let list = entries(&mut file)?;
    if !list.iter().all(|e| is_safe(&e.name)) {
        return Err(bad());
    }
    fs::create_dir_all(into)?;
    for entry in list {
        let to = into.join(&entry.name);
        if entry.name.ends_with('/') {
            fs::create_dir_all(to)?;
            continue;
        }
        if entry.is_link {
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        file.seek(SeekFrom::Start(entry.offset))?;
        let mut head = [0; 30];
        file.read_exact(&mut head)?;
        if head[..4] != *b"PK\x03\x04" {
            return Err(bad());
        }
        file.seek_relative((num(&head, 26, 2)? + num(&head, 28, 2)?).cast_signed())?;
        let packed = BufReader::new((&mut file).take(entry.packed));
        let mut content: Box<dyn Read> = match entry.method {
            0 => Box::new(packed),
            8 => Box::new(DeflateDecoder::new(packed)),
            _ => return Err(bad()),
        };
        let mut out = File::create_new(to)?;
        let (mut crc, mut size, mut buf) = (crc32fast::Hasher::new(), 0, vec![0; 1 << 18]);
        loop {
            let n = content.read(&mut buf)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > entry.size {
                return Err(bad());
            }
            crc.update(&buf[..n]);
            io::Write::write_all(&mut out, &buf[..n])?;
        }
        if size != entry.size || crc.finalize() != entry.crc {
            return Err(bad());
        }
    }
    Ok(())
}

struct Entry {
    name: String,
    method: u64,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
    is_link: bool,
}

fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// A little-endian number of `len` bytes.
fn num(from: &[u8], at: usize, len: usize) -> io::Result<u64> {
    let bytes = from.get(at..at + len).ok_or_else(bad)?;
    Ok(bytes.iter().rev().fold(0, |n, b| (n << 8) | u64::from(*b)))
}

fn is_safe(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['/', '~'])
        && !name.contains(['\\', '\0'])
        && !name.split('/').any(|part| part == "..")
}

fn entries(file: &mut File) -> io::Result<Vec<Entry>> {
    let len = file.seek(SeekFrom::End(0))?;
    // The end record is last, before a comment of at most 64 KB.
    let tail_at = len.saturating_sub(22 + 0xFFFF);
    file.seek(SeekFrom::Start(tail_at))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(bad)?;
    let (mut list_len, mut list_at) = (num(&tail, end + 12, 4)?, num(&tail, end + 16, 4)?);
    // The Zip64 record, found by its locator right before the end record.
    if end >= 20 && tail[end - 20..end - 16] == *b"PK\x06\x07" {
        file.seek(SeekFrom::Start(num(&tail, end - 12, 8)?))?;
        let mut record = [0; 56];
        file.read_exact(&mut record)?;
        (list_len, list_at) = (num(&record, 40, 8)?, num(&record, 48, 8)?);
    }
    if list_len > MAX_LIST.min(len) {
        return Err(bad());
    }
    file.seek(SeekFrom::Start(list_at))?;
    let mut list = vec![0; usize::try_from(list_len).map_err(|_| bad())?];
    file.read_exact(&mut list)?;

    let mut out = Vec::new();
    let mut rest = &list[..];
    while rest.starts_with(b"PK\x01\x02") {
        let part = |at| num(rest, at, 2).map(|n| n as usize);
        let (name_len, extra_len, comment_len) = (part(28)?, part(30)?, part(32)?);
        let extra_at = 46 + name_len;
        let name = rest.get(46..extra_at).ok_or_else(bad)?;
        let mut extra = rest.get(extra_at..extra_at + extra_len).ok_or_else(bad)?;
        let mut sizes = [num(rest, 24, 4)?, num(rest, 20, 4)?, num(rest, 42, 4)?];
        while extra.len() >= 4 {
            let field = extra
                .get(4..4 + num(extra, 2, 2)? as usize)
                .ok_or_else(bad)?;
            if extra[..2] == [1, 0] {
                let mut at = 0;
                for size in sizes.iter_mut().filter(|s| **s == 0xFFFF_FFFF) {
                    *size = num(field, at, 8)?;
                    at += 8;
                }
            }
            extra = &extra[4 + field.len()..];
        }
        let [size, packed, offset] = sizes;
        out.push(Entry {
            name: String::from_utf8(name.to_vec()).map_err(|_| bad())?,
            method: num(rest, 10, 2)?,
            crc: num(rest, 16, 4)? as u32,
            packed,
            size,
            offset,
            is_link: num(rest, 40, 2)? & 0o170_000 == 0o120_000,
        });
        rest = rest
            .get(extra_at + extra_len + comment_len..)
            .ok_or_else(bad)?;
    }
    if out.is_empty() {
        return Err(bad());
    }
    Ok(out)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn reads_what_zip_folder_wrote_and_refuses_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OlazExport");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("manifest.json"), "{}").unwrap();
        fs::write(root.join("files/ảnh.jpg"), vec![7; 700_000]).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("link")).unwrap();
        let zip = tmp.path().join("a.zip");
        crate::zip_folder(&root, &zip, 0, &|| false).unwrap();
        let out = tmp.path().join("out");
        unzip(&zip, &out).unwrap();
        let out = out.join("OlazExport");
        assert_eq!(
            fs::read(out.join("files/ảnh.jpg")).unwrap(),
            vec![7; 700_000]
        );
        assert!(!out.join("link").exists());

        let kind = |name: &str, bytes: &[u8]| {
            let file = tmp.path().join(name);
            fs::write(&file, bytes).unwrap();
            unzip(&file, &tmp.path().join(format!("{name}-out")))
                .unwrap_err()
                .kind()
        };
        assert_eq!(
            kind("text", b"no zip at all, only words"),
            io::ErrorKind::InvalidData
        );
        let mut bytes = fs::read(&zip).unwrap();
        // A name that climbs out writes nothing at all.
        let text = |bytes: &mut Vec<u8>, old: &[u8], new: &[u8]| {
            for at in 0..bytes.len() - old.len() {
                if bytes[at..].starts_with(old) {
                    bytes[at..at + old.len()].copy_from_slice(new);
                }
            }
        };
        text(
            &mut bytes,
            b"OlazExport/manifest.json",
            b"../xExport/manifest.json",
        );
        assert_eq!(kind("climb", &bytes), io::ErrorKind::InvalidData);
        assert!(!tmp.path().join("climb-out").exists());
        let mut bytes = fs::read(&zip).unwrap();
        text(&mut bytes, &[7; 100], &[8; 100]);
        assert_eq!(kind("damaged", &bytes), io::ErrorKind::InvalidData);
    }

    #[test]
    fn reads_a_packed_entry() {
        let mut raw =
            flate2::read::DeflateEncoder::new(&[b'a'; 300][..], flate2::Compression::best());
        let mut packed = Vec::new();
        raw.read_to_end(&mut packed).unwrap();
        let mut common = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0];
        common.extend(crc32fast::hash(&[b'a'; 300]).to_le_bytes());
        common.extend(u32::try_from(packed.len()).unwrap().to_le_bytes());
        common.extend(300_u32.to_le_bytes());
        common.extend([1, 0, 0, 0]);
        let mut zip = [b"PK\x03\x04", &common[..], b"a", &packed].concat();
        let list_at = u32::try_from(zip.len()).unwrap();
        let list = [b"PK\x01\x02\x14\x03", &common[..], &[0; 14], b"a"].concat();
        zip.extend(&list);
        zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        zip.extend(u32::try_from(list.len()).unwrap().to_le_bytes());
        zip.extend(list_at.to_le_bytes());
        zip.extend([0, 0]);
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.zip"), zip).unwrap();
        unzip(&tmp.path().join("a.zip"), &tmp.path().join("out")).unwrap();
        assert_eq!(fs::read(tmp.path().join("out/a")).unwrap(), [b'a'; 300]);
    }
}
