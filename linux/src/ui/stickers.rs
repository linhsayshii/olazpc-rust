//! The sticker picker over the composer's smile button.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_core::{Command, STICKER_TAB_RECENT_ID, StickerEntry, StickerSource, StickerTab};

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
        let suggest = gtk::CheckButton::builder()
            .label("Gợi ý Sticker")
            .tooltip_text("Hiện gợi ý Sticker phù hợp với nội dung tin nhắn đang soạn")
            .action_name("win.suggest-stickers")
            .margin_start(10)
            .margin_bottom(6)
            .build();
        all.append(&suggest);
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

    fn fill(&self, ui: &Rc<Ui>, entries: Vec<StickerEntry>, source: StickerSource) {
        self.grid.remove_all();
        for sticker in &entries {
            let view = ui.sticker_view(sticker, 64);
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
        self.place_over_field(popover, button);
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
        self.drop_when_closed(popover, Rc::clone(&picker));
        popover.popup();
        self.load_sticker_tabs(&picker);
        // The core tells the answer to everyone who shows it.
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move { ui.suggest_setting().await });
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
        picker.grid.set_sensitive(false);
        picker.error.set_visible(false);
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(picker));
        glib::spawn_future_local(async move {
            let sent = ui.deliver_sticker(&id, sticker, source).await;
            match (weak.upgrade(), sent) {
                (Some(picker), Ok(())) => picker.popover.popdown(),
                (Some(picker), Err((why, _))) => {
                    picker.grid.set_sensitive(true);
                    picker.error.set_label(&why);
                    picker.error.set_visible(true);
                }
                // Closed before the answer came.
                (None, Err((why, _))) => ui.show_toast(&why),
                (None, Ok(())) => {}
            }
        });
    }
}
