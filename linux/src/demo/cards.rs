//! Demo of `ui/cards`: one chat with every kind of message, one with pictures.

use std::cell::RefCell;
use std::time::Duration;

use olaz_core::actions::{DeleteUndoSnapshot, MessageConfirmAction, MessageConfirmState};
use olaz_core::conversations::{ConversationPreview, ConversationSummary, message_preview_label};
use olaz_core::notify::ReminderSnapshotData;
use olaz_core::pins::{PinnedItem, PinnedList};
use olaz_core::read_receipts::Receipt;
use olaz_core::{Command, ForwardRequest};
use olaz_wire::{
    Availability, BankCardFace, CardButton, ChatMessage, ContactCard, ECard, ECardStyle, Kind, LocationInfo, Mention,
    OaPart, Reaction, StarMode, Status, TextStyle,
};

use super::{HUY, LAN, MAI, ME, ME_NAME, message, person, picture, quote, reaction};
use crate::model::Model;
use crate::ui::images::Frame;

const KINDS: &str = "g500";
const MEDIA: &str = "g600";
const REMINDER: &str = "500040";

thread_local! {
    /// What "Khôi phục" brings back: the chat's messages before the deletion.
    static DELETED: RefCell<Vec<ChatMessage>> = const { RefCell::new(Vec::new()) };
}

/// A moving picture: `None` for a name that is a still one.
pub fn frames(name: &str) -> Option<Vec<Frame>> {
    let names = ["wallpaper-mist", "wallpaper-silk", "wallpaper-lotus"];
    let frames = names.into_iter().filter_map(|n| Some((picture(n)?, Duration::from_millis(400)))).collect();
    (name == "moving").then_some(frames)
}

pub fn bank_card(name: &str) -> Option<BankCardFace> {
    let demo = |name: &str| format!("demo:{name}");
    (name == "bank").then(|| BankCardFace {
        bank_name: "Ngân hàng Ví Dụ (VDB)".to_owned(),
        number: "0000 1234 5678".to_owned(),
        caption: "TAI KHOAN THU".to_owned(),
        background: demo("wallpaper-night"),
        logo: demo("icon"),
        qr: demo("icon"),
    })
}

/// The server's word about the reminder cards.
pub fn reminder(id: &str) -> Option<ReminderSnapshotData> {
    (id == REMINDER).then(|| ReminderSnapshotData {
        variant: "full".to_owned(),
        id: "r1".to_owned(),
        title: "Họp tổng kết quý".to_owned(),
        start_ms: Some(crate::now_ms() + 26 * 3_600_000),
        repeat_label: "Nhắc hằng tuần".to_owned(),
        creator_name: LAN.1.to_owned(),
        only_me: false,
        is_group: true,
        mine: String::new(),
        accepted_count: 2,
        rejected_count: 1,
        can_rsvp: true,
        can_view: true,
        deleted: false,
        sig: "1".to_owned(),
    })
}

fn button(reference: &str, label: &str) -> CardButton {
    CardButton { r#ref: reference.to_owned(), label: label.to_owned(), enabled: true, help: String::new() }
}

struct Chat {
    id: &'static str,
    first: usize,
    out: Vec<ChatMessage>,
}

impl Chat {
    fn add(&mut self, from: (&str, &str), text: &str, kind: Kind) -> &mut ChatMessage {
        let at = self.out.len();
        let ago = i64::try_from(90 - at.min(80)).unwrap_or(0) * 60_000;
        // Receipts compare numbers, so these ids are numbers like the real ones.
        let mut m = message(self.id, &(self.first + at).to_string(), from, crate::now_ms() - ago, text);
        m.kind = kind;
        m.menu.forward = Availability::Available;
        m.menu.star = Some(StarMode::Star);
        m.menu.pin = true;
        self.out.push(m);
        &mut self.out[at]
    }

    fn text(&mut self, from: (&str, &str), text: &str) -> &mut ChatMessage {
        self.add(from, text, Kind::Text)
    }
}

fn demo(name: &str) -> Option<String> {
    Some(format!("demo:{name}"))
}

/// Marks `part` of the text of `m`.
fn mark(m: &mut ChatMessage, part: &str, st: &str) {
    if let Some(at) = m.text.find(part) {
        let count = |s: &str| i64::try_from(s.encode_utf16().count()).unwrap_or(0);
        m.text_styles.push(TextStyle { start: count(&m.text[..at]), len: count(part), st: st.to_owned() });
    }
}

fn kinds() -> Vec<ChatMessage> {
    let mut c = Chat { id: KINDS, first: 500_001, out: Vec::new() };
    let joined = c.add(("0", ""), "Phạm Thanh Mai vừa tham gia nhóm từ liên kết mời", Kind::System);
    joined.card_buttons = vec![button("user:13", "Xem")];
    let text = "Chữ đậm, chữ nghiêng, gạch chân, gạch ngang.\nĐỏ, cam, vàng, xanh\nChữ to và chữ nhỏ";
    let m = c.text(LAN, text);
    for (part, st) in [
        ("Chữ đậm", "b"),
        ("chữ nghiêng", "i"),
        ("gạch chân", "u"),
        ("gạch ngang", "s"),
        ("Đỏ", "c_db342e"),
        ("cam", "c_f27806"),
        ("vàng", "c_f7b503"),
        ("xanh", "c_15a85f"),
        ("Chữ to", "f_18"),
        ("chữ nhỏ", "f_13"),
    ] {
        mark(m, part, st);
    }
    let m = c.text(ME_NAME, "Việc cần làm:\nĐặt phòng\nThuê xe\nMua đồ ăn");
    for part in ["Đặt phòng", "Thuê xe", "Mua đồ ăn"] {
        mark(m, part, "lst_1");
    }
    let m = c.text(HUY, "@Phạm Thanh Mai xem example.com/tai-lieu hoặc viết cho hop-thu@example.com nhé :)");
    m.mentions = vec![Mention { uid: MAI.0.to_owned(), pos: 0, len: 15, is_all: false }];
    m.reactions = vec![reaction("5", "/-heart", "❤️", 3, true), reaction("3", "/-strong", "👍", 1, false)];
    for (r, uids) in m.reactions.iter_mut().zip([&["1", "11", "13"][..], &["11"]]) {
        r.user_counts = uids.iter().map(|u| ((*u).to_owned(), 1)).collect();
    }
    let m = c.text(LAN, "Tin này quan trọng, mọi người đọc giúp mình.");
    (m.urgency, m.menu.starred, m.menu.star) = (1, true, Some(StarMode::Unstar));
    let m = c.text(HUY, "Khẩn: đổi giờ họp sang 15 giờ");
    (m.urgency, m.ttl_ms) = (2, 24 * 3_600_000);
    let answered = quote(m);
    c.text(ME_NAME, "Mình nhận rồi").quote = Some(answered);
    let card = |uid: &str, name: &str, phone: &str| ContactCard {
        name: name.to_owned(),
        uid: uid.to_owned(),
        avatar: demo("wallpaper-lotus"),
        phone: phone.to_owned(),
        qr: demo("icon"),
        ..Default::default()
    };
    c.add(LAN, "", Kind::ContactCard(card(HUY.0, HUY.1, "")));
    c.add(ME_NAME, "", Kind::ContactCard(card("77", "Cửa hàng Ví Dụ", "")));
    let place = LocationInfo {
        title: "Hồ Hoàn Kiếm".to_owned(),
        address: "Quận Hoàn Kiếm, Hà Nội".to_owned(),
        coordinate: Some((21.0287, 105.8523)),
        thumbnail: None,
    };
    c.add(HUY, "", Kind::Location(place));
    let link = |thumb: Option<String>| Kind::Link {
        title: "Cẩm nang du lịch Tam Đảo cuối tuần".to_owned(),
        url: Some("https://olaz.example/tam-dao".to_owned()),
        thumbnail: thumb,
        description: "Đi đâu, ăn gì, ở đâu trong hai ngày một đêm.".to_owned(),
        source: String::new(),
    };
    c.add(MAI, "Bài này hay nè https://olaz.example/tam-dao", link(demo("wallpaper-silk")));
    c.add(ME_NAME, "", link(None));
    c.add(LAN, "", Kind::BankCard { url: "demo:bank".to_owned() });
    c.add(HUY, "", Kind::BankCard { url: "demo:lost".to_owned() });
    let greeting = |style, title: &str, description: &str| {
        Kind::Ecard(ECard {
            style,
            image: demo("wallpaper-silk"),
            thumb: demo("wallpaper-lotus"),
            title: title.to_owned(),
            description: description.to_owned(),
            avatars: vec!["demo:wallpaper-mist".to_owned(), "demo:icon".to_owned()],
            ..Default::default()
        })
    };
    let birthday = greeting(ECardStyle::Birthday, "Hôm nay là sinh nhật của Trần Quang Huy", "");
    c.add(("0", ""), "", birthday).suggests_stickers = true;
    let banner = greeting(ECardStyle::Banner, "Chào mừng đến với nhóm", "Cùng gửi lời chào đầu tiên nhé");
    c.add(("0", ""), "", banner).card_buttons = vec![button("wave", "Gửi lời chào")];
    let part = |is_header, title: &str, description: &str| OaPart {
        is_header,
        title: title.to_owned(),
        description: description.to_owned(),
        thumb: demo("wallpaper-mist"),
        url: Some("https://olaz.example".to_owned()),
        help: String::new(),
    };
    let parts = vec![
        part(true, "Bản tin tháng 12", "Những điều mới trong tháng này"),
        part(false, "Mẹo dùng Olaz trên Linux", ""),
        part(false, "Câu hỏi thường gặp", ""),
    ];
    c.add(("90", "Olaz thông báo"), "", Kind::OaMessage(parts));
    c.add(MAI, "", Kind::StickerSet { title: "Mèo lười".to_owned(), thumbnail: demo("icon") });
    let mini = Kind::Zinstant {
        title: "Lì xì đầu năm".to_owned(),
        text: "Bạn có một phong bao, mở trên điện thoại để nhận.".to_owned(),
        thumbnail: None,
    };
    c.add(LAN, "", mini).card_buttons = vec![button("open", "Mở")];
    let call = |video, missed, title: &str, detail: &str| Kind::Call {
        video,
        missed,
        duration: 0,
        title: title.to_owned(),
        detail: detail.to_owned(),
    };
    let missed = c.add(HUY, "", call(false, true, "Bạn bị nhỡ", "Cuộc gọi thoại"));
    missed.card_buttons = vec![button("call:back", "Gọi lại")];
    let done = c.add(ME_NAME, "", call(true, false, "Cuộc gọi video đi", "4 phút 12 giây"));
    done.card_buttons = vec![button("call:back", "Gọi lại")];
    let file = |name: &str| Kind::File { name: name.to_owned(), size: 2_480_000, url: demo("none") };
    c.add(LAN, "", file("Bảng chi phí.xlsx"));
    c.add(HUY, "[Thư mục] Ảnh chuyến đi", file("Ảnh chuyến đi.zip"));
    let m = c.add(ME_NAME, "", file("Video dài.mp4"));
    (m.status, m.client_id) = (Status::Failed, "cancelled-1".to_owned());
    c.text(ME_NAME, "Tin này không gửi được").status = Status::Failed;
    c.add(MAI, "", Kind::Recalled);
    let locked = "Tin nhắn mã hóa đầu cuối chưa giải mã được trên máy này";
    c.add(LAN, "", Kind::Placeholder { symbol: "lock".to_owned(), text: locked.to_owned() }).is_e2ee = true;
    c.add(LAN, "", Kind::Unsupported { raw_type: "chat.moi".to_owned() });
    let pinned = c.add(("0", ""), "", notice("Nguyễn Ngọc Lan đã ghim một tin nhắn"));
    pinned.card_buttons = vec![button("message:500006", "Xem")];
    let kept = "Tin nhắn trong trò chuyện này sẽ tự xóa sau 7 ngày";
    c.add(("0", ""), "", notice(kept));
    while c.out.len() < 39 {
        c.text(HUY, "Ok");
    }
    let card = ECard {
        style: ECardStyle::Reminder,
        reminder_title: "Họp tổng kết quý".to_owned(),
        reminder_start_ms: Some(crate::now_ms() + 26 * 3_600_000),
        ..Default::default()
    };
    c.add(LAN, "", Kind::Ecard(card));
    c.text(ME_NAME, "Mình tham gia được nhé").is_e2ee = true;
    c.out
}

fn notice(text: &str) -> Kind {
    Kind::Notice { symbol: String::new(), text: text.to_owned() }
}

fn media() -> Vec<ChatMessage> {
    let mut c = Chat { id: MEDIA, first: 600_001, out: Vec::new() };
    let photo = |name: &str, width, height| Kind::Photo { url: demo(name), width, height };
    c.add(LAN, "", photo("wallpaper-lotus", 1600, 1000));
    c.add(LAN, "Hoàng hôn hôm qua", photo("wallpaper-silk", 1000, 1600));
    c.add(ME_NAME, "", photo("wallpaper-mist", 1600, 1000)).reactions = vec![reaction("5", "/-heart", "❤️", 2, false)];
    c.add(HUY, "", Kind::Gif { url: demo("moving") });
    c.add(MAI, "", Kind::Sticker { url: demo("icon") });
    let clip = Kind::Video { thumbnail: demo("wallpaper-night"), duration: 83, url: demo("/nowhere.mp4") };
    c.add(HUY, "", clip);
    c.add(MAI, "", Kind::Voice { url: demo("/nowhere.m4a"), duration: 14 });
    c.add(ME_NAME, "", Kind::Voice { url: demo("/nowhere.m4a"), duration: 65 });
    c.add(LAN, "", photo("lost", 800, 600));
    c.add(LAN, "", photo("expired", 800, 600));
    c.add(ME_NAME, "", photo("wallpaper-night", 1600, 1000));
    c.out
}

fn pin(m: &ChatMessage) -> PinnedItem {
    let thumbnail = if let Kind::Photo { url, .. } = &m.kind { url.clone() } else { None };
    PinnedItem {
        ref_id: format!("p{}", m.id),
        kind: "message".to_owned(),
        title: message_preview_label(m),
        sender: m.sender_name.clone(),
        thumbnail,
        msg_id: m.id.clone(),
        cli_msg_id: String::new(),
    }
}

pub fn fill(model: &mut Model) {
    for (id, name, messages) in [(KINDS, "Đủ loại tin nhắn", kinds()), (MEDIA, "Ảnh và video", media())] {
        let last = messages.last();
        model.conversations.push(ConversationSummary {
            id: id.to_owned(),
            is_group: true,
            name: name.to_owned(),
            avatar: None,
            pinned: false,
            members: 4,
            unread: 0,
            preview: last.map(|m| ConversationPreview {
                text: message_preview_label(m),
                date_ms: Some(m.date_ms),
                from_me: m.is_mine,
            }),
        });
        let mark = last.and_then(|m| m.id.parse().ok()).unwrap_or(0);
        let read = |seen, deliver| Receipt { seen, deliver };
        let marks = [(LAN.0, read(mark, mark)), (HUY.0, read(mark, mark)), (MAI.0, read(0, mark))];
        model.receipts.insert(id.to_owned(), marks.map(|(uid, r)| (uid.to_owned(), r)).into());
        let people = [ME_NAME, LAN, HUY, MAI].map(|(id, name)| person(id, name));
        model.groups.member_cache.insert(id.to_owned(), people.into());
        model.groups.details_json.insert(id[1..].to_owned(), r#"{"creatorId":"1"}"#.to_owned());
        model.windows.insert(id.to_owned(), messages);
    }
    model.cancelled_uploads.push("cancelled-1".to_owned());
    for (chat, at) in [(KINDS, [5, 1, 3]), (MEDIA, [1, 0, 2])] {
        let items: Vec<PinnedItem> = at.iter().filter_map(|i| model.windows.get(chat)?.get(*i)).map(pin).collect();
        let list = PinnedList { ready: true, can_pin: true, limit: 3, items };
        model.pins.lists.insert(chat.to_owned(), list);
        mark_pins(model, chat);
    }
}

fn mark_pins(model: &mut Model, chat: &str) {
    let items = model.pins.lists.get(chat).map(|l| l.items.clone()).unwrap_or_default();
    for m in model.windows.get_mut(chat).into_iter().flatten() {
        m.menu.pinned = items.iter().any(|p| p.msg_id == m.id);
    }
}

fn ask(model: &mut Model, chat: String, action: MessageConfirmAction, words: [&str; 3]) {
    let [title, message, ok] = words.map(str::to_owned);
    let destructive = !matches!(action, MessageConfirmAction::Pin { .. });
    let id = u64::try_from(crate::now_ms()).unwrap_or(1);
    model.message_confirm = Some(MessageConfirmState { id, conv_id: chat, action, title, message, ok, destructive });
}

fn delete(model: &mut Model, chat: &str, ids: &[String]) {
    let Some(all) = model.windows.get_mut(chat) else { return };
    DELETED.replace(all.clone());
    all.retain(|m| !ids.contains(&m.id));
    let deadline_ms = crate::now_ms() + 5000;
    model.delete_undo = Some(DeleteUndoSnapshot { conv_id: chat.to_owned(), count: ids.len(), deadline_ms });
}

fn recall(model: &mut Model, chat: &str, ids: &[String]) {
    for m in model.windows.get_mut(chat).into_iter().flatten().filter(|m| ids.contains(&m.id)) {
        m.kind = Kind::Recalled;
        m.reactions.clear();
    }
}

fn pin_message(model: &mut Model, chat: &str, id: &str, replacing: Option<&str>) {
    let Some(m) = model.windows.get(chat).and_then(|all| all.iter().find(|m| m.id == id)) else { return };
    let new = pin(m);
    let list = model.pins.lists.entry(chat.to_owned()).or_insert_with(|| PinnedList {
        ready: true,
        can_pin: true,
        limit: 3,
        items: Vec::new(),
    });
    list.items.retain(|p| Some(p.ref_id.as_str()) != replacing);
    list.items.insert(0, new);
    mark_pins(model, chat);
}

fn forward(model: &mut Model, mut messages: Vec<ChatMessage>) {
    if messages.is_empty() {
        return;
    }
    let message = messages.remove(0);
    let id = u64::try_from(crate::now_ms()).unwrap_or(1);
    model.forward =
        Some(ForwardRequest { id, conversation_id: message.conversation_id.clone(), message, more: messages });
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    match command {
        Command::React { conv_id, msg_id, emoji, remove_all, .. } => {
            let m = model.windows.get_mut(&conv_id)?.iter_mut().find(|m| m.id == msg_id)?;
            if remove_all {
                for r in m.reactions.iter_mut().filter(|r| r.includes_me) {
                    r.count -= r.user_counts.remove(ME).unwrap_or(1);
                    r.includes_me = false;
                }
                m.reactions.retain(|r| r.count > 0);
                return None;
            }
            let at = m.reactions.iter().position(|r| r.icon.emoji == emoji).unwrap_or_else(|| {
                m.reactions.push(Reaction { count: 0, ..reaction("", &emoji, &emoji, 1, true) });
                m.reactions.len() - 1
            });
            let r = &mut m.reactions[at];
            (r.count, r.includes_me) = (r.count + 1, true);
            *r.user_counts.entry(ME.to_owned()).or_default() += 1;
        }
        Command::Recall { conv_id, msg_id, .. } => recall(model, &conv_id, &[msg_id]),
        Command::RecallMany { conv_id, msg_ids, .. } => {
            let words = ["Thu hồi tin nhắn", "Thu hồi các tin nhắn đã chọn cho tất cả mọi người?", "Thu hồi"];
            ask(model, conv_id, MessageConfirmAction::RecallMany { msg_ids }, words);
        }
        Command::DeleteForMe { conv_id, msg_id, .. } => {
            let words = ["Xóa tin nhắn", "Tin nhắn sẽ chỉ bị xóa ở phía bạn.", "Xóa"];
            ask(model, conv_id, MessageConfirmAction::DeleteForMe { msg_id }, words);
        }
        Command::DeleteMany { conv_id, msg_ids, .. } => {
            let words = ["Xóa tin nhắn", "Xóa các tin nhắn đã chọn chỉ ở phía bạn?", "Xóa chỉ ở phía tôi"];
            ask(model, conv_id, MessageConfirmAction::DeleteMany { msg_ids }, words);
        }
        Command::AnswerMessageConfirm { ok, .. } => {
            let asked = model.message_confirm.take()?;
            let chat = asked.conv_id;
            match asked.action {
                _ if !ok => {}
                MessageConfirmAction::DeleteForMe { msg_id } => delete(model, &chat, &[msg_id]),
                MessageConfirmAction::DeleteMany { msg_ids } => delete(model, &chat, &msg_ids),
                MessageConfirmAction::RecallMany { msg_ids } => recall(model, &chat, &msg_ids),
                MessageConfirmAction::Pin { msg_id, replacing_ref } => {
                    pin_message(model, &chat, &msg_id, replacing_ref.as_deref());
                }
                MessageConfirmAction::Unpin { topic_ref } => {
                    if let Some(list) = model.pins.lists.get_mut(&chat) {
                        list.items.retain(|p| p.ref_id != topic_ref);
                    }
                    mark_pins(model, &chat);
                }
            }
        }
        Command::UndoDelete => {
            let undo = model.delete_undo.take()?;
            model.windows.insert(undo.conv_id, DELETED.take());
        }
        Command::DismissDeleteUndo => model.delete_undo = None,
        Command::SetStarred { conv_id, msg_id, on } => {
            for m in model.windows.get_mut(&conv_id)?.iter_mut().filter(|m| m.id == msg_id) {
                m.menu.starred = on;
                m.menu.star = Some(if on { StarMode::Unstar } else { StarMode::Star });
            }
        }
        Command::PinMessage { conv_id, msg_id } => {
            let full = model.pins.lists.get(&conv_id).filter(|l| l.items.len() >= 3).and_then(|l| l.items.last());
            let Some(oldest) = full else {
                pin_message(model, &conv_id, &msg_id, None);
                return None;
            };
            let text = format!(
                "Đã đạt giới hạn 3 ghim. Ghim cũ dưới đây sẽ được bỏ để cập nhật nội dung mới.\n{}",
                oldest.title
            );
            let action = MessageConfirmAction::Pin { msg_id, replacing_ref: Some(oldest.ref_id.clone()) };
            ask(model, conv_id, action, ["Cập nhật danh sách ghim", &text, "Xác nhận"]);
        }
        Command::RequestUnpin { conv_id, topic_ref } => {
            let words = ["Bỏ ghim tin nhắn", "Bạn muốn bỏ ghim tin nhắn?", "Bỏ ghim"];
            ask(model, conv_id, MessageConfirmAction::Unpin { topic_ref }, words);
        }
        Command::RequestUnpinMessage { conv_id, msg_id } => {
            return act(model, Command::RequestUnpin { conv_id, topic_ref: format!("p{msg_id}") });
        }
        Command::RequestForward { message } => forward(model, vec![*message]),
        Command::ForwardSelection { messages } => forward(model, messages),
        Command::ClearForwardRequest => model.forward = None,
        Command::ForwardAll { targets, caption, now_ms } => {
            let request = model.forward.take()?;
            for chat in targets {
                let all = model.windows.entry(chat.clone()).or_default();
                let words = (!caption.is_empty()).then(|| message(&chat, "", ME_NAME, now_ms, &caption));
                for (i, m) in words.into_iter().chain(request.all_messages()).enumerate() {
                    all.push(ChatMessage {
                        id: format!("{now_ms}{i}"),
                        conversation_id: chat.clone(),
                        sender_id: ME.to_owned(),
                        sender_name: ME_NAME.1.to_owned(),
                        is_mine: true,
                        date_ms: now_ms,
                        status: Status::Sent,
                        quote: None,
                        reactions: Vec::new(),
                        ..m
                    });
                }
            }
            model.selections_ended += 1;
        }
        Command::ResendCancelledUpload { conv_id, cli_id, .. } => {
            for m in model.windows.get_mut(&conv_id)?.iter_mut().filter(|m| m.client_id == cli_id) {
                m.status = Status::Sent;
            }
            model.cancelled_uploads.retain(|id| *id != cli_id);
        }
        command => return Some(command),
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reaction_counts_every_click_until_it_is_taken_back() {
        let mut model = super::super::model(0);
        let id = model.windows[KINDS][3].id.clone();
        let mut react = |emoji: &str, remove_all| {
            let (conv_id, msg_id, emoji) = (KINDS.to_owned(), id.clone(), emoji.to_owned());
            act(&mut model, Command::React { conv_id, msg_id, emoji, remove_all, now_ms: 0 });
            model.windows[KINDS][3].reactions.iter().map(|r| (r.count, r.includes_me)).collect::<Vec<_>>()
        };
        assert_eq!(react("👍", false), [(3, true), (2, true)]);
        assert_eq!(react("", true), [(2, false), (1, false)]);
    }

    #[test]
    fn a_full_list_of_pins_asks_before_it_drops_the_oldest() {
        let mut model = super::super::model(0);
        let id = model.windows[KINDS][6].id.clone();
        act(&mut model, Command::PinMessage { conv_id: KINDS.into(), msg_id: id.clone() });
        let count = |model: &Model| model.pins.lists[KINDS].items.len();
        assert!(model.message_confirm.is_some() && count(&model) == 3);
        act(&mut model, Command::AnswerMessageConfirm { ok: true, now_ms: 0 });
        assert_eq!((count(&model), &model.pins.lists[KINDS].items[0].msg_id), (3, &id));
    }

    #[test]
    fn a_deletion_can_be_undone() {
        let mut model = super::super::model(0);
        let before = model.windows[MEDIA].len();
        let id = model.windows[MEDIA][0].id.clone();
        act(&mut model, Command::DeleteForMe { conv_id: MEDIA.into(), msg_id: id, confirmed: false, now_ms: 0 });
        act(&mut model, Command::AnswerMessageConfirm { ok: true, now_ms: 0 });
        assert_eq!(model.windows[MEDIA].len(), before - 1);
        act(&mut model, Command::UndoDelete);
        assert_eq!(model.windows[MEDIA].len(), before);
    }
}
