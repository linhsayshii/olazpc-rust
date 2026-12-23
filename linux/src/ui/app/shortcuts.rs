//! The keys of the Mac's menus (`App/Commands.swift`), with Ctrl for ⌘ and Alt for ⌥, and the sheet that lists them.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use crate::ui::{Ui, parts, rows};

/// A title, and its keys: what it does, the action, or the key itself.
type Group = (&'static str, &'static [(&'static str, &'static str, &'static str)]);

/// Every key of the app by group. The keys come from the action; the last column stands in for what is not an action.
const LIST: &[Group] = &[
    (
        "Olaz",
        &[
            ("Đi tới cuộc trò chuyện…", "win.quick-switch", ""),
            ("Tạo nhóm…", "win.new-group(@as [])", ""),
            ("Cài đặt", "win.settings", ""),
            ("Khóa màn hình", "win.lock", ""),
            ("Phím tắt", "win.shortcuts", ""),
            ("Đóng cửa sổ, vẫn nhận tin", "window.close", ""),
            ("Thoát Olaz", "app.quit", ""),
        ],
    ),
    (
        "Đi tới",
        &[
            ("Tìm kiếm", "win.search-chats", ""),
            ("Tin nhắn", "win.go-1", ""),
            ("Khác", "win.go-2", ""),
            ("Chưa đọc", "win.go-3", ""),
            ("Người lạ", "win.go-4", ""),
            ("Danh bạ", "win.go-5", ""),
            ("zCloud", "win.go-6", ""),
            ("Nhắc bạn", "win.go-7", ""),
            ("Ẩn hoặc hiện thanh bên", "win.toggle-sidebar", ""),
        ],
    ),
    (
        "Hội thoại",
        &[
            ("Gửi", "", "Return"),
            ("Xuống dòng", "", "<Shift>Return"),
            ("Trả lời tin nhắn cuối", "win.reply-last", ""),
            ("Tìm tin nhắn trong cuộc trò chuyện", "win.find", ""),
            ("Ẩn hoặc hiện thông tin", "win.info", ""),
            ("Ghim hoặc bỏ ghim hội thoại", "win.toggle-pin", ""),
            ("Đánh dấu là đã đọc hoặc chưa đọc", "win.toggle-read", ""),
        ],
    ),
];

impl Ui {
    pub(super) fn connect_shortcuts(self: &Rc<Self>) {
        self.add_action("settings", &["<Control>comma"], |ui| ui.open_settings(None));
        self.add_action("sign-out", &[], |ui| ui.ask_sign_out(&ui.window));
        self.add_action("phone-sync", &[], |ui| ui.start_sync());
        self.add_action("shortcuts", &["<Control>question", "F1"], |ui| ui.show_shortcuts());
        self.add_action("tour", &[], |ui| ui.start_tour());
        self.add_action("new-qr", &["<Control><Shift>r"], |ui| ui.new_qr());
        self.add_action("toggle-sidebar", &["<Control><Alt>s", "F9"], |ui| {
            ui.sidebar.set_visible(!ui.sidebar.is_visible());
        });
        self.add_action("reply-last", &["<Control>r"], |ui| ui.reply_to_last());
        self.add_action("lock", &["<Control>l"], |ui| ui.lock_or_create());
        let Some(app) = self.window.application() else { return };
        app.set_accels_for_action("window.close", &["<Control>w"]);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
        let quit = gio::SimpleAction::new("quit", None);
        let weak = app.downgrade();
        quit.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
        });
        app.add_action(&quit);
    }

    fn reply_to_last(self: &Rc<Self>) {
        let last = self.shown_messages.borrow().iter().rev().map(|r| &r.message).find(|m| can_answer(m)).cloned();
        if last.is_some() {
            self.set_reply(last);
            self.composer.grab_focus();
        }
    }

    fn show_shortcuts(self: &Rc<Self>) {
        let Some(app) = self.window.application() else { return };
        let page = parts::column(6);
        page.add_css_class("prefs");
        for (title, keys) in LIST {
            let list = parts::section(&page, title, None);
            for (title, action, fixed) in *keys {
                let set = if action.is_empty() { Vec::new() } else { app.accels_for_action(action) };
                // Of a part that is not there, or not in this account.
                let Some(key) = set.first().map(|k| k.as_str()).or(Some(*fixed)).filter(|k| !k.is_empty()) else {
                    continue;
                };
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.add_css_class("setting");
                let name = rows::label(title, &[]);
                name.set_hexpand(true);
                row.append(&name);
                row.append(&gtk::ShortcutLabel::new(key));
                list.append(&row);
            }
        }
        Self::sheet("Phím tắt", 460, 640, &parts::scrolled(&page)).present(Some(&self.window));
    }
}

fn can_answer(m: &olaz_wire::ChatMessage) -> bool {
    crate::model::is_bubble(m) && !matches!(m.kind, olaz_wire::Kind::Recalled)
}
