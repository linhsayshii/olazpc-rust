//! What is pinned in the open chat: a bar over the messages, and its list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use olaz_core::Command;
use olaz_core::pins::PinnedItem;

use super::icon_button;
use super::media::cover;
use crate::ui::Ui;
use crate::ui::parts::{column, link_button};
use crate::ui::rows::label;

const NOT_LOADED: &str = "Tin nhắn đã ghim chưa được tải. Kéo lên để xem tin nhắn cũ hơn.";

/// A line of the menu: its title and what it does.
type Item = (String, Box<dyn Fn(&Rc<Ui>)>);

#[derive(Default)]
pub(super) struct PinBar {
    root: gtk::Box,
    /// The chat, whether pins can be changed there, and the pins, newest first.
    shown: RefCell<(String, bool, Vec<PinnedItem>)>,
    /// The pin the bar shows.
    at: Cell<usize>,
}

fn line(pin: &PinnedItem) -> String {
    let title = if pin.title.trim().is_empty() { pin.label() } else { pin.title.trim() };
    if pin.sender.is_empty() { title.to_owned() } else { format!("{}: {title}", pin.sender) }
}

fn heading(pin: &PinnedItem, at: usize, count: usize) -> String {
    match (pin.kind.as_str(), count) {
        ("message", 2..) => format!("Tin nhắn đã ghim #{}", count - at),
        ("message", _) => "Tin nhắn đã ghim".to_owned(),
        _ => pin.label().to_owned(),
    }
}

impl Ui {
    pub(super) fn connect_pins(self: &Rc<Self>) {
        let bar = &self.cards.pins.root;
        bar.add_css_class("pin-bar");
        bar.set_visible(false);
        // The marks inside grow to its height, not beyond.
        bar.set_vexpand(false);
        if let Some(over) = self.find.root.parent().and_downcast::<gtk::Box>() {
            over.insert_child_after(bar, Some(&self.find.root));
        }
    }

    pub(super) fn refresh_pins(self: &Rc<Self>) {
        let now = {
            let model = self.model.borrow();
            let open = self.selected.borrow().clone().unwrap_or_default();
            let list = model.pins.lists.get(&open);
            (open, list.is_some_and(|l| l.can_pin), list.map(|l| l.items.clone()).unwrap_or_default())
        };
        let bar = &self.cards.pins;
        if *bar.shown.borrow() == now {
            return;
        }
        let newest = now.2.first().map(|p| p.ref_id.clone());
        let same = bar.shown.borrow().0 == now.0 && bar.shown.borrow().2.first().map(|p| p.ref_id.clone()) == newest;
        bar.shown.replace(now);
        // A new pin is shown first.
        bar.at.set(if same { bar.at.get().min(bar.shown.borrow().2.len().saturating_sub(1)) } else { 0 });
        self.draw_pins();
    }

    fn draw_pins(self: &Rc<Self>) {
        let bar = &self.cards.pins;
        while let Some(child) = bar.root.first_child() {
            bar.root.remove(&child);
        }
        let (chat, can_change, pins) = bar.shown.borrow().clone();
        let (at, count) = (bar.at.get(), pins.len());
        bar.root.set_visible(count > 0);
        let Some(pin) = pins.get(at) else { return };
        let content = gtk::Box::builder().spacing(10).hexpand(true).build();
        if count > 1 {
            // One mark for each pin, the newest at the bottom like the chat itself.
            let marks = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
            marks.set_width_request(3);
            for i in (0..count).rev().skip(count.saturating_sub(12).min(count - 1 - at)).take(12) {
                let mark = gtk::Box::builder().vexpand(true).css_classes(["mark"]).build();
                if i == at {
                    mark.add_css_class("on");
                }
                marks.append(&mark);
            }
            content.append(&marks);
        } else {
            content.append(&super::icon("view-pin-symbolic", 15, &["accent-text"]));
        }
        if pin.thumbnail.is_some() {
            let picture = cover(pin.thumbnail.as_deref(), 32, 32, &self.paint());
            picture.set_valign(gtk::Align::Center);
            content.append(&picture);
        }
        let lines = column(0);
        lines.set_hexpand(true);
        lines.set_valign(gtk::Align::Center);
        for (text, classes) in [(heading(pin, at, count), ["small", "accent-text"]), (line(pin), ["small", ""])] {
            let one = label(&text, &classes[..if classes[1].is_empty() { 1 } else { 2 }]);
            one.set_ellipsize(pango::EllipsizeMode::End);
            one.set_single_line_mode(true);
            lines.append(&one);
        }
        content.append(&lines);
        let open = gtk::Button::builder().child(&content).css_classes(["bare"]).hexpand(true).build();
        open.set_focus_on_click(false);
        open.set_tooltip_text(Some(if pin.kind == "message" { "Xem tin nhắn" } else { "Xem" }));
        let one = pin.clone();
        self.on_click(&open, move |ui| {
            ui.open_pin(&one);
            // The next click shows the one before.
            ui.cards.pins.at.set((at + 1) % count);
            ui.draw_pins();
        });
        bar.root.append(&open);
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let (weak, one, button, id) = (Rc::downgrade(self), pin.clone(), open.downgrade(), chat.clone());
        click.connect_pressed(move |_, _, _, _| {
            if let (Some(ui), Some(button)) = (weak.upgrade(), button.upgrade()) {
                ui.pin_menu(&button, &id, &one, can_change, count);
            }
        });
        open.add_controller(click);
        if count > 1 {
            let list = icon_button("view-list-symbolic", &format!("Danh sách ghim ({count})"));
            list.add_css_class("flat");
            let button = list.downgrade();
            self.on_click(&list, move |ui| {
                if let Some(button) = button.upgrade() {
                    ui.pin_list(button.upcast_ref());
                }
            });
            bar.root.append(&list);
        } else if can_change {
            let remove = icon_button("window-close-symbolic", "Bỏ ghim");
            remove.add_css_class("flat");
            let topic = pin.ref_id.clone();
            self.on_click(&remove, move |ui| ui.unpin(&chat, &topic));
            bar.root.append(&remove);
        }
    }

    fn unpin(self: &Rc<Self>, chat: &str, topic: &str) {
        self.tell(Command::RequestUnpin { conv_id: chat.to_owned(), topic_ref: topic.to_owned() });
    }

    fn pin_menu(self: &Rc<Self>, at: &gtk::Button, chat: &str, pin: &PinnedItem, can_change: bool, count: usize) {
        let one = pin.clone();
        let title = if pin.kind == "message" { "Xem tin nhắn" } else { "Xem" };
        let mut items: Vec<Item> = vec![(title.to_owned(), Box::new(move |ui| ui.open_pin(&one)))];
        if count > 1 {
            let at = at.downgrade();
            let list = move |ui: &Rc<Self>| {
                if let Some(at) = at.upgrade() {
                    ui.pin_list(at.upcast_ref());
                }
            };
            items.push((format!("Danh sách ghim ({count})"), Box::new(list)));
        }
        if can_change {
            let (chat, topic) = (chat.to_owned(), pin.ref_id.clone());
            items.push(("Bỏ ghim".to_owned(), Box::new(move |ui| ui.unpin(&chat, &topic))));
        }
        let content = column(0);
        let popover = super::seen::popover(at, &content, &self.canvas);
        for (title, run) in items {
            let one = gtk::Button::builder().child(&label(&title, &[])).css_classes(["flat"]).build();
            let popover = popover.downgrade();
            self.on_click(&one, move |ui| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                run(ui);
            });
            content.append(&one);
        }
    }

    fn pin_list(self: &Rc<Self>, at: &gtk::Widget) {
        let (chat, can_change, pins) = self.cards.pins.shown.borrow().clone();
        let content = column(2);
        content.set_width_request(330);
        let title = label(&format!("Danh sách ghim ({})", pins.len()), &["name", "pin-title"]);
        content.append(&title);
        let rows = column(0);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(330)
            .child(&rows)
            .build();
        content.append(&scroll);
        let popover = super::seen::popover(at, &content, &self.canvas);
        for pin in pins {
            let line = gtk::Box::builder().spacing(8).css_classes(["pin-row"]).build();
            let lines = column(1);
            lines.set_hexpand(true);
            let title = if pin.title.trim().is_empty() { pin.label() } else { &pin.title };
            let by = format!("{} của {}", pin.label(), pin.sender);
            for (text, class) in [(title, "name"), (if pin.sender.is_empty() { pin.label() } else { &by }, "dim")] {
                let one = label(text, &["small", class]);
                one.set_ellipsize(pango::EllipsizeMode::End);
                one.set_single_line_mode(true);
                lines.append(&one);
            }
            let open = gtk::Button::builder().child(&lines).css_classes(["bare"]).hexpand(true).build();
            let (one, list) = (pin.clone(), popover.downgrade());
            self.on_click(&open, move |ui| {
                if let Some(list) = list.upgrade() {
                    list.popdown();
                }
                ui.open_pin(&one);
            });
            line.append(&open);
            if can_change {
                let remove = link_button("Bỏ ghim");
                let (chat, topic, list) = (chat.clone(), pin.ref_id.clone(), popover.downgrade());
                self.on_click(&remove, move |ui| {
                    if let Some(list) = list.upgrade() {
                        list.popdown();
                    }
                    ui.unpin(&chat, &topic);
                });
                line.append(&remove);
            }
            rows.append(&line);
        }
    }

    /// Goes to a pinned message, or opens the poll or the reminder.
    fn open_pin(self: &Rc<Self>, pin: &PinnedItem) {
        let chat = self.cards.pins.shown.borrow().0.clone();
        // "group:topic:<poll>"
        let own = pin.ref_id.rsplit(':').next().unwrap_or_default().to_owned();
        match pin.kind.as_str() {
            "message" => {}
            "poll" if self.window.lookup_action("poll").is_some() => {
                let _ = WidgetExt::activate_action(&self.window, "win.poll", Some(&own.to_variant()));
                return;
            }
            "reminder" if self.window.lookup_action("reminder").is_some() => {
                let _ = WidgetExt::activate_action(&self.window, "win.reminder", Some(&own.to_variant()));
                return;
            }
            _ => return self.show_toast(if pin.title.is_empty() { pin.label() } else { &pin.title }),
        }
        let shown = self.shown_messages.borrow();
        let here = shown.iter().find(|r| pin.matches_message(&r.message)).map(|r| r.message.id.clone());
        drop(shown);
        if let Some(id) = here {
            return self.go_to(id);
        }
        let Some(engine) = &self.engine else { return self.show_toast(NOT_LOADED) };
        let (core, topic, weak) = (std::sync::Arc::clone(&engine.core), pin.ref_id.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let found = core.load_pinned_message(chat.clone(), topic).await;
            let Some(ui) = weak.upgrade().filter(|ui| *ui.selected.borrow() == Some(chat)) else { return };
            match found {
                Some(id) => ui.go_to(id),
                None => ui.show_toast(NOT_LOADED),
            }
        });
    }

    /// Scrolls to a message and marks it for a moment.
    fn go_to(self: &Rc<Self>, id: String) {
        self.set_at_end(false);
        self.highlight(Some(id.clone()));
        self.jump.replace(Some(id));
        self.finish_jump();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(1600), move || {
            if let Some(ui) = weak.upgrade().filter(|ui| !ui.find.root.reveals_child()) {
                ui.highlight(None);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_pin_has_the_highest_number() {
        let pin = |kind: &str, sender: &str, title: &str| PinnedItem {
            ref_id: "g:1".into(),
            kind: kind.into(),
            title: title.into(),
            sender: sender.into(),
            thumbnail: None,
            msg_id: "1".into(),
            cli_msg_id: String::new(),
        };
        let one = pin("message", "Lan", " xin chào ");
        assert_eq!((heading(&one, 0, 3).as_str(), line(&one).as_str()), ("Tin nhắn đã ghim #3", "Lan: xin chào"));
        assert_eq!(heading(&one, 0, 1), "Tin nhắn đã ghim");
        let poll = pin("poll", "", "");
        assert_eq!((heading(&poll, 1, 3), line(&poll)), ("Bình chọn".to_owned(), "Bình chọn".to_owned()));
    }
}
