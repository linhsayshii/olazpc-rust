//! Choosing several messages, the bar under them, and what the core asks before or offers after a deletion.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use olaz_core::Command;
use olaz_wire::{Availability, ChatMessage, Kind, Status};

use super::icon_button;
use crate::demo;
use crate::model::MessageRow;
use crate::ui::Ui;
use crate::ui::rows::label;

const LIMIT: usize = 100;
const DAY: i64 = 86_400_000;

pub(super) struct Selection {
    chosen: RefCell<Option<Chosen>>,
    bar: gtk::Box,
    count: gtk::Label,
    share: gtk::Button,
    recall: gtk::Button,
    delete: gtk::Button,
    /// What is under the messages otherwise: the answer bar, the tray, the composer.
    foot: gtk::Box,
    undo: gtk::Revealer,
    undo_text: gtk::Label,
    undo_button: gtk::Button,
    /// How often the core had ended a selection when this one was looked at last.
    ended: Cell<u64>,
    /// The question of the core that is on the screen.
    asking: Cell<Option<u64>>,
}

#[derive(Default)]
struct Chosen {
    chat: String,
    ids: Vec<String>,
    /// Where a click with Shift counts from.
    anchor: Option<String>,
}

impl Default for Selection {
    fn default() -> Self {
        let bar = gtk::Box::builder().spacing(8).css_classes(["tray", "select-bar"]).visible(false).build();
        let count = label("", &["small"]);
        count.set_hexpand(true);
        count.set_wrap(true);
        count.set_width_chars(20);
        bar.append(&count);
        let button = |title: &str| {
            let out = gtk::Button::builder().label(title).css_classes(["bar-button"]).build();
            out.set_valign(gtk::Align::Center);
            out
        };
        let undo_text = label("", &[]);
        undo_text.set_hexpand(true);
        Self {
            chosen: RefCell::default(),
            bar,
            count,
            share: button("Chia sẻ"),
            recall: button("Thu hồi"),
            delete: button("Xóa"),
            foot: gtk::Box::new(gtk::Orientation::Vertical, 0),
            undo: gtk::Revealer::new(),
            undo_text,
            undo_button: button("Khôi phục"),
            ended: Cell::new(0),
            asking: Cell::new(None),
        }
    }
}

/// What can be chosen together with others.
pub(in crate::ui) fn selectable(m: &ChatMessage) -> bool {
    !matches!(m.kind, Kind::System | Kind::Notice { .. } | Kind::Poll(_) | Kind::Ecard(_) | Kind::BankCard { .. })
        && m.status != Status::Sending
}

/// The ids chosen after a click on `id`. `Err`: more than the limit.
fn choose(all: &[&str], old: &[String], anchor: Option<&str>, id: &str, range: bool) -> Result<Vec<String>, ()> {
    let place = |id: &str| all.iter().position(|x| *x == id);
    let mut out = old.to_vec();
    match (range.then(|| anchor.and_then(place)).flatten(), place(id)) {
        (Some(a), Some(b)) => {
            for id in &all[a.min(b)..=a.max(b)] {
                if !out.iter().any(|x| x == id) {
                    out.push((*id).to_owned());
                }
            }
        }
        _ if out.iter().any(|x| x == id) => out.retain(|x| x != id),
        _ => out.push(id.to_owned()),
    }
    if out.len() > LIMIT { Err(()) } else { Ok(out) }
}

impl Ui {
    /// For what the core answers with a change of its state. The demo does it at once.
    pub(in crate::ui) fn tell(self: &Rc<Self>, command: Command) {
        match &self.engine {
            Some(engine) => engine.core.send(command),
            None => {
                demo::act(&mut self.model.borrow_mut(), command);
                self.refresh();
            }
        }
    }

    pub(super) fn connect_selection(self: &Rc<Self>) {
        let s = &self.cards.selection;
        let Some(over) = self.reply_bar.root.parent().and_downcast::<gtk::Box>() else { return };
        let mut next = Some(self.reply_bar.root.clone().upcast::<gtk::Widget>());
        while let Some(child) = next {
            next = child.next_sibling();
            over.remove(&child);
            s.foot.append(&child);
        }
        let line = gtk::Box::builder().spacing(8).css_classes(["tray", "undo-bar"]).build();
        line.append(&s.undo_text);
        line.append(&s.undo_button);
        let now = icon_button("window-close-symbolic", "Xóa ngay");
        now.add_css_class("flat");
        line.append(&now);
        s.undo.set_child(Some(&line));
        over.append(&s.undo);
        // Two boxes: `ui/people` hides the outer one in the chat of someone who is blocked.
        let below = gtk::Box::new(gtk::Orientation::Vertical, 0);
        below.append(&s.foot);
        over.append(&below);
        for button in [&s.share, &s.recall, &s.delete] {
            s.bar.append(button);
        }
        s.delete.add_css_class("danger");
        let cancel = gtk::Button::builder().label("Hủy").css_classes(["bar-button"]).valign(gtk::Align::Center).build();
        s.bar.append(&cancel);
        below.append(&s.bar);

        self.on_click(&s.undo_button, |ui| ui.tell(Command::UndoDelete));
        self.on_click(&now, |ui| ui.tell(Command::DismissDeleteUndo));
        self.on_click(&cancel, |ui| ui.end_selection());
        self.on_click(&s.share, |ui| {
            let messages = ui.chosen();
            if !messages.is_empty() {
                ui.tell(Command::ForwardSelection { messages });
            }
        });
        self.on_click(&s.recall, |ui| {
            let (conv_id, msg_ids) = ui.chosen_ids();
            ui.tell(Command::RecallMany { conv_id, msg_ids, confirm: true, now_ms: crate::now_ms() });
        });
        self.on_click(&s.delete, |ui| {
            let (conv_id, msg_ids) = ui.chosen_ids();
            ui.tell(Command::DeleteMany { conv_id, msg_ids, confirm: true, now_ms: crate::now_ms() });
        });

        let click = gtk::GestureClick::new();
        // Before the links, photos and texts of the row.
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |click, _, x, y| {
            let Some(ui) = weak.upgrade().filter(|ui| ui.cards.selection.chosen.borrow().is_some()) else { return };
            click.set_state(gtk::EventSequenceState::Claimed);
            let id = ui.message_at(x, y);
            if let Some(id) = id {
                ui.toggle(&id, click.current_event_state().contains(gdk::ModifierType::SHIFT_MASK));
            }
        });
        self.message_view.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let ui = weak.upgrade().filter(|ui| key == gdk::Key::Escape && ui.window.visible_dialog().is_none());
            if let Some(ui) = ui.filter(|ui| ui.cards.selection.chosen.borrow().is_some()) {
                ui.end_selection();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    pub(in crate::ui) fn start_selection(self: &Rc<Self>, m: &ChatMessage) {
        let first = selectable(m).then(|| m.id.clone());
        self.cards.selection.chosen.replace(Some(Chosen {
            chat: m.conversation_id.clone(),
            ids: first.iter().cloned().collect(),
            anchor: first,
        }));
        self.cards.selection.ended.set(self.model.borrow().selections_ended);
        self.refresh_chat();
        self.refresh_selection();
        self.cards.selection.share.grab_focus();
    }

    pub(super) fn end_selection(self: &Rc<Self>) {
        if self.cards.selection.chosen.take().is_some() {
            self.refresh_chat();
            self.refresh_selection();
            self.composer.grab_focus();
        }
    }

    fn toggle(self: &Rc<Self>, id: &str, range: bool) {
        let done = {
            let shown = self.shown_messages.borrow();
            let all: Vec<&str> =
                shown.iter().filter(|r| selectable(&r.message)).map(|r| r.message.id.as_str()).collect();
            let mut chosen = self.cards.selection.chosen.borrow_mut();
            let Some(chosen) = chosen.as_mut().filter(|_| all.contains(&id)) else { return };
            choose(&all, &chosen.ids, chosen.anchor.as_deref(), id, range).map(|ids| {
                chosen.ids = ids;
                chosen.anchor = Some(id.to_owned());
            })
        };
        if done.is_err() {
            return self.show_toast(&format!("Bạn chỉ có thể chọn tối đa {LIMIT} tin nhắn"));
        }
        self.refresh_chat();
        self.refresh_selection();
    }

    /// In the order of the chat.
    fn chosen(&self) -> Vec<ChatMessage> {
        let chosen = self.cards.selection.chosen.borrow();
        let Some(chosen) = &*chosen else { return Vec::new() };
        let shown = self.shown_messages.borrow();
        shown.iter().filter(|r| chosen.ids.contains(&r.message.id)).map(|r| r.message.clone()).collect()
    }

    fn chosen_ids(&self) -> (String, Vec<String>) {
        let messages = self.chosen();
        let chat = messages.first().map(|m| m.conversation_id.clone()).unwrap_or_default();
        (chat, messages.into_iter().map(|m| m.id).collect())
    }

    pub(super) fn dress_selection(&self, rows: &mut [MessageRow]) {
        let chosen = self.cards.selection.chosen.borrow();
        let Some(chosen) =
            chosen.as_ref().filter(|c| rows.first().is_some_and(|r| r.message.conversation_id == c.chat))
        else {
            return;
        };
        let chosen: std::collections::HashSet<&str> = chosen.ids.iter().map(String::as_str).collect();
        for row in rows {
            row.extra.selected = Some(chosen.contains(row.message.id.as_str()));
        }
    }

    pub(super) fn refresh_selection(self: &Rc<Self>) {
        let s = &self.cards.selection;
        let ended = self.model.borrow().selections_ended;
        let left = s.chosen.borrow().as_ref().is_some_and(|c| Some(&c.chat) != self.selected.borrow().as_ref());
        if s.ended.replace(ended) != ended || left {
            // The chat is drawn again by the refresh this is part of, or by the next one.
            self.end_selection();
        }
        let messages = self.chosen();
        let gone = s.chosen.borrow().as_ref().is_some_and(|c| !c.ids.is_empty() && messages.is_empty());
        if gone {
            // Everything that was chosen has been deleted.
            self.end_selection();
        }
        let on = s.chosen.borrow().is_some();
        s.bar.set_visible(on);
        s.foot.set_visible(!on);
        if !on {
            return;
        }
        s.count.set_label(&match messages.len() {
            0 => "Bạn có thể chia sẻ, lưu hoặc xóa các tin nhắn đã chọn. Gợi ý: bấm giữ SHIFT để chọn nhiều tin nhắn liên tiếp."
                .to_owned(),
            n => format!("Đã chọn: {n}"),
        });
        let any = !messages.is_empty();
        s.share.set_sensitive(any && messages.iter().all(|m| m.menu.forward == Availability::Available));
        s.delete.set_sensitive(any);
        let since = crate::now_ms() - DAY;
        s.recall.set_visible(
            any && messages.iter().all(|m| m.is_mine && m.menu.recall && m.kind != Kind::Recalled && m.date_ms > since),
        );
    }

    /// A question of the core about messages of this chat ("Thu hồi", "Xóa", a full list of pins).
    pub(super) fn refresh_confirm(self: &Rc<Self>) {
        let ask = self.model.borrow().message_confirm.clone();
        let ask = ask.filter(|c| Some(&c.conv_id) == self.selected.borrow().as_ref());
        let Some(ask) = ask else { return self.cards.selection.asking.set(None) };
        if self.cards.selection.asking.replace(Some(ask.id)) == Some(ask.id) {
            return;
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let dialog = adw::AlertDialog::new(Some(&ask.title), Some(&ask.message));
            dialog.add_responses(&[("cancel", "Hủy"), ("yes", &ask.ok)]);
            let look =
                if ask.destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested };
            dialog.set_response_appearance("yes", look);
            dialog.set_default_response(Some(if ask.destructive { "cancel" } else { "yes" }));
            dialog.set_close_response("cancel");
            let ok = dialog.choose_future(Some(&ui.window)).await == "yes";
            ui.composer.grab_focus();
            // Another question may have taken its place meanwhile.
            if ui.cards.selection.asking.get() == Some(ask.id) {
                ui.tell(Command::AnswerMessageConfirm { ok, now_ms: crate::now_ms() });
                if ok {
                    ui.end_selection();
                }
            }
        });
    }

    /// "1 tin nhắn đã xóa · Khôi phục (4s)" while the core still waits.
    pub(super) fn refresh_undo(self: &Rc<Self>) {
        let undo = self.model.borrow().delete_undo.clone();
        let open = self.selected.borrow().clone();
        let undo = undo.filter(|u| Some(&u.conv_id) == open.as_ref() && u.deadline_ms > crate::now_ms());
        let s = &self.cards.selection;
        let was = s.undo.reveals_child();
        s.undo.set_reveal_child(undo.is_some());
        s.undo.set_visible(undo.is_some() || was);
        let Some(undo) = undo else { return };
        let left = (undo.deadline_ms - crate::now_ms() + 999) / 1000;
        s.undo_text.set_label(&format!("{} tin nhắn đã xóa", undo.count));
        s.undo_button.set_label(&format!("Khôi phục ({})", left.max(0)));
        if !was {
            let weak = Rc::downgrade(self);
            glib::timeout_add_seconds_local(1, move || {
                let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
                ui.refresh_undo();
                if ui.cards.selection.undo.reveals_child() {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_chooses_everything_between() {
        let all = ["a", "b", "c", "d"];
        let old = vec!["b".to_owned()];
        assert_eq!(choose(&all, &old, Some("b"), "d", true).unwrap(), ["b", "c", "d"]);
        assert_eq!(choose(&all, &old, Some("b"), "a", true).unwrap(), ["b", "a"]);
        assert_eq!(choose(&all, &old, Some("b"), "b", false).unwrap(), [""; 0]);
        // The anchor was deleted: a plain click.
        assert_eq!(choose(&all, &old, Some("x"), "d", true).unwrap(), ["b", "d"]);
        let many: Vec<String> = (0..=LIMIT).map(|i| i.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(choose(&many, &["0".to_owned()], Some("0"), "100", true).is_err());
        assert_eq!(choose(&many, &["0".to_owned()], Some("0"), "99", true).unwrap().len(), LIMIT);
    }
}
