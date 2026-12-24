//! The settings window (the Mac's `SettingsWindow`, `SettingsAppearance`, `NotificationSettingsView`, `StickerSettings`,
//! `ZaloEngine+Privacy`). The tab "Dữ liệu" is in `data.rs`, "Agent" in `agents.rs`.
//!
//! A tab is drawn again as a whole when something it shows changes; [`Settings::rev`] stands for what is not in the model.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use olaz_api::QuickMessageRow;
use olaz_core::{Command, features};
use serde_json::Value;

use super::lock;
use super::login::ATTEST;
use crate::ui::{Ui, parts, rows, style};

pub(in crate::ui) const TYPING: &str = "olaz.sendTyping";
pub(super) const PREVIEW: &str = "olaz.notifications.showsPreview";
const REFUSED: &str = "Không thể đổi cài đặt này lúc này. Hãy thử lại sau.";

/// Name, title, icon.
const TABS: [(&str, &str, &str); 8] = [
    ("general", "Chung", "emblem-system-symbolic"),
    ("look", "Giao diện", "applications-graphics-symbolic"),
    ("notify", "Thông báo", "preferences-system-notifications-symbolic"),
    ("privacy", "Quyền riêng tư", "changes-prevent-symbolic"),
    ("data", "Dữ liệu", "drive-harddisk-symbolic"),
    ("agent", "Agent", "network-server-symbolic"),
    ("sticker", "Sticker", "face-smile-symbolic"),
    ("account", "Tài khoản", "avatar-default-symbolic"),
];

#[derive(Default)]
pub(super) struct Settings {
    open: RefCell<Option<Open>>,
    rev: Cell<u32>,
    /// `None` until the server said it.
    privacy: RefCell<Option<BTreeMap<String, i64>>>,
    quick: RefCell<Option<Vec<QuickMessageRow>>>,
    sticker: Cell<Option<bool>>,
    /// What became of the last change of the app lock.
    lock_note: RefCell<String>,
    pub(super) data: super::data::DataTab,
    pub(super) agents: super::agents::AgentTab,
}

struct Open {
    window: adw::Window,
    toasts: adw::ToastOverlay,
    stack: adw::ViewStack,
    /// The content of each tab, with the key it was drawn for as its name.
    tabs: Vec<gtk::Box>,
}

impl Settings {
    /// The next account must not see (or send) what this one had.
    pub(super) fn forget_account(&self) {
        self.privacy.take();
        self.quick.take();
        self.sticker.take();
    }
}

/// One line of a list: a title, what it means, and what changes it.
pub(super) fn setting(list: &gtk::Box, title: &str, detail: &str, control: Option<&gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("setting");
    let text = parts::column(1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    if !title.is_empty() {
        text.append(&wrapped(title, &[]));
    }
    if !detail.is_empty() {
        text.append(&wrapped(detail, &["small", "dim"]));
    }
    row.append(&text);
    if let Some(control) = control {
        control.set_valign(gtk::Align::Center);
        control.update_property(&[gtk::accessible::Property::Label(title)]);
        // Found again by this name when the tab is drawn anew.
        control.set_widget_name(title);
        row.append(control);
    }
    list.append(&row);
    row
}

pub(super) fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = rows::label(text, classes);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_width_chars(20);
    label
}

pub(super) fn button(title: &str) -> gtk::Button {
    gtk::Button::builder().label(title).valign(gtk::Align::Center).build()
}

/// `content` in a rounded frame before that wallpaper, a plain ground when the name is empty.
fn on_wallpaper(name: &str, content: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    picture.set_paintable(crate::demo::picture(name).as_ref());
    // Over an empty box, or the frame would take the shape of the picture.
    let frame = gtk::Overlay::builder().child(&gtk::Box::default()).css_classes(["wallpaper"]).build();
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.add_overlay(&picture);
    frame.add_overlay(content);
    frame.set_measure_overlay(content, true);
    frame
}

/// The first widget of this name under `root`.
fn find(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if widget.widget_name() == name {
            return Some(widget);
        }
        if let Some(found) = find(&widget, name) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

impl Ui {
    pub(super) fn open_settings(self: &Rc<Self>, tab: Option<&str>) {
        if self.is_locked() || self.in_setup() {
            return;
        }
        if self.app.settings.open.borrow().is_none() {
            let open = self.settings_window();
            self.app.settings.open.replace(Some(open));
            self.refresh_settings();
            self.load_settings();
        }
        let open = self.app.settings.open.borrow();
        if let Some(open) = &*open {
            if let Some(tab) = tab {
                open.stack.set_visible_child_name(tab);
            }
            open.window.present();
        }
    }

    pub(super) fn close_settings(&self) {
        // Taken first: closing asks for it again.
        let open = self.app.settings.open.take();
        if let Some(open) = open {
            open.window.destroy();
        }
    }

    pub(super) fn settings_over(&self) -> Option<adw::Window> {
        self.app.settings.open.borrow().as_ref().map(|o| o.window.clone())
    }

    pub(super) fn settings_say(&self, text: &str) {
        if let Some(open) = &*self.app.settings.open.borrow() {
            open.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).timeout(4).build());
        }
    }

    /// Something that a tab shows and the model does not hold is different now.
    pub(super) fn settings_changed(self: &Rc<Self>) {
        self.app.settings.rev.set(self.app.settings.rev.get().wrapping_add(1));
        self.refresh_settings();
    }

    fn settings_window(self: &Rc<Self>) -> Open {
        let stack = adw::ViewStack::builder().vexpand(true).build();
        let mut tabs = Vec::new();
        for (name, title, icon) in TABS {
            let content = parts::column(8);
            content.add_css_class("prefs");
            stack.add_titled_with_icon(&parts::scrolled(&content), Some(name), title, icon);
            tabs.push(content);
        }
        let bar = adw::HeaderBar::builder().title_widget(&gtk::Label::builder().label("Cài đặt").build()).build();
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Narrow).build();
        switcher.add_css_class("prefs-tabs");
        let page = adw::ToolbarView::builder().content(&stack).build();
        page.add_top_bar(&bar);
        page.add_top_bar(&switcher);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&page));
        let window = adw::Window::builder()
            .title("Cài đặt")
            .transient_for(&self.window)
            .default_width(680)
            .default_height(640)
            .width_request(420)
            .css_classes(["olaz", "prefs-window"])
            .content(&toasts)
            .build();
        window.set_application(self.window.application().as_ref());
        crate::ui::wheel::smooth(&window);
        let ui = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.app.settings.open.take();
                ui.app.settings.lock_note.take();
            }
            glib::Propagation::Proceed
        });
        // Its own, so that they never reach a chat behind it.
        let actions = gio::SimpleActionGroup::new();
        let close = gio::SimpleAction::new("close", None);
        let weak = window.downgrade();
        close.connect_activate(move |_, _| {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
        });
        actions.add_action(&close);
        // The keys of the main window do not reach this one.
        let lock = gio::SimpleAction::new("lock", None);
        let ui = Rc::downgrade(self);
        lock.connect_activate(move |_, _| {
            if let Some(ui) = ui.upgrade() {
                ui.leave_settings_for("lock");
            }
        });
        actions.add_action(&lock);
        window.insert_action_group("settings", Some(&actions));
        let keys = gtk::ShortcutController::new();
        for (key, action) in
            [("Escape", "settings.close"), ("<Control>w", "settings.close"), ("<Control>l", "settings.lock")]
        {
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(key),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        window.add_controller(keys);
        Open { window, toasts, stack, tabs }
    }

    /// Asks for what the server or the store knows and the model does not hold.
    fn load_settings(self: &Rc<Self>) {
        self.app.settings.data.load(self);
        let Some(engine) = &self.engine else {
            let quick = [("1", "chao", "Chào bạn, mình có thể giúp gì?"), ("2", "dc", "12 Nguyễn Huệ, Quận 1")];
            let quick = quick.map(|(id, keyword, text)| QuickMessageRow {
                id: id.to_owned(),
                keyword: keyword.to_owned(),
                text: text.to_owned(),
            });
            let settings = &self.app.settings;
            settings.quick.borrow_mut().get_or_insert_with(|| quick.into());
            settings.privacy.borrow_mut().get_or_insert_with(|| {
                let on =
                    PRIVACY.iter().flat_map(|s| s.1).map(|p| (p.key.to_owned(), p.choices.last().map_or(1, |c| c.0)));
                on.collect()
            });
            settings.sticker.set(self.model.borrow().sticker_suggest.map(|s| s.enabled));
            return self.settings_changed();
        };
        if self.model.borrow().contacts.blocked_users.is_none() {
            engine.core.send(Command::LoadBlockedUsers);
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let sticker = engine.core.request_sticker_suggest_setting(Command::StickerSetting).await;
            ui.app.settings.sticker.set(Some(sticker.is_none_or(|s| s.enabled)));
            ui.settings_changed();
            let api = std::sync::Arc::clone(&engine.api);
            let (privacy, quick) = (ui.app.settings.privacy.borrow().clone(), ui.app.settings.quick.borrow().clone());
            let loaded = engine.ask(async move {
                let privacy = features::load_privacy(&api, privacy).await;
                let (quick, log) = features::load_quick_messages(&api, quick).await;
                (privacy, quick, log)
            });
            if let Some((privacy, quick, log)) = loaded.await {
                log.iter().for_each(|line| eprintln!("olaz: {line}"));
                ui.app.settings.privacy.replace(Some(privacy));
                ui.app.settings.quick.replace(Some(quick));
                ui.settings_changed();
            }
        });
    }

    /// Draws the tabs that show something else than before.
    pub(super) fn refresh_settings(self: &Rc<Self>) {
        let Some((window, tabs)) = self.app.settings.open.borrow().as_ref().map(|o| (o.window.clone(), o.tabs.clone()))
        else {
            return;
        };
        for ((name, ..), content) in TABS.iter().zip(tabs) {
            let key = self.settings_key(name);
            if content.widget_name() == key {
                continue;
            }
            content.set_widget_name(&key);
            let focus = gtk::prelude::GtkWindowExt::focus(&window).filter(|w| w.is_ancestor(&content));
            // Of a drop-down the button inside has the focus.
            let mut focused = focus.clone();
            while let Some(widget) = focused.take_if(|w| w.widget_name() == w.type_().name()) {
                focused = widget.parent().filter(|p| *p != *content.upcast_ref::<gtk::Widget>());
            }
            let place = focused.map(|w| w.widget_name());
            parts::clear(&content);
            match *name {
                "general" => self.draw_general(&content),
                "look" => self.draw_look(&content),
                "notify" => self.draw_notify(&content),
                "privacy" => self.draw_privacy(&content),
                "data" => self.draw_data(&content),
                "agent" => self.draw_agents(&content),
                "sticker" => self.draw_sticker(&content),
                _ => self.draw_account(&content),
            }
            if let Some(widget) = place.and_then(|name| find(content.upcast_ref(), &name)) {
                // Focus alone would scroll to it, away from what the user looks at.
                let view = content.parent().and_downcast::<gtk::Viewport>();
                view.iter().for_each(|v| v.set_scroll_to_focus(false));
                widget.grab_focus();
                view.iter().for_each(|v| v.set_scroll_to_focus(true));
            }
        }
    }

    /// All a tab shows, as text: the same text means there is nothing to draw.
    fn settings_key(&self, tab: &str) -> String {
        let (model, rev) = (self.model.borrow(), self.app.settings.rev.get());
        match tab {
            "look" => format!("{rev} {}", adw::StyleManager::default().is_dark()),
            "notify" => {
                let n = &model.notifications;
                let mutes: Vec<_> = self.muted(&model).into_iter().map(|m| (m.0, m.1, m.3)).collect();
                format!("{rev} {:?} {mutes:?}", (n.is_loaded, n.enabled, n.sound, n.shows_preview))
            }
            "privacy" => {
                let flags = (model.flags.hidden_known, model.flags.hidden_enabled, model.flags.has_hidden_pin);
                let blocked = model.contacts.blocked_users.as_ref();
                let blocked = blocked.map(|all| all.iter().map(|u| (&u.id, &u.name)).collect::<Vec<_>>());
                format!("{rev} {flags:?} {blocked:?}")
            }
            "account" => {
                let me = model.session.profile.as_ref().map(|p| (&p.display_name, &p.avatar, &p.phone));
                format!("{rev} {me:?} {:?} {}", self.sync_line(), model.session.attest_enforced)
            }
            "agent" => format!("{rev} {}", self.agents_key()),
            "data" => format!("{rev} {}", self.app.settings.data.rev.get()),
            _ => rev.to_string(),
        }
    }

    pub(super) fn switch(
        self: &Rc<Self>,
        list: &gtk::Box,
        title: &str,
        detail: &str,
        on: Option<bool>,
        set: impl Fn(&Rc<Self>, bool) + 'static,
    ) {
        let switch = gtk::Switch::builder().active(on.unwrap_or(false)).sensitive(on.is_some()).build();
        let ui = Rc::downgrade(self);
        switch.connect_active_notify(move |switch| {
            if let Some(ui) = ui.upgrade() {
                set(&ui, switch.is_active());
            }
        });
        setting(list, title, detail, Some(switch.upcast_ref()));
    }

    /// A choice of one of `titles`; `chosen: None` is not known yet.
    pub(super) fn choice(
        self: &Rc<Self>,
        list: &gtk::Box,
        title: &str,
        detail: &str,
        titles: &[&str],
        chosen: Option<usize>,
        set: impl Fn(&Rc<Self>, usize) + 'static,
    ) {
        let menu = gtk::DropDown::from_strings(if chosen.is_some() { titles } else { &["…"] });
        menu.set_selected(chosen.and_then(|c| u32::try_from(c).ok()).unwrap_or(0));
        menu.set_sensitive(chosen.is_some());
        let ui = Rc::downgrade(self);
        menu.connect_selected_notify(move |menu| {
            if let Some(ui) = ui.upgrade() {
                set(&ui, menu.selected() as usize);
            }
        });
        setting(list, title, detail, Some(menu.upcast_ref()));
    }

    pub(super) fn press(self: &Rc<Self>, title: &str, run: impl Fn(&Rc<Self>) + 'static) -> gtk::Button {
        let button = button(title);
        self.on_click(&button, run);
        button
    }

    /// Keeps a setting of this computer.
    pub(super) fn keep(self: &Rc<Self>, key: &str, value: impl Into<Value>) {
        if !self.prefs.set(key, value) {
            self.settings_say("Không lưu được cài đặt.");
        }
    }

    /// Opens something in the main window, for which the settings make place.
    fn leave_settings_for(self: &Rc<Self>, action: &'static str) {
        self.close_settings();
        let _ = gtk::prelude::WidgetExt::activate_action(&self.window, &format!("win.{action}"), None);
    }

    // MARK: - Chung

    fn draw_general(self: &Rc<Self>, page: &gtk::Box) {
        let list = parts::list(page);
        let modes = ["system", "light", "dark"];
        let mode = self.prefs.text("olaz.appearance");
        let chosen = modes.iter().position(|m| Some(*m) == mode.as_deref()).unwrap_or(0);
        self.choice(
            &list,
            "Chế độ giao diện",
            "",
            &["Theo hệ thống", "Sáng", "Tối"],
            Some(chosen),
            move |ui, i| {
                ui.app.forced_scheme.set(false);
                ui.keep("olaz.appearance", modes.get(i).copied().unwrap_or("system"));
                ui.apply_look();
            },
        );
        let keys = self.press("Xem", |ui| {
            let _ = gtk::prelude::WidgetExt::activate_action(&ui.window, "win.shortcuts", None);
        });
        setting(&list, "Phím tắt", "", Some(keys.upcast_ref()));
        let list = parts::section(page, "Về Olaz", None);
        setting(&list, "Phiên bản", "", Some(rows::label(env!("CARGO_PKG_VERSION"), &["dim"]).upcast_ref()));
    }

    // MARK: - Giao diện

    fn new_look(self: &Rc<Self>, key: &str, value: &str) {
        self.keep(key, value);
        self.apply_look();
        // Texts of another size need other rows.
        self.redraw();
        self.settings_changed();
    }

    fn draw_look(self: &Rc<Self>, page: &gtk::Box) {
        let (look, dark) = (style::look(), adw::StyleManager::default().is_dark());
        let list = parts::list(page);
        let swatches = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        for (i, (key, title, ..)) in style::ACCENTS.into_iter().enumerate() {
            let swatch = gtk::Button::builder().css_classes(["swatch", key]).build();
            self.tile(&swatch, title, i == look.accent, move |ui| ui.new_look("olaz.accent", key));
            if i == look.accent {
                swatch.set_child(Some(&gtk::Image::from_icon_name("object-select-symbolic")));
            }
            swatches.append(&swatch);
        }
        setting(&list, "Màu nhấn", "Dùng cho tin nhắn của bạn, nút và lựa chọn.", Some(swatches.upcast_ref()));
        self.switch(
            &list,
            "Nền trong suốt",
            "Chữ và ảnh vẫn rõ. Màn hình phía sau có mờ đi không là do trình quản lý cửa sổ, như Hyprland.",
            Some(look.see_through),
            |ui, on| {
                ui.keep(style::SEE_THROUGH, on);
                ui.apply_look();
            },
        );

        let list = parts::section(page, "Cỡ chữ tin nhắn", None);
        let sizes = gtk::Box::builder().css_classes(["linked", "sizes"]).homogeneous(true).build();
        for (i, (key, title, _)) in style::TEXT_SIZES.into_iter().enumerate() {
            let size = gtk::ToggleButton::builder().label(title).active(i == look.text).build();
            size.set_widget_name(title);
            self.on_click(size.upcast_ref(), move |ui| ui.new_look("olaz.textSize", key));
            sizes.append(&size);
        }
        list.append(&sizes);
        let sample = parts::column(8);
        for (text, mine) in [("Chiều nay đi cà phê không?", false), ("Được chứ, 3 giờ nhé!", true)] {
            let label = rows::label(text, &["sample", if mine { "mine" } else { "theirs" }]);
            label.set_halign(if mine { gtk::Align::End } else { gtk::Align::Start });
            sample.append(&label);
        }
        sample.set_css_classes(&["samples"]);
        let shown = on_wallpaper(style::wallpaper(dark), &sample);
        shown.set_accessible_role(gtk::AccessibleRole::Presentation);
        list.append(&shown);

        let list = parts::section(page, "Hình nền trò chuyện", None);
        let tiles = gtk::Box::builder().css_classes(["wallpapers"]).homogeneous(true).spacing(10).build();
        for (i, (key, title, picture)) in style::WALLPAPERS.into_iter().enumerate() {
            let on = i == style::wallpaper_now(dark);
            let frame = gtk::Box::builder().height_request(74).build();
            let picture = on_wallpaper(picture, &frame);
            let content = parts::column(5);
            content.append(&picture);
            content.append(&gtk::Label::builder().label(title).css_classes(["small"]).build());
            let tile = gtk::Button::builder().css_classes(["bare"]).child(&content).build();
            if on {
                picture.add_css_class("on");
            }
            self.tile(&tile, title, on, move |ui| ui.new_look("olaz.wallpaper", key));
            tiles.append(&tile);
        }
        list.append(&tiles);
    }

    fn tile(self: &Rc<Self>, tile: &gtk::Button, title: &str, on: bool, run: impl Fn(&Rc<Self>) + 'static) {
        tile.set_tooltip_text(Some(title));
        tile.set_widget_name(title);
        let said = if on { format!("{title}, đang chọn") } else { title.to_owned() };
        tile.update_property(&[gtk::accessible::Property::Label(&said)]);
        self.on_click(tile, run);
    }

    // MARK: - Thông báo

    /// Id, name, avatar and "until when" of the chats without notifications. Hidden ones are not told.
    fn muted(&self, model: &crate::model::Model) -> Vec<(String, String, Option<String>, String)> {
        if !model.flags.hidden_known {
            return Vec::new();
        }
        let day = |ms: i64| rows::local(ms).and_then(|t| t.format("%d/%m").ok()).map(String::from);
        let now = crate::now_ms();
        let mutes = model.notifications.active_mutes(now).into_iter().filter(|m| !model.flags.is_hidden(&m.id));
        let named = mutes.filter_map(|m| {
            let chat = model.conversation(&m.id)?;
            let until = m.info.until_ms();
            let time = until.and_then(rows::local).and_then(|t| t.format("%H:%M").ok()).map(String::from);
            let date = until.and_then(day).filter(|d| Some(d) != day(now).as_ref());
            let text = m.info.format_description(time.as_deref(), date.as_deref());
            Some((m.id, chat.name.clone(), chat.avatar.clone(), text))
        });
        named.collect()
    }

    fn draw_notify(self: &Rc<Self>, page: &gtk::Box) {
        let (n, muted) = {
            let model = self.model.borrow();
            (model.notifications.clone(), self.muted(&model))
        };
        let list = parts::list(page);
        let command = |make: fn(bool) -> Command| {
            move |ui: &Rc<Self>, on: bool| {
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move {
                    if !ui.run(make(on)).await {
                        ui.settings_say(REFUSED);
                    }
                    ui.settings_changed();
                });
            }
        };
        self.switch(
            &list,
            "Thông báo tin nhắn mới",
            "Nhận được thông báo mỗi khi có tin nhắn mới",
            n.is_loaded.then_some(n.enabled),
            command(|enabled| Command::SetNotificationsEnabled { enabled }),
        );
        self.switch(
            &list,
            "Phát âm thanh khi có tin nhắn & thông báo mới",
            "",
            n.is_loaded.then_some(n.sound && n.enabled).filter(|_| n.enabled),
            command(|enabled| Command::SetNotificationSound { enabled }),
        );
        self.switch(
            &list,
            "Hiện nội dung tin nhắn",
            "Tắt để chỉ hiện “Bạn có tin nhắn mới”",
            Some(self.prefs.bool(PREVIEW, true)),
            |ui, shown| {
                ui.keep(PREVIEW, shown);
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move { ui.run(Command::SetMessagePreview { shown }).await });
            },
        );
        if muted.is_empty() {
            return;
        }
        let list = parts::section(page, "Hội thoại đã tắt thông báo", None);
        for (id, name, avatar, until) in muted {
            let on = self.press("Bật lại", move |ui| {
                let (ui, id) = (Rc::clone(ui), id.clone());
                glib::spawn_future_local(async move {
                    ui.run(Command::UnmuteConversation { conv_id: id, now_ms: crate::now_ms() }).await
                });
            });
            let row = setting(&list, &name, &until, Some(on.upcast_ref()));
            on.update_property(&[gtk::accessible::Property::Label(&format!("Bật lại thông báo của {name}"))]);
            row.prepend(&rows::avatar(avatar.as_deref(), &name, 30, &self.images));
        }
    }

    // MARK: - Quyền riêng tư

    fn draw_privacy(self: &Rc<Self>, page: &gtk::Box) {
        self.draw_lock(page);
        self.draw_hidden(page);
        let privacy = self.app.settings.privacy.borrow().clone();
        let phone = self.model.borrow().session.profile.as_ref().and_then(|p| p.phone.clone()).unwrap_or_default();
        for (title, settings) in PRIVACY {
            let list = parts::section(page, title, None);
            for p in *settings {
                let value = privacy.as_ref().and_then(|all| all.get(p.key).copied());
                let detail = if p.key == "add_friend_via_phone" { &phone } else { p.detail };
                let key = p.key;
                if p.choices.is_empty() {
                    let set = move |ui: &Rc<Self>, on| ui.set_privacy(key, i64::from(on));
                    self.switch(&list, p.title, detail, value.map(|v| v != 0), set);
                } else {
                    let titles: Vec<&str> = p.choices.iter().map(|c| c.1).collect();
                    let chosen = value.and_then(|v| p.choices.iter().position(|c| c.0 == v));
                    let set = move |ui: &Rc<Self>, i: usize| {
                        if let Some(choice) = p.choices.get(i) {
                            ui.set_privacy(key, choice.0);
                        }
                    };
                    self.choice(&list, p.title, detail, &titles, chosen, set);
                }
            }
            if *title == "Tin nhắn và cuộc gọi" {
                let on = self.prefs.bool(TYPING, true);
                self.switch(&list, "Hiển thị trạng thái đang soạn tin", "", Some(on), |ui, enabled| {
                    ui.keep(TYPING, enabled);
                    if let Some(engine) = &ui.engine {
                        engine.core.send(Command::SetSendTypingEnabled { enabled });
                    }
                });
            }
        }
        self.draw_quick(page);
        self.draw_blocked(page);
    }

    fn set_privacy(self: &Rc<Self>, key: &'static str, value: i64) {
        let settings = &self.app.settings;
        let Some(now) = settings.privacy.borrow().clone().filter(|p| p.get(key) != Some(&value)) else { return };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let new = match &ui.engine {
                None => {
                    let mut new = now;
                    new.insert(key.to_owned(), value);
                    Some(new)
                }
                Some(engine) => {
                    let api = std::sync::Arc::clone(&engine.api);
                    let set = async move { features::set_privacy(&api, Some(now), key, value).await };
                    engine.ask(set).await.and_then(|(new, log)| {
                        log.iter().for_each(|line| eprintln!("olaz: {line}"));
                        new.filter(|_| log.is_none())
                    })
                }
            };
            match new {
                // Only this key: another one may have changed meanwhile.
                Some(new) => {
                    if let (Some(all), Some(value)) = (&mut *ui.app.settings.privacy.borrow_mut(), new.get(key)) {
                        all.insert(key.to_owned(), *value);
                    }
                }
                None => ui.settings_say(REFUSED),
            }
            ui.settings_changed();
        });
    }

    fn draw_lock(self: &Rc<Self>, page: &gtk::Box) {
        let list = parts::section(page, "Khóa màn hình Olaz", None);
        let has = lock::has_code(&self.prefs);
        let change = self.press(if has { "Xóa mã khóa" } else { "Tạo mã khóa" }, |ui| {
            let ui = Rc::clone(ui);
            glib::spawn_future_local(async move {
                let Some(over) = ui.settings_over() else { return };
                if ui.change_code(&over).await {
                    ui.app.settings.lock_note.replace(if lock::has_code(&ui.prefs) {
                        lock::created_text()
                    } else {
                        "Xóa mã khóa thành công".to_owned()
                    });
                    ui.settings_changed();
                }
            });
        });
        change.set_sensitive(has || self.model.borrow().session.profile.is_some());
        setting(
            &list,
            if has { "Đang bật" } else { "Đã tắt" },
            "Khóa màn hình Olaz của bạn bằng Ctrl + L, khi bạn không sử dụng máy tính.",
            Some(change.upcast_ref()),
        );
        let note = self.app.settings.lock_note.borrow();
        if !note.is_empty() {
            setting(&list, &note, "", None);
        }
    }

    fn draw_hidden(self: &Rc<Self>, page: &gtk::Box) {
        let list = parts::section(page, "Thiết lập ẩn trò chuyện", None);
        let (known, enabled, has_pin) = {
            let flags = &self.model.borrow().flags;
            (flags.hidden_known, flags.hidden_enabled, flags.has_hidden_pin)
        };
        if !enabled {
            let text = if known {
                "Tính năng ẩn trò chuyện chưa được bật cho tài khoản này."
            } else {
                "Đang tải thiết lập từ Zalo…"
            };
            setting(&list, text, "", None);
            return;
        }
        let set = (
            "Ẩn trò chuyện",
            "Đặt mã PIN cho các cuộc trò chuyện riêng tư để tránh người khác nhìn thấy trên máy của bạn",
            "Cài đặt mã PIN",
            "hidden-pin-set",
        );
        let change = ("Đổi mã PIN", "Đổi mã PIN cho trò chuyện ẩn", "Đổi mã PIN", "hidden-pin-change");
        let reset = (
            "Đặt lại mã PIN",
            "Tất cả trò chuyện đang ẩn sẽ bị xóa và không thể khôi phục",
            "Đặt lại mã PIN",
            "hidden-pin-reset",
        );
        for (title, detail, act, action) in if has_pin { vec![change, reset] } else { vec![set] } {
            let button = self.press(act, move |ui| ui.leave_settings_for(action));
            button.set_sensitive(self.window.lookup_action(action).is_some());
            setting(&list, title, detail, Some(button.upcast_ref()));
        }
    }

    fn draw_quick(self: &Rc<Self>, page: &gtk::Box) {
        let add = parts::link_button("Tạo mới");
        add.set_widget_name("Tạo mới");
        self.on_click(&add, |ui| ui.edit_quick(None));
        let list = parts::section(page, "Tin nhắn nhanh", Some(add.clone()));
        let quick = self.app.settings.quick.borrow().clone();
        add.set_sensitive(quick.is_some());
        match quick {
            None => drop(setting(&list, "Đang tải…", "", None)),
            Some(all) if all.is_empty() => drop(setting(&list, "Chưa có tin nhắn nhanh nào.", "", None)),
            Some(all) => {
                for quick in all {
                    let row = setting(&list, &format!("/{}", quick.keyword), &quick.text, None);
                    let id = quick.id.clone();
                    let edit = self.press("Sửa", move |ui| ui.edit_quick(Some(quick.clone())));
                    let delete = self.press("Xóa", move |ui| ui.delete_quick(id.clone()));
                    row.append(&edit);
                    row.append(&delete);
                }
            }
        }
    }

    fn delete_quick(self: &Rc<Self>, id: String) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let now = ui.app.settings.quick.borrow().clone().unwrap_or_default();
            let left = match &ui.engine {
                None => Some(now.into_iter().filter(|q| q.id != id).collect()),
                Some(engine) => {
                    let api = std::sync::Arc::clone(&engine.api);
                    engine
                        .ask(async move {
                            features::delete_quick_message(&api, Some(now), &id)
                                .await
                                .filter(|left| left.iter().all(|q| q.id != id))
                        })
                        .await
                        .flatten()
                }
            };
            match left {
                Some(left) => drop(ui.app.settings.quick.replace(Some(left))),
                None => ui.settings_say("Không xóa được tin nhắn nhanh."),
            }
            ui.forget_quick_messages();
            ui.settings_changed();
        });
    }

    /// Asks for the key and the text of a quick message, a new one when `old` is `None`.
    fn edit_quick(self: &Rc<Self>, old: Option<QuickMessageRow>) {
        let Some(over) = self.settings_over() else { return };
        let (id, keyword, text) = old.map_or((None, String::new(), String::new()), |q| (Some(q.id), q.keyword, q.text));
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let title = if id.is_some() { "Sửa tin nhắn nhanh" } else { "Tạo tin nhắn nhanh" };
            let dialog = adw::AlertDialog::new(Some(title), None);
            let fields = parts::column(8);
            let entry = |hint: &str, text: &str, max: i32| {
                let entry = gtk::Entry::builder().placeholder_text(hint).text(text).max_length(max);
                let entry = entry.activates_default(true).build();
                entry.update_property(&[gtk::accessible::Property::Label(hint)]);
                fields.append(&entry);
                entry
            };
            let (key, words) = (entry("Phím tắt", &keyword, 20), entry("Nội dung tin nhắn", &text, 2000));
            dialog.set_extra_child(Some(&fields));
            dialog.add_responses(&[("cancel", "Hủy"), ("save", if id.is_some() { "Lưu" } else { "Tạo mới" })]);
            dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("save"));
            dialog.set_close_response("cancel");
            dialog.set_focus(Some(&key));
            let check = {
                let (dialog, key, words) = (dialog.downgrade(), key.downgrade(), words.downgrade());
                move || {
                    if let (Some(dialog), Some(key), Some(words)) = (dialog.upgrade(), key.upgrade(), words.upgrade()) {
                        let full = !key.text().trim().is_empty() && !words.text().trim().is_empty();
                        dialog.set_response_enabled("save", full);
                    }
                }
            };
            check();
            let check = Rc::new(check);
            for field in [&key, &words] {
                let check = Rc::clone(&check);
                field.connect_changed(move |_| check());
            }
            if dialog.choose_future(Some(&over)).await != "save" {
                return;
            }
            let (keyword, text) = (key.text().trim().to_owned(), words.text().trim().to_owned());
            let mut now = ui.app.settings.quick.borrow().clone().unwrap_or_default();
            let saved = match &ui.engine {
                None => {
                    let id = id.unwrap_or_else(|| (now.len() + 10).to_string());
                    now.retain(|q| q.id != id);
                    now.push(QuickMessageRow { id, keyword, text });
                    Some(now)
                }
                Some(engine) => {
                    let api = std::sync::Arc::clone(&engine.api);
                    let save = async move {
                        features::save_quick_message(&api, Some(now), id.as_deref(), &keyword, &text).await
                    };
                    engine.ask(save).await.and_then(|done| {
                        done.log.iter().for_each(|line| eprintln!("olaz: {line}"));
                        done.rows.filter(|_| done.ok)
                    })
                }
            };
            match saved {
                Some(all) => drop(ui.app.settings.quick.replace(Some(all))),
                None => ui.settings_say("Không lưu được tin nhắn nhanh."),
            }
            ui.forget_quick_messages();
            ui.settings_changed();
        });
    }

    fn draw_blocked(self: &Rc<Self>, page: &gtk::Box) {
        let list = parts::section(page, "Tài khoản đã chặn", None);
        let blocked = self.model.borrow().contacts.blocked_users.clone();
        match blocked {
            None => drop(setting(&list, "Đang tải…", "", None)),
            Some(all) if all.is_empty() => drop(setting(&list, "Bạn chưa chặn tài khoản nào.", "", None)),
            Some(all) => {
                for user in all {
                    let name = if user.name.is_empty() { "Người dùng Zalo".to_owned() } else { user.name };
                    let (uid, who) = (user.id, name.clone());
                    let free = self.press("Bỏ chặn", move |ui| {
                        let command = Command::SetBlocked { uid: uid.clone(), blocked: false, name: who.clone() };
                        let ui = Rc::clone(ui);
                        glib::spawn_future_local(async move {
                            if !ui.run(command).await {
                                ui.settings_say(REFUSED);
                            }
                        });
                    });
                    let row = setting(&list, &name, "", Some(free.upcast_ref()));
                    free.update_property(&[gtk::accessible::Property::Label(&format!("Bỏ chặn {name}"))]);
                    row.prepend(&rows::avatar(user.avatar.as_deref(), &name, 30, &self.images));
                }
            }
        }
    }

    // MARK: - Sticker

    fn draw_sticker(self: &Rc<Self>, page: &gtk::Box) {
        let list = parts::list(page);
        self.switch(
            &list,
            "Gợi ý Sticker",
            "Hiện gợi ý Sticker phù hợp với nội dung tin nhắn đang soạn",
            self.app.settings.sticker.get(),
            |ui, enabled| {
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move {
                    let command = Command::SetStickerSuggest { enabled };
                    let kept = match &ui.engine {
                        Some(engine) => engine.core.request_sticker_suggest_setting(command).await.map(|s| s.enabled),
                        None => ui.run(command).await.then_some(enabled),
                    };
                    if kept == Some(enabled) {
                        ui.app.settings.sticker.set(kept);
                    } else {
                        ui.settings_say(REFUSED);
                    }
                    ui.settings_changed();
                });
            },
        );
    }

    // MARK: - Tài khoản

    fn draw_account(self: &Rc<Self>, page: &gtk::Box) {
        let (profile, attest) = {
            let session = &self.model.borrow().session;
            (session.profile.clone(), session.attest_enforced)
        };
        let list = parts::list(page);
        let Some(me) = profile else {
            setting(&list, "Chưa đăng nhập", "", None);
            return;
        };
        let phone = me.phone.as_deref().filter(|p| !p.is_empty()).unwrap_or("Tài khoản Zalo");
        let row = setting(&list, &me.display_name, phone, None);
        row.prepend(&rows::avatar(me.avatar.as_deref(), &me.display_name, 44, &self.images));
        for (title, action) in [("Cập nhật thông tin", "my-profile"), ("Mã QR của tôi", "my-qr")] {
            if self.window.lookup_action(action).is_some() {
                let open = self.press("Mở", move |ui| ui.leave_settings_for(action));
                setting(&list, title, "", Some(open.upcast_ref()));
            }
        }
        let list = parts::section(page, "Sao lưu & đồng bộ", None);
        let sync = self.press("Đồng bộ ngay", |ui| {
            ui.close_settings();
            ui.start_sync();
        });
        let state = self.sync_line().unwrap_or_default();
        setting(&list, "Đồng bộ tin nhắn từ điện thoại", &state, Some(sync.upcast_ref()));
        if attest {
            setting(&list, ATTEST, "", None).add_css_class("warning-box");
        }
        let list = parts::list(page);
        let out = self.press("Đăng xuất", |ui| {
            if let Some(over) = ui.settings_over() {
                ui.ask_sign_out(&over);
            }
        });
        out.add_css_class("destructive-text");
        setting(&list, "Đăng xuất khỏi Olaz", "", Some(out.upcast_ref()));
    }
}

/// A privacy setting on the server. Without `choices` it is a switch.
struct Privacy {
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    choices: &'static [(i64, &'static str)],
}

const fn on_off(key: &'static str, title: &'static str) -> Privacy {
    Privacy { key, title, detail: "", choices: &[] }
}

const PRIVACY: &[(&str, &[Privacy])] = &[
    (
        "Quyền riêng tư",
        &[
            Privacy {
                key: "view_birthday",
                title: "Hiện ngày sinh",
                detail: "",
                choices: &[(0, "Không hiện"), (1, "Hiện đầy đủ ngày, tháng, năm"), (2, "Chỉ hiện ngày, tháng")],
            },
            on_off("show_online_status", "Hiển thị trạng thái truy cập"),
        ],
    ),
    (
        "Tin nhắn và cuộc gọi",
        &[
            on_off("display_seen_status", "Hiện trạng thái \"Đã xem\""),
            Privacy {
                key: "receive_message",
                title: "Cho phép nhắn tin",
                detail: "Ai được nhắn tin cho bạn",
                choices: &[(1, "Tất cả mọi người"), (2, "Bạn bè")],
            },
            Privacy {
                key: "accept_stranger_call",
                title: "Cho phép gọi điện",
                detail: "Ai được gọi điện cho bạn",
                choices: &[(2, "Bạn bè"), (4, "Bạn bè và người lạ từng liên hệ"), (3, "Tất cả mọi người")],
            },
        ],
    ),
    ("Nguồn tìm kiếm", &[on_off("add_friend_via_phone", "Cho phép người lạ tìm thấy và kết bạn qua số điện thoại")]),
    (
        "Cho phép người lạ kết bạn",
        &[
            on_off("add_friend_via_qr", "Mã QR của tôi"),
            on_off("add_friend_via_group", "Nhóm chung"),
            on_off("add_friend_via_contact", "Danh thiếp Zalo"),
            on_off("display_on_recommend_friend", "Gợi ý \"Có thể bạn quen\""),
        ],
    ),
];
