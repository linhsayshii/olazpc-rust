//! Demo of `ui/lists`: labels, a hidden chat (PIN 1234), "Khác", mentions, zCloud.

use std::cell::RefCell;

use olaz_core::cloud::{
    CloudActionResult, CloudBreakdown, CloudConversation, CloudFetch, CloudFile, CloudItem, CloudItemKind, CloudPage,
    CloudPlan, CloudPlanKind, CloudSettings,
};
use olaz_core::conversations::{
    ConversationActionResult, ConversationLabel, ConversationPreview, ConversationPrompt, ConversationSummary,
    FLAG_ARCHIVED, FLAG_CANNOT_ARCHIVE, FLAG_CANNOT_DELETE, FLAG_CANNOT_HIDE, FLAG_UNREAD_MARK, PIN_LIMIT, ToastKind,
};
use olaz_core::messages::{ContactSearchState, ContactSearchStatus, FoundUserEntry};
use olaz_core::{Command, message_preview_label};
use olaz_wire::{ChatMessage, Mention};

use super::{HUY, ME, ME_NAME, message, person_chat};
use crate::model::Model;

const DAY: i64 = 86_400_000;
const MB: i64 = 1 << 20;

thread_local! {
    static PIN: RefCell<String> = RefCell::new("1234".to_owned());
    static CLOUD: RefCell<Vec<CloudItem>> = RefCell::new(cloud_items());
}

/// A chat, listed by the time of its last message as the core sorts them.
fn add(model: &mut Model, id: &str, name: &str, members: i64, unread: i64, messages: Vec<ChatMessage>) {
    let preview = messages.last().map(|m| ConversationPreview {
        text: message_preview_label(m),
        date_ms: Some(m.date_ms),
        from_me: m.is_mine,
    });
    let at = |c: &ConversationSummary| c.preview.as_ref().and_then(|p| p.date_ms);
    let chat = ConversationSummary {
        id: id.to_owned(),
        is_group: members > 0,
        name: name.to_owned(),
        avatar: None,
        pinned: false,
        members,
        unread,
        preview,
    };
    let place = model.conversations.iter().position(|c| !c.pinned && at(c) < at(&chat));
    model.conversations.insert(place.unwrap_or(model.conversations.len()), chat);
    model.windows.insert(id.to_owned(), messages);
}

pub fn fill(model: &mut Model) {
    add(
        model,
        "g500",
        "Khu mua chung rau sạch",
        212,
        9,
        person_chat("g500", ("34", "Cô Ba Rau Sạch"), &[(false, 70, "Sáng mai có rau muống, cải ngọt, bí xanh")]),
    );
    add(
        model,
        "71",
        "Bếp Xanh",
        0,
        1,
        person_chat(
            "71",
            ("71", "Bếp Xanh"),
            &[(false, 34, "Chào bạn, đơn của bạn đã sẵn sàng\n  - 2 bánh mì\n  - 1 cà phê sữa\n  - Lấy lúc: 17:30")],
        ),
    );
    add(
        model,
        "27",
        "Kế hoạch bất ngờ",
        0,
        1,
        person_chat("27", ("27", "Kế hoạch bất ngờ"), &[(false, 5, "Đừng nói cho Lan biết bữa tiệc nhé")]),
    );
    add(
        model,
        ME,
        "Cloud của tôi",
        0,
        0,
        person_chat(ME, ME_NAME, &[(true, 60 * 30, "Mã đặt phòng: TĐ-2208"), (true, 60 * 28, "Mua quà cho Mẹ")]),
    );
    model.session.self_conversation_id = Some(ME.to_owned());

    let flags = &mut model.flags;
    (flags.loaded, flags.hidden_known, flags.mark_unread_enabled) = (true, true, true);
    (flags.hidden_enabled, flags.has_hidden_pin) = (true, true);
    flags.hidden_ids.insert("27".to_owned());
    flags.flags.insert("g500".to_owned(), FLAG_ARCHIVED);
    flags.flags.insert("24".to_owned(), FLAG_UNREAD_MARK);
    flags.flags.insert(ME.to_owned(), FLAG_CANNOT_DELETE | FLAG_CANNOT_HIDE | FLAG_CANNOT_ARCHIVE);

    let extras = &mut model.extras;
    (extras.loaded, extras.archived_enabled) = (true, true);
    extras.stranger_ids.insert("71".to_owned());
    extras.stranger_folder_ids.push("71".to_owned());
    for (id, name, color, chats) in [
        ("n1", "Gia đình", "#D91B1B", &["21", "11"][..]),
        ("n2", "Công việc", "#0068FF", &["g200", "23"]),
        ("n3", "Bạn cũ", "#4BC377", &["g300"]),
    ] {
        let conv_ids: Vec<String> = chats.iter().map(|c| (*c).to_owned()).collect();
        extras.label_by_conversation.extend(conv_ids.iter().map(|c| (c.clone(), id.to_owned())));
        let (id, name, color_hex) = (id.to_owned(), name.to_owned(), color.to_owned());
        extras.labels.push(ConversationLabel { id, name, color_hex, conv_ids });
    }

    let now = crate::now_ms();
    let mut said = |chat: &str, id: &str, from, minutes: i64, text: &str, urgency, all: Option<bool>| {
        let mut m = message(chat, id, from, now - minutes * 60_000, text);
        m.urgency = urgency;
        if let Some(is_all) = all {
            let len = i64::try_from(text.find(' ').map_or(0, |at| text[..at].chars().count())).unwrap_or(0);
            let uid = if is_all { "-1" } else { ME };
            m.mentions = vec![Mention { uid: uid.to_owned(), pos: 0, len, is_all }];
        }
        let window = model.windows.entry(chat.to_owned()).or_default();
        let place = window.iter().position(|x| x.date_ms > m.date_ms).unwrap_or(window.len());
        window.insert(place, m);
    };
    said("g100", "nhac1", HUY, 40, "@Tôi nhớ gửi địa chỉ homestay cho mình nhé", 0, Some(false));
    said("g300", "nhac2", ("32", "Vũ Đức Long"), 60 * 5, "@All điền phiếu họp lớp giúp mình", 0, Some(true));
    said("g400", "nhac3", ("33", "Ban quản lý"), 60 * 80, "Thử chuông báo cháy lúc 15 giờ chiều nay", 2, None);
    said("g200", "nhac4", ("31", "Đỗ Khánh Vy"), 60 * 26, "Cần chốt màu chủ đạo trước thứ Sáu", 1, None);

    model.cloud.plan = Some(CloudPlan {
        kind: CloudPlanKind::Paid,
        name: "zCloud 100 GB".to_owned(),
        quota: 100 << 30,
        usage: 0,
        family: 6 << 30,
        cloud_media: 0,
        message_backup: 4 << 30,
        my_cloud: 0,
        expire_at_ms: Some(now + 200 * DAY),
        auto_renew: Some(true),
        months: 12,
        has_key: true,
        backup_media: true,
        backup_my_cloud: true,
        backup_messages: false,
        file_limit: 1 << 30,
    });
    model.cloud.settings =
        CloudSettings { offload_enabled: false, offload_available: true, ttl_days: 30, ..CloudSettings::default() };
    model.cloud.self_id = Some(ME.to_owned());
    (model.cloud.loaded, model.cloud.hidden_lookup) = (true, true);
    CLOUD.replace(cloud_items());
    count_cloud(model);
    if model.windows.get("g100").is_some_and(|w| w.len() > 1000) {
        crowd(model);
    }
}

/// `--bench`: as many chats as a busy account has.
fn crowd(model: &mut Model) {
    let now = crate::now_ms();
    for i in 0..1500_i64 {
        let preview = Some(ConversationPreview {
            text: format!("Tin nhắn thử số {i} để đo khi cuộn danh sách"),
            date_ms: Some(now - 10 * DAY - i * 600_000),
            from_me: i % 5 == 0,
        });
        model.conversations.push(ConversationSummary {
            id: format!("9{i:05}"),
            is_group: false,
            name: format!("Người thử {i}"),
            avatar: None,
            pinned: false,
            members: 0,
            unread: i % 7 / 6,
            preview,
        });
    }
}

fn done(model: &mut Model, text: &str) {
    model.ui.show(ToastKind::Success, text);
}

pub fn pin(model: &mut Model, id: String) {
    if model.conversations.iter().filter(|c| c.pinned).count() >= PIN_LIMIT {
        model.prompt = Some(ConversationPrompt::PinBoard(id));
        return;
    }
    model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.pinned = true);
    done(model, "Đã ghim hội thoại");
}

fn set_flag(model: &mut Model, id: String, flag: i32, on: bool) {
    let flags = model.flags.flags.entry(id).or_default();
    *flags = if on { *flags | flag } else { *flags & !flag };
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    match command {
        Command::MoveConversation { id, to_other } => {
            set_flag(model, id, FLAG_ARCHIVED, to_other);
            done(model, if to_other { "Đã chuyển sang mục Khác" } else { "Đã chuyển sang Tin nhắn" });
        }
        Command::MarkRead { id } => {
            model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.unread = 0);
            set_flag(model, id, FLAG_UNREAD_MARK, false);
        }
        Command::MarkConversationUnread { id } => set_flag(model, id, FLAG_UNREAD_MARK, true),
        Command::RequestDeleteConversation { id } => model.prompt = Some(ConversationPrompt::Delete(id)),
        Command::ConfirmDeleteConversation { id } => {
            model.conversations.retain(|c| c.id != id);
            model.windows.remove(&id);
            model.ui.remove([id].into());
            done(model, "Đã xóa hội thoại");
        }
        Command::DropHiddenUnlock => model.ui.unlocked_id = None,
        Command::CreateConversationLabel { name, color_hex, conversation_ids, now_ms, .. } => {
            let label = ConversationLabel { id: format!("n{now_ms}"), name, color_hex, conv_ids: conversation_ids };
            model.extras.labels.push(label);
        }
        Command::UpdateConversationLabel { id, name, color_hex } => {
            if let Some(label) = model.extras.labels.iter_mut().find(|l| l.id == id) {
                (label.name, label.color_hex) = (name, color_hex);
            }
        }
        Command::DeleteConversationLabel { id } => {
            model.extras.labels.retain(|l| l.id != id);
            model.extras.label_by_conversation.retain(|_, l| *l != id);
        }
        Command::ReorderConversationLabels { ids } => {
            model.extras.labels.sort_by_key(|l| ids.iter().position(|id| *id == l.id));
        }
        Command::SetConversationLabel { conversation_id, label_id } => {
            for label in &mut model.extras.labels {
                label.conv_ids.retain(|id| *id != conversation_id);
                if label_id.as_ref() == Some(&label.id) {
                    label.conv_ids.push(conversation_id.clone());
                }
            }
            match label_id {
                Some(label) => model.extras.label_by_conversation.insert(conversation_id, label),
                None => model.extras.label_by_conversation.remove(&conversation_id),
            };
        }
        Command::FindFriendByPhone { phone } => {
            let user = phone.ends_with('8').then(|| FoundUserEntry {
                id: "72".to_owned(),
                name: "Phan Nhật Minh".to_owned(),
                zalo_name: String::new(),
                avatar: None,
                bio: String::new(),
                is_friend: false,
                is_self: false,
                requested: false,
                requesting: false,
                default_message: String::new(),
                max_message: 150,
            });
            let status = if user.is_some() { ContactSearchStatus::Found } else { ContactSearchStatus::Error };
            model.contacts.search = ContactSearchState { status, error: None, user };
        }
        Command::ResetFriendSearch => model.contacts.search = ContactSearchState::default(),
        Command::RefreshCloud | Command::StartCloudBackfill => {}
        other => return Some(other),
    }
    None
}

// MARK: Hidden chats

pub fn hidden_search(model: &Model, text: &str) -> Option<Vec<String>> {
    PIN.with_borrow(|pin| pin == text).then(|| model.flags.hidden_ids.iter().cloned().collect())
}

pub fn hidden_action(model: &mut Model, command: Command) -> ConversationActionResult {
    let wrong = |pin: &str| PIN.with_borrow(|own| own != pin);
    match command {
        Command::PinReplacing { unpin_ids, pin_id } => {
            model.conversations.iter_mut().filter(|c| unpin_ids.contains(&c.id)).for_each(|c| c.pinned = false);
            model.conversations.iter_mut().filter(|c| c.id == pin_id).for_each(|c| c.pinned = true);
            ConversationActionResult::ok("Đã ghim hội thoại")
        }
        Command::HideConversation { pin, .. } if wrong(&pin) => ConversationActionResult::bad_pin("Mã PIN không đúng."),
        Command::HideConversation { id, pin } | Command::HideConversationNewPin { id, pin } => {
            PIN.replace(pin);
            model.flags.has_hidden_pin = true;
            model.flags.hidden_ids.insert(id.clone());
            model.ui.remove([id].into());
            ConversationActionResult::ok("Đã ẩn trò chuyện")
        }
        Command::UnhideConversation { pin: Some(pin), .. } if wrong(&pin) => {
            ConversationActionResult::bad_pin("Mã PIN không đúng.")
        }
        Command::UnhideConversation { id, .. } => {
            model.flags.hidden_ids.remove(&id);
            ConversationActionResult::ok("Đã bỏ ẩn trò chuyện")
        }
        Command::SetHiddenPin { pin, .. } => {
            PIN.replace(pin);
            model.flags.has_hidden_pin = true;
            ConversationActionResult::ok("")
        }
        Command::ResetHiddenPin => {
            model.flags.has_hidden_pin = false;
            let gone = std::mem::take(&mut model.flags.hidden_ids);
            model.conversations.retain(|c| !gone.contains(&c.id));
            model.ui.remove(gone);
            ConversationActionResult::ok("Đã xóa mã PIN")
        }
        _ => ConversationActionResult::fail(""),
    }
}

// MARK: zCloud

fn cloud_items() -> Vec<CloudItem> {
    let now = crate::now_ms();
    let chats = [("g100", "Hội phượt cuối tuần"), ("11", "Nguyễn Ngọc Lan"), (ME, "Cloud của tôi")];
    let files = [("Bảng chi phí.xlsx", "xlsx"), ("Hợp đồng thuê nhà.pdf", "pdf"), ("Ảnh gốc.zip", "zip")];
    let item = |i: usize| {
        let (conversation_id, conversation_name) = chats[i % 3];
        let n = i64::try_from(i).unwrap_or(0);
        let (kind, mb, duration) = match i % 5 {
            3 if i.is_multiple_of(2) => (CloudItemKind::Voice, 1, 12.0),
            3 => (CloudItemKind::Video, 180 + n % 900, 95.0),
            4 => (CloudItemKind::File, 14 + n % 70, 0.0),
            _ => (CloudItemKind::Photo, 2 + n % 6, 0.0),
        };
        let (title, ext) = if kind == CloudItemKind::File { files[i / 5 % 3] } else { ("", "") };
        CloudItem {
            id: format!("demo{i}"),
            kind,
            conversation_id: conversation_id.to_owned(),
            conversation_name: conversation_name.to_owned(),
            size: mb * MB + n * 1000,
            date_ms: Some(now - n * DAY / 2),
            title: title.to_owned(),
            ext: ext.to_owned(),
            duration,
            width: 1600,
            height: 1000,
        }
    };
    (0..400).map(item).collect()
}

fn count_cloud(model: &mut Model) {
    let cloud = &mut model.cloud;
    (cloud.media, cloud.my_cloud_types) = (CloudBreakdown::default(), CloudBreakdown::default());
    let mut chats: Vec<CloudConversation> = Vec::new();
    CLOUD.with_borrow(|items| {
        for item in items {
            let all = if item.conversation_id == ME { &mut cloud.my_cloud_types } else { &mut cloud.media };
            *match item.kind {
                CloudItemKind::Photo => &mut all.photo,
                CloudItemKind::Video => &mut all.video,
                CloudItemKind::Voice => &mut all.voice,
                CloudItemKind::File | CloudItemKind::Other => &mut all.file,
            } += item.size;
            match chats.iter_mut().find(|c| c.id == item.conversation_id) {
                _ if item.conversation_id == ME => {}
                Some(chat) => chat.total += item.size,
                None => chats.push(CloudConversation {
                    id: item.conversation_id.clone(),
                    name: item.conversation_name.clone(),
                    avatar: None,
                    is_group: item.conversation_id.starts_with('g'),
                    total: item.size,
                    last_activity_ms: item.date_ms,
                }),
            }
        }
    });
    cloud.conversations = chats;
    if let Some(plan) = &mut cloud.plan {
        (plan.cloud_media, plan.my_cloud) = (cloud.media.total(), cloud.my_cloud_types.total());
        plan.usage = plan.cloud_media + plan.my_cloud + plan.message_backup;
    }
}

pub fn cloud_page(question: &Command) -> CloudPage {
    let Command::CloudList { conv_id, kind, sort_by_size, ascending, offset, limit } = question else {
        return CloudPage::default();
    };
    let wanted = |i: &&CloudItem| match conv_id {
        Some(id) => i.conversation_id == *id,
        None => i.conversation_id != ME,
    };
    let mut items: Vec<CloudItem> = CLOUD
        .with_borrow(|all| all.iter().filter(wanted).filter(|i| kind.is_none_or(|k| i.kind == k)).cloned().collect());
    items.sort_by_key(|i| if *sort_by_size { i.size } else { i.date_ms.unwrap_or(0) });
    if !ascending {
        items.reverse();
    }
    let (offset, limit) = (usize::try_from(*offset).unwrap_or(0), usize::try_from(*limit).unwrap_or(0));
    let has_more = items.len() > offset + limit;
    CloudPage { items: items.into_iter().skip(offset).take(limit).collect(), has_more, error: None }
}

/// The picture of a photo; the seventh shows what a missing one looks like.
pub fn cloud_picture(item: &CloudItem) -> Option<gtk::gdk::Texture> {
    let at: usize = item.id.strip_prefix("demo")?.parse().ok()?;
    let name = ["wallpaper-lotus", "wallpaper-mist", "wallpaper-silk", "wallpaper-night", "icon"][at % 5];
    if at == 7 { None } else { super::picture(name) }
}

pub fn cloud_file(item: &CloudItem) -> CloudFetch {
    use gtk::prelude::TextureExt;
    if item.kind == CloudItemKind::Voice {
        return CloudFetch::Expired;
    }
    let path = gtk::glib::tmp_dir().join("olaz-demo-zcloud");
    let written = match (item.kind, cloud_picture(item)) {
        (CloudItemKind::Photo, Some(texture)) => texture.save_to_png(&path).is_ok(),
        (CloudItemKind::Photo, None) => false,
        _ => std::fs::write(&path, "Bản xem thử").is_ok(),
    };
    if !written {
        return CloudFetch::Failed("Không tải được nội dung này lúc này. Vui lòng thử lại sau.".to_owned());
    }
    CloudFetch::Ready(CloudFile {
        path: path.to_string_lossy().into_owned(),
        kind: item.kind,
        title: item.title.clone(),
        ext: item.ext.clone(),
        size: item.size,
        date_ms: item.date_ms,
    })
}

pub fn cloud_action(model: &mut Model, command: Command) -> CloudActionResult {
    match command {
        Command::CloudDelete { keys } => {
            CLOUD.with_borrow_mut(|all| all.retain(|i| !keys.contains(&i.id)));
            count_cloud(model);
            model.cloud.changed += 1;
            CloudActionResult { ok: true, deleted: keys, failed: Vec::new(), error: None }
        }
        Command::CloudSetOffload { enabled } => {
            model.cloud.settings.offload_enabled = enabled;
            CloudActionResult { ok: true, deleted: Vec::new(), failed: Vec::new(), error: None }
        }
        _ => CloudActionResult { ok: false, deleted: Vec::new(), failed: Vec::new(), error: None },
    }
}
