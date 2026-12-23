//! A day and a time to choose, for reminders and the end of a poll.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::{column, rows};

pub(super) struct When {
    pub(super) root: gtk::Box,
    day: gtk::Calendar,
    hour: gtk::SpinButton,
    minute: gtk::SpinButton,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

fn two_digits(name: &str, max: f64) -> gtk::SpinButton {
    let field = gtk::SpinButton::with_range(0.0, max, 1.0);
    field.set_wrap(true);
    field.set_width_chars(2);
    field.set_orientation(gtk::Orientation::Horizontal);
    field.update_property(&[gtk::accessible::Property::Label(name)]);
    field.set_tooltip_text(Some(name));
    field.connect_output(|field| {
        field.set_text(&format!("{:02}", field.value_as_int()));
        glib::Propagation::Stop
    });
    field
}

impl When {
    /// `name`: what the time is for. `ms`: the time it starts with.
    pub(super) fn new(name: &str, ms: i64) -> Rc<Self> {
        let day = gtk::Calendar::new();
        let (hour, minute) = (two_digits("Giờ", 23.0), two_digits("Phút", 59.0));
        let popover = gtk::Popover::builder().child(&day).build();
        let date = gtk::MenuButton::builder().popover(&popover).tooltip_text(name).build();
        date.update_property(&[gtk::accessible::Property::Label(name)]);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for part in [
            date.upcast_ref::<gtk::Widget>(),
            hour.upcast_ref(),
            rows::label(":", &[]).upcast_ref(),
            minute.upcast_ref(),
        ] {
            root.append(part);
        }
        let out = Rc::new(Self { root, day, hour, minute, changed: RefCell::default() });
        out.set(ms);
        let show = move |day: &gtk::Calendar| {
            let text = day.date().format("%d/%m/%Y").map(String::from).unwrap_or_default();
            date.set_label(&text);
        };
        show(&out.day);
        let weak = Rc::downgrade(&out);
        out.day.connect_day_selected(move |day| {
            show(day);
            popover.popdown();
            weak.upgrade().into_iter().for_each(|w| w.tell());
        });
        for field in [&out.hour, &out.minute] {
            let weak = Rc::downgrade(&out);
            field.connect_value_changed(move |_| weak.upgrade().into_iter().for_each(|w| w.tell()));
        }
        out
    }

    pub(super) fn on_change(&self, run: impl Fn() + 'static) {
        self.changed.replace(Some(Rc::new(run)));
    }

    fn tell(&self) {
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    pub(super) fn set(&self, ms: i64) {
        let Some(at) = rows::local(ms) else { return };
        self.day.select_day(&at);
        self.hour.set_value(at.hour().into());
        self.minute.set_value(at.minute().into());
    }

    pub(super) fn ms(&self) -> i64 {
        let day = self.day.date();
        let (hour, minute) = (self.hour.value_as_int(), self.minute.value_as_int());
        glib::DateTime::from_local(day.year(), day.month(), day.day_of_month(), hour, minute, 0.0)
            .map_or(0, |at| at.to_unix() * 1000)
    }
}

/// A title over what it is about.
pub(super) fn titled(title: &str, content: &impl IsA<gtk::Widget>) -> gtk::Box {
    let out = column(4);
    out.append(&rows::label(title, &["small", "dim"]));
    out.append(content);
    out
}
