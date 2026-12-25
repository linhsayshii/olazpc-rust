//! Reads photos: those to be sent, and JPEG XL ones, which GTK cannot. Needs no display.

use std::path::Path;

use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use gtk::prelude::TextureExt;
use gtk::{gdk, glib};
use jxl_oxide::{AllocTracker, EnumColourEncoding, JxlImage, RenderingIntent};
use olaz_core::GroupAvatarUpload;

/// Longest side of the small copy an encrypted photo carries.
const THUMB: i32 = 360;

/// Whether a file goes out as a photo. Other kinds, HEIC among them, go as files: nothing here can decode them.
pub fn is_photo(path: &Path) -> bool {
    let name = path.to_string_lossy();
    matches!(crate::upload::extension(&name).as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
}

/// The photo as shown, turned upright.
pub fn read(path: &Path) -> Option<Pixbuf> {
    let Ok(picture) = Pixbuf::from_file(path) else { return jxl(&std::fs::read(path).ok()?) };
    Some(picture.apply_embedded_orientation().unwrap_or(picture))
}

/// A picture for the screen.
pub fn texture(bytes: &[u8]) -> Option<gdk::Texture> {
    gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok().or_else(|| Some(gdk::Texture::for_pixbuf(&jxl(bytes)?)))
}

/// Pixels of a picture that is not worth shrinking.
pub const SMALL: u64 = 320 * 320;

/// A picture for a place of `room` pixels, and whether it still has all of its own.
pub fn texture_for(bytes: &[u8], room: (i32, i32)) -> Option<(gdk::Texture, bool)> {
    let whole = texture(bytes)?;
    if shrunk_size((whole.width(), whole.height()), room).is_none() {
        return Some((whole, true));
    }
    let alpha = whole.format() != gdk::MemoryFormat::R8g8b8;
    let mut pixels = gdk::TextureDownloader::new(&whole);
    pixels.set_format(if alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 });
    let (pixels, line) = pixels.download_bytes();
    let line = i32::try_from(line).ok()?;
    let picture = Pixbuf::from_bytes(&pixels, Colorspace::Rgb, alpha, 8, whole.width(), whole.height(), line);
    Some((gdk::Texture::for_pixbuf(&shrunk_for(&picture, room)?), false))
}

/// `None` when the picture is best left as it is.
pub fn shrunk_for(picture: &Pixbuf, room: (i32, i32)) -> Option<Pixbuf> {
    let (width, height) = shrunk_size((picture.width(), picture.height()), room)?;
    picture.scale_simple(width, height, InterpType::Bilinear)
}

/// The size in which a picture still covers `room`, `None` when that saves less than half of its memory.
fn shrunk_size(size: (i32, i32), room: (i32, i32)) -> Option<(i32, i32)> {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let scale = (f64::from(room.0) / width).max(f64::from(room.1) / height);
    let small = u64::from(size.0.unsigned_abs()) * u64::from(size.1.unsigned_abs()) <= SMALL;
    #[expect(clippy::cast_possible_truncation, reason = "smaller than the picture")]
    let side = |of: f64| ((of * scale).ceil() as i32).max(1);
    (!small && scale * scale < 0.5).then(|| (side(width), side(height)))
}

pub fn texture_of(path: &Path) -> Option<gdk::Texture> {
    texture(&std::fs::read(path).ok()?)
}

/// `None` for a file in another format: other programs rarely open JPEG XL, so a saved photo becomes this.
pub fn converted(path: &Path, format: &str) -> Option<Vec<u8>> {
    let mut picture = jxl(&std::fs::read(path).ok()?)?;
    if format == "jpeg" && picture.has_alpha() {
        picture = on_white(&picture, picture.width(), picture.height())?;
    }
    let options: &[(&str, &str)] = if format == "jpeg" { &[("quality", "92")] } else { &[] };
    picture.save_to_bufferv(format, options).ok()
}

/// Phones send encrypted photos as JPEG XL, and those have no JPEG copy on the server.
fn jxl(bytes: &[u8]) -> Option<Pixbuf> {
    if !(bytes.starts_with(&[0xff, 0x0a]) || bytes.starts_with(b"\0\0\0\x0cJXL ")) {
        return None;
    }
    // A small file can claim to be a huge picture.
    let mut image = JxlImage::builder().alloc_tracker(AllocTracker::with_limit(1 << 30)).read(bytes).ok()?;
    // shortcut: a photo with its own colour profile keeps it unread, its colours may be a little off; needs a CMS.
    if image.original_icc().is_none() {
        image.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    }
    let frame = image.render_frame(0).ok()?;
    let mut from = frame.stream();
    let (width, height, channels) = (from.width() as usize, from.height() as usize, from.channels() as usize);
    let mut data = vec![0_u8; width * height * channels];
    from.write_to_buffer(&mut data);
    if channels < 3 {
        data = data.chunks(channels).flat_map(|p| [p[0]; 3].into_iter().chain(p[1..].iter().copied())).collect();
    }
    let channels = data.len() / (width * height);
    let alpha = match channels {
        3 => false,
        4 => true,
        _ => return None,
    };
    let (w, h, stride) = (i32::try_from(width), i32::try_from(height), i32::try_from(width * channels));
    let data = glib::Bytes::from_owned(data);
    Some(Pixbuf::from_bytes(&data, Colorspace::Rgb, alpha, 8, w.ok()?, h.ok()?, stride.ok()?))
}

/// Width and height as shown.
pub fn size(path: &Path) -> Option<(i64, i64)> {
    read(path).map(|p| (p.width().into(), p.height().into()))
}

/// A JPEG of at most [`THUMB`] pixels a side.
pub fn thumbnail(path: &Path) -> Option<Vec<u8>> {
    shrunk(&read(path)?, THUMB)
}

/// A photo as a JPEG that AI models take.
pub fn for_agent(bytes: &[u8], side: u32) -> Option<Vec<u8>> {
    let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from(bytes));
    let picture = Pixbuf::from_stream(&stream, gtk::gio::Cancellable::NONE).ok().or_else(|| jxl(bytes))?;
    shrunk(&picture.apply_embedded_orientation().unwrap_or(picture), side as i32)
}

fn shrunk(picture: &Pixbuf, most: i32) -> Option<Vec<u8>> {
    let (w, h) = (picture.width(), picture.height());
    let fit = |side: i32| if w.max(h) <= most { side } else { (side * most / w.max(h)).max(1) };
    on_white(picture, fit(w), fit(h))?.save_to_bufferv("jpeg", &[("quality", "75")]).ok()
}

/// The photo in another size, white where it is transparent. Without an alpha channel: since gdk-pixbuf 2.44 one that
/// has it cannot be saved as a JPEG.
fn on_white(picture: &Pixbuf, width: i32, height: i32) -> Option<Pixbuf> {
    let out = Pixbuf::new(Colorspace::Rgb, false, 8, width, height)?;
    out.fill(0xffff_ffff);
    let (x, y) = (f64::from(width) / f64::from(picture.width()), f64::from(height) / f64::from(picture.height()));
    picture.composite(&out, 0, 0, width, height, 0.0, 0.0, x, y, InterpType::Bilinear, 255);
    Some(out)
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
    let square = on_white(&middle, to, to).ok_or(UNREADABLE)?;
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

    #[test]
    fn a_jpeg_xl_photo_is_read_and_saved_as_jpeg() {
        // The sample of jxl-oxide's documentation.
        const PHOTO: [u8; 42] = [
            0xff, 0x0a, 0x30, 0x54, 0x10, 0x09, 0x08, 0x06, 0x01, 0x00, 0x78, 0x00, 0x4b, 0x38, 0x41, 0x3c, 0xb6, 0x3a,
            0x51, 0xfe, 0x00, 0x47, 0x1e, 0xa0, 0x85, 0xb8, 0x27, 0x1a, 0x48, 0x45, 0x84, 0x1b, 0x71, 0x4f, 0xa8, 0x3e,
            0x8e, 0x30, 0x03, 0x92, 0x84, 0x01,
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jxl");
        std::fs::write(&path, PHOTO).unwrap();
        assert!(for_agent(&PHOTO, 100).unwrap().starts_with(&[0xff, 0xd8]) && for_agent(b"hong", 100).is_none());
        let kept = crate::download::keep(&path, "Zalo_1", true, dir.path()).unwrap();
        assert_eq!(kept, dir.path().join("Zalo_1.jpg"));
        let file = crate::download::keep(&path, "a", false, dir.path()).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), PHOTO, "a file stays as it was sent");
        let (width, height) = size(&path).unwrap();
        assert!(width > 0 && height > 0);
        assert!(converted(&path, "jpeg").unwrap().starts_with(&[0xff, 0xd8]));
        assert!(jxl(&PHOTO[..20]).is_none() && jxl(b"\xff\xd8 a jpeg").is_none());
    }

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
    fn a_large_photo_is_shrunk_to_its_place() {
        let png = |alpha, w, h| {
            let picture = Pixbuf::new(Colorspace::Rgb, alpha, 8, w, h).unwrap();
            picture.fill(0x20_40_60_80);
            picture.save_to_bufferv("png", &[]).unwrap()
        };
        for alpha in [false, true] {
            let (small, whole) = texture_for(&png(alpha, 2000, 1000), (100, 90)).unwrap();
            // It covers the place, with the same colours.
            assert_eq!((small.width(), small.height(), whole), (180, 90, false));
            let mut read = gdk::TextureDownloader::new(&small);
            read.set_format(gdk::MemoryFormat::R8g8b8a8);
            assert_eq!(read.download_bytes().0[..4], [0x20, 0x40, 0x60, if alpha { 0x80 } else { 0xff }]);
        }
        for (side, room) in [(320, (10, 10)), (1000, (800, 800)), (1000, (i32::MAX, i32::MAX))] {
            let (same, whole) = texture_for(&png(false, side, side), room).unwrap();
            assert_eq!((same.width(), whole), (side, true));
        }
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
