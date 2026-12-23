//! Length, size and a picture of a video to send. The numbers come from the file itself; the picture needs `ffmpeg`,
//! without which the video goes without one.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Video {
    pub duration_ms: i64,
    /// As it is seen: a phone's upright video is stored lying down with a note to turn it.
    pub width: i64,
    pub height: i64,
}

/// The index of an hour of video is a few MB.
const MOST_INDEX: u64 = 64 << 20;
/// Longest side of the picture.
const SIDE: i32 = 720;

/// `None` for anything that is not an MP4 or MOV with a picture track; it goes as a file then.
// shortcut: WebM and Matroska go as files, phones do not play them; convert them when someone asks.
pub fn read(path: &Path) -> Option<Video> {
    let known = path.extension()?.to_str()?.to_ascii_lowercase();
    if !["mp4", "m4v", "mov", "3gp"].contains(&known.as_str()) || !path.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut at = 0;
    loop {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0; 16];
        file.read_exact(&mut head[..8]).ok()?;
        let (mut size, mut header) = (u64::from(number(&head, 0)?), 8);
        if size == 1 {
            file.read_exact(&mut head[8..]).ok()?;
            (size, header) = (wide(&head, 8)?, 16);
        } else if size == 0 {
            size = end - at;
        }
        if size < header {
            return None;
        }
        if &head[4..8] == b"moov" {
            let body = size - header;
            if body > MOST_INDEX {
                return None;
            }
            let mut moov = Vec::new();
            file.take(body).read_to_end(&mut moov).ok()?;
            return index(&moov);
        }
        at = at.checked_add(size).filter(|at| *at < end)?;
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn wide(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// The boxes directly inside `bytes`.
fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = usize::try_from(number(bytes, 0)?).ok().filter(|s| *s >= 8)?;
        let (kind, body) = (bytes.get(4..8)?, bytes.get(8..size)?);
        bytes = &bytes[size..];
        Some((kind, body))
    })
}

fn child<'a>(bytes: &'a [u8], kind: &[u8]) -> Option<&'a [u8]> {
    boxes(bytes).find(|b| b.0 == kind).map(|b| b.1)
}

fn index(moov: &[u8]) -> Option<Video> {
    let head = child(moov, b"mvhd")?;
    let (scale, length) = match head.first()? {
        1 => (number(head, 20)?, wide(head, 24)?),
        _ => (number(head, 12)?, u64::from(number(head, 16)?)),
    };
    let duration_ms = i64::try_from(u128::from(length) * 1000 / u128::from(scale.max(1))).ok()?;
    let track = boxes(moov).filter(|b| b.0 == b"trak").map(|b| b.1).find(|track| {
        let handler = child(track, b"mdia").and_then(|m| child(m, b"hdlr"));
        handler.and_then(|h| h.get(8..12)) == Some(b"vide")
    })?;
    let track = child(track, b"tkhd")?;
    // Version 1 has three times of 8 bytes in place of 4.
    let matrix = if track.first() == Some(&1) { 52 } else { 40 };
    let turned = number(track, matrix)? == 0 && number(track, matrix + 4)? != 0;
    let (width, height) = (i64::from(number(track, matrix + 36)? >> 16), i64::from(number(track, matrix + 40)? >> 16));
    let (width, height) = if turned { (height, width) } else { (width, height) };
    (duration_ms > 0 && width > 0 && height > 0).then_some(Video { duration_ms, width, height })
}

/// A JPEG of the video's start.
pub fn poster(path: &Path) -> Option<Vec<u8>> {
    let scale = format!("scale='min({SIDE},iw)':'min({SIDE},ih)':force_original_aspect_ratio=decrease");
    // `file:` keeps a name such as "concat:…" from being read as anything but a file.
    let mut input = std::ffi::OsString::from("file:");
    input.push(path);
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-t", "1", "-i"])
        .arg(input)
        .args(["-frames:v", "1", "-vf", &scale, "-f", "mjpeg", "pipe:1"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.stdout.starts_with(&[0xff, 0xd8]).then_some(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(body.len() + 8).unwrap();
        [&size.to_be_bytes()[..], kind, body].concat()
    }

    fn movie(turned: bool, handler: &[u8; 4]) -> Vec<u8> {
        let mut mvhd = vec![0; 100];
        mvhd[12..16].copy_from_slice(&600_u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&7500_u32.to_be_bytes());
        let mut tkhd = vec![0; 84];
        tkhd[if turned { 44 } else { 40 }..][..4].copy_from_slice(&0x1_0000_u32.to_be_bytes());
        tkhd[76..80].copy_from_slice(&(1920_u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(1080_u32 << 16).to_be_bytes());
        let hdlr = [&[0; 8][..], handler, &[0; 13]].concat();
        let trak = [boxed(b"tkhd", &tkhd), boxed(b"mdia", &boxed(b"hdlr", &hdlr))].concat();
        [boxed(b"mvhd", &mvhd), boxed(b"trak", &trak)].concat()
    }

    #[test]
    fn length_and_size_come_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, moov: &[u8]| {
            let path = dir.path().join(name);
            let all = [boxed(b"ftyp", b"mp42"), boxed(b"mdat", &[0; 300]), boxed(b"moov", moov)].concat();
            std::fs::write(&path, all).unwrap();
            path
        };
        let wide = write("a.mp4", &movie(false, b"vide"));
        assert_eq!(read(&wide), Some(Video { duration_ms: 12_500, width: 1920, height: 1080 }));
        let upright = read(&write("b.MOV", &movie(true, b"vide"))).unwrap();
        assert_eq!((upright.width, upright.height), (1080, 1920));
        // Sound only, another kind of file, a damaged one.
        assert_eq!(read(&write("c.mp4", &movie(false, b"soun"))), None);
        assert_eq!(read(&write("d.txt", &movie(false, b"vide"))), None);
        assert_eq!(read(&write("e.mp4", &movie(false, b"vide")[..150])), None);
        let odd = dir.path().join("f.mp4");
        for bytes in [&b""[..], b"\0\0\0\x01moov\0\0\0\0\0\0\0\x05", b"\0\0\0\x02moov", &[0xff; 40]] {
            std::fs::write(&odd, bytes).unwrap();
            assert_eq!(read(&odd), None);
        }
    }

    /// Only where `ffmpeg` is installed.
    #[test]
    fn a_real_video_has_a_picture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=10", "-t", "2"])
            .arg(&path)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return;
        }
        assert_eq!(read(&path), Some(Video { duration_ms: 2000, width: 320, height: 180 }));
        assert!(poster(&path).is_some_and(|jpeg| jpeg.len() > 500));
        assert_eq!(poster(&dir.path().join("none.mp4")), None);
    }
}
