//! Sending a folder: Zalo PC zips it without compression (`zipLevel: 0`) and sends the zip as a
//! file message with `fType` 2. Written here because macOS `zip` and `ditto` store UTF-8 names
//! without the flag that says so, and Windows then shows Vietnamese names wrongly.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use icu_normalizer::ComposingNormalizerBorrowed;

/// What a folder holds, hidden files included. `size` is the total size of the files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderInfo {
    pub size: u64,
    pub files: u64,
    pub images: u64,
}

impl FolderInfo {
    /// The `fdata` field of the message. `type` 2 is a photo album: over 50 photos, or over 80 %
    /// photos.
    #[must_use]
    pub fn fdata(&self) -> String {
        let album = self.images > 50 || self.images * 10 > self.files * 8;
        format!(
            r#"{{"type":{},"cntImg":{},"total":{},"ver":2,"suffix":"[ZaloPC_Folder]"}}"#,
            if album { 2 } else { 1 },
            self.images,
            self.files
        )
    }
}

struct Entry {
    path: PathBuf,
    /// Name in the zip, from the sent folder down.
    name: String,
    meta: fs::Metadata,
}

/// Measures the folder `root`.
///
/// # Errors
/// When `root` or a folder in it cannot be listed.
pub fn folder_info(root: &Path) -> io::Result<FolderInfo> {
    scan(root).map(|(_, info)| info)
}

fn scan(root: &Path) -> io::Result<(Vec<Entry>, FolderInfo)> {
    let nfc = ComposingNormalizerBorrowed::new_nfc();
    let name_of = |p: &Path| {
        let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
        nfc.normalize(&name).into_owned()
    };
    let mut info = FolderInfo::default();
    let mut entries = vec![Entry {
        path: root.to_owned(),
        name: name_of(root) + "/",
        meta: fs::metadata(root)?,
    }];
    let mut next = 0;
    while next < entries.len() {
        if entries[next].meta.is_dir() {
            let (dir, prefix) = (entries[next].path.clone(), entries[next].name.clone());
            for child in fs::read_dir(dir)? {
                let path = child?.path();
                let meta = fs::symlink_metadata(&path)?;
                let mut name = prefix.clone() + &name_of(&path);
                if meta.is_dir() {
                    name.push('/');
                } else if meta.is_file() || meta.is_symlink() {
                    info.size += meta.len();
                    info.files += 1;
                    info.images += u64::from(is_photo(&path));
                } else {
                    continue; // a socket or a pipe has no content to send
                }
                entries.push(Entry { path, name, meta });
            }
        }
        next += 1;
    }
    Ok((entries, info))
}

fn is_photo(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["png", "jpg", "jpeg", "gif", "bmp"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

/// Writes the folder `root` as the new zip `dest` and returns its contents and the size of the
/// zip. `cancelled` is asked between blocks.
///
/// # Errors
/// When a file cannot be read or written, the zip passes 4 GB, or `cancelled` said so. The caller
/// removes `dest`.
pub fn zip_folder(
    root: &Path,
    dest: &Path,
    utc_offset_secs: i64,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<(FolderInfo, u64)> {
    let (entries, info) = scan(root)?;
    let mut out = BufWriter::new(File::create_new(dest)?);
    let mut central = Vec::new();
    let mut buf = vec![0; 1 << 20];
    let mut offset = 0;
    for entry in &entries {
        let mtime = entry.meta.modified().unwrap_or(UNIX_EPOCH);
        let secs = mtime.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let secs = i64::try_from(secs).unwrap_or(0) + utc_offset_secs;
        let name_len = u16::try_from(entry.name.len()).map_err(io::Error::other)?;

        // Local header. The size and the CRC are known after the copy, so they are filled in then.
        out.write_all(b"PK\x03\x04")?;
        out.write_all(&fields(secs, 0, 0, name_len))?;
        out.write_all(entry.name.as_bytes())?;

        let mut crc = crc32fast::Hasher::new();
        let mut size = 0;
        if entry.meta.is_symlink() {
            let target = fs::read_link(&entry.path)?;
            let target = target.as_os_str().as_encoded_bytes();
            crc.update(target);
            out.write_all(target)?;
            size = target.len() as u64;
        } else if entry.meta.is_file() {
            let mut file = File::open(&entry.path)?;
            loop {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
                out.write_all(&buf[..n])?;
                size += n as u64;
            }
        }
        let fields = fields(secs, crc.finalize(), to_u32(size)?, name_len);
        out.seek(SeekFrom::Start(offset + 4))?;
        out.write_all(&fields)?;
        out.seek(SeekFrom::End(0))?;

        central.extend(b"PK\x01\x02\x14\x03"); // made by: Unix, zip 2.0
        central.extend(fields);
        central.extend([0; 6]); // comment length, disk, internal attributes
        let dir_flag = if entry.meta.is_dir() { 0x10 } else { 0 };
        central.extend(((entry.meta.permissions().mode() << 16) | dir_flag).to_le_bytes());
        central.extend(to_u32(offset)?.to_le_bytes());
        central.extend(entry.name.as_bytes());

        offset += 30 + u64::from(name_len) + size;
    }
    out.write_all(&central)?;

    let count = entries.len() as u64;
    let central_len = central.len() as u64;
    if count >= 0xFFFF {
        // Zip64 end record and its locator: the count does not fit the plain end record.
        out.write_all(b"PK\x06\x06")?;
        out.write_all(&44_u64.to_le_bytes())?;
        out.write_all(&[45, 3, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        for v in [count, count, central_len, offset] {
            out.write_all(&v.to_le_bytes())?;
        }
        out.write_all(b"PK\x06\x07\0\0\0\0")?;
        out.write_all(&(offset + central_len).to_le_bytes())?;
        out.write_all(&1_u32.to_le_bytes())?;
    }
    let count = u16::try_from(count).unwrap_or(u16::MAX).to_le_bytes();
    out.write_all(b"PK\x05\x06\0\0\0\0")?;
    out.write_all(&count)?;
    out.write_all(&count)?;
    out.write_all(&to_u32(central_len)?.to_le_bytes())?;
    out.write_all(&to_u32(offset)?.to_le_bytes())?;
    out.write_all(&[0, 0])?;
    out.flush()?;
    Ok((info, out.get_ref().metadata()?.len()))
}

/// shortcut: a zip of 4 GB or more is refused, add Zip64 sizes when Zalo lets files that large
/// through (its limit is 200 MB, 1 GB with zCloud).
fn to_u32(v: u64) -> io::Result<u32> {
    u32::try_from(v).map_err(|_| io::ErrorKind::FileTooLarge.into())
}

/// The 26 bytes a local header and a central directory entry have in common.
fn fields(secs: i64, crc: u32, size: u32, name_len: u16) -> Vec<u8> {
    let (date, time) = dos_date_time(secs);
    let mut v = Vec::with_capacity(26);
    v.extend([0x14, 0]); // zip 2.0
    v.extend([0, 0x08]); // bit 11: the name is UTF-8
    v.extend([0, 0]); // stored
    v.extend(time.to_le_bytes());
    v.extend(date.to_le_bytes());
    v.extend(crc.to_le_bytes());
    v.extend(size.to_le_bytes());
    v.extend(size.to_le_bytes());
    v.extend(name_len.to_le_bytes());
    v.extend([0, 0]); // no extra field
    v
}

/// MS-DOS date and time of a local time in seconds since 1970, kept within 1980 to 2107.
fn dos_date_time(secs: i64) -> (u16, u16) {
    let secs = secs.clamp(315_532_800, 4_354_819_199);
    let (mut days, s) = (secs / 86_400 - 3652, secs % 86_400);
    let leap = |y: i64| y % 4 == 0 && y != 2100;
    let mut year = 1980;
    while days >= 365 + i64::from(leap(year)) {
        days -= 365 + i64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for len in [
        31,
        28 + i64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
    ] {
        if days < len {
            break;
        }
        days -= len;
        month += 1;
    }
    let date = ((year - 1980) << 9) | (month << 5) | (days + 1);
    let time = ((s / 3600) << 11) | ((s / 60 % 60) << 5) | (s % 60 / 2);
    (
        u16::try_from(date).unwrap_or(0),
        u16::try_from(time).unwrap_or(0),
    )
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn dos_dates() {
        let date = |y: u16, m: u16, d: u16| ((y - 1980) << 9) | (m << 5) | d;
        assert_eq!(dos_date_time(0), (date(1980, 1, 1), 0));
        // 2024-02-29 23:59:58, 2026-12-31 00:00:00, 2100-03-01 00:00:00
        assert_eq!(
            dos_date_time(1_709_251_198),
            (date(2024, 2, 29), (23 << 11) | (59 << 5) | 29)
        );
        assert_eq!(dos_date_time(1_798_675_200), (date(2026, 12, 31), 0));
        assert_eq!(dos_date_time(4_107_542_400), (date(2100, 3, 1), 0));
        assert_eq!(dos_date_time(i64::MAX).0, date(2107, 12, 31));
    }

    #[test]
    fn fdata_marks_photo_albums() {
        let fdata = |images, files| {
            FolderInfo {
                size: 1,
                files,
                images,
            }
            .fdata()
        };
        assert_eq!(
            fdata(8, 10),
            r#"{"type":1,"cntImg":8,"total":10,"ver":2,"suffix":"[ZaloPC_Folder]"}"#
        );
        assert!(fdata(9, 10).starts_with(r#"{"type":2,"#));
        assert!(fdata(51, 1000).starts_with(r#"{"type":2,"#));
    }

    /// Python's zipfile checks the structure, the CRCs and the name flag of the result.
    #[test]
    fn zips_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        // Decomposed on disk (as Finder makes names), composed in the zip.
        let root = tmp.path().join("Ba\u{301}o ca\u{301}o");
        fs::create_dir_all(root.join("Rỗng")).unwrap();
        fs::write(root.join("ảnh.PNG"), vec![7; 3 << 20]).unwrap();
        fs::write(root.join(".hidden"), b"h").unwrap();
        std::os::unix::fs::symlink(".hidden", root.join("link")).unwrap();

        let dest = tmp.path().join("out.zip");
        let (info, size) = zip_folder(&root, &dest, 7 * 3600, &|| false).unwrap();
        assert_eq!(info, folder_info(&root).unwrap());
        assert_eq!((info.files, info.images), (3, 1));
        assert_eq!(info.size, (3 << 20) + 1 + 7);
        assert_eq!(size, fs::metadata(&dest).unwrap().len());

        let script = "import sys, zipfile\n\
            z = zipfile.ZipFile(sys.argv[1])\n\
            assert z.testzip() is None\n\
            assert all(i.flag_bits == 0x800 and i.compress_type == 0 for i in z.infolist())\n\
            print('|'.join(sorted(z.namelist())))";
        let out = std::process::Command::new("python3")
            .args(["-I", "-c", script])
            .arg(&dest)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "Báo cáo/|Báo cáo/.hidden|Báo cáo/Rỗng/|Báo cáo/link|Báo cáo/ảnh.PNG"
        );
    }

    #[test]
    fn zips_more_entries_than_a_plain_end_record_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("many");
        fs::create_dir(&root).unwrap();
        for i in 0..65_600 {
            File::create(root.join(i.to_string())).unwrap();
        }
        let dest = tmp.path().join("out.zip");
        zip_folder(&root, &dest, 0, &|| false).unwrap();
        let script = "import sys, zipfile\n\
            print(len(zipfile.ZipFile(sys.argv[1]).infolist()))";
        let out = std::process::Command::new("python3")
            .args(["-I", "-c", script])
            .arg(&dest)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "65601");
    }

    #[test]
    fn stops_when_cancelled_or_a_file_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("f");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), b"a").unwrap();
        let dest = tmp.path().join("out.zip");
        assert!(zip_folder(&root, &dest, 0, &|| true).is_err());
        assert!(folder_info(&tmp.path().join("missing")).is_err());
    }
}
