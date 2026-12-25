//! A received file on its way into the Downloads folder. No widgets here.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gtk::glib;
use olaz_core::media::{FileFetchOutcome, FileLoadError, sanitized_file_name, split_sanitized_stem_ext};
use olaz_media::{FileRequest, MediaCore, MediaError, MediaLink, SecureChoice, cached_file_name};

/// The file of one message, as its card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    Loading,
    Saved(PathBuf),
}

pub fn folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

/// Copies `from` into `dir` under the name the sender gave it, "… (1)" and so on when that is taken.
pub fn save(from: &Path, name: &str, dir: &Path) -> io::Result<PathBuf> {
    save_from(&mut File::open(from)?, from.extension().and_then(|e| e.to_str()), name, dir)
}

/// [`save`] for a message's file. A photo in JPEG XL becomes a JPEG: other programs rarely open the original.
pub fn keep(from: &Path, name: &str, photo: bool, dir: &Path) -> io::Result<PathBuf> {
    match photo.then(|| crate::picture::converted(from, "jpeg")).flatten() {
        Some(jpeg) => save_from(&mut &jpeg[..], Some("jpg"), name, dir),
        None => save(from, name, dir),
    }
}

/// [`save`] for bytes that are not in a file yet.
pub fn save_from(source: &mut impl io::Read, own_ext: Option<&str>, name: &str, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = sanitized_file_name(name, own_ext);
    let (stem, ext) = split_sanitized_stem_ext(&name);
    let mut number = 0;
    loop {
        let name = match (number, &ext) {
            (0, _) => name.clone(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        };
        let to = dir.join(name);
        // `create_new` never writes over a file or through a link that is already there.
        let mut out = match OpenOptions::new().write(true).create_new(true).open(&to) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                number += 1;
                continue;
            }
            other => other?,
        };
        return match io::copy(source, &mut out) {
            Ok(_) => Ok(to),
            Err(e) => {
                let _ = std::fs::remove_file(&to);
                Err(e)
            }
        };
    }
}

/// Downloads (and opens, when it is encrypted) the file behind a message's link into the media cache.
pub async fn fetch(media: &Arc<MediaCore>, url: &str, force: bool) -> FileFetchOutcome {
    let Some(link) = MediaLink::parse(url) else { return FileFetchOutcome::Error(FileLoadError::BadUrl) };
    let secure = match link.secure {
        SecureChoice::None => None,
        SecureChoice::Stream(cipher) => Some(cipher),
        SecureChoice::Invalid => return FileFetchOutcome::Error(FileLoadError::Undecodable),
    };
    let file_name = cache_name(&link.url);
    if force {
        media.evict(&file_name);
    }
    let request =
        FileRequest { origin_url: link.url.clone(), url: link.url, fallback_url: link.jpg_twin, file_name, secure };
    match media.local_file(request, None).await {
        Ok(path) => FileFetchOutcome::Fetched { cached_path: path.to_string_lossy().into_owned(), container_ext: None },
        Err(e) => FileFetchOutcome::Error(load_error(&e)),
    }
}

pub fn cache_name(url: &str) -> String {
    let path = url.split('?').next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    cached_file_name(url, last.rsplit_once('.').map_or("", |(_, ext)| ext))
}

fn load_error(e: &MediaError) -> FileLoadError {
    match e {
        MediaError::BadUrl => FileLoadError::BadUrl,
        MediaError::Http(code) => FileLoadError::Http(*code),
        MediaError::Undecodable => FileLoadError::Undecodable,
        MediaError::TimedOut => FileLoadError::TimedOut,
        MediaError::TooLarge => FileLoadError::TooLarge,
        MediaError::HostNotFound => FileLoadError::HostNotFound,
        MediaError::Cancelled => FileLoadError::Cancelled,
        MediaError::Resolve(_) | MediaError::Net(_) | MediaError::Io(_) => FileLoadError::Other,
    }
}

#[cfg(test)]
mod tests {
    use olaz_media::{MediaConfig, MediaOptions};

    use super::*;

    #[test]
    fn a_saved_file_stays_in_the_folder_and_replaces_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("ab12.pdf");
        std::fs::write(&from, "new").unwrap();
        let dir = tmp.path().join("down");
        let name = |name: &str| save(&from, name, &dir).unwrap().strip_prefix(&dir).unwrap().to_owned();
        assert_eq!(name("Hóa đơn.xlsx"), Path::new("Hóa đơn.xlsx"));
        std::fs::write(dir.join("Hóa đơn.xlsx"), "mine").unwrap();
        assert_eq!(name("Hóa đơn.xlsx"), Path::new("Hóa đơn (1).xlsx"));
        assert_eq!(std::fs::read_to_string(dir.join("Hóa đơn.xlsx")).unwrap(), "mine");
        assert_eq!(name("../../.bashrc"), Path::new("-..-.bashrc"));
        assert_eq!(name("không đuôi"), Path::new("không đuôi.pdf"));
        // A link in the folder that points elsewhere is a taken name.
        std::os::unix::fs::symlink(tmp.path().join("out"), dir.join("l.txt")).unwrap();
        assert_eq!(name("l.txt"), Path::new("l (1).txt"));
        assert!(!tmp.path().join("out").exists());
    }

    #[tokio::test]
    async fn a_file_is_fetched_once_and_a_damaged_key_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let media = MediaCore::new(MediaConfig::default(), MediaOptions::new(tmp.path().to_owned()), None);
        let kept = tmp.path().join(cache_name("https://h.example/f/a.pdf?k=1"));
        std::fs::write(&kept, "x").unwrap();
        assert_eq!(kept.extension().unwrap(), "pdf");
        let FileFetchOutcome::Fetched { cached_path, .. } = fetch(&media, "https://h.example/f/a.pdf?k=1", false).await
        else {
            panic!("not taken from the cache")
        };
        assert_eq!(Path::new(&cached_path), kept);
        let refused = fetch(&media, "https://h.example/f/a.pdf?k=1&e2esession=broken", false).await;
        assert_eq!(refused, FileFetchOutcome::Error(FileLoadError::Undecodable));
        assert_eq!(fetch(&media, "file:///etc/passwd", false).await, FileFetchOutcome::Error(FileLoadError::BadUrl));
    }
}
