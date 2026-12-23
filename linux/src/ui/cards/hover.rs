//! The small bar beside the bubble under the pointer: time, react, reply, share.
//! One bar for the whole list, so a row costs nothing until it is pointed at.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use olaz_wire::{Availability, ChatMessage, Kind};

use super::{icon, icon_button};
use crate::ui::Ui;
use crate::ui::actions::reaction_picker;
use crate::ui::kept::Kept;
use crate::ui::rows::{clock, label};

#[derive(Default)]
pub(super) struct Hover {
    /// The message under the pointer, and the bar when it is shown.
    at: RefCell<Option<String>>,
    bar: RefCell<Option<gtk::Box>>,
    /// The reactions are open: the bar stays.
    picking: Cell<bool>,
    place: Cell<(f64, f64)>,
}

fn descendant(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    if !widget.is_visible() {
        return None;
    }
    if widget.has_css_class(class) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = descendant(&c, class) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

impl Ui {
    pub(super) fn connect_hover(self: &Rc<Self>) {
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            // A list that moves under a resting pointer sends motion too.
            if ui.cards.hover.place.replace((x, y)) != (x, y) {
                ui.point_at(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            let weak = weak.clone();
            // Long enough to reach the bar, which is not part of the list.
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if let Some(ui) = weak.upgrade()
                    && !ui
                        .cards
                        .hover
                        .bar
                        .borrow()
                        .as_ref()
                        .is_some_and(|b| b.state_flags().contains(gtk::StateFlags::PRELIGHT))
                {
                    ui.hide_hover();
                }
            });
        });
        self.message_view.add_controller(motion);
        let weak = Rc::downgrade(self);
        self.message_scroll.vadjustment().connect_value_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.hide_hover();
            }
        });
    }

    pub(super) fn hide_hover(&self) {
        if self.cards.hover.picking.get() {
            return;
        }
        self.cards.hover.at.replace(None);
        if let Some(bar) = self.cards.hover.bar.take()
            && let Some(over) = bar.parent().and_downcast::<gtk::Overlay>()
        {
            over.remove_overlay(&bar);
        }
    }

    fn point_at(self: &Rc<Self>, x: f64, y: f64) {
        let id = self.message_at(x, y);
        if *self.cards.hover.at.borrow() == id || self.cards.hover.picking.get() {
            return;
        }
        self.hide_hover();
        self.cards.hover.at.replace(id.clone());
        let Some(id) = id else { return };
        let weak = Rc::downgrade(self);
        // Not for every row the pointer passes on its way.
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            if let Some(ui) = weak.upgrade()
                && *ui.cards.hover.at.borrow() == Some(id.clone())
                && ui.cards.hover.bar.borrow().is_none()
            {
                ui.show_hover(&id, x, y);
            }
        });
    }

    fn show_hover(self: &Rc<Self>, id: &str, x: f64, y: f64) {
        let Some(row) = self.shown_messages.borrow().iter().find(|r| r.message.id == id).cloned() else { return };
        let Some(over) = self.message_scroll.parent().and_downcast::<gtk::Overlay>() else { return };
        let body = self.row_at(x, y).and_then(|w| descendant(w.upcast_ref(), "message-body"));
        let Some(place) = body.and_then(|b| b.compute_bounds(&over)) else { return };
        if row.extra.selected.is_some() {
            return;
        }
        let bar = self.hover_bar(&row.message);
        bar.set_halign(gtk::Align::Start);
        bar.set_valign(gtk::Align::Start);
        let (_, width, _, _) = bar.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = bar.measure(gtk::Orientation::Vertical, -1);
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        let (left, right, bottom) =
            (place.x() as i32, (place.x() + place.width()) as i32, (place.y() + place.height()) as i32);
        let at = if row.message.is_mine { left - width - 8 } else { right + 8 };
        bar.set_margin_start(at.clamp(0, (over.width() - width).max(0)));
        bar.set_margin_top((bottom - height).clamp(0, (over.height() - height).max(0)));
        over.add_overlay(&bar);
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            let weak = weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if let Some(ui) = weak.upgrade()
                    && !ui.message_view.state_flags().contains(gtk::StateFlags::PRELIGHT)
                {
                    ui.hide_hover();
                }
            });
        });
        bar.add_controller(motion);
        self.cards.hover.bar.replace(Some(bar));
    }

    fn hover_bar(self: &Rc<Self>, m: &ChatMessage) -> gtk::Box {
        let bar = gtk::Box::builder().css_classes(["hover-bar"]).build();
        let time = label(&clock(m.date_ms), &["status", "dim"]);
        bar.append(&time);
        if m.is_e2ee {
            let lock = icon("system-lock-screen-symbolic", 11, &["dim"]);
            lock.set_tooltip_text(Some("Mã hóa đầu cuối"));
            bar.append(&lock);
        }
        if matches!(
            m.kind,
            Kind::Recalled | Kind::BankCard { .. } | Kind::System | Kind::Notice { .. } | Kind::Ecard(_)
        ) {
            return bar;
        }
        let react = icon_button("face-smile-symbolic", "Thả cảm xúc");
        let copy = m.clone();
        self.on_click(&react, move |ui| {
            let Some(bar) = ui.cards.hover.bar.borrow().clone() else { return };
            let menu = gtk::Popover::builder().css_classes(["olaz"]).build();
            menu.set_child(Some(&reaction_picker(&copy, &menu)));
            menu.set_parent(&bar);
            menu.set_position(gtk::PositionType::Top);
            ui.cards.hover.picking.set(true);
            let weak = Rc::downgrade(ui);
            menu.connect_closed(move |menu| {
                let (menu, weak) = (menu.clone(), weak.clone());
                // The chosen reaction still runs after this signal.
                glib::idle_add_local_once(move || {
                    menu.unparent();
                    if let Some(ui) = weak.upgrade() {
                        ui.cards.hover.picking.set(false);
                        ui.hide_hover();
                    }
                });
            });
            menu.popup();
        });
        bar.append(&react);
        let mut actions = vec![("mail-reply-sender-symbolic", "Trả lời", "win.reply")];
        if m.menu.forward == Availability::Available {
            actions.push(("mail-forward-symbolic", "Chia sẻ", "win.forward"));
        }
        for (name, tip, action) in actions {
            let button = icon_button(name, tip);
            button.set_action_target_value(Some(&m.id.to_variant()));
            button.set_action_name(Some(action));
            bar.append(&button);
        }
        bar
    }

    /// The row at a place of the list.
    pub(in crate::ui) fn row_at(&self, x: f64, y: f64) -> Option<Kept> {
        let mut found = self.message_view.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(widget) = found {
            match widget.downcast() {
                Ok(row) => return Some(row),
                Err(widget) => found = widget.parent(),
            }
        }
        None
    }

    pub(in crate::ui) fn message_at(&self, x: f64, y: f64) -> Option<String> {
        self.row_at(x, y).map(|row| row.id())
    }
}
