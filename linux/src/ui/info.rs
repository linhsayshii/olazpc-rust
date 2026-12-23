//! The panel beside the chat: who it is, sound and pin, the group's members, everything ever shared, and how to leave.
//! Wording and order of the Mac's `ChatInspector` and `SharedMediaBrowser`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use olaz_core::conversations::ConversationSummary;
use olaz_core::media::SharedMediaKind;
use olaz_core::{Command, GroupRoles, MentionCandidate};
use olaz_wire::{ChatMessage, Kind};

use super::parts::{
    Choice, Item, Pick, clear, column, item, line, link_button, list, nothing, row, scrolled, section, waiting,
};
use super::{Ui, icon_button, rows};
use crate::download::Received;
use crate::model::shared;

/// Kind, title, tab, what stands for an empty list, how many the first page shows.
const KINDS: [(SharedMediaKind, &str, &str, &str, usize); 3] = [
    (SharedMediaKind::Images, "Ảnh và video", "Ảnh/Video", "Chưa có ảnh hoặc video", 9),
    (SharedMediaKind::Files, "Tệp", "Tệp", "Chưa có tệp", 4),
    (SharedMediaKind::Links, "Liên kết", "Liên kết", "Chưa có liên kết", 4),
];
const PAGE: usize = 60;
const FIRST_MEMBERS: usize = 8;
const TILE: i32 = 88;

#[derive(Clone, Copy, Default, PartialEq)]
enum Load {
    #[default]
    Asking,
    Ready,
    Failed,
}

/// What the store gave so far of one kind.
#[derive(Default)]
struct Feed {
    items: Vec<ChatMessage>,
    cursor: Option<String>,
    more: bool,
    load: Load,
}

/// What was asked about the open chat. Dropped with it.
#[derive(Default)]
struct About {
    chat: String,
    /// `None` until the first answer.
    members: Option<Vec<MentionCandidate>>,
    every_member: bool,
    feeds: [Feed; 3],
}

// What each part shows, kept to draw again only the parts that changed.

#[derive(PartialEq)]
struct Top {
    chat: ConversationSummary,
    subtitle: String,
    muted: bool,
    pinned: bool,
    /// A friend can be given a name of my own.
    friend: bool,
}

#[derive(PartialEq)]
struct Group {
    id: String,
    name: String,
    count: i64,
    members: Option<Vec<MentionCandidate>>,
    every_member: bool,
    roles: GroupRoles,
    me: String,
    /// Of "Bảng tin nhóm": id and question.
    polls: Vec<(String, String)>,
}

#[derive(PartialEq)]
struct List {
    items: Vec<(ChatMessage, Option<Received>)>,
    load: Load,
    more: bool,
}

#[derive(PartialEq)]
struct Safety {
    chat: String,
    name: String,
    /// `None` until it is known.
    lifetime: Option<i64>,
    blocked: Option<bool>,
    friend: bool,
    /// The group's roles and whether it is mine.
    group: Option<(GroupRoles, bool)>,
}

pub(super) struct Part<T> {
    pub(super) root: gtk::Box,
    drawn: RefCell<Option<T>>,
}

impl<T: PartialEq> Part<T> {
    pub(super) fn new() -> Self {
        let root = column(6);
        root.set_margin_top(18);
        Self { root, drawn: RefCell::new(None) }
    }

    pub(super) fn show(&self, new: Option<T>, draw: impl FnOnce(&gtk::Box, &T)) {
        if *self.drawn.borrow() == new {
            return;
        }
        clear(&self.root);
        self.root.set_visible(new.is_some());
        if let Some(new) = &new {
            draw(&self.root, new);
        }
        self.drawn.replace(new);
    }
}

pub struct Info {
    pub root: gtk::Box,
    title: gtk::Label,
    back: gtk::Button,
    pages: gtk::Stack,
    top: Part<Top>,
    group: Part<Group>,
    lists: [Part<List>; 3],
    safety: Part<Safety>,
    tabs: [gtk::ToggleButton; 3],
    /// The kind the storage page shows.
    kind: Cell<usize>,
    everything: Part<List>,
    scroll: gtk::ScrolledWindow,
    about: RefCell<About>,
    /// The loop of [`Ui::keep_lifetimes`].
    lifetimes: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Info {
    pub fn new() -> Self {
        let title = gtk::Label::builder().label("Thông tin").css_classes(["title"]).hexpand(true).build();
        let back = icon_button("go-previous-symbolic", "Quay lại thông tin");
        back.set_visible(false);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("chat-header");
        bar.append(&back);
        bar.append(&title);
        bar.append(&gtk::WindowControls::new(gtk::PackType::End));

        let (top, group, safety) = (Part::new(), Part::new(), Part::new());
        let lists = [Part::new(), Part::new(), Part::new()];
        let overview = column(0);
        overview.append(&top.root);
        overview.append(&group.root);
        for list in &lists {
            overview.append(&list.root);
        }
        overview.append(&safety.root);

        let tabs = KINDS.map(|k| gtk::ToggleButton::builder().label(k.2).hexpand(true).build());
        let strip = gtk::Box::builder().css_classes(["linked"]).margin_start(14).margin_end(14).margin_top(12).build();
        for tab in &tabs {
            tab.set_group(Some(&tabs[0]).filter(|first| *first != tab));
            strip.append(tab);
        }
        let everything = Part::new();
        let scroll = scrolled(&everything.root);
        let storage = column(0);
        storage.append(&strip);
        storage.append(&scroll);

        let pages = gtk::Stack::builder().vexpand(true).build();
        pages.add_named(&scrolled(&overview), Some("overview"));
        pages.add_named(&storage, Some("storage"));
        let root = column(0);
        root.add_css_class("info");
        root.set_size_request(300, -1);
        root.set_visible(false);
        root.append(&gtk::WindowHandle::builder().child(&bar).build());
        root.append(&pages);
        let (kind, about, lifetimes) = (Cell::new(0), RefCell::default(), RefCell::default());
        Self { root, title, back, pages, top, group, lists, safety, tabs, kind, everything, scroll, about, lifetimes }
    }

    /// The storage page of one kind, or the first page.
    fn turn_to(&self, kind: Option<usize>) {
        self.pages.set_visible_child_name(if kind.is_some() { "storage" } else { "overview" });
        self.title.set_label(if kind.is_some() { "Kho lưu trữ" } else { "Thông tin" });
        self.back.set_visible(kind.is_some());
        if let Some(kind) = kind {
            self.kind.set(kind);
            self.tabs[kind].set_active(true);
        }
    }

    fn on_storage(&self) -> bool {
        self.back.is_visible()
    }
}

// MARK: What it is made of

/// The group's words for a community (official `HnA5.get`).
fn say(roles: &GroupRoles, text: &str) -> String {
    if roles.community {
        text.replace("nhóm", "cộng đồng").replace("Nhóm", "Cộng đồng")
    } else {
        text.to_owned()
    }
}

fn seconds_to_eight(now: &glib::DateTime) -> i64 {
    let second = i64::from(now.hour()) * 3600 + i64::from(now.minute()) * 60 + i64::from(now.second());
    (8 * 3600 - second).rem_euclid(86_400).max(1)
}

fn month(ms: i64) -> String {
    rows::local(ms).map(|d| format!("Tháng {}, {}", d.month(), d.year())).unwrap_or_default()
}

impl Ui {
    pub(super) fn add_info_actions(self: &Rc<Self>) {
        let toggle = gio::SimpleAction::new("info", None);
        let weak = Rc::downgrade(self);
        toggle.connect_activate(move |_, _| {
            let Some(ui) = weak.upgrade().filter(|ui| ui.selected.borrow().is_some()) else { return };
            ui.info.root.set_visible(!ui.info.root.is_visible());
            ui.info.turn_to(None);
            ui.ask_about_chat();
        });
        self.window.add_action(&toggle);
        if let Some(app) = self.window.application() {
            app.set_accels_for_action("win.info", &["<Control><Alt>i"]);
        }
        // A chat needs about 450 px, or its rows are cut off: beside the panel a small window has no room for the folders.
        let weak = Rc::downgrade(self);
        let fit = move || {
            if let Some(ui) = weak.upgrade() {
                ui.sidebar.set_visible(!ui.info.root.is_visible() || ui.window.width() >= 1280);
            }
        };
        let (again, once_more) = (fit.clone(), fit.clone());
        self.info.root.connect_visible_notify(move |_| fit());
        self.window.connect_default_width_notify(move |_| again());
        self.window.connect_maximized_notify(move |_| once_more());
        self.on_click(&self.info.back, |ui| ui.info.turn_to(None));
        for (at, tab) in self.info.tabs.iter().enumerate() {
            let weak = Rc::downgrade(self);
            tab.connect_toggled(move |tab| {
                if let Some(ui) = weak.upgrade().filter(|ui| tab.is_active() && ui.info.kind.get() != at) {
                    ui.open_storage(at);
                }
            });
        }
        let bar = self.info.scroll.vadjustment();
        let near_end = |weak: std::rc::Weak<Self>| {
            move |bar: &gtk::Adjustment| {
                if let Some(ui) = weak.upgrade()
                    && ui.info.on_storage()
                    && bar.value() + bar.page_size() > bar.upper() - 400.0
                {
                    let (kind, ready) = (ui.info.kind.get(), |f: &Feed| f.more && f.load == Load::Ready);
                    if ready(&ui.info.about.borrow().feeds[kind]) {
                        ui.read_shared(kind);
                    }
                }
            }
        };
        bar.connect_value_changed(near_end(Rc::downgrade(self)));
        bar.connect_changed(near_end(Rc::downgrade(self)));
    }

    // MARK: Asking and doing

    /// Asks what the panel shows of the open chat, once per chat and only while the panel is open.
    pub(super) fn ask_about_chat(self: &Rc<Self>) {
        let chat = self.selected.borrow().clone().unwrap_or_default();
        if !self.info.root.is_visible() {
            return;
        }
        if self.info.about.borrow().chat != chat {
            self.info.turn_to(None);
            self.info.about.replace(About { chat: chat.clone(), ..About::default() });
            for kind in 0..KINDS.len() {
                self.read_shared(kind);
            }
            let (group, blocked) = {
                let model = self.model.borrow();
                (model.conversation(&chat).is_some_and(|c| c.is_group), model.contacts.blocked_users.is_some())
            };
            if group {
                self.read_members();
            } else if !blocked && let Some(engine) = &self.engine {
                engine.core.send(Command::LoadBlockedUsers);
            }
        }
        self.refresh_info();
    }

    pub(super) fn read_members(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let group_id = ui.info.about.borrow().chat.clone();
            let found = match &ui.engine {
                Some(engine) => {
                    let command = Command::LoadGroupMembers { group_id: group_id.clone(), now_ms: crate::now_ms() };
                    engine.core.request_mention_candidates(command).await
                }
                None => ui.model.borrow().groups.member_cache.get(&group_id).cloned().unwrap_or_default(),
            };
            if ui.info.about.borrow().chat == group_id {
                let people = found.into_iter().filter(|m| !m.is_all && m.id != "-1").collect();
                ui.info.about.borrow_mut().members = Some(people);
                ui.refresh_info();
            }
        });
    }

    /// The next page of one kind.
    fn read_shared(self: &Rc<Self>, at: usize) {
        let (conv_id, after_cursor) = {
            let mut about = self.info.about.borrow_mut();
            about.feeds[at].load = Load::Asking;
            (about.chat.clone(), about.feeds[at].cursor.clone())
        };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let page = match &ui.engine {
                Some(engine) => {
                    let (kind, conv_id) = (KINDS[at].0, conv_id.clone());
                    let command = Command::SharedMedia { conv_id, kind, after_cursor, limit: PAGE };
                    engine.core.request_shared_media(command).await
                }
                None => Some(olaz_core::SharedMediaPage { items: Vec::new(), cursor: None, more: false }),
            };
            if ui.info.about.borrow().chat != conv_id {
                return;
            }
            {
                let feed = &mut ui.info.about.borrow_mut().feeds[at];
                feed.load = if page.is_some() { Load::Ready } else { Load::Failed };
                if let Some(page) = page {
                    feed.items.extend(page.items);
                    (feed.cursor, feed.more) = (page.cursor, page.more);
                }
            }
            ui.refresh_info();
        });
    }

    pub(super) fn act(self: &Rc<Self>, command: Command) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let of_group = matches!(
                command,
                Command::KickGroupMember { .. }
                    | Command::BlockGroupMember { .. }
                    | Command::InviteGroupMembers { .. }
                    | Command::SetGroupAdmin { .. }
                    | Command::ChangeGroupOwner { .. }
            );
            ui.run(command).await;
            if of_group {
                ui.read_members();
            }
        });
    }

    pub(super) fn act_if(self: &Rc<Self>, title: String, text: String, yes: &'static str, command: Command) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if ui.confirm(&title, &text, yes).await {
                ui.act(command);
            }
        });
    }

    fn leave(self: &Rc<Self>, title: String, text: String, yes: String, group_id: String, disperse: bool) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let command = Command::LeaveGroup { group_id: group_id.clone(), silent: false, disperse };
            if ui.confirm(&title, &text, &yes).await
                && ui.run(command).await
                && ui.selected.borrow().as_ref() == Some(&group_id)
            {
                ui.leave_chat();
            }
        });
    }

    pub(super) fn open_person(self: &Rc<Self>, member: &MentionCandidate) {
        if self.model.borrow().conversation(&member.id).is_none() {
            self.model.borrow_mut().newcomer = Some(ConversationSummary {
                id: member.id.clone(),
                is_group: false,
                name: member.name.clone(),
                avatar: member.avatar.clone(),
                pinned: false,
                members: 0,
                unread: 0,
                preview: None,
            });
        }
        self.select(&member.id);
    }

    /// Keeps the messages of "Tin nhắn tự xóa" to their time while `chat` is open. New messages take the setting from
    /// the core, which has to be asked for it first.
    pub(super) fn keep_lifetimes(self: &Rc<Self>, chat: String) {
        let weak = Rc::downgrade(self);
        let keeping = glib::spawn_future_local(async move {
            loop {
                let Some(ui) = weak.upgrade() else { return };
                let Some(engine) = ui.engine.as_ref().filter(|_| *ui.selected.borrow() == Some(chat.clone())) else {
                    return;
                };
                if ui.model.borrow().auto_delete.is_none() {
                    engine.core.request(Command::LoadAutoDelete).await;
                }
                let prune = Command::PruneExpiredMessages { conv_id: chat.clone(), now_ms: crate::now_ms() };
                let next = engine.core.request_opt_i64(prune).await;
                drop(ui);
                let wait = next.map_or(60_000, |at| (at - crate::now_ms() + 500).clamp(1_000, 60_000));
                glib::timeout_future(Duration::from_millis(wait.unsigned_abs())).await;
            }
        });
        // One loop: a chat opened again would else have the one from before too.
        if let Some(before) = self.info.lifetimes.replace(Some(keeping)) {
            before.abort();
        }
    }

    // MARK: Drawing

    pub(super) fn refresh_info(self: &Rc<Self>) {
        let info = &self.info;
        if !info.root.is_visible() {
            return;
        }
        let model = self.model.borrow();
        let about = info.about.borrow();
        let Some(c) = model.conversation(&about.chat) else { return };
        // Nothing here shows the newest message: without it a busy chat is not drawn again all the time.
        let chat = ConversationSummary { preview: None, unread: 0, ..c.clone() };
        let myself = model.session.self_conversation_id.as_ref() == Some(&c.id);
        let friends = &model.contacts;
        let subtitle = match () {
            () if myself => "Chỉ mình bạn thấy".to_owned(),
            () if c.is_group && c.members > 0 => format!("{} thành viên", c.members),
            () if c.is_group => "Nhóm".to_owned(),
            () if friends.friends.iter().any(|f| f.id == c.id) => "Bạn bè".to_owned(),
            () if friends.friends_loaded => "Chưa là bạn".to_owned(),
            () => String::new(),
        };
        let (muted, pinned) = (model.is_muted(&c.id, crate::now_ms()), model.is_pinned(c));
        let friend = !c.is_group && model.can_name(&c.id);
        info.top.show(Some(Top { chat, subtitle, muted, pinned, friend }), |into, top| self.draw_top(into, top));

        let roles = c.is_group.then(|| model.roles(&c.id));
        let me = model.my_uid();
        let owner = roles.as_ref().is_some_and(|r| r.is_owner(&me));
        let group = roles.clone().map(|roles| Group {
            id: c.id.clone(),
            name: c.name.clone(),
            count: c.members,
            members: about.members.clone(),
            every_member: about.every_member,
            roles,
            me,
            polls: super::groups::board_polls(&model, &c.id),
        });
        info.group.show(group, |into, group| self.draw_group(into, group));

        let loaded = model.windows.get(&c.id).map(Vec::as_slice).unwrap_or_default();
        let list = |at: usize, limit: usize| {
            let feed = &about.feeds[at];
            let items = shared(KINDS[at].0, &feed.items, feed.more, loaded).into_iter().take(limit);
            let items = items.map(|m| (m.clone(), model.received.get(&m.id).cloned())).collect();
            List { items, load: feed.load, more: feed.more }
        };
        for (at, part) in info.lists.iter().enumerate() {
            part.show(Some(list(at, KINDS[at].4)), |into, list| self.draw_list(into, at, list));
        }
        let kind = info.kind.get();
        let everything = info.on_storage().then(|| list(kind, usize::MAX));
        info.everything.show(everything, |into, list| self.draw_storage(into, kind, list));

        let lifetime = model.auto_delete.as_ref().map(|all| all.get(&c.id).copied().unwrap_or(0));
        let (chat, name, blocked) = (c.id.clone(), c.name.clone(), model.is_blocked(&c.id));
        let safety = Safety { chat, name, lifetime, blocked, friend, group: roles.map(|r| (r, owner)) };
        info.safety.show((!myself).then_some(safety), |into, safety| self.draw_safety(into, safety));
    }

    fn draw_top(self: &Rc<Self>, into: &gtk::Box, top: &Top) {
        let c = &top.chat;
        let uid = (!c.is_group).then_some(c.id.as_str());
        into.append(&self.face_button(uid, c.avatar.as_deref(), &c.name, 76));
        let name = gtk::Label::builder()
            .label(&c.name)
            .css_classes(["big-name"])
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(pango::EllipsizeMode::End)
            .justify(gtk::Justification::Center)
            .build();
        into.append(&self.with_pencil(&name, top.friend.then_some(c.id.as_str())));
        if !top.subtitle.is_empty() {
            into.append(&gtk::Label::builder().label(&top.subtitle).css_classes(["small", "dim"]).build());
        }
        let buttons =
            gtk::Box::builder().spacing(18).halign(gtk::Align::Center).margin_top(8).css_classes(["slots"]).build();
        let slot = |button: &gtk::Widget, title: &str| {
            let out = column(5);
            button.set_halign(gtk::Align::Center);
            button.add_css_class("round");
            out.append(button);
            out.append(&gtk::Label::builder().label(title).css_classes(["small", "dim"]).build());
            buttons.append(&out);
        };
        let id = c.id.clone();
        if top.muted {
            let button = icon_button("notifications-symbolic", "Bật thông báo");
            self.on_click(&button, move |ui| {
                ui.act(Command::UnmuteConversation { conv_id: id.clone(), now_ms: crate::now_ms() });
            });
            slot(button.upcast_ref(), "Bật thông báo");
        } else {
            type Seconds = fn() -> i64;
            let choices: [(&str, Seconds); 4] = [
                ("Trong 1 giờ", || 3600),
                ("Trong 4 giờ", || 4 * 3600),
                ("Cho đến 8:00 AM", || glib::DateTime::now_local().map_or(3600, |now| seconds_to_eight(&now))),
                ("Cho đến khi được mở lại", || -1),
            ];
            let items = choices.map(|(title, secs)| {
                let conv_id = id.clone();
                item(title, move |ui| {
                    let (conv_id, now_ms) = (conv_id.clone(), crate::now_ms());
                    ui.act(Command::MuteConversation { conv_id, duration_secs: secs(), now_ms });
                })
            });
            let icon = gtk::Image::from_icon_name("notifications-disabled-symbolic");
            slot(self.menu(&icon, "Tắt thông báo", items.into()).upcast_ref(), "Tắt thông báo");
        }
        let (icon, title) =
            if top.pinned { ("window-close-symbolic", "Bỏ ghim") } else { ("view-pin-symbolic", "Ghim") };
        let button = icon_button(icon, title);
        let (id, pinned) = (c.id.clone(), top.pinned);
        self.on_click(&button, move |ui| {
            let id = id.clone();
            ui.act(if pinned { Command::UnpinConversation { id } } else { Command::PinConversation { id } });
        });
        slot(button.upcast_ref(), title);
        into.append(&buttons);
    }

    fn draw_group(self: &Rc<Self>, into: &gtk::Box, g: &Group) {
        self.draw_board(&section(into, &say(&g.roles, "Bảng tin nhóm"), None), &g.polls);
        let manage = section(into, &say(&g.roles, "Quản lý nhóm"), None);
        let rename = row(&line("document-edit-symbolic", &say(&g.roles, "Đổi tên nhóm"), ""));
        let (id, name, title) = (g.id.clone(), g.name.clone(), say(&g.roles, "Đổi tên nhóm"));
        self.on_click(&rename, move |ui| ui.rename_group(&title, &id, &name));
        manage.append(&rename);
        let add = row(&line("contact-new-symbolic", "Thêm thành viên", ""));
        self.on_click(&add, Self::add_members);
        manage.append(&add);
        self.draw_group_admin(&manage, &g.id, &g.roles, &g.me);

        let Some(members) = &g.members else {
            section(into, "Thành viên", None).append(&waiting());
            return;
        };
        if members.is_empty() {
            return;
        }
        let all = (members.len() > FIRST_MEMBERS).then(|| {
            let button = link_button(if g.every_member { "Thu gọn" } else { "Xem tất cả" });
            self.on_click(&button, |ui| {
                let mut about = ui.info.about.borrow_mut();
                about.every_member = !about.every_member;
                drop(about);
                ui.refresh_info();
            });
            button
        });
        let into = section(into, "Thành viên", all);
        // shortcut: every row is built at once; use a list view if groups of thousands turn out slow here.
        let shown = if g.every_member { members.len() } else { FIRST_MEMBERS.min(members.len()) };
        for member in &members[..shown] {
            into.append(&self.member_row(g, member));
        }
        let others = g.count - i64::try_from(shown).unwrap_or(0);
        if !g.every_member && others > 0 {
            into.append(&nothing(&format!("và {others} thành viên khác")));
        }
    }

    fn member_row(self: &Rc<Self>, g: &Group, member: &MentionCandidate) -> gtk::Widget {
        let face = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        face.append(&rows::avatar(member.avatar.as_deref(), &member.name, 26, &self.images));
        let text = column(0);
        text.set_valign(gtk::Align::Center);
        let name = rows::label(&member.name, &[]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        text.append(&name);
        let role = match () {
            () if g.roles.is_owner(&member.id) => Some("Trưởng nhóm"),
            () if g.roles.is_admin(&member.id) => Some("Phó nhóm"),
            () => None,
        };
        if let Some(role) = role {
            text.append(&rows::label(&say(&g.roles, role), &["small", "dim"]));
        }
        face.append(&text);
        if member.id == g.me {
            face.add_css_class("row");
            return face.upcast();
        }
        let open = row(&face);
        open.set_hexpand(true);
        open.set_tooltip_text(Some(&format!("Nhắn tin với {}", member.name)));
        let person = member.clone();
        self.on_click(&open, move |ui| ui.open_person(&person));
        let mut items = member_items(g, member);
        let id = member.id.clone();
        items.insert(0, item("Xem thông tin", move |ui| ui.show_person(&id)));
        let out = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        out.append(&open);
        let dots = gtk::Image::from_icon_name("view-more-symbolic");
        let menu = self.menu(&dots, &format!("Tùy chọn cho {}", member.name), items);
        menu.add_css_class("dots");
        menu.set_valign(gtk::Align::Center);
        out.append(&menu);
        out.upcast()
    }

    fn see_all(self: &Rc<Self>, at: usize) -> gtk::Button {
        let button = link_button("Xem tất cả");
        self.on_click(&button, move |ui| ui.open_storage(at));
        button
    }

    fn open_storage(self: &Rc<Self>, at: usize) {
        self.info.turn_to(Some(at));
        self.info.scroll.vadjustment().set_value(0.0);
        self.refresh_info();
    }

    fn draw_list(self: &Rc<Self>, into: &gtk::Box, at: usize, list: &List) {
        let all = (!list.items.is_empty() || list.load == Load::Failed).then(|| self.see_all(at));
        let rows = section(into, KINDS[at].1, all);
        self.draw_items(&rows, at, &list.items);
        self.draw_end(&rows, at, list);
    }

    // shortcut: the whole list is built again for every page; use a list view if a chat with thousands of photos lags.
    fn draw_storage(self: &Rc<Self>, into: &gtk::Box, at: usize, storage: &List) {
        for of_month in storage.items.chunk_by(|a, b| month(a.0.date_ms) == month(b.0.date_ms)) {
            let rows = section(into, &month(of_month[0].0.date_ms), None);
            self.draw_items(&rows, at, of_month);
        }
        if storage.items.is_empty() || storage.load != Load::Ready {
            self.draw_end(&list(into), at, storage);
        }
    }

    /// What stands at the end of a list, or in place of an empty one: not knowing is not "nothing here".
    fn draw_end(self: &Rc<Self>, into: &gtk::Box, at: usize, list: &List) {
        match list.load {
            Load::Asking if list.items.is_empty() || self.info.on_storage() => into.append(&waiting()),
            Load::Ready if list.items.is_empty() => into.append(&nothing(KINDS[at].3)),
            Load::Failed => {
                let line = gtk::Box::builder().css_classes(["row"]).build();
                let text = rows::label("Không tải được", &["small", "dim"]);
                text.set_hexpand(true);
                line.append(&text);
                let again = link_button("Thử lại");
                self.on_click(&again, move |ui| {
                    ui.read_shared(at);
                    ui.refresh_info();
                });
                line.append(&again);
                into.append(&line);
            }
            Load::Asking | Load::Ready => {}
        }
    }

    fn draw_items(self: &Rc<Self>, into: &gtk::Box, at: usize, items: &[(ChatMessage, Option<Received>)]) {
        if KINDS[at].0 == SharedMediaKind::Images {
            if items.is_empty() {
                return;
            }
            into.add_css_class("tiles");
            let grid = gtk::Grid::builder().row_spacing(4).column_spacing(4).build();
            for ((m, _), i) in items.iter().zip(0..) {
                grid.attach(&self.photo_tile(m), i % 3, i / 3, 1, 1);
            }
            return into.append(&grid);
        }
        for (m, received) in items {
            let (content, tip) = match &m.kind {
                Kind::File { name, size, .. } => rows::file_card(name, *size, received.as_ref()),
                Kind::Link { title, source, url, .. } => {
                    let (url, site) = (url.as_deref().unwrap_or_default(), source.as_str());
                    let title = if title.is_empty() { url } else { title };
                    (rows::card("insert-link-symbolic", title, if site.is_empty() { url } else { site }), "Mở liên kết")
                }
                _ => continue,
            };
            let row = row(&content);
            row.set_tooltip_text(Some(tip));
            let m = m.clone();
            self.on_click(&row, move |ui| ui.open_message(&m));
            into.append(&row);
        }
    }

    fn photo_tile(self: &Rc<Self>, m: &ChatMessage) -> gtk::Button {
        let (url, video) = match &m.kind {
            Kind::Video { thumbnail, .. } => (thumbnail.as_deref(), true),
            // The candidates go from the largest to the thumbnail.
            Kind::Photo { url, .. } => (m.fallback_urls.last().map(String::as_str).or(url.as_deref()), false),
            _ => (None, false),
        };
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
        if let Some(url) = url {
            let weak = picture.downgrade();
            self.images.load(url, move |texture: &gdk::Texture| {
                if let Some(picture) = weak.upgrade() {
                    picture.set_paintable(Some(texture));
                }
            });
        }
        // Laid over a box of the right size: a picture wants its own.
        let place = gtk::Box::builder().width_request(TILE).height_request(TILE).build();
        let tile = gtk::Overlay::builder().child(&place).overflow(gtk::Overflow::Hidden).build();
        tile.add_css_class("photo-tile");
        tile.add_overlay(&picture);
        if video {
            let play = gtk::Image::from_icon_name("media-playback-start-symbolic");
            play.add_css_class("play");
            play.set_halign(gtk::Align::Center);
            play.set_valign(gtk::Align::Center);
            tile.add_overlay(&play);
        }
        let tip = if video { "Xem video" } else { "Xem ảnh" };
        let button = gtk::Button::builder().child(&tile).css_classes(["bare"]).tooltip_text(tip).build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        let m = m.clone();
        self.on_click(&button, move |ui| ui.open_message(&m));
        button
    }

    fn draw_safety(self: &Rc<Self>, into: &gtk::Box, s: &Safety) {
        let list = section(into, "Thiết lập bảo mật", None);
        let now = s.lifetime.map_or(String::new(), olaz_api::auto_delete_label);
        let items = olaz_api::AUTO_DELETE_OPTIONS.iter().map(|(ttl, title)| {
            let conv_id = s.chat.clone();
            let run = move |ui: &Rc<Ui>| {
                ui.act(Command::SetAutoDelete { conv_id: conv_id.clone(), ttl: *ttl, now_ms: crate::now_ms() });
            };
            Item { checked: Some(s.lifetime == Some(*ttl)), ..item(*title, run) }
        });
        let timer = self.menu(
            &line("alarm-symbolic", "Tin nhắn tự xóa", &now),
            "Tin nhắn sẽ tự xóa sau khoảng thời gian bạn cài đặt",
            items.collect(),
        );
        timer.add_css_class("row");
        timer.set_sensitive(s.lifetime.is_some());
        list.append(&timer);

        let id = s.chat.clone();
        let Some((roles, owner)) = &s.group else {
            let blocked = s.blocked == Some(true);
            let button =
                row(&line("action-unavailable-symbolic", if blocked { "Bỏ chặn" } else { "Chặn tin nhắn" }, ""));
            button.set_sensitive(s.blocked.is_some());
            if !blocked {
                button.add_css_class("danger");
            }
            let name = s.name.clone();
            let uid = id.clone();
            self.on_click(&button, move |ui| ui.block(&uid, &name, !blocked));
            list.append(&self.report_row(&id, &s.name));
            list.append(&button);
            if s.friend {
                list.append(&self.unfriend_row(&id));
            }
            return;
        };
        let leave = row(&line("application-exit-symbolic", &say(roles, "Rời nhóm"), ""));
        leave.add_css_class("danger");
        let (title, yes) = (say(roles, "Rời khỏi nhóm?"), say(roles, "Rời nhóm"));
        let text = say(roles, "Bạn sẽ không còn nhận được tin nhắn từ nhóm");
        let text = format!("{text} \"{}\" nữa.", s.name);
        let group = id.clone();
        self.on_click(&leave, move |ui| ui.leave(title.clone(), text.clone(), yes.clone(), group.clone(), false));
        list.append(&leave);
        if *owner {
            let disband = row(&line("user-trash-symbolic", &say(roles, "Giải tán nhóm"), ""));
            disband.add_css_class("danger");
            self.on_click(&disband, move |ui| ui.disband(&id));
            list.append(&disband);
        }
    }

    pub(super) fn disband(self: &Rc<Self>, id: &str) {
        let roles = self.model.borrow().roles(id);
        let title = say(&roles, "Giải tán nhóm");
        let text =
            say(&roles, "Mời tất cả mọi người rời nhóm và xóa tin nhắn? Nhóm đã giải tán sẽ KHÔNG THỂ khôi phục.");
        self.leave(title.clone(), text, title, id.to_owned(), true);
    }

    fn rename_group(self: &Rc<Self>, title: &str, id: &str, name: &str) {
        let (ui, group_id) = (Rc::clone(self), id.to_owned());
        let (title, name) = (title.to_owned(), name.to_owned());
        glib::spawn_future_local(async move {
            if let Some(name) = ui.ask_text(&title, &name, "Nhập tên nhóm...", 50, "Lưu").await {
                ui.act(Command::RenameGroup { group_id, name, now_ms: crate::now_ms() });
            }
        });
    }

    fn add_members(self: &Rc<Self>) {
        let group_id = self.info.about.borrow().chat.clone();
        let friends: Vec<Choice> = {
            let (about, model) = (self.info.about.borrow(), self.model.borrow());
            let inside: BTreeSet<&str> = about.members.iter().flatten().map(|m| m.id.as_str()).collect();
            let outside = model.contacts.friends.iter().filter(|f| !inside.contains(f.id.as_str()));
            outside.map(|f| Choice { id: f.id.clone(), name: f.name.clone(), avatar: f.avatar.clone() }).collect()
        };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let ask = Pick {
                title: "Thêm thành viên",
                search: "Tìm bạn bè...",
                hint: "Chọn thành viên muốn thêm",
                empty: "Không còn bạn bè để thêm",
                yes: "Thêm",
                limit: usize::MAX,
            };
            if let Some(member_ids) = ui.pick(ask, friends).await {
                ui.act(Command::InviteGroupMembers { group_id, member_ids, now_ms: crate::now_ms() });
            }
        });
    }
}

/// What I may do to a member: the owner names deputies and hands the group over; the owner and the deputies remove and
/// block, a deputy not another deputy.
fn member_items(g: &Group, member: &MentionCandidate) -> Vec<Item> {
    let (mine, admin) = (g.roles.is_owner(&g.me), g.roles.is_admin(&member.id));
    let (group_id, uid, name) = (&g.id, &member.id, &member.name);
    let mut out = Vec::new();
    if mine {
        let (group_id, uid) = (group_id.clone(), uid.clone());
        out.push(item(say(&g.roles, if admin { "Xóa phó nhóm" } else { "Thêm phó nhóm" }), move |ui| {
            let (group_id, uid, now_ms) = (group_id.clone(), uid.clone(), crate::now_ms());
            ui.act(Command::SetGroupAdmin { group_id, uid, admin: !admin, now_ms });
        }));
    }
    let mut ask = |entry: &str, title: &str, text: String, yes: &'static str, command: Command| {
        let title = say(&g.roles, title);
        let run = move |ui: &Rc<Ui>| ui.act_if(title.clone(), text.clone(), yes, command.clone());
        out.push(item(say(&g.roles, entry), run));
    };
    let now_ms = crate::now_ms();
    if mine {
        let rest = say(&g.roles, "sẽ trở thành trưởng nhóm. Bạn sẽ trở thành thành viên bình thường.");
        let command = Command::ChangeGroupOwner { group_id: group_id.clone(), uid: uid.clone(), now_ms };
        let title = "Xác nhận chọn trưởng nhóm mới";
        ask("Chuyển quyền trưởng nhóm", title, format!("{name} {rest}"), "Chuyển quyền", command);
    }
    if mine || (g.roles.is_admin(&g.me) && !admin && !g.roles.is_owner(uid)) {
        let rest = say(&g.roles, "sẽ bị xóa và không thể tham gia lại nhóm này.");
        let command = Command::BlockGroupMember { group_id: group_id.clone(), uid: uid.clone(), now_ms };
        ask("Chặn khỏi nhóm", "Chặn khỏi nhóm", format!("{name} {rest}"), "Chặn", command);
        let text = format!("Bạn có chắc muốn xóa {name} {}?", say(&g.roles, "khỏi nhóm này"));
        let command = Command::KickGroupMember { group_id: group_id.clone(), member_id: uid.clone(), now_ms };
        ask("Xóa khỏi nhóm", "Xóa thành viên?", text, "Xóa", command);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn until_eight_in_the_morning() {
        let at = |h, m, s| {
            let now = glib::DateTime::from_utc(2026, 12, 23, h, m, f64::from(s)).unwrap();
            seconds_to_eight(&now)
        };
        assert_eq!(at(7, 59, 0), 60);
        assert_eq!(at(8, 0, 1), 86_399);
        assert_eq!(at(22, 0, 0), 10 * 3600);
        assert!(at(8, 0, 0) > 0);
    }

    #[test]
    fn who_may_do_what_in_a_group() {
        let person = |id: &str| MentionCandidate { id: id.into(), name: "An".into(), avatar: None, is_all: false };
        let info = serde_json::json!({"creatorId": "1", "adminIds": ["2", "3"]});
        let group = |me: &str| Group {
            id: "g9".into(),
            name: String::new(),
            count: 4,
            members: None,
            every_member: false,
            roles: GroupRoles::from_info(info.as_object().unwrap()),
            me: me.into(),
            polls: Vec::new(),
        };
        let can = |me: &str, whom: &str| member_items(&group(me), &person(whom)).len();
        assert_eq!((can("1", "2"), can("1", "4")), (4, 4));
        assert_eq!((can("2", "1"), can("2", "3"), can("2", "4")), (0, 0, 2));
        assert_eq!((can("4", "1"), can("4", "2")), (0, 0));
        assert_eq!(member_items(&group("1"), &person("2"))[0].title, "Xóa phó nhóm");
    }
}
