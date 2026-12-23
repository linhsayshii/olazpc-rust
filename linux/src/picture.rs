//! Reads the photos to be sent. Uses gdk-pixbuf only, which needs no display.

use std::path::Path;

use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use olaz_core::GroupAvatarUpload;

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

const MIN_SIDE: i32 = 240;
const MAX_SIDE: i32 = 1024;
const MAX_UPLOAD: usize = 1024 * 1024;

const TOO_SMALL: &str = "Ảnh đại diện quá nhỏ. Kích thước tối thiểu là 240 x 240.";
const TOO_LIGHT: &str = "Ảnh đại diện quá nhỏ. Dung lượng tối thiểu là 7 KB.";
const TOO_HEAVY: &str = "Đã có lỗi xảy ra. Vui lòng sử dụng ảnh khác hoặc thử lại sau";
const UNREADABLE: &str = "Không đọc được ảnh này. Hãy chọn một ảnh khác.";

/// A new avatar (the Mac's `GroupAvatarImage`): the middle square of the picture as a JPEG small enough to upload, or
/// why not.
pub fn avatar(path: &Path) -> Result<GroupAvatarUpload, &'static str> {
    let bytes = path.metadata().map_err(|_| UNREADABLE)?.len();
    if bytes < 7 * 1024 {
        return Err(TOO_LIGHT);
    }
    if bytes > 30_000_000 {
        return Err(TOO_HEAVY);
    }
    let picture = read(path).ok_or(UNREADABLE)?;
    let (w, h) = (picture.width(), picture.height());
    let side = w.min(h);
    if side < MIN_SIDE {
        return Err(TOO_SMALL);
    }
    let middle = picture.new_subpixbuf((w - side) / 2, (h - side) / 2, side, side);
    let to = side.min(MAX_SIDE);
    // White where the picture is transparent: a JPEG has no alpha.
    let square = middle.composite_color_simple(to, to, InterpType::Bilinear, 255, 8, 0xff_ffff, 0xff_ffff);
    let square = square.ok_or(UNREADABLE)?;
    for quality in ["90", "75", "60", "45", "30"] {
        let jpeg = square.save_to_bufferv("jpeg", &[("quality", quality)]).map_err(|_| UNREADABLE)?;
        if jpeg.len() <= MAX_UPLOAD {
            return Ok(GroupAvatarUpload { jpeg, side: to.unsigned_abs() });
        }
    }
    Err(TOO_HEAVY)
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

    #[test]
    fn only_a_big_enough_square_goes_out() {
        let dir = tempfile::tempdir().unwrap();
        let save = |name: &str, w, h| {
            let path = dir.path().join(name);
            let picture = Pixbuf::new(Colorspace::Rgb, false, 8, w, h).unwrap();
            // Noise, so the file is not lighter than the smallest one allowed.
            for (x, y) in (0..w).flat_map(|x| (0..h).map(move |y| (x, y))) {
                let v = u8::try_from((x * 31 + y * y * 17 + x * y) % 256).unwrap();
                picture.put_pixel(x.unsigned_abs(), y.unsigned_abs(), v, v ^ 0x55, 255 - v, 255);
            }
            picture.savev(&path, "png", &[]).unwrap();
            path
        };
        let wide = avatar(&save("rộng.png", 1500, 1100)).unwrap();
        assert_eq!(wide.side, 1024);
        assert!(wide.jpeg.starts_with(&[0xff, 0xd8]) && wide.jpeg.len() <= MAX_UPLOAD);
        assert_eq!(avatar(&save("a.png", 300, 260)).unwrap().side, 260);
        assert_eq!(avatar(&save("b.png", 900, 200)).err(), Some(TOO_SMALL));
        let path = dir.path().join("c.png");
        std::fs::write(&path, b"x").unwrap();
        assert_eq!(avatar(&path).err(), Some(TOO_LIGHT));
        std::fs::write(&path, vec![0; 8 * 1024]).unwrap();
        assert_eq!(avatar(&path).err(), Some(UNREADABLE));
    }
}
