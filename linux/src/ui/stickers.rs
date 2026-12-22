//! The sticker picker over the composer's smile button.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_core::{CardActionOutcome, Command, STICKER_TAB_RECENT_ID, StickerEntry, StickerSource, StickerTab};
use olaz_wire::Kind;

use super::{Ui, rows};
use crate::demo;

/// The pause before the server is asked again (it may not be known yet right after the start).
const RETRY: Duration = Duration::from_millis(1500);

/// One opening of the picker; closing it drops everything.
struct Picker {
    popover: gtk::Popover,
    search: gtk::SearchEntry,
    pages: gtk::Stack,
    text: gtk::Label,
    grid: gtk::FlowBox,
    strip: gtk::ScrolledWindow,
    tabs: gtk::Box,
    error: gtk::Label,
    shown: RefCell<(Vec<StickerEntry>, StickerSource)>,
    tab: Cell<Option<i64>>,
    /// Counts the questions asked, so that a late answer to an older one is thrown away.
    turn: Cell<u32>,
}

impl Picker {
    fn new() -> Rc<Self> {
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Tìm kiếm sticker")
            .search_delay(500)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();
        search.update_property(&[gtk::accessible::Property::Label("Tìm kiếm sticker")]);
        let text = rows::label("", &["dim"]);
        text.set_wrap(true);
        text.set_justify(gtk::Justification::Center);
        text.set_halign(gtk::Align::Center);
        text.set_margin_start(16);
        text.set_margin_end(16);
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(4)
            .max_children_per_line(4)
            .valign(gtk::Align::Start)
            .css_classes(["stickers"])
            .build();
        let pages = gtk::Stack::builder().vexpand(true).build();
        let busy = gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        pages.add_named(&busy, Some("busy"));
        pages.add_named(&text, Some("text"));
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&grid).build();
        pages.add_named(&scroll, Some("grid"));
        let error = rows::label("", &["error"]);
        error.set_wrap(true);
        error.set_visible(false);
        error.set_margin_start(12);
        error.set_margin_end(12);
        let tabs = gtk::Box::builder().spacing(4).css_classes(["sticker-tabs"]).build();
        let strip = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&tabs)
            .build();
        // A plain mouse wheel only turns up and down.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let across = strip.hadjustment();
        wheel.connect_scroll(move |_, _, dy| {
            across.set_value(across.value() + dy * 40.0);
            glib::Propagation::Stop
        });
        strip.add_controller(wheel);

        let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        all.set_size_request(360, 420);
        all.append(&search);
        all.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        all.append(&pages);
        all.append(&error);
        all.append(&strip);
        let popover = gtk::Popover::builder().child(&all).css_classes(["sticker-picker"]).build();
        Rc::new(Self {
            popover,
            search,
            pages,
            text,
            grid,
            strip,
            tabs,
            error,
            shown: RefCell::new((Vec::new(), StickerSource::Category)),
            tab: Cell::new(None),
            turn: Cell::new(0),
        })
    }

    fn begin(&self) -> u32 {
        self.turn.set(self.turn.get() + 1);
        self.pages.set_visible_child_name("busy");
        self.turn.get()
    }

    fn say(&self, text: &str) {
        self.text.set_label(text);
        self.pages.set_visible_child_name("text");
    }

    fn fill(&self, ui: &Ui, entries: Vec<StickerEntry>, source: StickerSource) {
        self.grid.remove_all();
        for sticker in &entries {
            // shortcut: still pictures, as in the chat; play `sticker.animation` under the pointer as the Mac does.
            let view = gtk::Image::builder().pixel_size(64).build();
            load(ui, &view, &sticker.url);
            let child = gtk::FlowBoxChild::builder().child(&view).tooltip_text("Gửi sticker này").build();
            child.update_property(&[gtk::accessible::Property::Label("Sticker")]);
            self.grid.append(&child);
        }
        self.shown.replace((entries, source));
        self.pages.set_visible_child_name("grid");
    }
}

fn load(ui: &Ui, view: &gtk::Image, url: &str) {
    let weak = view.downgrade();
    ui.images.load(url, move |texture: &gdk::Texture| {
        if let Some(view) = weak.upgrade() {
            view.set_paintable(Some(texture));
        }
    });
}

impl Ui {
    pub(super) fn pick_sticker(self: &Rc<Self>, button: &gtk::Button) {
        let picker = Picker::new();
        let popover = &picker.popover;
        // Not inside the button, whose look its children would take over.
        popover.set_parent(&self.canvas);
        popover.set_position(gtk::PositionType::Top);
        popover.set_has_arrow(false);
        // Its right edge over the button, so that it stays in the window.
        popover.set_halign(gtk::Align::End);
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(b) = button.compute_bounds(&self.canvas) {
            let at = gdk::Rectangle::new(b.x() as i32, b.y() as i32, b.width() as i32, b.height() as i32);
            popover.set_pointing_to(Some(&at));
        }

        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&picker));
        picker.search.connect_search_changed(move |_| {
            if let (Some(ui), Some(picker)) = (ui.upgrade(), weak.upgrade()) {
                ui.show_stickers(&picker);
            }
        });
        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&picker));
        picker.grid.connect_child_activated(move |_, child| {
            if let (Some(ui), Some(picker)) = (ui.upgrade(), weak.upgrade()) {
                ui.send_sticker(&picker, child.index());
            }
        });
        let composer = self.composer.clone();
        // The popover owns the picker until it is closed.
        let owned = RefCell::new(Some(Rc::clone(&picker)));
        popover.connect_closed(move |popover| {
            drop(owned.take());
            let (popover, composer) = (popover.clone(), composer.clone());
            glib::idle_add_local_once(move || {
                popover.unparent();
                composer.grab_focus();
            });
        });
        popover.popup();
        self.load_sticker_tabs(&picker);
    }

    fn load_sticker_tabs(self: &Rc<Self>, picker: &Rc<Picker>) {
        let turn = picker.begin();
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(picker));
        glib::spawn_future_local(async move {
            let mut tabs = None;
            for attempt in 0..3 {
                if attempt > 0 {
                    glib::timeout_future(RETRY).await;
                }
                if weak.upgrade().is_none() {
                    return;
                }
                tabs = match &ui.engine {
                    Some(engine) => engine.core.request_sticker_tabs().await,
                    None => Some(demo::sticker_tabs()),
                };
                if tabs.is_some() {
                    break;
                }
            }
            let Some(picker) = weak.upgrade() else { return };
            if let Some(tabs) = &tabs {
                ui.draw_sticker_tabs(&picker, tabs);
            }
            // A search was started meanwhile.
            if picker.turn.get() != turn {
                return;
            }
            match tabs {
                None => picker.say("Không tải được danh sách sticker. Hãy thử lại sau."),
                Some(tabs) if tabs.is_empty() => picker.say("Bạn chưa có bộ sticker nào."),
                Some(_) => ui.show_stickers(&picker),
            }
        });
    }

    fn draw_sticker_tabs(self: &Rc<Self>, picker: &Rc<Picker>, tabs: &[StickerTab]) {
        let mut group: Option<gtk::ToggleButton> = None;
        for tab in tabs {
            let recent = tab.id == STICKER_TAB_RECENT_ID;
            let icon = gtk::Image::from_icon_name(if recent {
                "document-open-recent-symbolic"
            } else {
                "face-smile-symbolic"
            });
            icon.set_pixel_size(if recent { 16 } else { 26 });
            if let Some(url) = tab.icon.as_deref().filter(|_| !recent) {
                load(self, &icon, url);
            }
            let name = if recent { "Gần đây" } else { &tab.name };
            let button = gtk::ToggleButton::builder().child(&icon).css_classes(["flat"]).tooltip_text(name).build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button.set_group(group.as_ref());
            if group.is_none() {
                button.set_active(true);
                picker.tab.set(Some(tab.id));
                group = Some(button.clone());
            }
            let (ui, weak, id) = (Rc::downgrade(self), Rc::downgrade(picker), tab.id);
            button.connect_toggled(move |button| {
                if let (true, Some(ui), Some(picker)) = (button.is_active(), ui.upgrade(), weak.upgrade()) {
                    picker.tab.set(Some(id));
                    ui.show_stickers(&picker);
                }
            });
            picker.tabs.append(&button);
        }
    }

    /// Shows what the search asks for, or the chosen set when nothing is typed.
    fn show_stickers(self: &Rc<Self>, picker: &Rc<Picker>) {
        let query = picker.search.text().trim().to_owned();
        let searching = !query.is_empty();
        picker.strip.set_visible(!searching);
        picker.error.set_visible(false);
        let (command, source, tries) = match picker.tab.get() {
            _ if searching => (Command::SearchStickers { text: query }, StickerSource::Search, 1),
            Some(id) if id == STICKER_TAB_RECENT_ID => (Command::StickersInTab { id }, StickerSource::Recent, 2),
            Some(id) => (Command::StickersInTab { id }, StickerSource::Category, 2),
            None => return,
        };
        let turn = picker.begin();
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(picker));
        glib::spawn_future_local(async move {
            let mut entries = None;
            for attempt in 0..tries {
                if attempt > 0 {
                    glib::timeout_future(RETRY).await;
                }
                if weak.upgrade().is_none_or(|p| p.turn.get() != turn) {
                    return;
                }
                entries = match &ui.engine {
                    Some(engine) => engine.core.request_sticker_entries(command.clone()).await,
                    None => Some(demo::stickers(&command)),
                };
                if entries.is_some() {
                    break;
                }
            }
            let Some(picker) = weak.upgrade().filter(|p| p.turn.get() == turn) else { return };
            match entries {
                None if searching => picker.say("Không tìm được sticker. Hãy thử lại sau."),
                None => picker.say("Không tải được bộ sticker này. Hãy thử lại sau."),
                Some(e) if e.is_empty() && searching => {
                    picker.say("Không có Sticker phù hợp. Vui lòng thử từ khóa khác.");
                }
                Some(e) if e.is_empty() => picker.say("Bộ sticker này chưa có sticker nào."),
                Some(e) => picker.fill(&ui, e, source),
            }
        });
    }

    fn send_sticker(self: &Rc<Self>, picker: &Rc<Picker>, index: i32) {
        let (entry, source) = {
            let shown = picker.shown.borrow();
            (usize::try_from(index).ok().and_then(|i| shown.0.get(i)).cloned(), shown.1)
        };
        let (Some(sticker), Some(id)) = (entry, self.selected.borrow().clone()) else { return };
        let Some(engine) = &self.engine else {
            let now = crate::now_ms();
            let mut sent = demo::message(&id, &format!("sent{now}"), ("1", "Tôi"), now, "");
            sent.kind = Kind::Sticker { url: Some(sticker.url) };
            self.model.borrow_mut().windows.entry(id).or_default().push(sent);
            picker.popover.popdown();
            return self.refresh_chat();
        };
        picker.grid.set_sensitive(false);
        picker.error.set_visible(false);
        let command = engine.sticker_command(id, sticker, source);
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(picker));
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let why = match engine.core.request_card_action(command).await {
                CardActionOutcome::Locked(t)
                | CardActionOutcome::Failed(t)
                | CardActionOutcome::Unsupported(t)
                | CardActionOutcome::Pending(t) => Some(t),
                _ => None,
            };
            match (weak.upgrade(), why) {
                (Some(picker), None) => picker.popover.popdown(),
                (Some(picker), Some(why)) => {
                    picker.grid.set_sensitive(true);
                    picker.error.set_label(&why);
                    picker.error.set_visible(true);
                }
                // Closed before the answer came.
                (None, Some(why)) => ui.show_toast(&why),
                (None, None) => {}
            }
        });
    }
}
