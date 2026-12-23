//! People who are not friends: the word above the "Người lạ" mailbox, the strip and the block in their chats, and the
//! list of blocked accounts.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use olaz_core::Command;
use olaz_core::messages::BlockedUserState;
use olaz_wire::normalize_contact_uid;

use super::super::info::Part;
use super::super::parts::{column, item, list, nothing, waiting};
use super::super::{Ui, rows};
use super::centred;

/// `None` until the server has told.
type BlockedList = Part<Option<Vec<BlockedUserState>>>;

pub(in crate::ui) struct Strangers {
    /// Above the conversation list while the mailbox of strangers is open.
    pub(in crate::ui) note: gtk::Box,
    strip: Part<Strip>,
    /// In the place of the text field.
    barred: Part<(String, String)>,
    blocked_list: RefCell<Option<Rc<BlockedList>>>,
    /// The chat the blocked list was asked for.
    asked: RefCell<Option<String>>,
}

/// The strip above the messages of a stranger.
#[derive(PartialEq)]
struct Strip {
    id: String,
    name: String,
    stand: Stand,
}

#[derive(Clone, Copy, PartialEq)]
enum Stand {
    /// They asked to be friends.
    Asked,
    /// I did, and wait.
    Waiting,
    Nothing,
}

impl Strangers {
    pub(super) fn new() -> Self {
        let note = gtk::Box::builder().spacing(9).css_classes(["people", "strangers-note"]).visible(false).build();
        let icon = gtk::Image::from_icon_name("dialog-question-symbolic");
        icon.set_valign(gtk::Align::Start);
        note.append(&icon);
        let text = column(2);
        text.append(&rows::label("Tin nhắn từ người lạ", &["name"]));
        for line in
            ["Người gửi chưa có trong danh bạ. Trả lời để chuyển vào Tin nhắn.", "Lưu ý rủi ro lừa đảo từ người lạ."]
        {
            let label = rows::label(line, &["small", "dim"]);
            label.set_wrap(true);
            label.set_width_chars(24);
            text.append(&label);
        }
        text.set_hexpand(true);
        note.append(&text);
        let (strip, barred) = (Part::new(), Part::new());
        for part in [&strip.root, &barred.root] {
            part.set_margin_top(0);
            part.add_css_class("people");
        }
        Self { note, strip, barred, blocked_list: RefCell::default(), asked: RefCell::default() }
    }
}

impl Ui {
    pub(super) fn connect_strangers(self: &Rc<Self>) {
        let strangers = &self.people.strangers;
        if let Some(pane) = self.lists.under.parent().and_downcast::<gtk::Box>() {
            pane.insert_child_after(&strangers.note, Some(&self.lists.under));
        }
        if let Some(over) = self.find.root.parent().and_downcast::<gtk::Box>() {
            over.insert_child_after(&strangers.strip.root, Some(&self.find.root));
            over.append(&strangers.barred.root);
        }
    }

    pub(in crate::ui) fn refresh_strangers(self: &Rc<Self>) {
        let strangers = &self.people.strangers;
        let open = self.selected.borrow().clone();
        let (strip, barred, unknown) = {
            let model = self.model.borrow();
            let chat = open.as_deref().and_then(|id| model.conversation(id)).filter(|c| !c.is_group);
            let chat = chat.filter(|c| model.session.self_conversation_id.as_deref() != Some(&c.id));
            let blocked = chat.and_then(|c| model.is_blocked(&c.id));
            let barred = chat.filter(|_| blocked == Some(true)).map(|c| (c.id.clone(), c.name.clone()));
            let strange = |id: &str| model.contacts.friends_loaded && !model.is_friend(id) && model.my_uid() != id;
            let among = |list: &[olaz_core::messages::FriendRequestEntry], id: &str| {
                list.iter().any(|r| normalize_contact_uid(&r.id) == normalize_contact_uid(id))
            };
            let strip = chat.filter(|c| barred.is_none() && strange(&c.id)).map(|c| Strip {
                id: c.id.clone(),
                name: c.name.clone(),
                stand: match () {
                    () if among(&model.contacts.received, &c.id) => Stand::Asked,
                    () if among(&model.contacts.sent, &c.id) => Stand::Waiting,
                    () => Stand::Nothing,
                },
            });
            (strip, barred, chat.is_some() && model.contacts.blocked_users.is_none())
        };
        // Once for each chat that is opened, until the server has told.
        if *strangers.asked.borrow() != open {
            strangers.asked.replace(open);
            if unknown {
                self.act(Command::LoadBlockedUsers);
            }
        }
        strangers.strip.show(strip, |into, strip| self.draw_strip(into, strip));
        let was = strangers.barred.root.is_visible() && strangers.barred.root.first_child().is_some();
        let now = barred.is_some();
        strangers.barred.show(barred, |into, (id, name)| {
            let bar = gtk::Box::builder().spacing(10).css_classes(["barred"]).build();
            bar.append(&gtk::Image::from_icon_name("action-unavailable-symbolic"));
            let text = rows::label("Bỏ chặn để gửi tin nhắn tới người này.", &["dim"]);
            text.set_wrap(true);
            text.set_width_chars(20);
            text.set_hexpand(true);
            bar.append(&text);
            let button = gtk::Button::builder().label("Bỏ chặn").css_classes(["pill-button", "main"]).build();
            button.set_valign(gtk::Align::Center);
            let (id, name) = (id.clone(), name.clone());
            self.on_click(&button, move |ui| ui.block(&id, &name, false));
            bar.append(&button);
            into.append(&bar);
        });
        if was != now
            && let Some(row) = self.composer_row()
        {
            row.set_visible(!now);
        }
    }

    /// The line with the text field, among the parts of the chat that stand one above another.
    fn composer_row(&self) -> Option<gtk::Widget> {
        let over = self.find.root.parent()?;
        let mut at: gtk::Widget = self.composer.clone().upcast();
        loop {
            let parent = at.parent()?;
            if parent == over {
                return Some(at);
            }
            at = parent;
        }
    }

    fn draw_strip(self: &Rc<Self>, into: &gtk::Box, strip: &Strip) {
        let bar = gtk::Box::builder().spacing(8).css_classes(["strip"]).build();
        bar.append(&gtk::Image::from_icon_name("dialog-question-symbolic"));
        let text = rows::label(
            match strip.stand {
                Stand::Asked => "Người này đã gửi lời mời kết bạn cho bạn.",
                Stand::Waiting => "Bạn đã gửi yêu cầu kết bạn và đang chờ người này đồng ý",
                Stand::Nothing => "Người này chưa có trong danh bạ. Lưu ý rủi ro lừa đảo từ người lạ.",
            },
            &["small"],
        );
        text.set_wrap(true);
        text.set_width_chars(20);
        text.set_hexpand(true);
        bar.append(&text);
        let button = |title: &str, main: bool| {
            let button = gtk::Button::builder().label(title).css_classes(["pill-button"]).build();
            button.set_valign(gtk::Align::Center);
            if main {
                button.add_css_class("main");
            }
            bar.append(&button);
            button
        };
        let id = strip.id.clone();
        match strip.stand {
            Stand::Asked => {
                let uid = id.clone();
                self.on_click(&button("Từ chối", false), move |ui| {
                    ui.answer(&uid, Command::DeclineFriendRequest { uid: uid.clone() });
                });
                self.on_click(&button("Đồng ý", true), move |ui| {
                    ui.answer(&id, Command::AcceptFriendRequest { uid: id.clone() });
                });
            }
            Stand::Waiting => {}
            Stand::Nothing => self.on_click(&button("Kết bạn", true), move |ui| ui.befriend(&id)),
        }
        let (id, name) = (strip.id.clone(), strip.name.clone());
        let (uid, who) = (id.clone(), name.clone());
        let items = vec![
            item("Chặn tin nhắn", move |ui| ui.block(&id, &name, true)),
            item("Báo xấu", move |ui| ui.report(&uid, &who)),
        ];
        let more = self.menu(&gtk::Image::from_icon_name("view-more-symbolic"), "Tùy chọn khác", items);
        more.set_valign(gtk::Align::Center);
        more.add_css_class("dots");
        bar.append(&more);
        into.append(&bar);
    }

    // MARK: Blocked accounts

    /// "Tài khoản đã chặn".
    pub(super) fn show_blocked(self: &Rc<Self>) {
        let part = Rc::new(Part::new());
        part.root.set_margin_top(4);
        let content = column(0);
        content.add_css_class("people");
        content.append(&part.root);
        content.set_margin_start(14);
        content.set_margin_end(14);
        content.set_margin_bottom(14);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&content).build();
        let dialog = Self::sheet("Tài khoản đã chặn", 380, 440, &scroll);
        self.people.strangers.blocked_list.replace(Some(part));
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.people.strangers.blocked_list.replace(None);
            }
        });
        self.refresh_blocked();
        dialog.present(Some(&self.window));
        self.act(Command::LoadBlockedUsers);
    }

    pub(super) fn refresh_blocked(self: &Rc<Self>) {
        let Some(part) = self.people.strangers.blocked_list.borrow().clone() else { return };
        let blocked = self.model.borrow().contacts.blocked_users.clone();
        part.show(Some(blocked), |into, blocked| {
            let Some(blocked) = blocked else {
                into.append(&waiting());
                return into.append(&centred("Đang tải…", &["dim"]));
            };
            let list = list(into);
            if blocked.is_empty() {
                list.append(&nothing("Bạn chưa chặn tài khoản nào."));
            }
            for user in blocked {
                let row = gtk::Box::builder().spacing(10).css_classes(["asking"]).build();
                row.append(&rows::avatar(user.avatar.as_deref(), &user.name, 34, &self.images));
                let name = rows::label(&user.name, &["name"]);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                name.set_hexpand(true);
                row.append(&name);
                let button = gtk::Button::builder().label("Bỏ chặn").css_classes(["pill-button"]).build();
                button.set_valign(gtk::Align::Center);
                let (id, who) = (user.id.clone(), user.name.clone());
                self.on_click(&button, move |ui| ui.block(&id, &who, false));
                row.append(&button);
                list.append(&row);
            }
        });
    }
}
