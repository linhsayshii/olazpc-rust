//! Search inside the open chat, and jumping to a message (a match, or the one a reply quotes).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::message_matches_search_query;
use olaz_wire::ChatMessage;

use super::{Ui, icon_button, rows};

/// The bar over the messages.
pub struct Find {
    pub root: gtk::Revealer,
    entry: gtk::SearchEntry,
    busy: gtk::Spinner,
    count: gtk::Label,
    older: gtk::Button,
    newer: gtk::Button,
    close: gtk::Button,
    /// Newest first.
    matches: RefCell<Vec<ChatMessage>>,
    at: Cell<usize>,
    /// What `matches` answers.
    asked: RefCell<String>,
}

impl Find {
    pub fn new() -> Self {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Tìm tin nhắn trong cuộc trò chuyện")
            .search_delay(150)
            .hexpand(true)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Tìm tin nhắn trong cuộc trò chuyện")]);
        let busy = gtk::Spinner::new();
        let count = rows::label("", &["dim"]);
        let older = icon_button("go-up-symbolic", "Tin nhắn cũ hơn (↑)");
        let newer = icon_button("go-down-symbolic", "Tin nhắn mới hơn (↓)");
        let close = icon_button("window-close-symbolic", "Đóng tìm kiếm (Esc)");
        let bar = gtk::Box::builder().spacing(6).css_classes(["find"]).build();
        bar.append(&entry);
        bar.append(&busy);
        bar.append(&count);
        for button in [&older, &newer, &close] {
            button.add_css_class("flat");
            bar.append(button);
        }
        let root = gtk::Revealer::builder().child(&bar).build();
        let (matches, at, asked) = Default::default();
        Self { root, entry, busy, count, older, newer, close, matches, at, asked }
    }

    fn show(&self, busy: bool) {
        let all = self.matches.borrow().len();
        self.busy.set_spinning(busy);
        self.busy.set_visible(busy);
        self.count.set_label(&match all {
            _ if busy || self.asked.borrow().is_empty() => String::new(),
            0 => "Không tìm thấy".to_owned(),
            _ => format!("{} / {all}", self.at.get() + 1),
        });
        self.older.set_sensitive(all > 0);
        self.newer.set_sensitive(all > 0);
    }
}

/// The place `by` steps from `at`, going round at both ends.
fn turn(at: usize, by: isize, len: usize) -> usize {
    at.checked_add_signed(by).map_or(len.saturating_sub(1), |at| if at < len { at } else { 0 })
}

impl Ui {
    pub(super) fn add_find_actions(self: &Rc<Self>) {
        // Ctrl+F always leads to the field; the button also closes the bar.
        for (name, toggles) in [("find", false), ("toggle-find", true)] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                let Some(ui) = weak.upgrade().filter(|ui| ui.selected.borrow().is_some()) else { return };
                if toggles && ui.find.root.reveals_child() {
                    return ui.close_find();
                }
                ui.find.show(false);
                ui.find.root.set_reveal_child(true);
                ui.find.entry.grab_focus();
            });
            self.window.add_action(&action);
        }
        if let Some(app) = self.window.application() {
            app.set_accels_for_action("win.find", &["<Control>f"]);
        }

        let on = |run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(ui) = weak.upgrade() {
                    run(&ui);
                }
            }
        };
        let (older, newer, close) = (on(|ui| ui.step(1)), on(|ui| ui.step(-1)), on(|ui| ui.close_find()));
        self.find.older.connect_clicked(move |_| older());
        self.find.newer.connect_clicked(move |_| newer());
        self.find.close.connect_clicked(move |_| close());
        let (search, close) = (on(Self::search), on(|ui| ui.close_find()));
        self.find.entry.connect_search_changed(move |_| search());
        self.find.entry.connect_stop_search(move |_| close());
        // Enter goes to the next older match, or searches at once what was only just typed.
        let enter =
            on(|ui| if ui.find.entry.text().trim() == *ui.find.asked.borrow() { ui.step(1) } else { ui.search() });
        self.find.entry.connect_activate(move |_| enter());
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (older, newer) = (on(|ui| ui.step(1)), on(|ui| ui.step(-1)));
        keys.connect_key_pressed(move |_, key, _, _| {
            match key {
                gdk::Key::Up => older(),
                gdk::Key::Down => newer(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.find.entry.add_controller(keys);
    }

    pub(super) fn close_find(self: &Rc<Self>) {
        let find = &self.find;
        find.root.set_reveal_child(false);
        find.entry.set_text("");
        find.asked.take();
        find.matches.take();
        find.at.set(0);
        self.jump.take();
        self.highlight(None);
        self.composer.grab_focus();
    }

    fn search(self: &Rc<Self>) {
        let query = self.find.entry.text().trim().to_owned();
        // Clearing the field on closing calls this once more.
        if *self.find.asked.borrow() == query {
            return;
        }
        self.find.asked.replace(query.clone());
        self.find.matches.take();
        self.find.at.set(0);
        let Some(chat) = self.selected.borrow().clone().filter(|_| !query.is_empty()) else {
            self.find.show(false);
            return self.highlight(None);
        };
        self.find.show(true);
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => engine.core.search_messages(chat.clone(), query.clone(), 100).await.0,
                None => ui.model.borrow().windows.get(&chat).map_or_else(Vec::new, |all| {
                    all.iter().rev().filter(|m| message_matches_search_query(m, &query)).cloned().collect()
                }),
            };
            // Something else was typed, or the bar was closed.
            if *ui.find.asked.borrow() != query || *ui.selected.borrow() != Some(chat) {
                return;
            }
            let first = found.first().cloned();
            ui.find.matches.replace(found);
            ui.find.show(false);
            match first {
                Some(m) => ui.jump_to(m),
                None => ui.highlight(None),
            }
        });
    }

    fn step(self: &Rc<Self>, by: isize) {
        let next = {
            let matches = self.find.matches.borrow();
            let at = turn(self.find.at.get(), by, matches.len());
            self.find.at.set(at);
            matches.get(at).cloned()
        };
        self.find.show(false);
        if let Some(m) = next {
            self.jump_to(m);
        }
    }

    pub(super) fn jump_to(self: &Rc<Self>, m: ChatMessage) {
        let (id, chat) = (m.id.clone(), m.conversation_id.clone());
        self.set_at_end(false);
        self.highlight(Some(id.clone()));
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let ready = match &ui.engine {
                Some(engine) => engine.core.ensure_message_loaded(chat.clone(), m).await.0,
                None => true,
            };
            if ready && *ui.selected.borrow() == Some(chat) && ui.model.borrow().highlighted.as_ref() == Some(&id) {
                ui.scroll_to_message(id);
            }
        });
    }

    /// A click on a quote: finds the message it answers, however old, and flashes it.
    pub(super) fn jump_to_quoted(self: &Rc<Self>, m: ChatMessage) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let chat = m.conversation_id.clone();
            let id = match &ui.engine {
                Some(engine) => engine.core.load_quoted_message(chat.clone(), m).await.0,
                None => m.quote.map(|q| q.msg_id).filter(|id| !id.is_empty()),
            };
            if *ui.selected.borrow() != Some(chat) {
                return;
            }
            let Some(id) = id else { return ui.show_toast("Không tìm thấy tin nhắn gốc.") };
            ui.set_at_end(false);
            ui.highlight(Some(id.clone()));
            ui.scroll_to_message(id.clone());
            ui.end_flash(id, 1600);
        });
    }

    /// Takes the mark off a message after a while, unless another one has it by then or the search shows it.
    pub(super) fn end_flash(self: &Rc<Self>, id: String, after_ms: u64) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(after_ms), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.find.root.reveals_child() && ui.model.borrow().highlighted.as_ref() == Some(&id) {
                ui.highlight(None);
            }
        });
    }

    pub(super) fn highlight(self: &Rc<Self>, id: Option<String>) {
        if self.model.borrow().highlighted != id {
            self.model.borrow_mut().highlighted = id;
            self.refresh_chat();
        }
    }

    fn scroll_to_message(self: &Rc<Self>, id: String) {
        self.jump.replace(Some(id));
        self.finish_jump();
    }

    /// The core's answer can come before the rows it loaded: the jump then waits for them.
    pub(super) fn finish_jump(self: &Rc<Self>) {
        let at = {
            let (jump, shown) = (self.jump.borrow(), self.shown_messages.borrow());
            jump.as_ref().and_then(|id| shown.iter().position(|r| r.message.id == *id))
        };
        let Some(at) = at.and_then(|at| u32::try_from(at).ok()) else { return };
        self.jump.take();
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            // The list only scrolls until a row is just inside; its neighbours come first, so that it is not at the edge.
            let last = ui.messages.n_items().saturating_sub(1);
            for at in [(at + 3).min(last), at.saturating_sub(3), at.min(last)] {
                ui.message_view.scroll_to(at, gtk::ListScrollFlags::NONE, None);
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
            // Nothing moved when the message was on the screen already.
            ui.check_at_end();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::turn;

    #[test]
    fn matches_go_round() {
        assert_eq!([turn(0, 1, 3), turn(2, 1, 3), turn(0, -1, 3), turn(2, -1, 3)], [1, 0, 2, 1]);
        assert_eq!([turn(0, 1, 1), turn(0, -1, 1), turn(0, 1, 0), turn(0, -1, 0)], [0; 4]);
    }
}
