//! "zCloud": how full it is, the plan, what it keeps by kind and by chat, its settings. Also the bar in the sidebar.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use olaz_core::cloud::{CloudBreakdown, CloudConversation, CloudItemKind, CloudPlan, CloudPlanKind};
use olaz_core::{CloudSnapshotState, Command};

use super::super::parts::{clear, column, scrolled, waiting};
use super::super::places::Place;
use super::super::{Ui, icon_button, rows};
use super::cloud_media::{Browser, Scope};
use super::entries::MY_CLOUD;
use crate::model::fold;

/// The colours of the Mac's bar: media, backup, my cloud, family.
const MEDIA: &str = "#FF9500";
const BACKUP: &str = "#34C759";
const MINE: &str = "#FFCC00";
const FAMILY: &str = "#5C85C7";

#[derive(Clone, Debug, PartialEq)]
enum Route {
    Media,
    Chats,
    MyCloud,
    Plan,
    Settings,
    /// One chat of [`Route::Chats`]: id and name.
    Chat(String, String),
}

/// `None` starts the second group of rows.
const ROUTES: [Option<(&str, &str, Route)>; 6] = [
    Some(("image-x-generic-symbolic", "Tin nhắn media", Route::Media)),
    Some(("chat-message-new-symbolic", "Theo trò chuyện", Route::Chats)),
    Some(("folder-symbolic", MY_CLOUD, Route::MyCloud)),
    None,
    Some(("drive-harddisk-symbolic", "Thông tin gói", Route::Plan)),
    Some(("emblem-system-symbolic", "Cài đặt zCloud", Route::Settings)),
];

#[derive(Default)]
pub(super) struct Cloud {
    /// Under the zCloud row of the sidebar.
    side: OnceCell<(gtk::Box, gtk::Label, gtk::DrawingArea)>,
    page: OnceCell<Page>,
    /// What is drawn.
    shown: RefCell<CloudSnapshotState>,
}

struct Page {
    card: gtk::Box,
    routes: gtk::ListBox,
    detail: adw::Bin,
    toasts: adw::ToastOverlay,
    route: RefCell<Option<Route>>,
    browser: RefCell<Option<Rc<Browser>>>,
    chats: RefCell<Option<Chats>>,
}

/// "Theo trò chuyện".
struct Chats {
    search: gtk::SearchEntry,
    by_size: gtk::DropDown,
    store: gio::ListStore,
    shown: RefCell<Vec<CloudConversation>>,
    body: gtk::Stack,
    instead: gtk::Box,
}

/// Media screens belong to a paid plan. Until the plan is known they are there.
fn has_media(plan: Option<&CloudPlan>) -> bool {
    plan.is_none_or(|p| !matches!(p.kind, CloudPlanKind::Free | CloudPlanKind::AfterGrace))
}

/// "1,28 GB": units of 1024 as Zalo counts, two decimals from GB on, one for MB.
pub(super) fn size(bytes: i64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "shown with two decimals")]
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = [0, 0, 1, 2, 2][unit];
    let mut text = format!("{value:.decimals$}");
    if decimals > 0 {
        text = text.trim_end_matches('0').trim_end_matches('.').replace('.', ",");
    }
    format!("{text} {}", ["B", "KB", "MB", "GB", "TB"][unit])
}

pub(super) fn date(ms: Option<i64>) -> String {
    let day = ms.and_then(rows::local).and_then(|d| d.format("%d/%m/%Y").ok());
    day.map_or_else(|| "—".to_owned(), Into::into)
}

pub(super) fn bytes_of(all: &CloudBreakdown, kind: CloudItemKind) -> i64 {
    match kind {
        CloudItemKind::Photo => all.photo,
        CloudItemKind::Video => all.video,
        CloudItemKind::File => all.file,
        CloudItemKind::Voice => all.voice,
        CloudItemKind::Other => 0,
    }
}

pub(super) fn kind_title(kind: CloudItemKind) -> &'static str {
    match kind {
        CloudItemKind::Photo => "Ảnh",
        CloudItemKind::Video => "Video",
        CloudItemKind::File => "File",
        CloudItemKind::Voice => "Tin nhắn thoại",
        CloudItemKind::Other => "Khác",
    }
}

/// The parts of a bar: colour and share of the width, 0 to 1.
fn shares(parts: &[(&'static str, i64)], whole: i64) -> Vec<(&'static str, f64)> {
    let used: i64 = parts.iter().map(|p| p.1.max(0)).sum();
    let whole = whole.max(used).max(1);
    #[expect(clippy::cast_precision_loss, reason = "a width")]
    parts.iter().filter(|p| p.1 > 0).map(|p| (p.0, p.1 as f64 / whole as f64)).collect()
}

fn bar(height: i32) -> gtk::DrawingArea {
    let bar = gtk::DrawingArea::builder().content_height(height).hexpand(true).css_classes(["usage"]).build();
    bar.set_overflow(gtk::Overflow::Hidden);
    bar.set_valign(gtk::Align::Center);
    bar
}

fn draw_bar(bar: &gtk::DrawingArea, parts: Vec<(&'static str, f64)>) {
    bar.set_draw_func(move |_, cr, width, height| {
        let mut x = 0.0;
        for (color, share) in &parts {
            let color = gtk::gdk::RGBA::parse(*color).unwrap_or(gtk::gdk::RGBA::BLUE);
            let part = (f64::from(width) * share).max(2.0);
            cr.set_source_rgb(color.red().into(), color.green().into(), color.blue().into());
            cr.rectangle(x, 0.0, part, height.into());
            // A surface that cannot be drawn on has nothing to show either.
            let _ = cr.fill();
            x += part + 1.5;
        }
    });
}

fn plan_parts(plan: &CloudPlan) -> Vec<(&'static str, f64)> {
    let parts =
        [(MEDIA, plan.cloud_media), (BACKUP, plan.message_backup), (MINE, plan.my_cloud), (FAMILY, plan.family)];
    shares(&parts, plan.quota)
}

fn plan_title(plan: &CloudPlan) -> &str {
    match plan.kind {
        CloudPlanKind::Paid | CloudPlanKind::Grace => &plan.name,
        CloudPlanKind::Free | CloudPlanKind::AfterGrace => "Gói miễn phí",
    }
}

fn plan_status(plan: &CloudPlan) -> String {
    match plan.kind {
        CloudPlanKind::Paid if plan.expire_at_ms.is_some() => {
            format!("Đang hoạt động • hết hạn {}", date(plan.expire_at_ms))
        }
        CloudPlanKind::Paid => "Đang hoạt động".to_owned(),
        CloudPlanKind::Grace => "Đã hết hạn — dữ liệu còn được giữ trong thời gian gia hạn".to_owned(),
        CloudPlanKind::Free => "Chỉ lưu trữ Cloud của tôi".to_owned(),
        CloudPlanKind::AfterGrace => "Đã hết thời gian gia hạn zCloud".to_owned(),
    }
}

/// A title, the value at the other end.
fn pair(title: &gtk::Label, value: &gtk::Label) -> gtk::Box {
    let out = gtk::Box::builder().spacing(12).css_classes(["pair"]).build();
    title.set_hexpand(true);
    value.set_xalign(1.0);
    value.set_wrap(true);
    value.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
    out.append(title);
    out.append(value);
    out
}

fn card(title: &str) -> gtk::Box {
    let out = column(10);
    out.add_css_class("cloud-card");
    if !title.is_empty() {
        out.append(&rows::label(title, &["card-title"]));
    }
    out
}

fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = rows::label(text, classes);
    label.set_wrap(true);
    label.set_width_chars(20);
    label
}

/// An icon with one or two lines under it, in the middle of the page.
pub(super) fn notice(into: &gtk::Box, icon: &str, title: &str, text: &str) {
    clear(into);
    into.set_valign(gtk::Align::Center);
    into.append(&gtk::Image::builder().icon_name(icon).pixel_size(44).css_classes(["dim"]).build());
    into.append(&gtk::Label::builder().label(title).css_classes(["instead-title"]).build());
    if !text.is_empty() {
        let text = gtk::Label::builder().label(text).wrap(true).width_chars(24).max_width_chars(50);
        into.append(&text.justify(gtk::Justification::Center).css_classes(["dim"]).build());
    }
}

pub(super) fn wait(into: &gtk::Box, text: &str) {
    clear(into);
    into.set_valign(gtk::Align::Center);
    into.append(&waiting());
    into.append(&gtk::Label::builder().label(text).css_classes(["dim"]).build());
}

/// The top line of the right side: title, detail, buttons, window controls.
pub(super) fn head(title: &str, detail: &gtk::Label, buttons: &gtk::Box, back: Option<&gtk::Button>) -> gtk::Widget {
    let bar = gtk::Box::builder().spacing(8).css_classes(["chat-header"]).build();
    if let Some(back) = back {
        bar.append(back);
    }
    let text = column(0);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    let title = rows::label(title, &["title"]);
    title.set_ellipsize(pango::EllipsizeMode::End);
    text.append(&title);
    detail.set_visible(!detail.label().is_empty());
    detail.connect_label_notify(|detail| detail.set_visible(!detail.label().is_empty()));
    text.append(detail);
    bar.append(&text);
    bar.append(buttons);
    bar.append(&gtk::WindowControls::new(gtk::PackType::End));
    gtk::WindowHandle::builder().child(&bar).build().upcast()
}

fn detail_label() -> gtk::Label {
    rows::label("", &["subtitle", "dim"])
}

impl Ui {
    pub(super) fn connect_cloud(self: &Rc<Self>) {
        self.connect_cloud_bar();
        let left = column(0);
        left.add_css_class("list-pane");
        left.set_size_request(312, -1);
        left.set_hexpand(false);
        let title = rows::label("zCloud", &["column-title"]);
        title.set_margin_start(16);
        title.set_size_request(-1, 46);
        left.append(&gtk::WindowHandle::builder().child(&title).build());
        let inside = column(12);
        let card = card("");
        let routes = gtk::ListBox::builder().css_classes(["cloud-routes"]).build();
        routes.update_property(&[gtk::accessible::Property::Label("zCloud")]);
        for route in ROUTES {
            let Some((icon, title, _)) = route else {
                let gap = gtk::ListBoxRow::builder().selectable(false).activatable(false).css_classes(["gap"]);
                routes.append(&gap.child(&gtk::Separator::new(gtk::Orientation::Horizontal)).build());
                continue;
            };
            let line = gtk::Box::builder().spacing(10).build();
            line.append(&gtk::Image::from_icon_name(icon));
            line.append(&rows::label(title, &[]));
            routes.append(&gtk::ListBoxRow::builder().child(&line).build());
        }
        inside.append(&card);
        inside.append(&routes);
        left.append(&scrolled(&inside));
        let detail = adw::Bin::builder().hexpand(true).build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&detail));
        toasts.add_css_class("chat-pane");
        let root = gtk::Box::builder().css_classes(["cloud"]).build();
        root.append(&left);
        root.append(&toasts);

        let weak = Rc::downgrade(self);
        routes.connect_row_selected(move |_, row| {
            let at = row.and_then(|r| usize::try_from(r.index()).ok());
            if let (Some(ui), Some(Some((_, _, route)))) = (weak.upgrade(), at.and_then(|at| ROUTES.get(at))) {
                ui.show_cloud(route.clone());
            }
        });
        let _ = self.lists.cloud.page.set(Page {
            card,
            routes,
            detail,
            toasts,
            route: RefCell::default(),
            browser: RefCell::default(),
            chats: RefCell::default(),
        });
        let weak = Rc::downgrade(self);
        self.places.add_page("zcloud", &root, move || {
            if let Some(ui) = weak.upgrade() {
                ui.open_cloud();
            }
        });
    }

    fn connect_cloud_bar(&self) {
        let Some(line) = self.places.content(Place::Page("zcloud")) else { return };
        let Some(row) = line.parent().and_downcast::<gtk::ListBoxRow>() else { return };
        let (text, bar) = (rows::label("", &["dim", "usage-text"]), bar(4));
        text.set_ellipsize(pango::EllipsizeMode::End);
        let under = column(4);
        under.append(&text);
        under.append(&bar);
        under.set_visible(false);
        let out = column(4);
        row.set_child(gtk::Widget::NONE);
        out.append(&line);
        out.append(&under);
        row.set_child(Some(&out));
        let _ = self.lists.cloud.side.set((under, text, bar));
    }

    fn open_cloud(self: &Rc<Self>) {
        // The answer, and what the walk through the history finds, come as changes.
        self.act(Command::RefreshCloud);
        self.act(Command::StartCloudBackfill);
        self.draw_cloud_card();
        let Some(page) = self.lists.cloud.page.get() else { return };
        let open = page.route.borrow().is_some();
        if !open {
            let first = if has_media(self.model.borrow().cloud.plan.as_ref()) { 0 } else { 2 };
            page.routes.select_row(page.routes.row_at_index(first).as_ref());
        }
    }

    pub(super) fn cloud_toast(&self, text: &str) {
        if let Some(page) = self.lists.cloud.page.get() {
            page.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).timeout(4).build());
        }
    }

    /// After every batch of changes; cheap while nothing of zCloud changed.
    pub(super) fn refresh_cloud(self: &Rc<Self>) {
        let cloud = &self.lists.cloud;
        let (new, old) = {
            let model = self.model.borrow();
            if model.cloud == *cloud.shown.borrow() {
                return;
            }
            let old = cloud.shown.replace(model.cloud.clone());
            (model.cloud.clone(), old)
        };
        if let Some((under, text, bar)) = cloud.side.get()
            && new.plan != old.plan
        {
            let plan = new.plan.as_ref().filter(|p| p.quota > 0);
            under.set_visible(plan.is_some());
            if let Some(plan) = plan {
                text.set_label(&format!("Đã dùng {} trên {}", size(plan.usage + plan.family), size(plan.quota)));
                text.set_tooltip_text(Some(&text.label()));
                draw_bar(bar, plan_parts(plan));
            }
        }
        let Some(page) = cloud.page.get() else { return };
        self.draw_cloud_card();
        let media = has_media(new.plan.as_ref());
        for at in 0..2 {
            if let Some(row) = page.routes.row_at_index(at) {
                row.set_visible(media);
            }
        }
        let route = page.route.borrow().clone();
        match route {
            // A free account keeps nothing but "Cloud của tôi".
            Some(Route::Media | Route::Chats | Route::Chat(..)) if !media => {
                page.routes.select_row(page.routes.row_at_index(2).as_ref());
            }
            // Only for what the page shows: drawn anew it is back at its top.
            Some(Route::Plan) => {
                let shown = |c: &CloudSnapshotState| (c.plan.clone(), c.media, c.my_cloud_types);
                if shown(&new) != shown(&old) {
                    self.show_cloud(Route::Plan);
                }
            }
            Some(Route::Settings) => {
                if (&new.settings, &new.plan) != (&old.settings, &old.plan) {
                    self.show_cloud(Route::Settings);
                }
            }
            Some(Route::Chats) => self.fill_cloud_chats(),
            Some(Route::MyCloud) if new.self_id != old.self_id => self.show_cloud(Route::MyCloud),
            Some(_) => {
                let browser = page.browser.borrow().clone();
                if let Some(browser) = browser {
                    browser.on_change(new.changed != old.changed);
                }
            }
            None => {}
        }
    }

    fn draw_cloud_card(&self) {
        let Some(page) = self.lists.cloud.page.get() else { return };
        clear(&page.card);
        let model = self.model.borrow();
        let title = rows::label("Dung lượng lưu trữ", &["name"]);
        let Some(plan) = &model.cloud.plan else {
            page.card.append(&title);
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&gtk::Spinner::builder().spinning(true).build());
            line.append(&rows::label("Đang tính toán…", &["dim", "small"]));
            return page.card.append(&line);
        };
        let used = format!("{} / {}", size(plan.usage + plan.family), size(plan.quota));
        page.card.append(&pair(&title, &rows::label(&used, &["dim", "small"])));
        let bar = bar(8);
        draw_bar(&bar, plan_parts(plan));
        page.card.append(&bar);
        let legend = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(8);
        let legend = legend.max_children_per_line(2).min_children_per_line(2).build();
        for (color, title, shown) in [
            (MEDIA, "Media", plan.is_paid() || plan.cloud_media > 0),
            (BACKUP, "Sao lưu", plan.is_paid() || plan.message_backup > 0),
            (MINE, MY_CLOUD, true),
            (FAMILY, "Gia đình", plan.family > 0),
        ] {
            if shown {
                let line = gtk::Box::builder().spacing(4).build();
                line.append(&super::entries::dot(color, 7));
                line.append(&rows::label(title, &["dim", "small"]));
                legend.insert(&gtk::FlowBoxChild::builder().child(&line).focusable(false).build(), -1);
            }
        }
        page.card.append(&legend);
        page.card.append(&rows::label(&format!("Còn trống {}", size(plan.remaining())), &["dim", "small"]));
    }

    fn show_cloud(self: &Rc<Self>, route: Route) {
        let Some(page) = self.lists.cloud.page.get() else { return };
        // Rows are let go before the view that shows them.
        if let Some(browser) = page.browser.take() {
            browser.close();
        }
        if let Some(chats) = page.chats.take() {
            chats.store.remove_all();
        }
        page.route.replace(Some(route.clone()));
        let browser = match &route {
            Route::Media => Some(Browser::new(self, Scope::All, None)),
            Route::MyCloud => {
                let me = self.model.borrow().self_chat().map(str::to_owned);
                me.map(|id| Browser::new(self, Scope::MyCloud(id), None))
            }
            Route::Chat(id, name) => {
                let back = icon_button("go-previous-symbolic", "Theo trò chuyện");
                self.on_click(&back, |ui| ui.show_cloud(Route::Chats));
                Some(Browser::new(self, Scope::Chat(id.clone(), name.clone()), Some(&back)))
            }
            Route::Chats | Route::Plan | Route::Settings => None,
        };
        if let Some(browser) = browser {
            page.detail.set_child(Some(&browser.root));
            browser.reload();
            page.browser.replace(Some(browser));
            return;
        }
        let root = column(0);
        let top = |title: &str| head(title, &detail_label(), &gtk::Box::default(), None);
        match route {
            Route::Chats => {
                root.append(&top("Theo trò chuyện"));
                root.append(&self.cloud_chats(page));
            }
            Route::Settings => {
                root.append(&top("Cài đặt zCloud"));
                root.append(&self.cloud_settings());
            }
            Route::Plan => {
                root.append(&top("Thông tin gói"));
                root.append(&cloud_plan(&self.model.borrow().cloud));
            }
            _ => {
                root.append(&top(MY_CLOUD));
                root.append(&gtk::Spinner::builder().spinning(true).vexpand(true).build());
            }
        }
        page.detail.set_child(Some(&root));
        self.fill_cloud_chats();
    }

    // MARK: By chat

    fn cloud_chats(self: &Rc<Self>, page: &Page) -> gtk::Widget {
        let search = gtk::SearchEntry::builder().placeholder_text("Nhập tên trò chuyện").css_classes(["search"]);
        let search = search.hexpand(true).build();
        let by_size = gtk::DropDown::from_strings(&["Dung lượng", "Hoạt động gần nhất"]);
        by_size.set_tooltip_text(Some("Sắp xếp"));
        by_size.update_property(&[gtk::accessible::Property::Label("Sắp xếp")]);
        let line = gtk::Box::builder().spacing(10).css_classes(["cloud-tools"]).build();
        line.append(&search);
        line.append(&by_size);
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .single_click_activate(true)
            .css_classes(["cloud-list"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label("Theo trò chuyện")]);
        view.set_factory(Some(&self.factory(|ui, c: &CloudConversation| {
            let out = gtk::Box::builder().spacing(12).css_classes(["cloud-line"]).build();
            out.append(&rows::avatar(c.avatar.as_deref(), &c.name, 40, &ui.images));
            let words = column(1);
            words.set_hexpand(true);
            words.set_valign(gtk::Align::Center);
            let name = rows::label(&c.name, &["name"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            words.append(&name);
            words.append(&rows::label(if c.is_group { "Nhóm" } else { "Cá nhân" }, &["dim", "small"]));
            out.append(&words);
            out.append(&rows::label(&size(c.total), &["name"]));
            let day = c.last_activity_ms.map_or_else(|| "--".to_owned(), |ms| date(Some(ms)));
            let day = rows::label(&day, &["dim", "small"]);
            day.set_size_request(82, -1);
            day.set_xalign(1.0);
            out.append(&day);
            out.append(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["dim"]).build());
            out.upcast()
        })));
        let weak = Rc::downgrade(self);
        view.connect_activate(move |view, at| {
            let item = view.model().and_then(|m| m.item(at)).and_downcast::<glib::BoxedAnyObject>();
            if let (Some(ui), Some(item)) = (weak.upgrade(), item) {
                let route = {
                    let c = item.borrow::<CloudConversation>();
                    Route::Chat(c.id.clone(), c.name.clone())
                };
                ui.show_cloud(route);
            }
        });
        let weak = Rc::downgrade(self);
        search.connect_search_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.fill_cloud_chats();
            }
        });
        let weak = Rc::downgrade(self);
        by_size.connect_selected_notify(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.fill_cloud_chats();
            }
        });
        let (body, instead) = (gtk::Stack::builder().vexpand(true).build(), column(10));
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view).build();
        body.add_named(&scroll, Some("list"));
        body.add_named(&instead, Some("instead"));
        let out = column(0);
        out.append(&line);
        out.append(&body);
        page.chats.replace(Some(Chats { search, by_size, store, shown: RefCell::default(), body, instead }));
        out.upcast()
    }

    fn fill_cloud_chats(&self) {
        let Some(page) = self.lists.cloud.page.get() else { return };
        let chats = page.chats.borrow();
        let Some(chats) = &*chats else { return };
        let query = chats.search.text();
        let model = self.model.borrow();
        let found = cloud_chats(&model, &query, chats.by_size.selected() == 0);
        let instead = if !model.cloud.loaded {
            wait(&chats.instead, "Đang tính toán…");
            true
        } else if !model.cloud.hidden_lookup || !model.flags.hidden_known {
            let text = "Chưa xác định được các trò chuyện ẩn nên dữ liệu theo trò chuyện tạm thời bị ẩn.";
            notice(&chats.instead, "changes-prevent-symbolic", "Chưa thể hiển thị", text);
            true
        } else if found.is_empty() {
            let title = if query.trim().is_empty() { "Chưa có dữ liệu" } else { "Không tìm thấy" };
            notice(&chats.instead, "chat-message-new-symbolic", title, "");
            true
        } else {
            false
        };
        drop(model);
        self.splice(&chats.store, &chats.shown, found, |c| &c.id);
        chats.body.set_visible_child_name(if instead { "instead" } else { "list" });
    }

    // MARK: Settings

    fn cloud_settings(self: &Rc<Self>) -> gtk::Widget {
        let content = column(16);
        let (settings, hint) = {
            let cloud = &self.model.borrow().cloud;
            (cloud.settings.clone(), offload_hint(cloud))
        };
        let days = settings.ttl_days.max(1);
        let what = format!(
            "Nội dung đã lưu trên zCloud sẽ được gỡ khỏi máy sau {days} ngày. Bạn có thể xem lại những nội dung này bất kỳ lúc nào."
        );
        let first = card("");
        let line = gtk::Box::builder().spacing(14).build();
        let words = column(4);
        words.set_hexpand(true);
        words.append(&rows::label("Tự động giải phóng dung lượng", &["card-title"]));
        words.append(&wrapped(&what, &["dim"]));
        line.append(&words);
        let switch = gtk::Switch::builder().valign(gtk::Align::Start).active(settings.offload_enabled).build();
        switch.update_property(&[gtk::accessible::Property::Label("Tự động giải phóng dung lượng")]);
        switch.set_sensitive(settings.offload_available);
        line.append(&switch);
        first.append(&line);
        if !hint.is_empty() {
            first.append(&wrapped(&hint, &["dim", "small"]));
        }
        let error = wrapped("", &["error", "small"]);
        error.set_visible(false);
        first.append(&error);
        let busy: Rc<Cell<bool>> = Rc::default();
        let weak = Rc::downgrade(self);
        switch.connect_state_set(move |switch, on| {
            let Some(ui) = weak.upgrade().filter(|_| !busy.get() && switch.state() != on) else {
                return glib::Propagation::Proceed;
            };
            let (switch, error, what, busy) = (switch.clone(), error.clone(), what.clone(), Rc::clone(&busy));
            busy.set(true);
            glib::spawn_future_local(async move {
                let failed = ui.set_offload(on, &what).await;
                error.set_label(failed.as_ref().and_then(|e| e.as_deref()).unwrap_or_default());
                error.set_visible(!error.label().is_empty());
                let now = if failed.is_some() { !on } else { on };
                switch.set_active(now);
                switch.set_state(now);
                busy.set(false);
            });
            // The switch moves on its own, its state only once the answer is there.
            glib::Propagation::Stop
        });
        content.append(&first);
        let help = card("Hỗ trợ");
        help.append(&wrapped("Quản lý gói, gia hạn và cài đặt lưu trữ (Tin nhắn media, Cloud của tôi, Sao lưu tin nhắn) được thực hiện trên Zalo điện thoại.", &["dim"]));
        content.append(&help);
        centred(content, 680)
    }

    /// Asks, then sets. `Some` when it stays as it was, with the reason if it is an error.
    async fn set_offload(self: &Rc<Self>, on: bool, what: &str) -> Option<Option<String>> {
        let (title, text, yes) = if on {
            ("Bật tự động giải phóng dung lượng?", what, "Bật")
        } else {
            let text = "Zalo sẽ không tự động gỡ nội dung đã lưu trên zCloud khỏi máy nữa.";
            ("Tắt tự động giải phóng dung lượng?", text, "Tắt")
        };
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_responses(&[("no", "Huỷ"), ("yes", yes)]);
        dialog.set_default_response(Some("yes"));
        dialog.set_close_response("no");
        if dialog.choose_future(Some(&self.window)).await != "yes" {
            return Some(None);
        }
        let command = Command::CloudSetOffload { enabled: on };
        let done = match &self.engine {
            Some(engine) => engine.core.request_cloud_action(command).await,
            None => crate::demo::cloud_action(&mut self.model.borrow_mut(), command),
        };
        let why = done.error.unwrap_or_else(|| "Không thay đổi được cài đặt.".to_owned());
        (!done.ok).then_some(Some(why))
    }
}

/// Why the switch cannot be used, or when it last did something.
fn offload_hint(cloud: &CloudSnapshotState) -> String {
    let settings = &cloud.settings;
    if settings.offload_available {
        let last = settings.last_offload_at_ms.filter(|_| settings.last_offload_size > 0).and_then(rows::local);
        return match last.and_then(|d| d.format("%H:%M %d/%m/%Y").ok()) {
            _ if !settings.offload_enabled => String::new(),
            Some(at) => format!(
                "Tối ưu dung lượng gần nhất lúc {at}, giải phóng {} trên máy tính.",
                size(settings.last_offload_size)
            ),
            None => "Quá trình dọn dẹp diễn ra tự động, bạn sẽ nhận được thông báo khi hoàn tất.".to_owned(),
        };
    }
    match &cloud.plan {
        None => "Đang tải thông tin gói…",
        Some(p) if !p.is_paid() => "Tính năng này chỉ hoạt động khi bạn nâng cấp zCloud.",
        Some(p) if !p.has_key => "Vui lòng mở Zalo trên điện thoại để hoàn tất đồng bộ.",
        Some(_) => "Tính năng tạm thời chưa khả dụng, vui lòng thử lại sau.",
    }
    .to_owned()
}

/// The chats that keep something in the cloud, under the name the conversation list has for them.
fn cloud_chats(model: &crate::model::Model, query: &str, by_size: bool) -> Vec<CloudConversation> {
    let query = fold(query);
    if !model.cloud.hidden_lookup || !model.flags.hidden_known {
        return Vec::new();
    }
    let known: std::collections::HashMap<&str, _> = model.conversations.iter().map(|c| (c.id.as_str(), c)).collect();
    let named = |c: &CloudConversation| {
        let mut out = c.clone();
        let known = known.get(c.id.as_str());
        if out.name.is_empty() {
            let other = if c.is_group { "Nhóm" } else { "Trò chuyện" };
            out.name = known.map_or_else(|| other.to_owned(), |k| k.name.clone());
        }
        out.avatar = out.avatar.or_else(|| known.and_then(|k| k.avatar.clone()));
        out
    };
    let shown = model.cloud.conversations.iter().filter(|c| !model.flags.is_hidden(&c.id));
    let mut out: Vec<_> = shown.map(named).filter(|c| fold(&c.name).contains(&query)).collect();
    out.sort_by_key(|c| std::cmp::Reverse(if by_size { c.total } else { c.last_activity_ms.unwrap_or(i64::MIN) }));
    out
}

fn centred(content: gtk::Box, width: i32) -> gtk::Widget {
    content.set_margin_top(20);
    let middle = adw::Clamp::builder().maximum_size(width).child(&content).build();
    let outer = column(0);
    outer.append(&middle);
    scrolled(&outer).upcast()
}

fn cloud_plan(cloud: &CloudSnapshotState) -> gtk::Widget {
    let content = column(16);
    let Some(plan) = &cloud.plan else {
        content.set_vexpand(true);
        wait(&content, "Đang tính toán…");
        return content.upcast();
    };
    let first = card("");
    let line = gtk::Box::builder().spacing(14).build();
    let icon = gtk::Image::builder().icon_name("drive-harddisk-symbolic").pixel_size(28).css_classes(["file-icon"]);
    line.append(&icon.width_request(56).height_request(56).valign(gtk::Align::Center).build());
    let words = column(3);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    words.append(&wrapped(plan_title(plan), &["big-name"]));
    words.append(&wrapped(&plan_status(plan), &["dim"]));
    line.append(&words);
    let quota = rows::label(&size(plan.quota), &["quota"]);
    quota.set_valign(gtk::Align::Center);
    line.append(&quota);
    first.append(&line);
    content.append(&first);

    let usage = card("");
    let used = format!("Đã dùng {} • Còn trống {}", size(plan.usage + plan.family), size(plan.remaining()));
    usage.append(&pair(&rows::label("Dung lượng lưu trữ", &["card-title"]), &rows::label(&used, &["dim"])));
    let whole = bar(12);
    draw_bar(&whole, plan_parts(plan));
    usage.append(&whole);
    for (color, title, bytes, shown) in [
        (MEDIA, "Tin nhắn media", plan.cloud_media, plan.is_paid() || plan.cloud_media > 0),
        (BACKUP, "Sao lưu tin nhắn", plan.message_backup, plan.is_paid() || plan.message_backup > 0),
        (MINE, MY_CLOUD, plan.my_cloud, true),
        (FAMILY, "Gia đình", plan.family, plan.family > 0),
    ] {
        if shown {
            let line = pair(&rows::label(title, &[]), &rows::label(&size(bytes), &["dim"]));
            line.prepend(&super::entries::dot(color, 9));
            usage.append(&line);
        }
    }
    content.append(&usage);

    let kinds = card("Dung lượng của tôi");
    let own = [
        (CloudItemKind::Photo, MEDIA),
        (CloudItemKind::Video, BACKUP),
        (CloudItemKind::File, MINE),
        (CloudItemKind::Voice, FAMILY),
    ]
    .map(|(kind, color)| (kind, color, bytes_of(&cloud.media, kind) + bytes_of(&cloud.my_cloud_types, kind)));
    let most = own.iter().map(|k| k.2).max().unwrap_or(0);
    for (kind, color, bytes) in own {
        kinds.append(&pair(&rows::label(kind_title(kind), &[]), &rows::label(&size(bytes), &["dim"])));
        let part = bar(6);
        draw_bar(&part, shares(&[(color, bytes)], most));
        kinds.append(&part);
    }
    content.append(&kinds);

    let facts = card("");
    let fact = |title: &str, value: &str| {
        facts.append(&pair(&rows::label(title, &["dim"]), &rows::label(value, &["name"])));
    };
    fact("Gói", plan_title(plan));
    if plan.is_paid() {
        fact("Hết hạn vào", &date(plan.expire_at_ms));
        if let Some(auto) = plan.auto_renew {
            fact("Tự động gia hạn", if auto { "Bật" } else { "Tắt" });
        }
        if plan.months > 0 {
            fact("Chu kỳ", &format!("{} tháng", plan.months));
        }
    }
    if plan.file_limit > 0 {
        fact("Dung lượng tối đa mỗi file", &size(plan.file_limit));
    }
    fact("Khoá cloud", if plan.has_key { "Đã có" } else { "Chưa có — mở Zalo trên điện thoại để đồng bộ" });
    content.append(&facts);

    let auto = card("Tự động lưu trữ lên zCloud");
    for (title, on) in [
        ("Tin nhắn media", plan.backup_media),
        (MY_CLOUD, plan.backup_my_cloud),
        ("Sao lưu tin nhắn", plan.backup_messages),
    ] {
        let state = rows::label(if on { "Bật" } else { "Tắt" }, &[if on { "on" } else { "dim" }]);
        auto.append(&pair(&rows::label(title, &[]), &state));
    }
    auto.append(&wrapped("Cài đặt lưu trữ được điều khiển từ Zalo trên điện thoại.", &["dim", "small"]));
    content.append(&auto);
    content.append(&wrapped("Bạn có thể quản lý gói này trên điện thoại.", &["dim"]));
    centred(content, 760)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_count_as_zalo_does() {
        let gb = 1_073_741_824;
        assert_eq!(
            [0, 900, 2048, 1_572_864, gb, gb * 100, gb + gb / 4, -5].map(size),
            ["0 B", "900 B", "2 KB", "1,5 MB", "1 GB", "100 GB", "1,25 GB", "0 B"]
        );
    }

    #[test]
    fn a_bar_is_never_longer_than_its_place() {
        assert_eq!(shares(&[("a", 25), ("b", 0), ("c", 50)], 100), [("a", 0.25), ("c", 0.5)]);
        // More is used than there is room for: the parts fill the bar.
        assert_eq!(shares(&[("a", 100), ("b", 300)], 100), [("a", 0.25), ("b", 0.75)]);
        assert_eq!(shares(&[("a", 0)], 0), []);
    }

    #[test]
    fn chats_of_the_cloud_without_the_hidden() {
        let mut model = crate::model::Model::default();
        let chat = |id: &str, name: &str, total: i64, at: i64| CloudConversation {
            id: id.into(),
            name: name.into(),
            avatar: None,
            is_group: id.starts_with('g'),
            total,
            last_activity_ms: Some(at),
        };
        model.cloud.conversations = vec![chat("5", "Ánh", 1, 9), chat("g7", "", 5, 2), chat("9", "Kín", 7, 7)];
        model.flags.hidden_ids.insert("9".into());
        assert!(cloud_chats(&model, "", true).is_empty());
        model.flags.hidden_known = true;
        let names = |q: &str, s| cloud_chats(&model, q, s).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names("", true), ["Nhóm", "Ánh"]);
        assert_eq!(names("", false), ["Ánh", "Nhóm"]);
        assert_eq!(names("anh", true), ["Ánh"]);
    }
}
