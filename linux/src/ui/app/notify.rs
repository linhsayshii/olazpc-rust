//! Desktop notifications of new messages, and the number of unread chats in the title, on the dock and in the tray.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib::{self, VariantTy};
use gtk::{gdk, gio};
use olaz_core::Command;
use olaz_core::notify::{HIDDEN_PREVIEW_BODY, NotifyBannerPayload};

use crate::ui::Ui;
use crate::ui::places::Place;

#[derive(Default)]
pub(super) struct Notes {
    /// The chat, its newest message and its count when it was last marked as read.
    read: RefCell<Option<(String, String, i64)>>,
    /// The chats with a notification on the screen, and whether their unread messages were counted yet.
    shown: RefCell<BTreeMap<String, bool>>,
    /// The newest banner of each chat, so a slow picture never puts an older one back.
    turns: RefCell<BTreeMap<String, u64>>,
    turn: Cell<u64>,
    /// Whether the open chat was in front of the user when the core was last told.
    front: Cell<bool>,
    unread: Cell<usize>,
    sound: RefCell<Option<gio::Subprocess>>,
}

/// Title and text as on the Mac, `None` when neither the name nor the text may be seen.
fn wording(banner: &NotifyBannerPayload, secret: bool) -> Option<(String, String)> {
    if secret {
        return None;
    }
    let named = banner.is_group && !banner.sender_name.is_empty() && banner.sender_name != banner.title;
    let body = if named { format!("{}: {}", banner.sender_name, banner.body) } else { banner.body.clone() };
    Some((banner.title.clone(), body))
}

impl Ui {
    pub(super) fn connect_notes(self: &Rc<Self>) {
        let Some(app) = self.window.application() else { return };
        let on_chat = |name: &str, run: fn(&Rc<Self>, &str)| {
            let action = gio::SimpleAction::new(name, Some(VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, id| {
                if let (Some(ui), Some(id)) = (weak.upgrade(), id.and_then(|v| v.str())) {
                    run(&ui, id);
                }
            });
            app.add_action(&action);
        };
        on_chat("open-chat", |ui, id| ui.open_from_note(id));
        // A GNotification has no text field: "Trả lời" opens the chat with the caret in the composer.
        on_chat("reply", |ui, id| ui.open_from_note(id));
        on_chat("mark-read", |ui, id| {
            ui.withdraw(id);
            if ui.is_locked() {
                return;
            }
            let (ui, id) = (Rc::clone(ui), id.to_owned());
            glib::spawn_future_local(async move {
                ui.run(Command::MarkConversationRead { id, seen_target: None }).await;
            });
        });
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.follow_front();
            }
        });
    }

    /// Under X11 a window that was closed while in front still calls itself active.
    pub(super) fn window_in_front(&self) -> bool {
        self.window.is_visible() && self.window.is_active()
    }

    /// Not behind another window, nor behind a page of the sidebar (friends, zCloud).
    fn chats_in_front(&self) -> bool {
        self.window_in_front() && !matches!(self.places.now(), Place::Page(_))
    }

    /// The core neither counts nor announces the messages of an open chat, so none is open while the user cannot see it.
    pub(in crate::ui) fn follow_front(self: &Rc<Self>) {
        let front = self.chats_in_front();
        if self.app.notes.front.replace(front) == front {
            return;
        }
        let Some(open) = self.selected.borrow().clone() else { return };
        if let Some(engine) = &self.engine {
            engine.core.send(Command::SetOpenConversation { id: front.then(|| open.clone()) });
            if front {
                // Pins changed meanwhile were not followed.
                engine.core.send(Command::RewatchPins);
            }
        }
        if front {
            self.withdraw(&open);
            self.read_open_chat();
        }
    }

    /// What stands in front of the user is read (the Mac's `ChatReadTracker`), and once is enough to say so.
    pub(in crate::ui) fn read_open_chat(self: &Rc<Self>) {
        let Some(id) = self.selected.borrow().clone().filter(|_| self.chats_in_front() && !self.is_locked()) else {
            return;
        };
        let state = {
            let model = self.model.borrow();
            let unread = model.conversation(&id).map_or(0, |c| c.unread);
            let newest = model.windows.get(&id).and_then(|m| m.last()).map(|m| m.id.clone()).unwrap_or_default();
            (unread > 0).then(|| (id.clone(), newest, unread))
        };
        let again = self.app.notes.read.replace(state.clone()) == state;
        if state.is_some() && !again {
            let ui = Rc::clone(self);
            glib::spawn_future_local(async move {
                ui.run(Command::MarkConversationRead { id, seen_target: None }).await;
            });
        }
    }

    fn open_from_note(self: &Rc<Self>, id: &str) {
        self.window.present();
        let known = self.model.borrow().conversation(id).is_some();
        if known && !self.is_locked() {
            self.select(id);
            self.composer.grab_focus();
        }
    }

    pub(in crate::ui) fn notify(self: &Rc<Self>, banner: &NotifyBannerPayload) {
        if self.chats_in_front() && self.selected.borrow().as_deref() == Some(&banner.conv_id) {
            return;
        }
        // Messages that come together ring once; a player that ended has no id.
        let ringing = self.app.notes.sound.borrow().as_ref().is_some_and(|s| s.identifier().is_some());
        if !banner.silent && !ringing {
            self.app.notes.sound.replace(play_sound());
        }
        let secret = {
            let model = self.model.borrow();
            self.is_locked() || !model.flags.hidden_known || model.flags.is_hidden(&banner.conv_id)
        };
        let turn = self.app.notes.turn.get() + 1;
        self.app.notes.turn.set(turn);
        self.app.notes.turns.borrow_mut().insert(banner.conv_id.clone(), turn);
        let Some((title, body)) = wording(banner, secret) else {
            let note = gio::Notification::new("Olaz");
            note.set_body(Some(HIDDEN_PREVIEW_BODY));
            return self.send_note(&banner.conv_id, &note);
        };
        let note = gio::Notification::new(&title);
        note.set_body(Some(&body));
        let target = banner.conv_id.to_variant();
        note.set_default_action_and_target_value("app.open-chat", Some(&target));
        note.add_button_with_target_value("Trả lời", "app.reply", Some(&target));
        note.add_button_with_target_value("Đánh dấu là đã đọc", "app.mark-read", Some(&target));
        let (ui, id, url) = (Rc::clone(self), banner.conv_id.clone(), banner.avatar_url.clone().unwrap_or_default());
        glib::spawn_future_local(async move {
            let (got, mut picture) = tokio::sync::mpsc::unbounded_channel::<gdk::Texture>();
            ui.images.load(&url, (128, 128), move |texture| {
                let _ = got.send(texture.clone());
            });
            // A notification without a face is better than a late one.
            if let Ok(Some(face)) = glib::future_with_timeout(Duration::from_secs(2), picture.recv()).await {
                note.set_icon(&gio::BytesIcon::new(&face.save_to_png_bytes()));
            }
            // Read, replaced or locked meanwhile.
            if ui.app.notes.turns.borrow().get(&id) == Some(&turn) && !ui.is_locked() {
                ui.send_note(&id, &note);
            }
        });
    }

    /// One notification per chat: a newer message replaces the older one.
    fn send_note(&self, id: &str, note: &gio::Notification) {
        if let Some(app) = self.window.application() {
            app.send_notification(Some(id), note);
            self.app.notes.shown.borrow_mut().insert(id.to_owned(), false);
        }
    }

    pub(super) fn withdraw(&self, id: &str) {
        self.app.notes.turns.borrow_mut().remove(id);
        if self.app.notes.shown.borrow_mut().remove(id).is_some()
            && let Some(app) = self.window.application()
        {
            app.withdraw_notification(id);
        }
    }

    pub(super) fn withdraw_all(&self) {
        let all: Vec<String> = self.app.notes.turns.borrow().keys().cloned().collect();
        all.iter().for_each(|id| self.withdraw(id));
    }

    /// Takes back what was read (here or on the phone) or hidden, and counts the unread chats.
    pub(super) fn refresh_notes(&self) {
        let model = self.model.borrow();
        let mut over = Vec::new();
        for (id, counted) in self.app.notes.shown.borrow_mut().iter_mut() {
            let unread = model.conversation(id).is_some_and(|c| c.unread > 0);
            if (*counted && !unread) || model.flags.is_hidden(id) && !self.is_locked() {
                over.push(id.clone());
            }
            *counted |= unread;
        }
        over.iter().for_each(|id| self.withdraw(id));
        let now = crate::now_ms();
        let unread = model.conversations.iter().filter(|c| c.unread > 0 && !model.flags.is_hidden(&c.id));
        let unread = unread.filter(|c| !model.is_muted(&c.id, now)).count();
        if self.app.notes.unread.replace(unread) != unread {
            self.window.set_title(Some(&if unread > 0 { format!("({unread}) Olaz") } else { "Olaz".to_owned() }));
            self.show_badge(unread);
            self.app.indicator.count(unread);
        }
    }

    /// The number on the icon, for the docks that know Unity's interface (Ubuntu's, KDE's).
    fn show_badge(&self, unread: usize) {
        let bus = self.window.application().and_then(|a| a.dbus_connection());
        let Some(bus) = bus.filter(|_| self.engine.is_some()) else { return };
        let badge = glib::VariantDict::new(None);
        badge.insert("count", i64::try_from(unread).unwrap_or(0));
        badge.insert("count-visible", unread > 0);
        let what = glib::Variant::tuple_from_iter(["application://app.olaz.linux.desktop".to_variant(), badge.end()]);
        let _ = bus.emit_signal(None, "/app/olaz/linux", "com.canonical.Unity.LauncherEntry", "Update", Some(&what));
    }
}

/// The desktop's own sound for a message, as the ring of a call.
fn play_sound() -> Option<gio::Subprocess> {
    let path = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
    crate::ui::call::play(path.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_app_and_a_hidden_chat_tell_nothing() {
        let mut banner = NotifyBannerPayload {
            title: "Hội phượt".into(),
            body: "Chào!".into(),
            conv_id: "g1".into(),
            sender_id: "2".into(),
            sender_name: "Lan".into(),
            is_group: true,
            avatar_url: None,
            silent: false,
        };
        assert_eq!(wording(&banner, false), Some(("Hội phượt".into(), "Lan: Chào!".into())));
        assert_eq!(wording(&banner, true), None);
        banner.is_group = false;
        assert_eq!(wording(&banner, false), Some(("Hội phượt".into(), "Chào!".into())));
    }
}
