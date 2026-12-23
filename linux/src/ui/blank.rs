//! What a chat shows in place of its messages (loading, or none here yet), and while files are dragged over it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use super::parts::column;

pub(super) struct Blank {
    pub root: adw::Bin,
    /// Loading, or the name in the text; nothing is drawn twice.
    shown: RefCell<Option<String>>,
    empty: Rc<Cell<bool>>,
    pub drop: adw::Bin,
    drop_text: gtk::Label,
}

impl Blank {
    pub fn new() -> Self {
        let drop_text = gtk::Label::builder().css_classes(["title"]).wrap(true).width_chars(20).build();
        drop_text.set_justify(gtk::Justification::Center);
        let inside = column(8);
        inside.set_valign(gtk::Align::Center);
        inside.append(&gtk::Image::builder().icon_name("document-send-symbolic").pixel_size(32).build());
        inside.append(&drop_text);
        inside.append(&gtk::Label::builder().label("Ảnh, video hoặc tài liệu").css_classes(["small", "dim"]).build());
        let drop = adw::Bin::builder().child(&inside).css_classes(["drop-here"]).visible(false);
        // The drop goes to the chat below.
        let drop = drop.can_target(false).build();
        let root = adw::Bin::builder().visible(false).build();
        Self { root, shown: RefCell::default(), empty: Rc::default(), drop, drop_text }
    }

    /// `messages`: how many there are, `None` while they are read.
    pub fn refresh(&self, name: &str, messages: Option<usize>) {
        self.drop_text.set_label(&format!("Thả để gửi vào {name}"));
        let empty = messages.is_none_or(|n| n == 0);
        if !empty {
            self.empty.set(false);
            return self.root.set_visible(false);
        }
        let now = messages.map_or_else(String::new, |_| name.to_owned());
        if self.shown.replace(Some(now.clone())) != Some(now) {
            self.root.set_child(Some(&if messages.is_none() { loading() } else { nothing_here(name) }));
        }
        if !self.empty.replace(true) {
            // Every chat is empty for a moment, until the store has answered.
            let (empty, root) = (Rc::clone(&self.empty), self.root.clone());
            glib::timeout_add_local_once(Duration::from_millis(400), move || root.set_visible(empty.get()));
        }
    }
}

fn loading() -> gtk::Widget {
    let out = column(10);
    out.set_valign(gtk::Align::Center);
    out.append(&super::parts::waiting());
    out.append(&gtk::Label::builder().label("Đang tải tin nhắn…").css_classes(["dim"]).build());
    out.upcast()
}

fn nothing_here(name: &str) -> gtk::Widget {
    let sync = gtk::Button::builder().label("Đồng bộ tin nhắn").action_name("win.phone-sync");
    let sync = sync.halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
    let text =
        format!("Tin nhắn cũ nằm trên điện thoại của bạn. Đồng bộ để xem lịch sử trò chuyện với {name} trên máy tính.");
    adw::StatusPage::builder()
        .icon_name("chat-message-new-symbolic")
        .title("Chưa có tin nhắn")
        .description(glib::markup_escape_text(&text))
        .child(&sync)
        .css_classes(["compact"])
        .build()
        .upcast()
}
