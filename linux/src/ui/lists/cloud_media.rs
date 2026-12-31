//! The photos, videos, files and voice messages of zCloud: grid or list, by kind, sorted, chosen, saved, deleted.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib, pango};
use olaz_core::cloud::{CloudFetch, CloudFile, CloudItem, CloudItemKind, CloudPage};
use olaz_core::media::sanitized_file_name;
use olaz_core::{Command, MediaResolutionOutcome};

use super::super::parts::{clear, column};
use super::super::received::is_media;
use super::super::{Ui, rows};
use super::cloud::{bytes_of, date, head, kind_title, notice, size, wait};
use super::entries::MY_CLOUD;
use super::menu::Items;
use crate::demo;

const PAGE: usize = 60;
/// Pixels of a small picture, and how many of them are kept.
const THUMB: i32 = 300;
const KEEP: usize = 120;

const KINDS: [Option<CloudItemKind>; 5] = [
    None,
    Some(CloudItemKind::Photo),
    Some(CloudItemKind::Video),
    Some(CloudItemKind::File),
    Some(CloudItemKind::Voice),
];

/// Title, by size, ascending.
const SORTS: [(&str, bool, bool); 4] = [
    ("Thời gian gửi (mới → cũ)", false, false),
    ("Thời gian gửi (cũ → mới)", false, true),
    ("Dung lượng giảm dần", true, false),
    ("Dung lượng tăng dần", true, true),
];

pub(super) enum Scope {
    /// Everything but "Cloud của tôi".
    All,
    Chat(String, String),
    MyCloud(String),
}

/// One tile or line.
#[derive(Clone, PartialEq)]
struct Shown {
    item: Rc<CloudItem>,
    grid: bool,
    /// `Some` while the user chooses.
    chosen: Option<bool>,
}

pub(super) struct Browser {
    pub(super) root: gtk::Box,
    ui: Weak<Ui>,
    scope: Scope,
    kind: Cell<usize>,
    sort: Cell<usize>,
    items: RefCell<Vec<Rc<CloudItem>>>,
    more: Cell<bool>,
    /// `Some` once an answer came; the text of an error.
    answered: RefCell<Option<Option<String>>>,
    loading: Cell<bool>,
    /// A slower answer to an older question is dropped.
    turn: Cell<u64>,
    chosen: RefCell<HashSet<String>>,
    /// Something changed while the user was choosing.
    stale: Cell<bool>,

    store: gio::ListStore,
    shown: RefCell<Vec<Shown>>,
    view: gtk::GridView,
    body: gtk::Stack,
    instead: gtk::Box,
    detail: gtk::Label,
    grid: gtk::ToggleButton,
    choose: gtk::ToggleButton,
    bar: gtk::Revealer,
    count: gtk::Label,
    remove: gtk::Button,
}

impl Browser {
    pub(super) fn new(ui: &Rc<Ui>, scope: Scope, back: Option<&gtk::Button>) -> Rc<Self> {
        let root = column(0);
        let detail = rows::label("", &["subtitle", "dim"]);
        let buttons = gtk::Box::builder().spacing(8).build();
        let title = match &scope {
            Scope::All => "Tin nhắn media",
            Scope::Chat(_, name) if name.is_empty() => "Trò chuyện",
            Scope::Chat(_, name) => name,
            Scope::MyCloud(_) => MY_CLOUD,
        };
        root.append(&head(title, &detail, &buttons, back));

        let kinds = gtk::Box::builder().css_classes(["linked"]).halign(gtk::Align::Center).build();
        let line = gtk::Box::builder().spacing(10).css_classes(["cloud-tools"]).build();
        kinds.set_hexpand(true);
        line.append(&kinds);
        root.append(&line);
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk::GridView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .single_click_activate(true)
            .css_classes(["cloud-grid"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label(title)]);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view).build();
        let (body, instead) = (gtk::Stack::builder().vexpand(true).build(), column(10));
        body.add_named(&scroll, Some("list"));
        body.add_named(&instead, Some("instead"));
        root.append(&body);

        let count = rows::label("", &["name"]);
        count.set_hexpand(true);
        count.set_ellipsize(pango::EllipsizeMode::End);
        let (all, remove) = (gtk::Button::with_label("Chọn tất cả"), gtk::Button::with_label("Xoá…"));
        remove.add_css_class("destructive-action");
        let foot = gtk::Box::builder().spacing(10).css_classes(["cloud-foot"]).build();
        foot.append(&count);
        foot.append(&all);
        foot.append(&remove);
        let bar = gtk::Revealer::builder().child(&foot).build();
        root.append(&bar);

        let grid = gtk::ToggleButton::builder().icon_name("view-list-symbolic").build();
        let sort = gtk::DropDown::from_strings(&SORTS.map(|s| s.0));
        sort.set_tooltip_text(Some("Sắp xếp"));
        sort.update_property(&[gtk::accessible::Property::Label("Sắp xếp")]);
        let choose = gtk::ToggleButton::with_label("Chọn");
        choose.set_sensitive(false);
        for (button, tip) in [(&grid, "Kiểu xem: danh sách"), (&choose, "Chọn các mục để xoá")] {
            button.set_tooltip_text(Some(tip));
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            button.set_valign(gtk::Align::Center);
        }
        choose.add_css_class("text");
        sort.set_valign(gtk::Align::Center);
        buttons.append(&sort);
        buttons.append(&grid);
        buttons.append(&choose);

        let this = Rc::new(Self {
            root,
            ui: Rc::downgrade(ui),
            scope,
            kind: Cell::new(0),
            sort: Cell::new(0),
            items: RefCell::default(),
            more: Cell::new(false),
            answered: RefCell::default(),
            loading: Cell::new(false),
            turn: Cell::new(0),
            chosen: RefCell::default(),
            stale: Cell::new(false),
            store,
            shown: RefCell::default(),
            view,
            body,
            instead,
            detail,
            grid,
            choose,
            bar,
            count,
            remove,
        });
        this.connect(ui, &kinds, &sort, &all, &scroll.vadjustment());
        this
    }

    fn connect(
        self: &Rc<Self>,
        ui: &Rc<Ui>,
        kinds: &gtk::Box,
        sort: &gtk::DropDown,
        all: &gtk::Button,
        place: &gtk::Adjustment,
    ) {
        let mut first: Option<gtk::ToggleButton> = None;
        for (at, kind) in KINDS.into_iter().enumerate() {
            let button = gtk::ToggleButton::builder().label(kind.map_or("Tất cả", kind_title)).active(at == 0).build();
            button.set_group(first.as_ref());
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if let Some(this) = weak.upgrade().filter(|_| button.is_active()) {
                    this.kind.set(at);
                    this.reload();
                }
            });
            kinds.append(&button);
            first.get_or_insert(button);
        }
        let weak = Rc::downgrade(self);
        sort.connect_selected_notify(move |sort| {
            if let Some(this) = weak.upgrade() {
                this.sort.set(sort.selected() as usize);
                this.reload();
            }
        });
        let weak = Rc::downgrade(self);
        self.grid.connect_toggled(move |_| {
            if let Some(this) = weak.upgrade() {
                this.draw();
            }
        });
        let weak = Rc::downgrade(self);
        self.choose.connect_toggled(move |choose| {
            let Some(this) = weak.upgrade() else { return };
            choose.set_label(if choose.is_active() { "Xong" } else { "Chọn" });
            this.chosen.borrow_mut().clear();
            this.draw();
            if !choose.is_active() && this.stale.replace(false) {
                this.read_again();
            }
        });
        let weak = Rc::downgrade(self);
        all.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.chosen.replace(this.items.borrow().iter().map(|i| i.id.clone()).collect());
                this.draw();
            }
        });
        let weak = Rc::downgrade(self);
        self.remove.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let targets = this.chosen_items();
                this.ask_delete(targets);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.connect_activate(move |_, at| {
            let Some(this) = weak.upgrade() else { return };
            let item = this.items.borrow().get(at as usize).cloned();
            if let Some(item) = item {
                this.tap(&item);
            }
        });
        let near_end = {
            let weak = Rc::downgrade(self);
            move |bar: &gtk::Adjustment| {
                if let Some(this) = weak.upgrade()
                    && bar.value() + 2.0 * bar.page_size() >= bar.upper()
                {
                    this.load_more();
                }
            }
        };
        place.connect_value_changed(near_end.clone());
        // A first page that does not fill the window cannot be scrolled.
        place.connect_changed(near_end);
        let weak = Rc::downgrade(self);
        self.view.set_factory(Some(&ui.factory(move |ui, shown: &Shown| match weak.upgrade() {
            Some(this) => this.cell(ui, shown),
            None => gtk::Box::default().upcast(),
        })));
    }

    /// Lets go of the rows; the page shows something else.
    pub(super) fn close(&self) {
        self.turn.set(self.turn.get() + 1);
        self.shown.borrow_mut().clear();
        self.store.remove_all();
    }

    // MARK: Loading

    fn question(&self, offset: usize, limit: usize) -> Command {
        let conv_id = match &self.scope {
            Scope::All => None,
            Scope::Chat(id, _) | Scope::MyCloud(id) => Some(id.clone()),
        };
        let (_, sort_by_size, ascending) = SORTS[self.sort.get().min(SORTS.len() - 1)];
        let (offset, limit) = (i64::try_from(offset).unwrap_or(0), i64::try_from(limit).unwrap_or(0));
        Command::CloudList { conv_id, kind: KINDS[self.kind.get()], sort_by_size, ascending, offset, limit }
    }

    async fn ask(&self, offset: usize, limit: usize) -> CloudPage {
        let question = self.question(offset, limit);
        let Some(ui) = self.ui.upgrade() else { return CloudPage::default() };
        match &ui.engine {
            Some(engine) => engine.core.request_cloud_page(question).await,
            None => demo::cloud_page(&question),
        }
    }

    /// From the start, for another kind or order.
    pub(super) fn reload(self: &Rc<Self>) {
        let (this, turn) = (Rc::clone(self), self.next_turn());
        self.answered.take();
        self.items.borrow_mut().clear();
        self.draw();
        glib::spawn_future_local(async move {
            let page = this.ask(0, PAGE).await;
            if this.turn.get() == turn {
                this.take(page.items, page.has_more, page.error);
            }
        });
    }

    fn next_turn(&self) -> u64 {
        self.loading.set(true);
        self.turn.set(self.turn.get() + 1);
        self.turn.get()
    }

    fn take(self: &Rc<Self>, items: Vec<CloudItem>, more: bool, error: Option<String>) {
        self.loading.set(false);
        self.items.replace(distinct(items));
        self.more.set(more);
        self.answered.replace(Some(error));
        let items = self.items.borrow();
        let left: HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        self.chosen.borrow_mut().retain(|id| left.contains(id.as_str()));
        drop(items);
        self.draw();
    }

    fn load_more(self: &Rc<Self>) {
        if !self.more.get() || self.loading.get() || self.answered.borrow().is_none() {
            return;
        }
        let (this, turn) = (Rc::clone(self), self.next_turn());
        glib::spawn_future_local(async move {
            let known = this.items.borrow().len();
            let page = this.ask(known, PAGE).await;
            if this.turn.get() != turn {
                return;
            }
            let mut items: Vec<CloudItem> = this.items.borrow().iter().map(|i| (**i).clone()).collect();
            // An answer without rows would be asked for again and again.
            let more = page.has_more && !page.items.is_empty();
            items.extend(page.items);
            this.take(items, more, page.error);
        });
    }

    /// The core changed something; `items`: which items there are.
    pub(super) fn on_change(self: &Rc<Self>, items: bool) {
        self.draw_head();
        if !items {
            return;
        }
        let this = Rc::downgrade(self);
        // The walk through the history brings many changes in a row.
        glib::timeout_add_seconds_local_once(1, move || {
            if let Some(this) = this.upgrade() {
                this.read_again();
            }
        });
    }

    /// Reads as many as there are, without moving the list. Waits while the user is choosing.
    fn read_again(self: &Rc<Self>) {
        if self.choose.is_active() {
            return self.stale.set(true);
        }
        if self.loading.get() {
            return;
        }
        let (this, turn) = (Rc::clone(self), self.next_turn());
        glib::spawn_future_local(async move {
            let wanted = this.items.borrow().len().max(PAGE);
            let (mut found, mut more) = (Vec::new(), true);
            while more && found.len() < wanted {
                let page = this.ask(found.len(), (wanted - found.len()).min(200)).await;
                if this.turn.get() != turn {
                    return;
                }
                // What is on the screen stays there.
                if page.error.is_some() {
                    return this.loading.set(false);
                }
                more = page.has_more && !page.items.is_empty();
                found.extend(page.items);
            }
            this.take(found, more, None);
        });
    }

    // MARK: Drawing

    fn draw_head(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let model = ui.model.borrow();
        let of = |all| {
            KINDS[self.kind.get()].map_or_else(|| olaz_core::cloud::CloudBreakdown::total(all), |k| bytes_of(all, k))
        };
        let cloud = &model.cloud;
        let bytes = match &self.scope {
            Scope::All => of(&cloud.media),
            Scope::MyCloud(_) => match of(&cloud.my_cloud_types) {
                0 => cloud.plan.as_ref().map_or(0, |p| p.my_cloud),
                own => own,
            },
            Scope::Chat(id, _) => cloud.conversations.iter().find(|c| c.id == *id).map_or(0, |c| c.total),
        };
        self.detail.set_label(&size(bytes));
        self.detail.set_visible(bytes > 0);
    }

    fn draw(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.draw_head();
        let list = self.grid.is_active();
        self.view.set_min_columns(if list { 1 } else { 3 });
        self.view.set_max_columns(if list { 1 } else { 12 });
        let (choosing, items) = (self.choose.is_active(), self.items.borrow());
        let shown = {
            let chosen = self.chosen.borrow();
            let shown = |item: &Rc<CloudItem>| Shown {
                item: Rc::clone(item),
                grid: !list,
                chosen: choosing.then(|| chosen.contains(&item.id)),
            };
            items.iter().map(shown).collect()
        };
        let empty = items.is_empty();
        drop(items);
        ui.splice(&self.store, &self.shown, shown, |s| &s.item.id);
        if empty {
            self.draw_instead();
        }
        self.body.set_visible_child_name(if empty { "instead" } else { "list" });
        self.choose.set_sensitive(!empty);
        self.bar.set_reveal_child(choosing);
        let chosen = self.chosen_items();
        let bytes: i64 = chosen.iter().map(|i| i.size).sum();
        self.count.set_label(&match chosen.len() {
            0 => "Chọn các mục để xoá".to_owned(),
            n => format!("Đã chọn {n} • {}", size(bytes)),
        });
        self.remove.set_sensitive(!chosen.is_empty());
    }

    fn draw_instead(self: &Rc<Self>) {
        match &*self.answered.borrow() {
            None => wait(&self.instead, "Đang tải dữ liệu zCloud…"),
            Some(Some(error)) => {
                notice(&self.instead, "dialog-warning-symbolic", "Không đọc được dữ liệu", error);
                let again = gtk::Button::builder().label("Thử lại").halign(gtk::Align::Center).build();
                let this = Rc::downgrade(self);
                again.connect_clicked(move |_| {
                    if let Some(this) = this.upgrade() {
                        this.reload();
                    }
                });
                self.instead.append(&again);
            }
            Some(None) => {
                let text = match KINDS[self.kind.get()] {
                    None => "Chưa có nội dung nào được lưu trong mục này.".to_owned(),
                    Some(kind) => format!("Không có {} nào.", kind_title(kind).to_lowercase()),
                };
                notice(&self.instead, "folder-symbolic", "Không có mục nào", &text);
            }
        }
    }

    fn cell(self: &Rc<Self>, ui: &Rc<Ui>, shown: &Shown) -> gtk::Widget {
        let item = &shown.item;
        let check = shown.chosen.map(|on| {
            let icon = if on { "object-select-symbolic" } else { "" };
            let check =
                gtk::Image::builder().icon_name(icon).css_classes(["tile-check"]).valign(gtk::Align::Center).build();
            if on {
                check.add_css_class("on");
            }
            check
        });
        let day = date(item.date_ms);
        let name = rows::label(&title(item), &["name"]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        let out = if shown.grid {
            let face = gtk::Overlay::builder().child(&self.picture(ui, item, 132)).halign(gtk::Align::Center).build();
            if let Some(check) = check {
                check.set_halign(gtk::Align::Start);
                check.set_valign(gtk::Align::Start);
                face.add_overlay(&check);
            }
            let out = column(3);
            out.append(&face);
            name.set_xalign(0.5);
            name.set_max_width_chars(14);
            out.append(&name);
            let under = rows::label(&format!("{} • {day}", size(item.size)), &["dim", "small"]);
            under.set_xalign(0.5);
            under.set_ellipsize(pango::EllipsizeMode::End);
            out.append(&under);
            out.add_css_class("cloud-tile");
            out
        } else {
            let out = gtk::Box::builder().spacing(12).css_classes(["cloud-line"]).build();
            if let Some(check) = check {
                out.append(&check);
            }
            out.append(&self.picture(ui, item, 44));
            let words = column(1);
            words.set_hexpand(true);
            words.set_valign(gtk::Align::Center);
            words.append(&name);
            words.append(&rows::label(&kind_line(item), &["dim", "small"]));
            out.append(&words);
            let chat = rows::label(chat_name(item), &["dim", "small"]);
            chat.set_ellipsize(pango::EllipsizeMode::End);
            chat.set_max_width_chars(20);
            out.append(&chat);
            for (text, class, width) in [(size(item.size), "name", 78), (day, "dim", 82)] {
                let label = rows::label(&text, &["small", class]);
                label.set_size_request(width, -1);
                label.set_xalign(1.0);
                out.append(&label);
            }
            out
        };
        if shown.chosen == Some(true) {
            out.add_css_class("chosen");
        }
        out.set_tooltip_text(Some(&format!("{}, {}", title(item), size(item.size))));
        let (weak, item) = (Rc::downgrade(self), Rc::clone(item));
        ui.on_menu(out.upcast_ref(), move |ui, cell, x, y| {
            if let Some(this) = weak.upgrade() {
                this.item_menu(ui, &item, cell, x, y);
            }
        });
        out.upcast()
    }

    /// The small picture of a photo; an icon for everything else.
    // shortcut: a video shows an icon, not its first frame; grab one once GStreamer is a dependency.
    fn picture(self: &Rc<Self>, ui: &Rc<Ui>, item: &Rc<CloudItem>, side: i32) -> gtk::Widget {
        let small = side < 100;
        let icon = |name: &str| gtk::Image::builder().icon_name(name).pixel_size(side * 2 / 7).build();
        let words = |text: &str| gtk::Label::builder().label(text).css_classes(["small", "dim"]).build();
        let inside = column(6);
        inside.set_halign(gtk::Align::Center);
        inside.set_valign(gtk::Align::Center);
        let frame = gtk::Overlay::builder().css_classes(["cloud-face-tile"]).overflow(gtk::Overflow::Hidden).build();
        frame.set_size_request(side, side);
        frame.set_valign(gtk::Align::Center);
        frame.add_overlay(&inside);
        let length = (item.duration > 0.0).then(|| clock(item.duration));
        match item.kind {
            CloudItemKind::Photo => self.thumbnail(ui, item, &frame, &inside, small),
            CloudItemKind::Video => {
                inside.append(&icon("media-playback-start-symbolic"));
                if let Some(length) = length.filter(|_| !small) {
                    inside.append(&words(&length));
                }
            }
            CloudItemKind::Voice => {
                inside.append(&icon("audio-input-microphone-symbolic"));
                if !small {
                    inside.append(&words(length.as_deref().unwrap_or("Tin nhắn thoại")));
                }
            }
            CloudItemKind::File | CloudItemKind::Other => {
                inside.append(&icon("text-x-generic-symbolic"));
                if !small && !item.ext.is_empty() {
                    inside.append(&words(&item.ext.to_uppercase()));
                }
            }
        }
        frame.upcast()
    }

    fn thumbnail(
        self: &Rc<Self>,
        ui: &Rc<Ui>,
        item: &Rc<CloudItem>,
        frame: &gtk::Overlay,
        inside: &gtk::Box,
        small: bool,
    ) {
        thread_local!(static SMALL: RefCell<HashMap<String, gdk::Texture>> = RefCell::default());
        let show = |frame: &gtk::Overlay, texture: &gdk::Texture| {
            let picture = gtk::Picture::for_paintable(texture);
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_can_shrink(true);
            frame.set_child(Some(&picture));
        };
        if let Some(texture) = SMALL.with_borrow(|kept| kept.get(&item.id).cloned()) {
            return show(frame, &texture);
        }
        inside.append(&gtk::Spinner::builder().spinning(true).build());
        let (this, ui, item) = (Rc::downgrade(self), Rc::clone(ui), Rc::clone(item));
        let (frame, inside) = (frame.downgrade(), inside.downgrade());
        glib::spawn_future_local(async move {
            let path = match &ui.engine {
                Some(engine) => {
                    match engine.core.request_media_resolution(Command::CloudThumbnail { key: item.id.clone() }).await {
                        MediaResolutionOutcome::File(path) => Ok(path),
                        other => Err(other == MediaResolutionOutcome::Expired),
                    }
                }
                None => Err(false),
            };
            let expired = path == Err(true);
            let texture = match path {
                Ok(path) => gio::spawn_blocking(move || {
                    let small = gdk_pixbuf::Pixbuf::from_file_at_scale(&path, THUMB, THUMB, true);
                    let small = small.map(|p| p.apply_embedded_orientation().unwrap_or(p)).ok();
                    let other = || {
                        let whole = crate::picture::read(Path::new(&path))?;
                        Some(crate::picture::shrunk_for(&whole, (THUMB, THUMB)).unwrap_or(whole))
                    };
                    Some(gdk::Texture::for_pixbuf(&small.or_else(other)?))
                })
                .await
                .ok()
                .flatten(),
                Err(_) if ui.engine.is_none() => demo::cloud_picture(&item),
                Err(_) => None,
            };
            if let Some(texture) = &texture {
                SMALL.with_borrow_mut(|kept| {
                    if kept.len() >= KEEP {
                        kept.clear();
                    }
                    kept.insert(item.id.clone(), texture.clone());
                });
            }
            let (Some(frame), Some(inside)) = (frame.upgrade(), inside.upgrade()) else { return };
            clear(&inside);
            if let Some(texture) = texture {
                return show(&frame, &texture);
            }
            inside.append(&gtk::Image::from_icon_name("image-missing-symbolic"));
            if expired {
                inside.append(&rows::label("Đã hết hạn", &["small", "dim"]));
            } else if !small && let Some(this) = this.upgrade() {
                let again = super::super::parts::link_button("Thử lại");
                this.again(&again, &item, &frame, &inside);
                inside.append(&again);
            }
        });
    }

    fn again(self: &Rc<Self>, button: &gtk::Button, item: &Rc<CloudItem>, frame: &gtk::Overlay, inside: &gtk::Box) {
        let (this, item) = (Rc::downgrade(self), Rc::clone(item));
        let (frame, inside) = (frame.downgrade(), inside.downgrade());
        button.connect_clicked(move |_| {
            let (Some(this), Some(frame), Some(inside)) = (this.upgrade(), frame.upgrade(), inside.upgrade()) else {
                return;
            };
            clear(&inside);
            if let Some(ui) = this.ui.upgrade() {
                this.thumbnail(&ui, &item, &frame, &inside, false);
            }
        });
    }

    // MARK: Actions

    fn chosen_items(&self) -> Vec<Rc<CloudItem>> {
        let chosen = self.chosen.borrow();
        self.items.borrow().iter().filter(|i| chosen.contains(&i.id)).cloned().collect()
    }

    fn tap(self: &Rc<Self>, item: &Rc<CloudItem>) {
        if self.choose.is_active() {
            self.toggle(item);
        } else if let Some(ui) = self.ui.upgrade() {
            ui.preview_cloud(item);
        }
    }

    fn toggle(self: &Rc<Self>, item: &CloudItem) {
        {
            let mut chosen = self.chosen.borrow_mut();
            if !chosen.remove(&item.id) {
                chosen.insert(item.id.clone());
            }
        }
        self.draw();
    }

    fn item_menu(self: &Rc<Self>, ui: &Rc<Ui>, item: &Rc<CloudItem>, cell: &gtk::Widget, x: f64, y: f64) {
        let (menu, mut items) = (gio::Menu::new(), Items::new(ui));
        let next = |items: &mut Items| menu.append_section(None, &std::mem::take(&mut items.section));
        let own = Rc::clone(item);
        items.add(&items.section, "Xem", None, move |ui| ui.preview_cloud(&own));
        let own = Rc::clone(item);
        items.add(&items.section, "Lưu về máy…", None, move |ui| {
            let (ui, item) = (Rc::clone(ui), Rc::clone(&own));
            glib::spawn_future_local(async move { ui.fetch_and_save(&item).await });
        });
        next(&mut items);
        let title = if self.chosen.borrow().contains(&item.id) { "Bỏ chọn" } else { "Chọn" };
        let (this, own) = (Rc::downgrade(self), Rc::clone(item));
        items.add(&items.section, title, None, move |_| {
            if let Some(this) = this.upgrade() {
                this.choose.set_active(true);
                this.toggle(&own);
            }
        });
        next(&mut items);
        let (this, own) = (Rc::downgrade(self), Rc::clone(item));
        items.add(&items.section, "Xoá dữ liệu…", None, move |_| {
            if let Some(this) = this.upgrade() {
                this.ask_delete(vec![Rc::clone(&own)]);
            }
        });
        next(&mut items);
        items.pop_up(&menu, self.body.upcast_ref(), cell, x, y);
    }

    fn ask_delete(self: &Rc<Self>, targets: Vec<Rc<CloudItem>>) {
        let Some(ui) = self.ui.upgrade().filter(|_| !targets.is_empty()) else { return };
        let title = match targets.len() {
            1 => "Xoá dữ liệu này?".to_owned(),
            n => format!("Xoá {n} mục?"),
        };
        let bytes: i64 = targets.iter().map(|i| i.size).sum();
        let text = format!(
            "{} dữ liệu sẽ được xoá và không thể khôi phục. Tin nhắn tương ứng cũng được xoá đồng bộ trên các thiết bị của bạn.",
            size(bytes)
        );
        let dialog = adw::AlertDialog::new(Some(&title), Some(&text));
        dialog.add_responses(&[("no", "Huỷ"), ("yes", "Xoá dữ liệu")]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("no"));
        dialog.set_close_response("no");
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await == "yes" {
                this.delete(&ui, &targets).await;
            }
        });
    }

    /// They leave the screen at once; what could not be deleted comes back.
    async fn delete(self: &Rc<Self>, ui: &Rc<Ui>, targets: &[Rc<CloudItem>]) {
        let keys: Vec<String> = targets.iter().map(|i| i.id.clone()).collect();
        self.items.borrow_mut().retain(|i| !keys.contains(&i.id));
        self.chosen.borrow_mut().retain(|id| !keys.contains(id));
        if self.chosen.borrow().is_empty() {
            self.choose.set_active(false);
        }
        self.draw();
        let command = Command::CloudDelete { keys };
        let done = match &ui.engine {
            Some(engine) => engine.core.request_cloud_action(command).await,
            None => demo::cloud_action(&mut ui.model.borrow_mut(), command),
        };
        if ui.engine.is_none() {
            ui.refresh();
        }
        if done.ok && done.failed.is_empty() {
            return ui.cloud_toast("Đã xoá dữ liệu");
        }
        let some = |why: &str| done.error.clone().unwrap_or_else(|| why.to_owned());
        ui.cloud_toast(&match done.deleted.len() {
            0 => some("Xoá không thành công"),
            n => format!("Đã xoá {n}/{} mục. {}", targets.len(), some("Một số mục không xoá được.")),
        });
        self.reload();
    }
}

impl Ui {
    async fn fetch_cloud(&self, item: &CloudItem) -> CloudFetch {
        match &self.engine {
            Some(engine) => engine.core.request_cloud_fetch(Command::CloudFetch { key: item.id.clone() }).await,
            None => demo::cloud_file(item),
        }
    }

    async fn fetch_and_save(self: &Rc<Self>, item: &CloudItem) {
        self.cloud_toast("Đang tải về…");
        match self.fetch_cloud(item).await {
            CloudFetch::Ready(file) => match self.save_cloud(&file, item).await {
                Some(Ok(())) => self.cloud_toast("Đã lưu về máy."),
                Some(Err(why)) => self.cloud_toast(&why),
                None => {}
            },
            CloudFetch::Expired => self.cloud_toast("Nội dung đã hết hạn trên zCloud."),
            CloudFetch::Failed(why) => self.cloud_toast(&why),
        }
    }

    /// Asks where, and copies the file there. `None`: the user left.
    async fn save_cloud(&self, file: &CloudFile, item: &CloudItem) -> Option<Result<(), String>> {
        let from = PathBuf::from(&file.path);
        let read = from.clone();
        let mut own = gio::spawn_blocking(move || extension(&read)).await.ok().flatten();
        if own.as_deref() == Some("jxl") && item.kind == CloudItemKind::Photo {
            // The name decides: .jpg and .png are converted, .jxl keeps the original.
            own = Some("jpg".to_owned());
        }
        let name = output_name(item, own.as_deref());
        let dialog = gtk::FileDialog::builder().title("Lưu về máy").accept_label("Lưu").initial_name(name).build();
        if let Some(folder) = glib::user_special_dir(glib::UserDirectory::Downloads) {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let to = dialog.save_future(Some(&self.window)).await.ok()?.path()?;
        let done = gio::spawn_blocking(move || replace(&from, &to)).await;
        let why = match done {
            Ok(Ok(())) => return Some(Ok(())),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "lỗi không rõ".to_owned(),
        };
        Some(Err(format!("Không lưu được tệp: {why}")))
    }

    /// One item, large. A file is only named here: it is saved, never opened from what someone sent.
    fn preview_cloud(self: &Rc<Self>, item: &Rc<CloudItem>) {
        let content = column(10);
        content.set_vexpand(true);
        let page = adw::ToolbarView::builder().content(&content).css_classes(["olaz"]).build();
        let under = format!("{} • {} • {}", size(item.size), chat_name(item), date(item.date_ms));
        let bar = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(&title(item), &under)).build();
        page.add_top_bar(&bar);
        let foot = gtk::Box::builder().spacing(10).css_classes(["cloud-foot"]).build();
        let note = rows::label("", &["small"]);
        note.set_hexpand(true);
        note.set_wrap(true);
        note.set_width_chars(16);
        let play = gtk::Button::with_label("Mở bằng ứng dụng khác");
        let save = gtk::Button::builder().label("Lưu về máy…").css_classes(["suggested-action"]).build();
        foot.append(&note);
        foot.append(&play);
        foot.append(&save);
        page.add_bottom_bar(&foot);
        let (width, height) = (self.window.width() * 9 / 10, self.window.height() * 9 / 10);
        let dialog = adw::Dialog::builder().title(title(item)).child(&page).content_width(width.min(980));
        let dialog = dialog.content_height(height.min(700)).build();

        let ready: Rc<RefCell<Option<CloudFile>>> = Rc::default();
        let (weak, own, file, says) = (Rc::downgrade(self), Rc::clone(item), Rc::clone(&ready), note.clone());
        save.connect_clicked(move |_| {
            let (Some(ui), Some(file)) = (weak.upgrade(), file.borrow().clone()) else { return };
            let (item, note) = (Rc::clone(&own), says.clone());
            glib::spawn_future_local(async move {
                match ui.save_cloud(&file, &item).await {
                    Some(Ok(())) => note.set_label("Đã lưu về máy"),
                    Some(Err(why)) => note.set_label(&why),
                    None => {}
                }
            });
        });
        let (window, file, says) = (self.window.downgrade(), Rc::clone(&ready), note.clone());
        play.connect_clicked(move |_| {
            let Some(path) = file.borrow().as_ref().map(|f| f.path.clone()) else { return };
            let (window, note) = (window.upgrade(), says.clone());
            glib::spawn_future_local(async move {
                let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
                if launcher.launch_future(window.as_ref()).await.is_err() {
                    note.set_label("Máy chưa có ứng dụng mở được tệp này.");
                }
            });
        });
        let parts = Preview { content, play, save, ready };
        parts.load(self, item);
        dialog.present(Some(&self.window));
    }
}

#[derive(Clone)]
struct Preview {
    content: gtk::Box,
    play: gtk::Button,
    save: gtk::Button,
    ready: Rc<RefCell<Option<CloudFile>>>,
}

impl Preview {
    fn load(&self, ui: &Rc<Ui>, item: &Rc<CloudItem>) {
        wait(&self.content, "Đang tải từ zCloud…");
        self.play.set_visible(false);
        self.save.set_visible(false);
        let (this, ui, item) = (self.clone(), Rc::clone(ui), Rc::clone(item));
        glib::spawn_future_local(async move {
            match ui.fetch_cloud(&item).await {
                CloudFetch::Ready(file) => this.show(file, &item).await,
                CloudFetch::Expired => {
                    let text = "Nội dung này không còn trên zCloud.";
                    notice(&this.content, "dialog-warning-symbolic", "Nội dung đã hết hạn", text);
                }
                CloudFetch::Failed(why) => {
                    notice(&this.content, "dialog-warning-symbolic", "Không tải được", &why);
                    let again = gtk::Button::builder().label("Thử lại").halign(gtk::Align::Center).build();
                    let (weak, own) = (Rc::downgrade(&ui), Rc::clone(&item));
                    let parts = this.clone();
                    again.connect_clicked(move |_| {
                        if let Some(ui) = weak.upgrade() {
                            parts.load(&ui, &own);
                        }
                    });
                    this.content.append(&again);
                }
            }
        });
    }

    async fn show(&self, file: CloudFile, item: &CloudItem) {
        self.save.set_visible(true);
        let path = PathBuf::from(&file.path);
        self.ready.replace(Some(file));
        if item.kind == CloudItemKind::Photo {
            let read = path.clone();
            let picture = gio::spawn_blocking(move || crate::picture::texture_of(&read)).await.ok().flatten();
            if let Some(picture) = picture {
                clear(&self.content);
                self.content.set_valign(gtk::Align::Fill);
                let picture = gtk::Picture::builder().paintable(&picture).content_fit(gtk::ContentFit::ScaleDown);
                let picture = picture.can_shrink(true).vexpand(true).alternative_text(title(item)).build();
                return self.content.append(&picture);
            }
        }
        // By name and by content, as in a chat: only sound and video go to another program.
        let sound_or_film = matches!(item.kind, CloudItemKind::Video | CloudItemKind::Voice);
        let plays = sound_or_film && gio::spawn_blocking(move || is_media(&path)).await.unwrap_or(false);
        self.play.set_visible(plays);
        let icon = match item.kind {
            CloudItemKind::Video => "media-playback-start-symbolic",
            CloudItemKind::Voice => "audio-input-microphone-symbolic",
            _ => "text-x-generic-symbolic",
        };
        notice(&self.content, icon, &title(item), &kind_line(item));
    }
}

fn distinct(items: Vec<CloudItem>) -> Vec<Rc<CloudItem>> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|i| seen.insert(i.id.clone())).map(Rc::new).collect()
}

fn title(item: &CloudItem) -> String {
    match item.kind {
        _ if !item.title.is_empty() => item.title.clone(),
        CloudItemKind::Other => "Nội dung".to_owned(),
        kind => kind_title(kind).to_owned(),
    }
}

fn chat_name(item: &CloudItem) -> &str {
    if item.conversation_name.is_empty() { "Trò chuyện" } else { &item.conversation_name }
}

fn kind_line(item: &CloudItem) -> String {
    match item.kind {
        CloudItemKind::Video | CloudItemKind::Voice if item.duration > 0.0 => {
            format!("{} • {}", kind_title(item.kind), clock(item.duration))
        }
        CloudItemKind::File if !item.ext.is_empty() => item.ext.to_uppercase(),
        kind => kind_title(kind).to_owned(),
    }
}

/// "3:05".
fn clock(seconds: f64) -> String {
    #[expect(clippy::cast_possible_truncation, reason = "a length in seconds")]
    let all = seconds.round().max(0.0) as i64;
    match all / 3600 {
        0 => format!("{}:{:02}", all / 60, all % 60),
        hours => format!("{hours}:{:02}:{:02}", all / 60 % 60, all % 60),
    }
}

/// What the file is by its first bytes: the cache keeps it under another name.
fn extension(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(std::fs::File::open(path).ok()?, 4096), &mut head).ok()?;
    let known = match &*gio::content_type_guess(None::<&Path>, head.as_slice()).0 {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/jxl" => "jxl",
        "image/heif" | "image/heic" => "heic",
        "video/mp4" | "video/quicktime" => "mp4",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/mpeg" => "mp3",
        "audio/AMR" => "amr",
        "audio/ogg" | "audio/x-vorbis+ogg" => "ogg",
        "application/pdf" => "pdf",
        _ => return path.extension().map(|e| e.to_string_lossy().into_owned()),
    };
    Some(known.to_owned())
}

/// The name a saved item gets: a file keeps the sender's, the others are named after their time.
fn output_name(item: &CloudItem, own: Option<&str>) -> String {
    let at = item.date_ms.and_then(rows::local).and_then(|d| d.format("%Y-%m-%d %H.%M.%S").ok()).unwrap_or_default();
    let (name, ext) = match item.kind {
        CloudItemKind::File => {
            let name = if item.title.is_empty() { "File zCloud" } else { &item.title };
            let ext = if item.ext.is_empty() { own } else { Some(item.ext.as_str()) };
            return sanitized_file_name(name, ext);
        }
        CloudItemKind::Photo => ("Ảnh zCloud", own.or(Some("jpg"))),
        CloudItemKind::Video => ("Video zCloud", own.or(Some("mp4"))),
        CloudItemKind::Voice => ("Tin nhắn thoại", own.or(Some("m4a"))),
        CloudItemKind::Other => ("zCloud", own),
    };
    // The dots of the time are not the start of an extension.
    let name = format!("{name} {at}");
    ext.map_or_else(|| name.trim().to_owned(), |ext| format!("{}.{ext}", name.trim()))
}

/// Copies beside `to` first: a failure leaves the file that was there.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut beside = to.file_name().unwrap_or_default().to_owned();
    beside.push(".olaz-tmp");
    let beside = to.with_file_name(beside);
    let format = match to.extension().map(|e| e.to_ascii_lowercase()).and_then(|e| e.into_string().ok()).as_deref() {
        Some("jpg" | "jpeg") => Some("jpeg"),
        Some("png") => Some("png"),
        _ => None,
    };
    let done = match format.and_then(|format| crate::picture::converted(from, format)) {
        Some(photo) => std::fs::write(&beside, photo),
        None => std::fs::copy(from, &beside).map(drop),
    };
    let done = done.and_then(|()| std::fs::rename(&beside, to));
    if done.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: CloudItemKind, title: &str, ext: &str) -> CloudItem {
        CloudItem {
            id: "k".into(),
            kind,
            conversation_id: "5".into(),
            conversation_name: String::new(),
            size: 1,
            date_ms: None,
            title: title.into(),
            ext: ext.into(),
            duration: 0.0,
            width: 0,
            height: 0,
        }
    }

    #[test]
    fn names_of_saved_files() {
        assert_eq!(output_name(&item(CloudItemKind::File, "Hóa đơn.pdf", "pdf"), Some("zip")), "Hóa đơn.pdf");
        assert_eq!(output_name(&item(CloudItemKind::File, "../../.bashrc", ""), None).contains('/'), false);
        assert_eq!(output_name(&item(CloudItemKind::Photo, "", ""), Some("png")), "Ảnh zCloud.png");
        let dated = CloudItem { date_ms: Some(1_700_000_000_000), ..item(CloudItemKind::Voice, "", "") };
        let name = output_name(&dated, None);
        assert!(name.starts_with("Tin nhắn thoại 2023-11-1") && name.ends_with(".m4a"), "{name}");
    }

    #[test]
    fn lengths() {
        assert_eq!([5.4, 65.0, 3_725.0].map(clock), ["0:05", "1:05", "1:02:05"]);
    }

    #[test]
    fn a_failed_save_leaves_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b.txt"));
        std::fs::write(&to, "cũ").unwrap();
        assert!(replace(&from, &to).is_err());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "cũ");
        std::fs::write(&from, "mới").unwrap();
        replace(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "mới");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
