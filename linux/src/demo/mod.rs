//! Made-up people and messages for `olaz --demo`: to compare looks and to test without an account. Nothing here is real.

mod app;
mod cards;
mod compose;
mod groups;
mod lists;
mod people;

use std::collections::BTreeMap;

use gtk::{gdk, glib};
use olaz_core::conversations::{ConversationPreview, ConversationSummary, message_preview_label};
use olaz_core::messages::{BlockedUserState, FriendEntry};
use olaz_core::notify::MuteInfo;
use olaz_core::typing::TypingStatus;
use olaz_core::{Command, MentionCandidate, Phase, Profile, STICKER_TAB_RECENT_ID, StickerEntry, StickerTab};
use olaz_wire::{ChatMessage, DeleteMode, Kind, Mention, MessageMenu, Quote, Reaction, ReactionIcon, Status};

use crate::model::Model;
pub use compose::{bank_cards, banks, gifs, my_card, quick_messages};

const ME: &str = "1";

/// Pictures built into the program (the wallpapers of the Mac app).
pub fn picture(name: &str) -> Option<gdk::Texture> {
    thread_local!(static CACHE: std::cell::RefCell<BTreeMap<String, gdk::Texture>> = const { std::cell::RefCell::new(BTreeMap::new()) });
    macro_rules! asset {
        ($file:literal) => {
            &include_bytes!(concat!("../../../Sources/Olaz/Resources/Olaz/", $file))[..]
        };
    }
    CACHE.with_borrow_mut(|cache| {
        if let Some(t) = cache.get(name) {
            return Some(t.clone());
        }
        let bytes = match name {
            "wallpaper-mist" => asset!("wallpaper-mist.jpg"),
            "wallpaper-silk" => asset!("wallpaper-silk.jpg"),
            "wallpaper-lotus" => asset!("wallpaper-lotus.jpg"),
            "wallpaper-night" => asset!("wallpaper-night.jpg"),
            "icon" => asset!("AppIcon-c.png"),
            // A photo attached in the demo.
            path if path.starts_with('/') => return gdk::Texture::from_filename(path).ok(),
            _ => return None,
        };
        let texture = gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).ok()?;
        cache.insert(name.to_owned(), texture.clone());
        Some(texture)
    })
}

struct Chat {
    id: &'static str,
    messages: Vec<ChatMessage>,
}

impl Chat {
    fn add(&mut self, from: (&str, &str), minutes_ago: i64, text: &str) -> &mut ChatMessage {
        let id = format!("{}{:04}", self.id, self.messages.len());
        self.messages.push(message(self.id, &id, from, crate::now_ms() - minutes_ago * 60_000, text));
        let last = self.messages.len() - 1;
        &mut self.messages[last]
    }
}

/// A file "sent" in the demo.
pub fn attachment(path: &std::path::Path, photo: bool) -> Kind {
    if photo {
        let (width, height) = crate::picture::size(path).unwrap_or((800, 600));
        return Kind::Photo { url: Some(format!("demo:{}", path.display())), width, height };
    }
    let size = path.metadata().map_or(0, |m| i64::try_from(m.len()).unwrap_or(0));
    Kind::File {
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        size,
        url: Some(format!("demo:{}", path.display())),
    }
}

pub fn message(conv: &str, id: &str, from: (&str, &str), date_ms: i64, text: &str) -> ChatMessage {
    ChatMessage {
        id: id.to_owned(),
        conversation_id: conv.to_owned(),
        sender_id: from.0.to_owned(),
        sender_name: from.1.to_owned(),
        sender_avatar: None,
        is_mine: from.0 == ME,
        kind: Kind::Text,
        text: text.to_owned(),
        date_ms,
        status: Status::Sent,
        quote: None,
        reactions: Vec::new(),
        is_e2ee: false,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: MessageMenu { recall: from.0 == ME, delete: Some(DeleteMode::ForMe), ..Default::default() },
        fallback_urls: Vec::new(),
        client_id: String::new(),
        text_styles: Vec::new(),
        ttl_ms: 0,
        urgency: 0,
    }
}

pub fn quote(m: &ChatMessage) -> Quote {
    let sender_name = if m.is_mine { "Bạn".to_owned() } else { m.sender_name.clone() };
    Quote { sender_name, text: message_preview_label(m), msg_id: m.id.clone(), cli_msg_id: String::new() }
}

const STICKERS: [&str; 5] = ["icon", "wallpaper-lotus", "wallpaper-mist", "wallpaper-silk", "wallpaper-night"];

pub fn sticker_tabs() -> Vec<StickerTab> {
    [(STICKER_TAB_RECENT_ID, "Gần đây"), (1, "Olaz"), (2, "Bộ trống")]
        .map(|(id, name)| StickerTab { id, name: name.to_owned(), icon: Some("demo:icon".to_owned()), count: 0 })
        .into()
}

/// The recent tab holds one sticker, set 1 holds many, and a search finds them by name.
pub fn stickers(command: &Command) -> Vec<StickerEntry> {
    if let Command::TypingStickerSuggestions { text, .. } = command {
        return compose::typing_stickers(text);
    }
    let names: Vec<&str> = match command {
        Command::StickersInTab { id: STICKER_TAB_RECENT_ID } => vec!["icon"],
        Command::StickersInTab { id: 1 } => STICKERS.into_iter().cycle().take(28).collect(),
        Command::SearchStickers { text } => STICKERS.into_iter().filter(|n| n.contains(text.as_str())).collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .map(|n| StickerEntry { cate_id: 1, sticker_id: 1, url: format!("demo:{n}"), animation: None })
        .collect()
}

/// Adds my reaction, or takes it back.
pub fn react(m: &mut ChatMessage, emoji: &str) {
    match m.reactions.iter().position(|r| r.icon.emoji == emoji) {
        Some(at) => {
            let r = &mut m.reactions[at];
            r.count += if r.includes_me { -1 } else { 1 };
            r.includes_me = !r.includes_me;
            m.reactions.retain(|r| r.count > 0);
        }
        None => m.reactions.push(reaction("", emoji, emoji, 1, true)),
    }
}

/// What the core would do for the panel beside the chat.
pub fn act(model: &mut Model, command: Command) {
    let people = |model: &mut Model, group: &str, change: &dyn Fn(&mut Vec<MentionCandidate>)| {
        let list = model.groups.member_cache.entry(group.to_owned()).or_default();
        change(list);
        let count = i64::try_from(list.len()).unwrap_or(0);
        model.conversations.iter_mut().filter(|c| c.id == group).for_each(|c| c.members = count);
    };
    match command {
        Command::MuteConversation { conv_id, duration_secs, now_ms } => {
            let mute = MuteInfo { start_time: now_ms as f64 / 1000.0, duration: duration_secs as f64 };
            model.notifications.mutes.insert(conv_id, mute);
        }
        Command::UnmuteConversation { conv_id, .. } => {
            model.notifications.mutes.remove(&conv_id);
        }
        Command::PinConversation { id } => {
            model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.pinned = true);
        }
        Command::UnpinConversation { id } => {
            model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.pinned = false);
        }
        Command::SetAutoDelete { conv_id, ttl, .. } => {
            model.auto_delete.get_or_insert_default().insert(conv_id, ttl);
        }
        Command::SetBlocked { uid, blocked, name } => {
            let list = model.contacts.blocked_users.get_or_insert_default();
            list.retain(|u| u.id != uid);
            if blocked {
                list.push(BlockedUserState { id: uid, name, avatar: None });
            }
        }
        Command::RenameGroup { group_id, name, .. } => {
            model.conversations.iter_mut().filter(|c| c.id == group_id).for_each(|c| c.name.clone_from(&name));
        }
        Command::KickGroupMember { group_id, member_id: uid, .. } | Command::BlockGroupMember { group_id, uid, .. } => {
            people(model, &group_id, &|list| list.retain(|m| m.id != uid));
        }
        Command::InviteGroupMembers { group_id, member_ids, .. } => {
            let new: Vec<_> = model.contacts.friends.iter().filter(|f| member_ids.contains(&f.id)).collect();
            let new: Vec<_> = new.into_iter().map(|f| person(&f.id, &f.name)).collect();
            people(model, &group_id, &|list| list.extend(new.iter().cloned()));
        }
        Command::LeaveGroup { group_id, .. } => model.conversations.retain(|c| c.id != group_id),
        command => {
            let rest = people::act(model, command)
                .and_then(|c| groups::act(model, c))
                .and_then(|c| cards::act(model, c))
                .and_then(|c| compose::act(model, c))
                .and_then(|c| lists::act(model, c))
                .and_then(|c| app::act(model, c));
            if rest.is_some() {
                eprintln!("olaz: the demo does not know this command");
            }
        }
    }
}

fn person(id: &str, name: &str) -> MentionCandidate {
    MentionCandidate { id: id.to_owned(), name: name.to_owned(), avatar: None, is_all: false }
}

fn reaction(r_type: &str, code: &str, emoji: &str, count: i64, me: bool) -> Reaction {
    Reaction {
        icon: ReactionIcon::new(r_type, code, emoji),
        count,
        includes_me: me,
        names: vec!["Minh Anh".to_owned()],
        people: count,
        user_counts: BTreeMap::new(),
    }
}

const TEAM: &str = "g100";
const ME_NAME: (&str, &str) = (ME, "Tôi");
const LAN: (&str, &str) = ("11", "Nguyễn Ngọc Lan");
const HUY: (&str, &str) = ("12", "Trần Quang Huy");
const MAI: (&str, &str) = ("13", "Phạm Thanh Mai");

fn team_chat() -> Vec<ChatMessage> {
    let mut c = Chat { id: TEAM, messages: Vec::new() };
    c.add(LAN, 60 * 24 + 95, "Cả nhà ơi, cuối tuần này mình đi Tam Đảo nhé?");
    c.add(LAN, 60 * 24 + 94, "Dự báo trời nắng nhẹ, 18 đến 22 độ ☀️");
    c.add(HUY, 60 * 24 + 80, "Đi luôn! Mình lo xe 7 chỗ.").reactions = vec![reaction("5", "/-heart", "❤️", 3, true)];
    c.add(ME_NAME, 60 * 24 + 76, "Tuyệt vời, để mình đặt phòng 🏡");
    c.add(("0", ""), 60 * 24 + 60, "Nguyễn Ngọc Lan đã thêm Phạm Thanh Mai vào nhóm").kind = Kind::System;
    c.add(MAI, 58, "Chào mọi người! Mình góp đồ ăn sáng được không?");
    let m = c.add(MAI, 57, "Bánh mì, trứng, cà phê cho 6 người.");
    m.reactions = vec![reaction("3", "/-strong", "👍", 2, false), reaction("5", "/-heart", "❤️", 1, false)];
    let m = c.add(HUY, 44, "@Phạm Thanh Mai nhớ mang thêm ít hoa quả nhé, hôm trước hết sớm quá 😅");
    m.mentions = vec![Mention { uid: "13".to_owned(), pos: 0, len: 15, is_all: false }];
    c.add(LAN, 31, "").kind = Kind::Photo { url: Some("demo:wallpaper-lotus".to_owned()), width: 1600, height: 1000 };
    let answered = quote(c.add(LAN, 30, "Homestay này view đẹp mà giá ổn, mọi người xem thử."));
    c.add(ME_NAME, 22, "Chốt chỗ này nhé, mình vừa gọi, còn đúng 2 phòng.").quote = Some(answered);
    c.add(ME_NAME, 21, "").kind =
        Kind::File { name: "Lịch trình Tam Đảo.pdf".to_owned(), size: 1_284_000, url: None };
    c.add(HUY, 9, "Ok, xuất phát 6 giờ sáng thứ Bảy, đón ở https://maps.example/ho-guom nha.");
    let m = c.add(ME_NAME, 6, "Đã rõ! Mai gặp cả nhà 🎒");
    m.status = Status::Seen;
    c.messages
}

fn person_chat(id: &'static str, who: (&'static str, &'static str), lines: &[(bool, i64, &str)]) -> Vec<ChatMessage> {
    let mut c = Chat { id, messages: Vec::new() };
    for (mine, minutes, text) in lines {
        c.add(if *mine { ME_NAME } else { who }, *minutes, text);
    }
    c.messages
}

/// `bulk`: how many extra messages of varied height the first chat gets (`--bench-scroll`).
pub fn model(bulk: usize) -> Model {
    let mut team = team_chat();
    if bulk > 0 {
        let first = team[0].date_ms;
        let mut old: Vec<ChatMessage> = (0..bulk)
            .map(|i| {
                let from = [LAN, HUY, MAI, ME_NAME][(i / 3) % 4];
                let text = "Tin nhắn thử có độ dài thay đổi để đo khi cuộn. ".repeat(1 + (i * 7) % 9);
                let ago = i64::try_from(bulk - i).unwrap_or(0) * 180_000;
                let mut m = message(TEAM, &format!("b{i:06}"), from, first - ago, text.trim_end());
                if i % 11 == 0 {
                    m.reactions = vec![reaction("5", "/-heart", "❤️", 2, false)];
                }
                m
            })
            .collect();
        old.append(&mut team);
        team = old;
    }
    #[expect(clippy::type_complexity, reason = "one table: id, name, group members, pinned, unread, messages")]
    let mut chats: Vec<(&str, &str, i64, bool, i64, Vec<ChatMessage>)> = vec![
        (TEAM, "Hội phượt cuối tuần", 6, true, 0, team),
        (
            "11",
            LAN.1,
            0,
            true,
            2,
            person_chat(
                "11",
                LAN,
                &[
                    (true, 130, "Lan ơi, gửi mình bảng chi phí nhé"),
                    (false, 12, "Đây nha, xem giúp mình phần ăn uống"),
                    (false, 11, "Có gì cứ sửa thẳng vào file"),
                ],
            ),
        ),
        ("21", "Mẹ", 0, true, 1, person_chat("21", ("21", "Mẹ"), &[(false, 25, "Tối nay con về ăn cơm không?")])),
        (
            "22",
            "Lê Hoàng Nam",
            0,
            true,
            0,
            person_chat(
                "22",
                ("22", "Lê Hoàng Nam"),
                &[(false, 300, "Ok bạn"), (true, 298, "Cảm ơn Nam nhiều nha 🙏")],
            ),
        ),
        (
            "g200",
            "Thiết kế sản phẩm",
            14,
            false,
            5,
            person_chat(
                "g200",
                ("31", "Đỗ Khánh Vy"),
                &[(false, 3, "Bản mới của màn hình đăng nhập đã lên, mọi người góp ý giúp mình")],
            ),
        ),
        ("12", HUY.1, 0, false, 0, person_chat("12", HUY, &[(false, 18, "Xe đặt xong rồi nhé"), (true, 17, "Ngon!")])),
        (
            "23",
            "Bùi Thảo Nguyên",
            0,
            false,
            1,
            person_chat(
                "23",
                ("23", "Bùi Thảo Nguyên"),
                &[(false, 40, "Bạn xem giúp mình hợp đồng với, mai phải ký rồi")],
            ),
        ),
        (
            "g300",
            "Lớp 12A1 niên khóa 2012",
            41,
            false,
            128,
            person_chat("g300", ("32", "Vũ Đức Long"), &[(false, 52, "Họp lớp mùng 4 Tết nhé cả lớp!")]),
        ),
        (
            "24",
            "Hoàng Gia Bảo",
            0,
            false,
            0,
            person_chat("24", ("24", "Hoàng Gia Bảo"), &[(true, 200, "Mình gửi lại địa chỉ ở trên nhé")]),
        ),
        ("13", MAI.1, 0, false, 0, person_chat("13", MAI, &[(false, 60 * 26, "Hẹn gặp cuối tuần nha!")])),
        (
            "25",
            "Ngô Phương Linh",
            0,
            false,
            0,
            person_chat("25", ("25", "Ngô Phương Linh"), &[(false, 60 * 50, "👍👍👍")]),
        ),
        (
            "g400",
            "Chung cư tầng 8",
            23,
            false,
            0,
            person_chat(
                "g400",
                ("33", "Ban quản lý"),
                &[(false, 60 * 75, "Thông báo cắt nước từ 9 giờ đến 11 giờ sáng mai")],
            ),
        ),
        (
            "26",
            "Đặng Tuấn Kiệt",
            0,
            false,
            0,
            person_chat("26", ("26", "Đặng Tuấn Kiệt"), &[(true, 60 * 24 * 9, "Chúc mừng sinh nhật ông bạn 🎂")]),
        ),
    ];
    let mut model = Model::default();
    model.session.phase = Phase::Ready;
    model.session.profile =
        Some(Profile {
            user_id: ME.to_owned(), display_name: "Tài khoản thử".to_owned(), avatar: None, phone: None
        });
    for (id, name, members, pinned, unread, messages) in chats.drain(..) {
        let preview = messages.last().map(|m| ConversationPreview {
            text: if members > 0 && !m.is_mine {
                format!("{}: {}", m.sender_name, message_preview_label(m))
            } else {
                message_preview_label(m)
            },
            date_ms: Some(m.date_ms),
            from_me: m.is_mine,
        });
        model.conversations.push(ConversationSummary {
            id: id.to_owned(),
            is_group: members > 0,
            name: name.to_owned(),
            avatar: None,
            pinned,
            members,
            unread,
            preview,
        });
        model.windows.insert(id.to_owned(), messages);
    }
    let known = [ME_NAME, LAN, HUY, MAI, ("22", "Lê Hoàng Nam"), ("23", "Bùi Thảo Nguyên")];
    model.groups.member_cache.insert(TEAM.to_owned(), known.map(|(id, name)| person(id, name)).into());
    model.groups.details_json.insert("100".to_owned(), r#"{"creatorId":"1","adminIds":["11"]}"#.to_owned());
    model.auto_delete = Some(BTreeMap::new());
    model.contacts.blocked_users = Some(Vec::new());
    model.contacts.friends_loaded = true;
    for (id, name) in [LAN, HUY, MAI, ("24", "Hoàng Gia Bảo"), ("25", "Ngô Phương Linh"), ("26", "Đặng Tuấn Kiệt")]
    {
        model.contacts.friends.push(FriendEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            zalo_name: String::new(),
            avatar: None,
            last_active_ms: None,
            online: false,
            section: String::new(),
            sort_key: String::new(),
        });
    }
    model.typing.insert("12".to_owned(), TypingStatus { name: HUY.1.to_owned(), on_pc: false });
    people::fill(&mut model);
    groups::fill(&mut model);
    cards::fill(&mut model);
    compose::fill(&mut model);
    lists::fill(&mut model);
    app::fill(&mut model);
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reaction_is_added_and_taken_back() {
        let mut m = message("1", "a", ("2", "Lan"), 0, "hi");
        m.reactions = vec![reaction("3", "/-strong", "👍", 2, false)];
        react(&mut m, "👍");
        react(&mut m, "❤️");
        assert_eq!(m.reactions.iter().map(|r| (r.count, r.includes_me)).collect::<Vec<_>>(), [(3, true), (1, true)]);
        react(&mut m, "❤️");
        react(&mut m, "👍");
        assert_eq!(m.reactions.iter().map(|r| (r.count, r.includes_me)).collect::<Vec<_>>(), [(2, false)]);
    }
}
