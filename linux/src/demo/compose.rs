//! Demo of `ui/compose`.

use olaz_api::{BankCardRow, BankRow, GifRow, QuickMessageRow};
use olaz_core::composer::MyCardInfo;
use olaz_core::{Command, StickerAnimation, StickerEntry, StickerSuggestSetting};

use crate::model::Model;

const PICTURES: [&str; 5] = ["wallpaper-lotus", "wallpaper-mist", "wallpaper-silk", "wallpaper-night", "icon"];

pub fn fill(model: &mut Model) {
    model.sticker_suggest = Some(StickerSuggestSetting { enabled: true, debounce: 300 });
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    match command {
        Command::AnswerComposerConfirm { confirm_id, .. } => {
            model.composer_confirm.take_if(|c| c.id == confirm_id);
        }
        Command::SetStickerSuggest { enabled } => {
            if let Some(setting) = &mut model.sticker_suggest {
                setting.enabled = enabled;
            }
        }
        command => return Some(command),
    }
    None
}

pub fn quick_messages() -> Vec<QuickMessageRow> {
    [
        ("1", "chao", "Chào bạn, mình có thể giúp gì cho bạn?"),
        ("2", "diachi", "Văn phòng ở tầng 8, mở cửa từ 8 giờ đến 17 giờ 30."),
        ("3", "camon", "Cảm ơn bạn nhiều nhé!"),
    ]
    .map(|(id, keyword, text)| QuickMessageRow {
        id: id.to_owned(),
        keyword: keyword.to_owned(),
        text: text.to_owned(),
    })
    .into()
}

pub fn gifs(keyword: &str) -> Vec<GifRow> {
    if keyword.contains("zzz") {
        return Vec::new();
    }
    let row = |(i, name): (usize, &str)| {
        let url = format!("demo:{name}");
        GifRow { id: i.to_string(), url: url.clone(), thumb: url, width: 320, height: 200 }
    };
    PICTURES.into_iter().cycle().take(15).enumerate().map(row).collect()
}

/// What typing suggests: any word finds some, and the first one moves under the pointer.
pub fn typing_stickers(text: &str) -> Vec<StickerEntry> {
    if text.chars().count() > 12 {
        return Vec::new();
    }
    let film = |n: &str| StickerAnimation::Sprite { url: format!("demo:{n}"), frames: 4, frame_ms: 200 };
    let entry = |n: &str| StickerEntry {
        cate_id: 1,
        sticker_id: 1,
        url: format!("demo:{n}"),
        animation: (n != "icon").then(|| film(n)),
    };
    PICTURES.into_iter().map(entry).collect()
}

pub fn my_card() -> MyCardInfo {
    MyCardInfo {
        uid: super::ME.to_owned(),
        name: "Tài khoản thử".to_owned(),
        avatar: None,
        phone: "0900 000 000".to_owned(),
        with_phone: true,
    }
}

pub fn banks() -> Vec<BankRow> {
    [(1, "Ngân hàng Thử Nghiệm", "ThửBank"), (2, "Ngân hàng Hoa Sen", "SenBank")]
        .map(|(bin, name, short_name)| BankRow {
            bin,
            name: name.to_owned(),
            short_name: short_name.to_owned(),
            logo: String::new(),
            search_keyword: short_name.to_lowercase(),
        })
        .into()
}

pub fn bank_cards() -> Vec<BankCardRow> {
    vec![BankCardRow {
        account_id: "1".to_owned(),
        bin: 1,
        bank_number: "0000123456".to_owned(),
        holder_name: "TAI KHOAN THU".to_owned(),
        is_default: true,
    }]
}
