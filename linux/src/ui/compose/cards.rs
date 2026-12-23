//! Contact cards: mine ("Gửi danh thiếp") and a friend's.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::composer::{ComposerOutcome, MyCardInfo};
use olaz_wire::{ContactCard, Kind};

use super::super::parts::{self, Choice, column, waiting};
use super::super::{Ui, rows};

impl Ui {
    pub(super) fn send_my_card(self: &Rc<Self>) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let ui = Rc::clone(self);
        let content = column(14);
        content.add_css_class("sheet");
        content.append(&waiting());
        let dialog = Self::sheet("Gửi danh thiếp", 380, -1, &content);
        dialog.present(Some(&self.window));
        glib::spawn_future_local(async move {
            let card = match &ui.engine {
                Some(engine) => engine.core.request_my_card().await,
                None => Some(crate::demo::my_card()),
            };
            while let Some(child) = content.first_child() {
                content.remove(&child);
            }
            let Some(card) = card else {
                let text = "Chưa đọc được hồ sơ của bạn từ Zalo. Hãy thử lại sau giây lát.";
                return content.append(&wrapped(text, &["dim"]));
            };
            ui.draw_my_card(&content, &dialog, id, &card);
        });
    }

    fn draw_my_card(self: &Rc<Self>, content: &gtk::Box, dialog: &adw::Dialog, id: String, card: &MyCardInfo) {
        let preview = gtk::Box::builder().spacing(12).css_classes(["card-preview"]).build();
        let name = if card.name.is_empty() { "Tài khoản của bạn" } else { &card.name };
        preview.append(&rows::avatar(card.avatar.as_deref(), name, 48, &self.images));
        let text = column(2);
        text.set_valign(gtk::Align::Center);
        text.append(&rows::label(name, &["name"]));
        let detail = rows::label("", &["small", "dim"]);
        text.append(&detail);
        preview.append(&text);
        content.append(&preview);
        let line = gtk::Box::builder().spacing(10).build();
        let label = rows::label("Gửi kèm số điện thoại", &[]);
        label.set_hexpand(true);
        line.append(&label);
        let phone = gtk::Switch::builder().valign(gtk::Align::Center).sensitive(!card.phone.is_empty()).build();
        phone.update_property(&[gtk::accessible::Property::Label("Gửi kèm số điện thoại")]);
        line.append(&phone);
        content.append(&line);
        let number = card.phone.clone();
        let show = move |on: bool| detail.set_label(if on { &number } else { "Danh thiếp Zalo" });
        show(false);
        phone.connect_active_notify(move |phone| show(phone.is_active()));
        phone.set_active(card.with_phone && !card.phone.is_empty());
        let to = self.model.borrow().conversation(&id).map(|c| c.name.clone()).unwrap_or_default();
        content.append(&wrapped(&format!("Danh thiếp của bạn sẽ được gửi tới {to}."), &["small", "dim"]));
        let error = wrapped("", &["small", "danger"]);
        error.set_visible(false);
        content.append(&error);
        let foot = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let (cancel, send) = (gtk::Button::with_label("Hủy"), gtk::Button::with_label("Gửi"));
        send.add_css_class("suggested-action");
        foot.append(&cancel);
        foot.append(&send);
        content.append(&foot);
        let weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let (weak, button, my) = (dialog.downgrade(), send.clone(), card.clone());
        self.on_click(&send, move |ui| {
            let (ui, weak, button, id) = (Rc::clone(ui), weak.clone(), button.clone(), id.clone());
            let (with_phone, error, my) = (phone.is_active(), error.clone(), my.clone());
            glib::spawn_future_local(async move {
                button.set_sensitive(false);
                let command = |client_id| Command::SendMyCard {
                    conv_id: id.clone(),
                    with_phone,
                    client_id: Some(client_id),
                    now_ms: crate::now_ms(),
                    is_e2ee: None,
                };
                let phone = if with_phone { my.phone } else { String::new() };
                let outcome = ui.deliver_card(&id, command, (my.uid, my.name, phone)).await;
                button.set_sensitive(true);
                match outcome {
                    ComposerOutcome::Failed(why) => {
                        error.set_label(&why);
                        return error.set_visible(true);
                    }
                    ComposerOutcome::Pending(why) => ui.show_toast(&why),
                    ComposerOutcome::Done | ComposerOutcome::Cancelled => {}
                }
                if let Some(dialog) = weak.upgrade() {
                    dialog.close();
                }
            });
        });
    }

    async fn deliver_card(
        self: &Rc<Self>,
        id: &str,
        command: impl FnOnce(i64) -> Command,
        (uid, name, phone): (String, String, String),
    ) -> ComposerOutcome {
        if let Some(engine) = &self.engine {
            return engine.core.request_composer_outcome(command(engine.client.next_client_id())).await;
        }
        let card = ContactCard {
            name,
            uid,
            avatar: None,
            phone,
            qr: None,
            oa_link: String::new(),
            is_official_account: false,
        };
        self.demo_sent(id, |sent| sent.kind = Kind::ContactCard(card));
        ComposerOutcome::Done
    }

    /// The Mac shares a friend from the friend's profile; here the "+" menu does it too.
    pub(super) fn send_friend_card(self: &Rc<Self>) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let friends: Vec<Choice> = {
            let model = self.model.borrow();
            let choice = |f: &olaz_core::messages::FriendEntry| Choice {
                id: f.id.clone(),
                name: f.name.clone(),
                avatar: f.avatar.clone(),
            };
            model.contacts.friends.iter().map(choice).collect()
        };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let ask = parts::Pick {
                title: "Gửi danh thiếp",
                search: "Tìm bạn bè",
                hint: "Chọn bạn bè để gửi danh thiếp",
                empty: "Chưa có bạn bè nào",
                yes: "Gửi",
                limit: 10,
            };
            let Some(picked) = ui.pick(ask, friends.clone()).await else { return };
            for friend in friends.into_iter().filter(|f| picked.contains(&f.id)) {
                let command = |client_id| Command::SendContactCard {
                    conv_id: id.clone(),
                    contact_uid: friend.id.clone(),
                    name: friend.name.clone(),
                    avatar: friend.avatar.clone(),
                    client_id: Some(client_id),
                    now_ms: crate::now_ms(),
                    is_e2ee: None,
                };
                let shown = (friend.id.clone(), friend.name.clone(), String::new());
                if let ComposerOutcome::Failed(why) | ComposerOutcome::Pending(why) =
                    ui.deliver_card(&id, command, shown).await
                {
                    return ui.show_toast(&why);
                }
            }
            ui.composer.grab_focus();
        });
    }
}

pub(super) fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = rows::label(text, classes);
    label.set_wrap(true);
    label.set_width_chars(30);
    label
}
