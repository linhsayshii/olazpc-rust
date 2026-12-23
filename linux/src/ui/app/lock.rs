//! "Khóa màn hình" (the Mac's `AppLock`): a 4-digit code, kept on this computer only, covers the window until it is
//! typed. It hides the app, it does not encrypt the messages on the disk.

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::{Command, Phase};
use rand::RngCore;
use ring::pbkdf2;

use super::code::{CodeSheet, code_field};
use crate::prefs::Prefs;
use crate::ui::{Ui, parts, rows};

const CODE: &str = "olaz.appLock.credential";
const TRIES: &str = "olaz.appLock.lockout";
const ROUNDS: u32 = 210_000;
/// The 6th wrong code blocks for 3 minutes, the next block takes 6, then 9…
const MAX_TRIES: u32 = 6;
const BLOCK_MS: i64 = 180_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Right,
    Wrong,
    Blocked,
}

/// Whose code it is, the salt, the hash and its rounds.
type Credential = (String, Vec<u8>, Vec<u8>, NonZeroU32);

/// Wrong codes so far, until when codes are refused, and how many times 3 minutes the next block takes.
/// Survives a restart: quitting must not give six new tries.
type Tries = (u32, Option<i64>, i64);

fn credential(prefs: &Prefs) -> Option<Credential> {
    serde_json::from_value(prefs.get(CODE)?).ok()
}

fn tries(prefs: &Prefs) -> Tries {
    prefs.get(TRIES).and_then(|v| serde_json::from_value(v).ok()).unwrap_or((0, None, 1))
}

pub(super) fn has_code(prefs: &Prefs) -> bool {
    credential(prefs).is_some()
}

pub(super) fn set_code(prefs: &Prefs, code: &str, uid: &str) -> bool {
    let (mut salt, mut hash) = (vec![0; 16], vec![0; 32]);
    rand::rng().fill_bytes(&mut salt);
    let rounds = NonZeroU32::new(ROUNDS).unwrap_or(NonZeroU32::MIN);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, &salt, code.as_bytes(), &mut hash);
    prefs.set(TRIES, serde_json::Value::Null);
    prefs.set(CODE, serde_json::json!((uid, salt, hash, rounds)))
}

pub(super) fn forget(prefs: &Prefs) {
    for key in [CODE, TRIES] {
        prefs.set(key, serde_json::Value::Null);
    }
}

/// How long codes are refused; `None` when one may be typed.
pub(super) fn blocked_ms(prefs: &Prefs, now_ms: i64) -> Option<i64> {
    tries(prefs).1.map(|until| until - now_ms).filter(|left| *left > 0)
}

pub(super) fn verify(prefs: &Prefs, code: &str, now_ms: i64) -> Verdict {
    if blocked_ms(prefs, now_ms).is_some() {
        return Verdict::Blocked;
    }
    let Some((_, salt, hash, rounds)) = credential(prefs) else { return Verdict::Wrong };
    if pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, rounds, &salt, code.as_bytes(), &hash).is_ok() {
        prefs.set(TRIES, serde_json::Value::Null);
        return Verdict::Right;
    }
    let (mut wrong, mut until, mut multiplier) = tries(prefs);
    if until.is_some() {
        (wrong, until, multiplier) = (0, None, multiplier + 1);
    }
    wrong += 1;
    if wrong >= MAX_TRIES {
        until = Some(now_ms + BLOCK_MS * multiplier);
    }
    prefs.set(TRIES, serde_json::json!((wrong, until, multiplier)));
    if until.is_some() { Verdict::Blocked } else { Verdict::Wrong }
}

fn clock(ms: i64) -> String {
    let left = (ms + 999) / 1000;
    format!("{:02} : {:02} : {:02}", left / 3600, left / 60 % 60, left % 60)
}

#[derive(Default)]
pub(super) struct Lock {
    pub(super) locked: Cell<bool>,
    /// The chat that was open, with what was typed in it.
    reopen: RefCell<Option<(String, String)>>,
    /// The user chose "Đăng xuất": the code goes once the session is really gone.
    leaving: Cell<bool>,
    /// The window's actions that worked before.
    resting: RefCell<Vec<gio::SimpleAction>>,
    page: adw::Bin,
}

impl Ui {
    pub(super) fn connect_lock(self: &Rc<Self>) {
        self.pages.add_named(&self.app.lock.page, Some("lock"));
        if has_code(&self.prefs) {
            self.lock_now();
        }
    }

    pub(in crate::ui) fn is_locked(&self) -> bool {
        self.app.lock.locked.get()
    }

    /// Ctrl+L. Without a code yet, it is created first.
    pub(super) fn lock_or_create(self: &Rc<Self>) {
        if self.is_locked() || self.model.borrow().session.phase != Phase::Ready {
            return;
        }
        if has_code(&self.prefs) {
            return self.lock_now();
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if ui.change_code(&ui.window).await {
                ui.lock_now();
            }
        });
    }

    fn lock_now(self: &Rc<Self>) {
        let lock = &self.app.lock;
        if lock.locked.replace(true) {
            return;
        }
        // The core neither counts nor announces the messages of an open chat.
        let open = self.selected.borrow().clone();
        lock.reopen.replace(open.map(|id| (id, self.draft())));
        self.composer.buffer().set_text("");
        self.leave_chat();
        self.core_leaves_chat();
        self.end_tour();
        self.close_settings();
        self.put_dialogs_away();
        self.withdraw_all();
        let actions = self.window.list_actions().into_iter().filter_map(|name| self.window.lookup_action(&name));
        let actions = actions.filter_map(|a| a.downcast::<gio::SimpleAction>().ok()).filter(|a| a.is_enabled());
        lock.resting.replace(actions.inspect(|a| a.set_enabled(false)).collect());
        self.refresh();
    }

    /// Every dialog, and every window but this one and a call.
    fn put_dialogs_away(&self) {
        while let Some(dialog) = self.window.visible_dialog() {
            dialog.force_close();
        }
        let call = self.call.borrow().as_ref().map(|c| c.window.clone().upcast::<gtk::Window>());
        for window in self.window.application().map(|a| a.windows()).unwrap_or_default() {
            if window != *self.window.upcast_ref::<gtk::Window>() && Some(&window) != call.as_ref() {
                window.destroy();
            }
        }
    }

    fn unlock(self: &Rc<Self>) {
        let lock = &self.app.lock;
        lock.locked.set(false);
        lock.page.set_child(gtk::Widget::NONE);
        for action in lock.resting.take() {
            action.set_enabled(true);
        }
        self.refresh();
        let Some((id, draft)) = lock.reopen.take() else { return };
        // Hidden chats must be known first, or one could come up by itself.
        let may = {
            let model = self.model.borrow();
            model.flags.hidden_known && !model.flags.is_hidden(&id) && model.conversation(&id).is_some()
        };
        if may {
            self.select(&id);
            // The list had no size while the lock covered it, so it opened at its top.
            let ui = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                if let Some(ui) = ui.upgrade() {
                    ui.set_at_end(true);
                    ui.scroll_to_end();
                }
            });
            if !draft.is_empty() {
                self.composer.buffer().set_text(&draft);
            }
        }
    }

    /// Follows the session: the code belongs to the account that set it, and goes with "Đăng xuất". A session that
    /// merely expired keeps it.
    pub(super) fn lock_follows(self: &Rc<Self>, phase: &Phase) {
        let uid = self.model.borrow().session.profile.as_ref().map(|p| p.user_id.clone()).filter(|u| !u.is_empty());
        let gone = match phase {
            Phase::Login(_) => self.app.lock.leaving.take(),
            Phase::Ready => uid.is_some_and(|uid| credential(&self.prefs).is_some_and(|c| c.0 != uid)),
            _ => false,
        };
        if gone {
            forget(&self.prefs);
            self.app.lock.reopen.take();
            if self.is_locked() {
                self.unlock();
            }
        }
    }

    pub(super) fn sign_out(&self) {
        self.app.lock.leaving.set(true);
        if let Some(engine) = &self.engine {
            engine.core.send(Command::LogOut);
        }
    }

    /// Shows the lock page instead of the window's content.
    pub(super) fn show_lock(self: &Rc<Self>) {
        let page = &self.app.lock.page;
        if page.child().is_none() {
            page.set_child(Some(&self.lock_page()));
        }
        self.pages.set_visible_child_name("lock");
    }

    fn lock_page(self: &Rc<Self>) -> gtk::Widget {
        let (name, avatar) = {
            let model = self.model.borrow();
            let profile = model.session.profile.as_ref();
            (profile.map_or("Olaz".to_owned(), |p| p.display_name.clone()), profile.and_then(|p| p.avatar.clone()))
        };
        let middle = parts::column(14);
        middle.set_valign(gtk::Align::Center);
        middle.set_halign(gtk::Align::Center);
        middle.set_vexpand(true);
        let face = rows::avatar(avatar.as_deref(), &name, 84, &self.images);
        face.set_halign(gtk::Align::Center);
        middle.append(&face);
        for (text, class) in [(name.as_str(), "big-name"), ("Nhập mã khóa", "dim")] {
            let label = rows::label(text, &[class]);
            label.set_xalign(0.5);
            middle.append(&label);
        }
        let entry = self.code_entry("Sai mã khóa. Vui lòng nhập lại", |ui| ui.unlock());
        middle.append(&entry);
        let out = parts::link_button("Đăng xuất");
        out.set_halign(gtk::Align::Center);
        self.on_click(&out, |ui| ui.ask_sign_out(&ui.window));
        middle.append(&out);
        let page = parts::column(0);
        page.add_css_class("chat-pane");
        page.append(&super::window_bar());
        page.append(&middle);
        page.upcast()
    }

    /// The field for the code, or the time left while too many wrong ones block it. `done` runs after the right one.
    fn code_entry(self: &Rc<Self>, wrong: &'static str, done: impl Fn(&Rc<Self>) + 'static) -> gtk::Box {
        let note = gtk::Label::builder().css_classes(["error-text"]).justify(gtk::Justification::Center).build();
        let (weak, said) = (Rc::downgrade(self), note.clone());
        let field = code_field(move |code| {
            let Some(ui) = weak.upgrade() else { return };
            match verify(&ui.prefs, &code, crate::now_ms()) {
                Verdict::Right => done(&ui),
                Verdict::Wrong => said.set_label(wrong),
                Verdict::Blocked => {}
            }
        });
        let out = parts::column(10);
        out.append(&field);
        out.append(&note);
        let (ui, field, note) = (Rc::downgrade(self), field.downgrade(), note.downgrade());
        glib::spawn_future_local(async move {
            let mut blocked = false;
            while let (Some(ui), Some(field), Some(note)) = (ui.upgrade(), field.upgrade(), note.upgrade()) {
                let left = blocked_ms(&ui.prefs, crate::now_ms());
                if let Some(left) = left {
                    note.set_label(&format!("Nhập sai quá số lần quy định. Vui lòng nhập lại sau\n{}", clock(left)));
                } else if blocked {
                    note.set_label("");
                }
                if blocked != left.is_some() {
                    blocked = left.is_some();
                    field.set_visible(!blocked);
                    field.grab_focus();
                }
                drop((ui, field, note));
                glib::timeout_future(std::time::Duration::from_millis(500)).await;
            }
        });
        out
    }

    /// Creates the code, or removes it when there is one. True when that happened.
    pub(super) async fn change_code(self: &Rc<Self>, over: &impl IsA<gtk::Widget>) -> bool {
        if has_code(&self.prefs) {
            let mut sheet = CodeSheet::open(over, "Xóa mã khóa màn hình");
            sheet.say("Để xóa mã khóa, vui lòng nhập mã khóa hiện tại", "");
            let yes = sheet.answer.clone();
            sheet.set_field(&self.code_entry("Sai mã khóa", move |_| {
                let _ = yes.send(Some(String::new()));
            }));
            let right = sheet.code().await.is_some();
            sheet.close();
            if right {
                forget(&self.prefs);
            }
            return right;
        }
        let Some(uid) = self.model.borrow().session.profile.as_ref().map(|p| p.user_id.clone()) else { return false };
        let mut sheet = CodeSheet::open(over, "Tạo mã khóa màn hình Olaz");
        let mut error = "";
        loop {
            sheet.say("Tạo mã khóa gồm 4 chữ số giúp bảo mật tài khoản Zalo của bạn", error);
            let Some(first) = sheet.code().await else { return false };
            sheet.say("Nhập lại mã khóa", "");
            let Some(again) = sheet.code().await else { return false };
            if first != again {
                error = "Mã khóa xác nhận không đúng";
            } else if set_code(&self.prefs, &first, &uid) {
                sheet.close();
                return true;
            } else {
                error = "Không lưu được mã khóa.";
            }
        }
    }
}

pub(super) fn created_text() -> String {
    "Đặt mã khóa thành công. Bạn có thể dùng phím tắt Ctrl + L để khóa Olaz.".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_wrong_codes_block_longer_each_time_even_after_a_restart() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("settings.json");
        let prefs = Prefs::open(Some(file.clone()));
        assert!(!has_code(&prefs) && verify(&prefs, "1234", 0) == Verdict::Wrong);
        assert!(set_code(&prefs, "1234", "7") && has_code(&prefs));
        assert!(!std::fs::read_to_string(&file).expect("written").contains("1234"));
        for _ in 0..5 {
            assert_eq!(verify(&prefs, "0000", 1000), Verdict::Wrong);
        }
        assert_eq!(verify(&prefs, "0000", 1000), Verdict::Blocked);
        // Not even the right code, nor after a restart.
        let prefs = Prefs::open(Some(file));
        assert_eq!(verify(&prefs, "1234", 2000), Verdict::Blocked);
        assert_eq!(blocked_ms(&prefs, 1000), Some(180_000));
        for _ in 0..5 {
            assert_eq!(verify(&prefs, "0000", 181_000), Verdict::Wrong);
        }
        assert_eq!(verify(&prefs, "0000", 181_000), Verdict::Blocked);
        assert_eq!(blocked_ms(&prefs, 181_000), Some(360_000));
        assert_eq!(verify(&prefs, "1234", 541_000), Verdict::Right);
        assert_eq!(blocked_ms(&prefs, 541_000), None);
        forget(&prefs);
        assert!(!has_code(&prefs));
        assert_eq!(clock(3_725_000), "01 : 02 : 05");
    }
}
