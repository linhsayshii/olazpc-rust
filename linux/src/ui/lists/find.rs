//! Search over every chat: names, a phone number on Zalo, the text of all messages.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use olaz_core::messages::ContactSearchState;
use olaz_core::{Command, decode_db_stored, message_matches_search_query};
use olaz_store::{Store, message_search_fields, search_snippet};
use olaz_wire::ChatMessage;

use super::super::Ui;
use super::Instead;
use super::entries::{Entry, Hit, chat_row};
use crate::model::{Mailbox, Model};

/// Messages asked for at a time ("Xem thêm" asks for as many again).
const PAGE: usize = 100;

/// The text it is for, the messages, whether there are more.
type Answer = (String, Vec<Rc<Hit>>, bool);

pub(super) struct Found {
    hits: RefCell<Option<Answer>>,
    limit: Cell<usize>,
    /// Goes up with each change of the text: a slower answer to an older one is dropped.
    turn: Arc<AtomicU64>,
    /// The number that was asked for on Zalo.
    phone: RefCell<Option<String>>,
}

impl Default for Found {
    fn default() -> Self {
        Self { hits: RefCell::default(), limit: Cell::new(PAGE), turn: Arc::default(), phone: RefCell::default() }
    }
}

/// A message and the pieces of its text around the words that were looked for.
type Match = (ChatMessage, Vec<(String, bool)>);

/// The number to look up on Zalo: 9 to 15 digits with spaces, dots, dashes or brackets between them.
fn phone(text: &str) -> Option<String> {
    let mut out = String::new();
    for (at, ch) in text.trim().chars().enumerate() {
        match ch {
            '0'..='9' => out.push(ch),
            '+' if at == 0 => out.push(ch),
            ' ' | '.' | '-' | '(' | ')' => {}
            _ => return None,
        }
    }
    let digits = out.trim_start_matches('+').len();
    (9..=15).contains(&digits).then_some(out)
}

/// The FFI's `search_all_messages`. Reads one index file beside the store, never the store under its lock.
fn search(store: &Mutex<Store>, query: &str, hidden: &[String], limit: usize, late: impl Fn() -> bool) -> Vec<Match> {
    let index = store.lock().unwrap_or_else(PoisonError::into_inner).search_index();
    let rows = index.with(|index| {
        if late() {
            return Ok(Vec::new());
        }
        index.catch_up()?;
        index.search(query, hidden, limit, &late)
    });
    let rows = rows.unwrap_or_else(|_| {
        eprintln!("olaz: the search over all messages failed");
        None
    });
    let matches = rows.unwrap_or_default().into_iter().filter_map(|row| {
        let message = decode_db_stored(&row)?;
        let snippet = search_snippet(&message_search_fields(&message)?, query);
        Some((message, snippet))
    });
    matches.collect()
}

impl Ui {
    pub(super) fn connect_find(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.lists.find.limit.set(PAGE);
                ui.look_up();
                ui.refresh_labels();
            }
        });
        // The index of an old account is built once, before the first search needs it.
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(5, move || {
            let Some(store) = weak.upgrade().and_then(|ui| ui.store()) else { return };
            std::thread::spawn(move || {
                let index = store.lock().unwrap_or_else(PoisonError::into_inner).search_index();
                let _ = index.with(olaz_store::SearchIndex::catch_up);
            });
        });
    }

    /// Everything that hangs on the text of the search field.
    fn look_up(self: &Rc<Self>) {
        let query = self.search.text().trim().to_owned();
        let turn = self.lists.find.turn.fetch_add(1, Ordering::Relaxed) + 1;
        if query.is_empty() {
            self.lists.find.hits.take();
        }
        self.refresh_list();
        self.lists.scroll_to_top();
        self.look_up_phone(&query);
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            ui.search_pin(&query).await;
            if query.is_empty() {
                return;
            }
            glib::timeout_future(Duration::from_millis(100)).await;
            if ui.lists.find.turn.load(Ordering::Relaxed) == turn {
                ui.look_up_messages(query, turn).await;
            }
        });
    }

    async fn look_up_messages(self: &Rc<Self>, query: String, turn: u64) {
        let limit = self.lists.find.limit.get();
        let (known, hidden) = {
            let model = self.model.borrow();
            (model.flags.hidden_known, hidden_ids(&model))
        };
        if !known {
            return;
        }
        let found = match &self.engine {
            Some(engine) => {
                let (Some(store), text) = (self.store(), query.clone()) else { return };
                let now = Arc::clone(&self.lists.find.turn);
                let late = move || now.load(Ordering::Relaxed) != turn;
                // One more than is shown tells whether there are others.
                let work = move || search(&store, &text, &hidden, limit + 1, late);
                let found = engine.ask(async { tokio::task::spawn_blocking(work).await.unwrap_or_default() }).await;
                found.unwrap_or_default()
            }
            None => {
                let model = self.model.borrow();
                let all = model.windows.iter().filter(|(id, _)| !hidden.contains(id)).flat_map(|(_, w)| w);
                let mut found: Vec<Match> = all
                    .filter(|m| message_matches_search_query(m, &query))
                    .filter_map(|m| Some((m.clone(), search_snippet(&message_search_fields(m)?, &query))))
                    .collect();
                found.sort_by_key(|(m, _)| std::cmp::Reverse(m.date_ms));
                found
            }
        };
        if self.lists.find.turn.load(Ordering::Relaxed) != turn {
            return;
        }
        let more = found.len() > limit;
        let hits = {
            let model = self.model.borrow();
            let hit = |(message, snippet): Match| {
                let id = message.conversation_id.as_str();
                let (chat, myself) = (model.conversation(id).cloned(), model.self_chat() == Some(id));
                Rc::new(Hit { chat, myself, message, snippet })
            };
            found.into_iter().take(limit).map(hit).collect()
        };
        self.lists.find.hits.replace(Some((query, hits, more)));
        self.refresh_list();
    }

    pub(super) fn more_hits(self: &Rc<Self>) {
        let find = &self.lists.find;
        find.limit.set(find.limit.get() + PAGE);
        let turn = find.turn.fetch_add(1, Ordering::Relaxed) + 1;
        let (ui, query) = (Rc::clone(self), self.search.text().trim().to_owned());
        glib::spawn_future_local(async move { ui.look_up_messages(query, turn).await });
    }

    fn look_up_phone(self: &Rc<Self>, query: &str) {
        let new = phone(query);
        let old = self.lists.find.phone.replace(new.clone());
        if old == new {
            return;
        }
        // "Thêm bạn" uses the same answer: only what was asked here is taken back.
        if old.is_some() {
            self.act(Command::ResetFriendSearch);
        }
        let Some(phone) = new else { return };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_millis(400)).await;
            if ui.lists.find.phone.borrow().as_ref() == Some(&phone) {
                ui.act(Command::FindFriendByPhone { phone });
            }
        });
    }

    /// The lines of a search: people and groups by name, then messages.
    pub(super) fn found_entries(&self, model: &Model, query: &str, now: i64) -> (Vec<Entry>, Option<Instead>) {
        let mut out = Vec::new();
        if let Some(phone) = phone(query) {
            out.push(Entry::Section("Tìm bạn qua số điện thoại:".to_owned()));
            let asked = self.lists.find.phone.borrow().as_ref() == Some(&phone);
            let found = if asked { model.contacts.search.clone() } else { ContactSearchState::default() };
            out.push(Entry::Phone(phone, Rc::new(found)));
        }
        let by_pin = self.lists.hidden.matches.borrow();
        let by_pin = by_pin.iter().filter_map(|id| model.conversation(id)).cloned();
        let chats: Vec<_> = by_pin.chain(model.listing(Mailbox::Inbox, query)).collect();
        if !chats.is_empty() {
            out.push(Entry::Section("Cuộc trò chuyện".to_owned()));
            out.extend(chats.into_iter().map(|c| Entry::Chat(chat_row(model, c, now))));
        }
        let hits = self.lists.find.hits.borrow();
        let answered = hits.as_ref().is_some_and(|(asked, ..)| asked == query);
        // The last answer stays until the next one is there.
        if let Some((_, hits, more)) = hits.as_ref().filter(|(_, hits, _)| !hits.is_empty()) {
            out.push(Entry::Section(format!("Tin nhắn ({}{})", hits.len(), if *more { "+" } else { "" })));
            out.extend(hits.iter().filter(|h| !model.is_locked(&h.message.conversation_id)).cloned().map(Entry::Hit));
            if *more {
                out.push(Entry::More);
            }
        }
        let instead = match out.is_empty() {
            false => None,
            true if !answered => Some(Instead::Searching),
            true => Some(Instead::Empty {
                icon: "edit-find-symbolic",
                title: format!("Không có kết quả cho “{query}”"),
                text: if model.flags.hidden_enabled {
                    "Thử tìm theo tên, hoặc nhập mã PIN để xem trò chuyện ẩn."
                } else {
                    "Thử tìm theo tên người hoặc nhóm."
                },
                unlocked: false,
                set_pin: false,
            }),
        };
        (out, instead)
    }

    /// A click on a mailbox ends the search and any label.
    pub(in crate::ui) fn arrive_in_list(self: &Rc<Self>) {
        self.search.set_text("");
        self.lists.label.take();
        self.refresh_list();
        self.refresh_labels();
        self.lists.scroll_to_top();
        self.open_mentions();
    }
}

/// Hidden chats are left out of every search, unlocked or not.
pub(super) fn hidden_ids(model: &Model) -> Vec<String> {
    model
        .conversations
        .iter()
        .map(|c| &c.id)
        .chain(&model.flags.hidden_ids)
        .filter(|id| model.flags.is_hidden(id))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use olaz_core::to_db_stored;

    #[test]
    fn phone_numbers() {
        assert_eq!(phone(" 0912 345-678").as_deref(), Some("0912345678"));
        assert_eq!(phone("+84 (91) 234.5678").as_deref(), Some("+84912345678"));
        assert_eq!(
            [phone("1234"), phone("0912345678a"), phone("09+12345678"), phone("1234567890123456")],
            [None, None, None, None]
        );
    }

    #[test]
    fn finds_words_in_every_chat_but_the_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().join("history.sqlite3")).unwrap();
        let mut messages = Vec::new();
        for (chat, text) in [("5", "Họp nhóm lúc tám giờ"), ("g7", "hop khong"), ("9", "họp kín")] {
            let m = crate::demo::message(chat, &format!("10{chat}"), ("5", "An"), 1_700_000_000_000, text);
            messages.push(to_db_stored(&olaz_wire::encode_chat_message(&m, "").unwrap()));
        }
        store.save_messages(&messages).unwrap();
        let store = Mutex::new(store);
        let hits = search(&store, "họp", &["9".to_owned()], 10, || false);
        assert!(!hits.is_empty() && hits.iter().all(|(m, _)| m.conversation_id != "9"));
        assert!(hits.iter().any(|(m, s)| m.conversation_id == "5" && s.iter().any(|(t, on)| *on && t == "Họp")));
        assert!(search(&store, "họp", &[], 10, || true).is_empty());
    }
}
