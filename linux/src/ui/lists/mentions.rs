//! "Nhắc bạn": the newest messages that @mention me or the whole group, or came as important or urgent.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::PoisonError;

use adw::prelude::*;
use gtk::glib;
use olaz_core::decode_db_stored;
use olaz_wire::ChatMessage;

use super::super::Ui;
use super::Instead;
use super::entries::Entry;
use crate::model::{Mailbox, Model};

const MOST: i64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Me,
    Group,
    Urgent,
    Important,
}

impl Why {
    fn of(m: &ChatMessage, me: &str) -> Self {
        match m.urgency {
            2 => Self::Urgent,
            1 => Self::Important,
            _ if m.mentions.iter().any(|x| x.uid == me) => Self::Me,
            _ => Self::Group,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Me => "Nhắc bạn",
            Self::Group => "Nhắc nhóm",
            Self::Urgent => "Khẩn cấp",
            Self::Important => "Quan trọng",
        }
    }
}

/// The icon of a kind and its colour class.
pub(super) fn sign(why: Why) -> (&'static str, &'static str) {
    match why {
        Why::Urgent => ("dialog-warning-symbolic", "urgent"),
        Why::Important => ("dialog-warning-symbolic", "important"),
        Why::Me | Why::Group => ("preferences-system-notifications-symbolic", "important"),
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::ui) struct Mention {
    pub(super) message: ChatMessage,
    pub(super) chat: String,
    pub(super) kind: Why,
}

const KINDS: [Why; 4] = [Why::Me, Why::Group, Why::Urgent, Why::Important];

pub(super) struct Mentions {
    pub(super) filter: gtk::DropDown,
    /// `None` until the store answered.
    items: RefCell<Option<Vec<Rc<Mention>>>>,
    /// The time of the newest message anywhere when the store was asked.
    asked: Cell<Option<i64>>,
}

impl Mentions {
    pub(super) fn new() -> Self {
        let titles: Vec<&str> = std::iter::once("Tất cả").chain(KINDS.iter().map(|k| k.title())).collect();
        let filter = gtk::DropDown::from_strings(&titles);
        filter.set_halign(gtk::Align::Start);
        filter.set_tooltip_text(Some("Lọc"));
        filter.update_property(&[gtk::accessible::Property::Label("Lọc")]);
        filter.set_visible(false);
        Self { filter, items: RefCell::default(), asked: Cell::new(None) }
    }
}

impl Ui {
    pub(super) fn connect_mentions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.lists.mentions.filter.connect_selected_notify(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.refresh_list();
                ui.lists.scroll_to_top();
            }
        });
    }

    /// The list is a query of the store: asked again each time it opens.
    pub(super) fn open_mentions(self: &Rc<Self>) {
        let here = self.mailbox.get() == Mailbox::Mentions;
        self.lists.mentions.filter.set_visible(here);
        self.lists.mentions.asked.set(None);
        self.refresh_mentions();
    }

    pub(super) fn refresh_mentions(self: &Rc<Self>) {
        if self.mailbox.get() != Mailbox::Mentions {
            return;
        }
        let newest = {
            let model = self.model.borrow();
            model.conversations.iter().filter_map(|c| c.preview.as_ref()?.date_ms).max().unwrap_or(0)
        };
        if self.lists.mentions.asked.replace(Some(newest)) == Some(newest) {
            return;
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let me = ui.model.borrow().my_uid();
            let found = match (&ui.engine, ui.store()) {
                (Some(engine), Some(store)) => {
                    let work = move || {
                        let rows = store.lock().unwrap_or_else(PoisonError::into_inner).mentioned_messages(&me, MOST);
                        rows.unwrap_or_default().iter().filter_map(decode_db_stored).collect::<Vec<_>>()
                    };
                    engine.ask(async { tokio::task::spawn_blocking(work).await.unwrap_or_default() }).await
                }
                (Some(_), None) => None,
                (None, _) => Some(demo_mentions(&ui.model.borrow())),
            };
            let items = {
                let model = ui.model.borrow();
                let me = model.my_uid();
                let seen = |m: &ChatMessage| model.flags.hidden_known && !model.flags.is_hidden(&m.conversation_id);
                let item = |message: ChatMessage| {
                    let chat = model.conversation(&message.conversation_id);
                    let chat = chat.map_or_else(|| "Nhóm".to_owned(), |c| c.name.clone());
                    Rc::new(Mention { chat, kind: Why::of(&message, &me), message })
                };
                found.unwrap_or_default().into_iter().filter(seen).map(item).collect()
            };
            ui.lists.mentions.items.replace(Some(items));
            ui.refresh_list();
        });
    }

    pub(super) fn mention_entries(&self, model: &Model) -> (Vec<Entry>, Option<Instead>) {
        let items = self.lists.mentions.items.borrow();
        let Some(items) = &*items else { return (Vec::new(), Some(Instead::Loading { stalled: false })) };
        // 0 is "Tất cả".
        let only = usize::try_from(self.lists.mentions.filter.selected()).ok().and_then(|at| at.checked_sub(1));
        let kind = only.and_then(|at| KINDS.get(at));
        let shown = items.iter().filter(|m| kind.is_none_or(|k| m.kind == *k));
        let shown = shown.filter(|m| !model.flags.is_hidden(&m.message.conversation_id));
        let shown: Vec<_> = shown.cloned().map(Entry::Mention).collect();
        let instead = shown.is_empty().then(|| Instead::Empty {
            icon: "preferences-system-notifications-symbolic",
            title: if items.is_empty() {
                "Chưa có tin nhắn nhắc đến bạn."
            } else {
                "Không tìm thấy kết quả."
            }
            .to_owned(),
            text: if items.is_empty() { "Vui lòng kiểm tra lại sau." } else { "" },
            unlocked: false,
            set_pin: false,
        });
        (shown, instead)
    }
}

/// What the store's query gives, from the demo's messages.
fn demo_mentions(model: &Model) -> Vec<ChatMessage> {
    let me = model.my_uid();
    let named = |m: &&ChatMessage| !m.is_mine && (m.urgency > 0 || m.mentions.iter().any(|x| x.is_all || x.uid == me));
    let mut found: Vec<ChatMessage> = model.windows.values().flatten().filter(named).cloned().collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.date_ms));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use olaz_wire::Mention as Named;

    #[test]
    fn urgency_comes_before_a_mention() {
        let mut m = crate::demo::message("g1", "1", ("2", "An"), 0, "@Tôi ơi");
        assert_eq!(Why::of(&m, "1"), Why::Group);
        m.mentions = vec![Named { uid: "1".into(), pos: 0, len: 4, is_all: false }];
        assert_eq!(Why::of(&m, "1"), Why::Me);
        m.urgency = 1;
        assert_eq!(Why::of(&m, "1"), Why::Important);
        m.urgency = 2;
        assert_eq!(Why::of(&m, "1"), Why::Urgent);
    }
}
