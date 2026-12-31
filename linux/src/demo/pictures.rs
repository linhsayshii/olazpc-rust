//! `--bench-memory`: chats full of pictures of the sizes phones send, made up on the spot.

use std::path::Path;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_core::conversations::{ConversationPreview, ConversationSummary};
use olaz_wire::{ChatMessage, Kind};

use super::{HUY, LAN, MAI, ME_NAME, message};
use crate::model::Model;

/// Width and height of the photos; a link `photo17` shows one of these files, and counts as a picture of its own.
const PHOTOS: [(i32, i32); 4] = [(2048, 1536), (1536, 2048), (1280, 960), (2560, 1920)];
const FACE: i32 = 240;
const GIF: (u16, u16, u8) = (320, 240, 24);

/// The chats of the tour in `ui/bench_memory.rs`.
pub const PHOTO_CHATS: usize = 9;
pub const GIF_CHAT: &str = "g-gif";

pub fn photo_chat(i: usize) -> String {
    format!("g-photos{i}")
}

/// The file behind a link of this demo.
pub fn file_of(link: &str) -> String {
    let (name, number) = link.split_at(link.trim_end_matches(|c: char| c.is_ascii_digit()).len());
    let of = if name == "photo" { PHOTOS.len() } else { 1 };
    format!("{name}{}", number.parse().unwrap_or(0) % of)
}

/// A slope of colours with stripes: nothing a compressor or a driver could store as one colour.
fn picture(width: i32, height: i32, seed: i32) -> gdk::MemoryTexture {
    let at = |x: i32, y: i32, c: i32| ((x * (c + 1) + y * (3 - c)) / 8 + (x ^ y) % 16 + seed * 40).to_le_bytes()[0];
    let pixels: Vec<u8> =
        (0..height).flat_map(|y| (0..width).flat_map(move |x| (0..3).map(move |c| at(x, y, c)))).collect();
    let line = usize::try_from(width * 3).unwrap_or(0);
    gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(pixels), line)
}

/// A moving picture without compression: 7-bit colours, and the table is emptied before a code needs a ninth bit.
fn gif() -> Vec<u8> {
    let (width, height, frames) = GIF;
    let size = [width.to_le_bytes(), height.to_le_bytes()].concat();
    let mut out = [b"GIF89a", &size[..], &[0xf6, 0, 0]].concat();
    out.extend((0..128).flat_map(|c| [c * 2, 255 - c, c]));
    out.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00");
    for frame in 0..frames {
        out.extend([0x21, 0xf9, 4, 0, 8, 0, 0, 0, 0x2c, 0, 0, 0, 0]);
        out.extend(&size);
        out.extend([0, 7]);
        let pixels: Vec<u8> = (0..height)
            .flat_map(|y| (0..width).map(move |x| ((x / 8 + y / 8 + u16::from(frame) * 4) % 128).to_le_bytes()[0]))
            .collect();
        let mut codes: Vec<u8> =
            pixels.chunks(120).flat_map(|c| std::iter::once(0x80).chain(c.iter().copied())).collect();
        codes.push(0x81);
        for block in codes.chunks(255) {
            out.push(u8::try_from(block.len()).unwrap_or(0));
            out.extend(block);
        }
        out.push(0);
    }
    out.push(0x3b);
    out
}

/// Makes the files. Its own process does this, so that it leaves nothing in the memory that is measured.
pub fn write(dir: &Path) -> Result<(), String> {
    for ((width, height), i) in PHOTOS.into_iter().zip(0..) {
        picture(width, height, i).save_to_png(dir.join(format!("photo{i}"))).map_err(|e| e.to_string())?;
    }
    picture(FACE, FACE, 5).save_to_png(dir.join("face0")).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("gif0"), gif()).map_err(|e| e.to_string())
}

pub fn model() -> Model {
    let mut model = super::model(0);
    let mut photos = 0..;
    let chat = |id: &str, count: usize, kind: &mut dyn FnMut(usize) -> Kind| -> Vec<ChatMessage> {
        (0..count)
            .map(|i| {
                let who = [LAN, HUY, MAI, ME_NAME][i % 4];
                let ago = i64::try_from(count - i).unwrap_or(0) * 60_000;
                let mut m = message(id, &format!("{id}-{i:04}"), who, crate::now_ms() - ago, "Tin giữa hai bức ảnh");
                m.kind = kind(i);
                m.sender_avatar = Some(format!("face{}", 1000 + i % 4));
                m
            })
            .collect()
    };
    let mut photo = |i: usize| {
        if !i.is_multiple_of(3) {
            return Kind::Text;
        }
        let n: usize = photos.next().unwrap_or(0);
        let (width, height) = PHOTOS[n % PHOTOS.len()];
        Kind::Photo { url: Some(format!("photo{n}")), width: width.into(), height: height.into() }
    };
    let mut chats: Vec<(String, Vec<ChatMessage>)> = (0..PHOTO_CHATS)
        .map(|i| photo_chat(i))
        .map(|id| (id.clone(), chat(&id, if id.ends_with('0') { 180 } else { 60 }, &mut photo)))
        .collect();
    let gifs = chat(GIF_CHAT, 12, &mut |i| Kind::Gif { url: Some(format!("gif{i}")) });
    chats.push((GIF_CHAT.to_owned(), gifs));
    chats.extend((0..110).map(|i| (format!("g-quiet{i}"), Vec::new())));
    for ((id, messages), i) in chats.into_iter().zip(0..) {
        model.conversations.push(ConversationSummary {
            id: id.clone(),
            is_group: true,
            name: format!("Nhóm thử số {i}"),
            avatar: Some(format!("face{i}")),
            pinned: false,
            members: 4,
            unread: 0,
            preview: Some(ConversationPreview {
                text: "Ảnh".to_owned(),
                date_ms: Some(crate::now_ms()),
                from_me: false,
            }),
        });
        model.windows.insert(id, messages);
    }
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_made_up_pictures_can_be_read() {
        let frames = crate::ui::images::frames(&gif(), (240, 180)).unwrap();
        assert!(frames.len() > 1 && frames[0].0.width() == i32::from(GIF.0));
        assert_eq!(
            (file_of("photo17"), file_of("gif7"), file_of("face3")),
            ("photo1".into(), "gif0".into(), "face0".into())
        );
    }
}
