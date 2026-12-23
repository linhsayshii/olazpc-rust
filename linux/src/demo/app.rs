//! Demo of `ui/app`.

use olaz_core::messages::BlockedUserState;
use olaz_core::notify::{MuteInfo, NotifyBannerPayload, policy};
use olaz_core::{Command, StickerSuggestSetting};

use crate::model::Model;

pub fn fill(model: &mut Model) {
    model.notifications.is_loaded = true;
    model.notifications.enabled = true;
    model.notifications.sound = true;
    model.notifications.shows_preview = true;
    model.notifications.mutes.insert("24".to_owned(), MuteInfo { start_time: 0.0, duration: -1.0 });
    model.flags.loaded = true;
    model.flags.hidden_known = true;
    model.flags.hidden_enabled = true;
    model.sticker_suggest = Some(StickerSuggestSetting { enabled: true, debounce: 0 });
    let blocked = BlockedUserState { id: "90".to_owned(), name: "Người bán hàng rong".to_owned(), avatar: None };
    model.contacts.blocked_users.get_or_insert_default().push(blocked);
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    match command {
        Command::SetNotificationsEnabled { enabled } => model.notifications.enabled = enabled,
        Command::SetNotificationSound { enabled } => model.notifications.sound = enabled,
        Command::SetMessagePreview { shown } => model.notifications.shows_preview = shown,
        Command::MarkConversationRead { id, .. } => {
            model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.unread = 0);
        }
        Command::SetStickerSuggest { enabled } => {
            model.sticker_suggest = Some(StickerSuggestSetting { enabled, debounce: 0 });
        }
        command => return Some(command),
    }
    None
}

/// A new message of someone, with the notification the core would ask for.
pub fn banner(model: &mut Model) -> NotifyBannerPayload {
    let (id, name) = ("21", "Mẹ");
    let text = "Con nhớ mua thêm sữa nhé!";
    let now = crate::now_ms();
    model.windows.entry(id.to_owned()).or_default().push(super::message(
        id,
        &format!("demo{now}"),
        (id, name),
        now,
        text,
    ));
    model.conversations.iter_mut().filter(|c| c.id == id).for_each(|c| c.unread += 1);
    NotifyBannerPayload {
        title: name.to_owned(),
        body: policy::body(text, model.notifications.shows_preview),
        conv_id: id.to_owned(),
        sender_id: id.to_owned(),
        sender_name: name.to_owned(),
        is_group: false,
        avatar_url: None,
        silent: !model.notifications.sound,
    }
}
