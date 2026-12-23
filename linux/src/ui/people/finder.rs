//! "Thêm bạn": someone by phone number, and the request to them.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use olaz_core::Command;
use olaz_core::messages::{ContactSearchState, ContactSearchStatus, FoundUserEntry};

use super::super::parts::{column, waiting};
use super::super::{Ui, rows};
use super::{centred, clear};

pub(super) struct Finder {
    pub(super) dialog: adw::Dialog,
    answer: gtk::Box,
    drawn: RefCell<Option<ContactSearchState>>,
}

impl Ui {
    pub(super) fn find_friend(self: &Rc<Self>) {
        if self.people.finder.borrow().is_some() {
            return;
        }
        let content = column(10);
        content.add_css_class("people");
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let country = gtk::Label::builder().label("+84").css_classes(["chip"]).valign(gtk::Align::Center).build();
        let phone = gtk::Entry::builder()
            .placeholder_text("Số điện thoại")
            .input_purpose(gtk::InputPurpose::Phone)
            .max_length(20)
            .hexpand(true)
            .build();
        phone.update_property(&[gtk::accessible::Property::Label("Số điện thoại")]);
        let find =
            gtk::Button::builder().label("Tìm kiếm").css_classes(["pill-button", "main"]).sensitive(false).build();
        line.append(&country);
        line.append(&phone);
        line.append(&find);
        content.append(&line);
        let hint = rows::label("Nhập số điện thoại Việt Nam, hoặc số quốc tế bắt đầu bằng +", &["small", "dim"]);
        hint.set_wrap(true);
        hint.set_width_chars(30);
        content.append(&hint);
        let answer = column(4);
        answer.set_vexpand(true);
        content.append(&answer);
        let dialog = Self::sheet("Thêm bạn", 400, 520, &content);

        let button = find.clone();
        phone.connect_changed(move |phone| {
            let text = phone.text();
            country.set_visible(!text.trim().starts_with('+'));
            button.set_sensitive(!text.trim().is_empty());
        });
        let press = find.clone();
        phone.connect_activate(move |_| {
            press.emit_clicked();
        });
        let field = phone.downgrade();
        self.on_click(&find, move |ui| {
            let phone = field.upgrade().map(|f| f.text().trim().to_owned()).unwrap_or_default();
            if !phone.is_empty() {
                ui.act(Command::FindFriendByPhone { phone });
            }
        });
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.people.finder.replace(None);
                ui.act(Command::ResetFriendSearch);
            }
        });
        let finder = Finder { dialog: dialog.clone(), answer, drawn: RefCell::default() };
        self.people.finder.replace(Some(Rc::new(finder)));
        dialog.present(Some(&self.window));
        phone.grab_focus();
    }

    pub(super) fn refresh_finder(self: &Rc<Self>) {
        let Some(finder) = self.people.finder.borrow().clone() else { return };
        let search = self.model.borrow().contacts.search.clone();
        if finder.drawn.borrow().as_ref() == Some(&search) {
            return;
        }
        finder.drawn.replace(Some(search.clone()));
        clear(&finder.answer);
        let into = &finder.answer;
        match (search.status, &search.user) {
            (ContactSearchStatus::Searching, _) => {
                into.append(&waiting());
                into.append(&centred("Đang tìm…", &["dim"]));
            }
            (ContactSearchStatus::Error, _) => {
                into.append(&centred("Không tìm thấy", &["big-name"]));
                into.append(&centred(search.error.as_deref().unwrap_or_default(), &["dim"]));
            }
            (ContactSearchStatus::Found, Some(user)) => self.draw_found(into, user),
            _ => {}
        }
    }

    fn draw_found(self: &Rc<Self>, into: &gtk::Box, user: &FoundUserEntry) {
        into.append(&self.face_button(Some(&user.id), user.avatar.as_deref(), &user.name, 76));
        into.append(&centred(&user.name, &["big-name"]));
        if !user.zalo_name.is_empty() && user.zalo_name != user.name {
            into.append(&centred(&user.zalo_name, &["small", "dim"]));
        }
        if !user.bio.is_empty() {
            into.append(&centred(&user.bio, &["small", "dim"]));
        }
        let said = match () {
            () if user.is_self => "Đây là tài khoản của bạn.",
            () if user.is_friend => "Đã là bạn bè.",
            () if user.requesting => "Người này đã gửi lời mời kết bạn cho bạn. Hãy chấp nhận ở mục “Lời mời kết bạn”.",
            () if user.requested => "Bạn đã gửi lời mời kết bạn. Đang chờ người này chấp nhận.",
            () => "",
        };
        if !user.is_self {
            let talk = gtk::Button::builder().label("Nhắn tin").css_classes(["pill-button"]).halign(gtk::Align::Center);
            let talk = talk.margin_top(6).margin_bottom(6).build();
            let (id, name, avatar) = (user.id.clone(), user.name.clone(), user.avatar.clone());
            self.on_click(&talk, move |ui| ui.chat_as(&id, &name, avatar.clone()));
            into.append(&talk);
        }
        if !said.is_empty() {
            return into.append(&centred(said, &["dim"]));
        }
        let max = usize::try_from(user.max_message.clamp(1, 500)).unwrap_or(150);
        let uid = user.id.clone();
        into.append(&self.greeting(&user.default_message, max, async move |ui, text| {
            ui.request_friendship(uid.clone(), text).await
        }));
    }
}
