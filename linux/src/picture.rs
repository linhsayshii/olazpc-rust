//! Reads the photos to be sent. Uses gdk-pixbuf only, which needs no display.

use std::path::Path;

use gtk::gdk_pixbuf::{InterpType, Pixbuf};

/// Longest side of the small copy an encrypted photo carries.
const THUMB: i32 = 360;

/// Whether a file goes out as a photo. Other kinds, HEIC among them, go as files: nothing here can decode them.
// shortcut: videos go as files too; they need a poster frame and the video endpoints (`ZaloMediaUpload+Video.swift`).
pub fn is_photo(path: &Path) -> bool {
    let name = path.to_string_lossy();
    matches!(crate::upload::extension(&name).as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
}

fn read(path: &Path) -> Option<Pixbuf> {
    let picture = Pixbuf::from_file(path).ok()?;
    Some(picture.apply_embedded_orientation().unwrap_or(picture))
}

/// Width and height as shown.
pub fn size(path: &Path) -> Option<(i64, i64)> {
    read(path).map(|p| (p.width().into(), p.height().into()))
}

/// A JPEG of at most [`THUMB`] pixels a side, on white where the photo is transparent.
pub fn thumbnail(path: &Path) -> Option<Vec<u8>> {
    let picture = read(path)?;
    let (w, h) = (picture.width(), picture.height());
    let fit = |side: i32| if w.max(h) <= THUMB { side } else { (side * THUMB / w.max(h)).max(1) };
    let small = picture.composite_color_simple(fit(w), fit(h), InterpType::Bilinear, 255, 8, 0xff_ffff, 0xff_ffff)?;
    small.save_to_bufferv("jpeg", &[("quality", "75")]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::gdk_pixbuf::Colorspace;

    #[test]
    fn size_and_small_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ảnh.PNG");
        let picture = Pixbuf::new(Colorspace::Rgb, true, 8, 1000, 10).unwrap();
        picture.fill(0);
        picture.savev(&path, "png", &[]).unwrap();
        assert!(is_photo(&path) && !is_photo(Path::new("a.mp4")) && !is_photo(Path::new("jpg")));
        assert_eq!(size(&path), Some((1000, 10)));
        let small = dir.path().join("t.jpg");
        std::fs::write(&small, thumbnail(&path).unwrap()).unwrap();
        assert_eq!(size(&small), Some((360, 3)));
        assert!(read(&small).unwrap().read_pixel_bytes()[0] > 250);
        std::fs::write(&path, b"hong").unwrap();
        assert_eq!((size(&path), thumbnail(&path)), (None, None));
    }
}
