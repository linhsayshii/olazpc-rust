//! "GIF": trending at first, a search, a click sends (the Mac's `GifPicker`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, glib};
use olaz_api::GifRow;
use olaz_core::features;
use olaz_wire::Kind;

use super::super::Ui;
use super::super::parts::{column, escape_closes};

const FAILED: &str = "Không gửi được GIF";

struct Picker {
    popover: gtk::Popover,
    pages: gtk::Stack,
    grid: gtk::FlowBox,
    found: RefCell<Vec<GifRow>>,
    turn: Cell<u32>,
}

impl Ui {
    pub(super) fn pick_gif(self: &Rc<Self>) {
        let search = gtk::SearchEntry::builder().placeholder_text("Tìm kiếm GIF").search_delay(400).build();
        escape_closes(&search);
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(3)
            .max_children_per_line(3)
            .valign(gtk::Align::Start)
            .css_classes(["stickers"])
            .build();
        let pages = gtk::Stack::builder().vexpand(true).build();
        let busy = gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        let none = gtk::Label::builder().label("Không tìm thấy GIF").css_classes(["dim"]).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&grid).build();
        pages.add_named(&busy, Some("busy"));
        pages.add_named(&none, Some("none"));
        pages.add_named(&scroll, Some("grid"));
        let all = column(8);
        all.add_css_class("gif-picker");
        all.set_size_request(340, 380);
        all.append(&search);
        all.append(&pages);
        let popover = gtk::Popover::builder().child(&all).css_classes(["sticker-picker"]).build();
        self.place_over_field(&popover, &self.smile);
        let picker =
            Rc::new(Picker { popover: popover.clone(), pages, grid, found: RefCell::default(), turn: Cell::new(0) });
        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&picker));
        search.connect_search_changed(move |search| {
            if let (Some(ui), Some(picker)) = (ui.upgrade(), weak.upgrade()) {
                ui.search_gifs(&picker, search.text().into());
            }
        });
        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&picker));
        picker.grid.connect_child_activated(move |_, child| {
            if let (Some(ui), Some(picker)) = (ui.upgrade(), weak.upgrade()) {
                ui.send_gif(&picker, child.index());
            }
        });
        self.search_gifs(&picker, String::new());
        self.drop_when_closed(&popover, picker);
        popover.popup();
    }

    /// Over the field, its right edge over `button`, so that it stays in the window.
    pub(in crate::ui) fn place_over_field(&self, popover: &gtk::Popover, button: &gtk::Button) {
        // Not inside the button, whose look its children would take over.
        popover.set_parent(&self.canvas);
        popover.set_position(gtk::PositionType::Top);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::End);
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(b) = button.compute_bounds(&self.canvas) {
            let at = gdk::Rectangle::new(b.x() as i32, b.y() as i32, b.width() as i32, b.height() as i32);
            popover.set_pointing_to(Some(&at));
        }
    }

    /// The popover owns `picker` until it is closed; the field has the keyboard again then.
    pub(in crate::ui) fn drop_when_closed<T: 'static>(&self, popover: &gtk::Popover, picker: Rc<T>) {
        let (composer, owned) = (self.composer.clone(), RefCell::new(Some(picker)));
        popover.connect_closed(move |popover| {
            drop(owned.take());
            let (popover, composer) = (popover.clone(), composer.clone());
            glib::idle_add_local_once(move || {
                popover.unparent();
                composer.grab_focus();
            });
        });
    }

    fn search_gifs(self: &Rc<Self>, picker: &Rc<Picker>, keyword: String) {
        picker.turn.set(picker.turn.get() + 1);
        picker.pages.set_visible_child_name("busy");
        let (ui, weak, turn) = (Rc::clone(self), Rc::downgrade(picker), picker.turn.get());
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    let answer = engine.ask(async move { features::search_gifs(&api, &keyword).await }).await;
                    let answer = answer.unwrap_or_default();
                    if let Some(log) = answer.log {
                        eprintln!("olaz: {log}");
                    }
                    answer.rows
                }
                None => crate::demo::gifs(&keyword),
            };
            let Some(picker) = weak.upgrade().filter(|p| p.turn.get() == turn) else { return };
            picker.grid.remove_all();
            for gif in &found {
                let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
                view.set_size_request(96, 96);
                let weak = view.downgrade();
                ui.images.load(&gif.thumb, (96, 96), move |texture| {
                    if let Some(view) = weak.upgrade() {
                        view.set_paintable(Some(texture));
                    }
                });
                let frame = adw::Clamp::builder().maximum_size(96).child(&view).overflow(gtk::Overflow::Hidden).build();
                frame.add_css_class("gif-tile");
                let child = gtk::FlowBoxChild::builder().child(&frame).tooltip_text("Gửi GIF").build();
                child.update_property(&[gtk::accessible::Property::Label("GIF")]);
                picker.grid.append(&child);
            }
            picker.pages.set_visible_child_name(if found.is_empty() { "none" } else { "grid" });
            picker.found.replace(found);
        });
    }

    fn send_gif(self: &Rc<Self>, picker: &Rc<Picker>, index: i32) {
        let gif = usize::try_from(index).ok().and_then(|i| picker.found.borrow().get(i).cloned());
        let (Some(gif), Some(id)) = (gif, self.selected.borrow().clone()) else { return };
        let Some(engine) = &self.engine else {
            picker.popover.popdown();
            self.demo_sent(&id, |sent| sent.kind = Kind::Gif { url: Some(gif.url) });
            return;
        };
        picker.grid.set_sensitive(false);
        let sending = engine.send_gif(id, gif);
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(picker));
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let done = engine.ask(sending).await;
            let (ok, text) = done.map_or((false, Some(FAILED.to_owned())), |d| (d.ok, d.text));
            if let Some(text) = text {
                ui.show_toast(&text);
            }
            if let Some(picker) = weak.upgrade() {
                picker.grid.set_sensitive(true);
                if ok {
                    picker.popover.popdown();
                }
            }
        });
    }
}
