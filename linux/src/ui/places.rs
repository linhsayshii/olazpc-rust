//! The sidebar: mailboxes, storage, contacts, and the page each row opens. Rows and order of the Mac's `SidebarView`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::{Ui, rows};
use crate::model::Mailbox;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// The conversation list, filtered.
    Mail(Mailbox),
    /// The chat with myself.
    MyCloud,
    /// A page of [`Places::body`], added with [`Places::add_page`].
    Page(&'static str),
}

/// Icon, title, place. A row without a place is a heading.
const NAV: &[(&str, &str, Option<Place>)] = &[
    ("chat-message-new-symbolic", "Tin nhắn", Some(Place::Mail(Mailbox::Inbox))),
    ("folder-symbolic", "Khác", Some(Place::Mail(Mailbox::Other))),
    ("mail-unread-symbolic", "Chưa đọc", Some(Place::Mail(Mailbox::Unread))),
    ("dialog-question-symbolic", "Người lạ", Some(Place::Mail(Mailbox::Strangers))),
    ("preferences-system-notifications-symbolic", "Nhắc bạn", Some(Place::Mail(Mailbox::Mentions))),
    ("view-conceal-symbolic", "Trò chuyện ẩn", Some(Place::Mail(Mailbox::Hidden))),
    ("", "Lưu trữ", None),
    ("weather-overcast-symbolic", "Cloud của tôi", Some(Place::MyCloud)),
    ("drive-harddisk-symbolic", "zCloud", Some(Place::Page("zcloud"))),
    ("", "Danh bạ", None),
    ("avatar-default-symbolic", "Bạn bè", Some(Place::Page("friends"))),
    ("system-users-symbolic", "Nhóm và cộng đồng", Some(Place::Page("groups"))),
    ("contact-new-symbolic", "Lời mời kết bạn", Some(Place::Page("requests"))),
    ("mail-read-symbolic", "Lời mời vào nhóm", Some(Place::Page("invitations"))),
];

type Opened = Rc<dyn Fn()>;

pub(super) struct Places {
    pub(super) list: gtk::ListBox,
    /// "chats" (list, chat and panel) and one child for every page.
    pub(super) body: gtk::Stack,
    rows: Vec<(Place, gtk::ListBoxRow, gtk::Label)>,
    now: Cell<Place>,
    /// Runs each time a page comes on the screen.
    opened: RefCell<HashMap<&'static str, Opened>>,
}

pub(super) fn title(place: Place) -> &'static str {
    NAV.iter().find(|n| n.2 == Some(place)).map_or("", |n| n.1)
}

impl Places {
    pub(super) fn new() -> Self {
        let list = gtk::ListBox::builder().css_classes(["nav"]).vexpand(true).build();
        let mut rows = Vec::new();
        for (icon, title, place) in NAV {
            let Some(place) = place else {
                let heading = rows::label(title, &["section"]);
                let row = gtk::ListBoxRow::builder().child(&heading).selectable(false).activatable(false);
                list.append(&row.css_classes(["header"]).build());
                continue;
            };
            let count = gtk::Label::builder().css_classes(["count"]).visible(false).valign(gtk::Align::Center).build();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
            content.append(&gtk::Image::from_icon_name(icon));
            let name = rows::label(title, &[]);
            name.set_hexpand(true);
            content.append(&name);
            content.append(&count);
            let row = gtk::ListBoxRow::builder().child(&content).tooltip_text(*title).build();
            list.append(&row);
            rows.push((*place, row, count));
        }
        let body = gtk::Stack::builder().hexpand(true).build();
        let out = Self { list, body, rows, now: Cell::new(Place::Mail(Mailbox::Inbox)), opened: RefCell::default() };
        // Shown once the account is known to use it.
        out.show_row(Place::Mail(Mailbox::Hidden), false);
        out
    }

    /// A page beside the sidebar. `opened` runs every time the user comes to it: ask the server there, not at the start.
    pub(super) fn add_page(&self, name: &'static str, page: &impl IsA<gtk::Widget>, opened: impl Fn() + 'static) {
        self.body.add_named(page, Some(name));
        self.opened.borrow_mut().insert(name, Rc::new(opened));
    }

    /// The number beside a row; none for 0.
    pub(super) fn count(&self, place: Place, count: usize) {
        for (_, _, label) in self.rows.iter().filter(|r| r.0 == place) {
            label.set_label(&count.to_string());
            label.set_visible(count > 0);
        }
    }

    pub(super) fn show_row(&self, place: Place, visible: bool) {
        for (_, row, _) in self.rows.iter().filter(|r| r.0 == place) {
            row.set_visible(visible);
        }
    }

    /// The line of a row, to add something to it: icon, title, count.
    pub(super) fn content(&self, place: Place) -> Option<gtk::Box> {
        self.rows.iter().find(|r| r.0 == place).and_then(|r| r.1.child()).and_downcast()
    }

    pub(super) fn now(&self) -> Place {
        self.now.get()
    }

    /// Goes to a place as a click on its row does.
    pub(super) fn go(&self, place: Place) {
        self.list.select_row(self.rows.iter().find(|r| r.0 == place).map(|r| &r.1));
    }

    /// Leaves a page for the conversation list; stays in the mailbox that is open.
    pub(super) fn show_chats(&self) {
        if matches!(self.now.get(), Place::Page(_)) {
            self.go(Place::Mail(Mailbox::Inbox));
        }
    }
}

impl Ui {
    pub(super) fn connect_places(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.places.list.connect_row_selected(move |_, row| {
            let (Some(ui), Some(row)) = (weak.upgrade(), row) else { return };
            let Some(place) = ui.places.rows.iter().find(|r| r.1 == *row).map(|r| r.0) else { return };
            ui.arrive(place);
        });
        self.places.go(Place::Mail(Mailbox::Inbox));
    }

    fn arrive(self: &Rc<Self>, place: Place) {
        self.places.now.set(place);
        match place {
            Place::Mail(mailbox) => {
                self.mailbox.set(mailbox);
                self.places.body.set_visible_child_name("chats");
                self.arrive_in_list();
            }
            Place::MyCloud => {
                self.mailbox.set(Mailbox::Inbox);
                self.places.body.set_visible_child_name("chats");
                self.arrive_in_list();
                self.open_my_cloud();
            }
            Place::Page(name) => {
                self.places.body.set_visible_child_name(name);
                let opened = self.places.opened.borrow().get(name).cloned();
                if let Some(opened) = opened {
                    opened();
                }
            }
        }
        // Later: another chat may be opened right after this, and the one that was open is then not read.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(ui) = weak.upgrade() {
                ui.follow_front();
            }
        });
    }
}
