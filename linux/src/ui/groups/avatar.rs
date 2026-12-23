//! The picture of a group: the Mac's `GroupAvatarImage` with gdk-pixbuf.

use std::path::Path;

use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use olaz_core::GroupAvatarUpload;

const MIN_SIDE: i32 = 240;
const MAX_SIDE: i32 = 1024;
const MAX_UPLOAD: usize = 1024 * 1024;

const TOO_SMALL: &str = "Ảnh đại diện quá nhỏ. Kích thước tối thiểu là 240 x 240.";
const TOO_LIGHT: &str = "Ảnh đại diện quá nhỏ. Dung lượng tối thiểu là 7 KB.";
const TOO_HEAVY: &str = "Đã có lỗi xảy ra. Vui lòng sử dụng ảnh khác hoặc thử lại sau";
const UNREADABLE: &str = "Không đọc được ảnh này. Hãy chọn một ảnh khác.";

/// The middle square of the picture as a JPEG small enough to upload, or why not.
pub(super) fn read(path: &Path) -> Result<GroupAvatarUpload, &'static str> {
    let bytes = path.metadata().map_err(|_| UNREADABLE)?.len();
    if bytes < 7 * 1024 {
        return Err(TOO_LIGHT);
    }
    if bytes > 30_000_000 {
        return Err(TOO_HEAVY);
    }
    let picture = Pixbuf::from_file(path).map_err(|_| UNREADABLE)?;
    let picture = picture.apply_embedded_orientation().unwrap_or(picture);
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
        let wide = read(&save("rộng.png", 1500, 1100)).unwrap();
        assert_eq!(wide.side, 1024);
        assert!(wide.jpeg.starts_with(&[0xff, 0xd8]) && wide.jpeg.len() <= MAX_UPLOAD);
        assert_eq!(read(&save("a.png", 300, 260)).unwrap().side, 260);
        assert_eq!(read(&save("b.png", 900, 200)).err(), Some(TOO_SMALL));
        let path = dir.path().join("c.png");
        std::fs::write(&path, b"x").unwrap();
        assert_eq!(read(&path).err(), Some(TOO_LIGHT));
        std::fs::write(&path, vec![0; 8 * 1024]).unwrap();
        assert_eq!(read(&path).err(), Some(UNREADABLE));
    }
}
