//! The pages "Nhóm và cộng đồng" and "Lời mời vào nhóm": a list, and what is chosen in it. The Mac's `ContactsView`,
//! `ContactsColumns` and `GroupInvitationsView`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use olaz_api::GroupInvitation;
use olaz_core::messages::GroupEntry;
use olaz_core::{Command, features};

use super::{button, by_key, clear, column, members};
use crate::model::fold;
use crate::ui::places::Place;
use crate::ui::{Ui, icon_button, rows};

const GROUPS: &str = "groups";
const INVITATIONS: &str = "invitations";

pub(super) struct Pages {
    groups: Browser<GroupEntry>,
    invitations: Browser<GroupInvitation>,
    /// `None` until the server answered.
    received: RefCell<Option<Vec<GroupInvitation>>>,
    asking: Cell<bool>,
}

/// A list column and a detail pane.
struct Browser<T> {
    root: gtk::Box,
    bar: gtk::Box,
    search: gtk::SearchEntry,
    list: gio::ListStore,
    shown: RefCell<Vec<T>>,
    selection: gtk::SingleSelection,
    view: gtk::ListView,
    /// Stands in for an empty list.
    empty: gtk::Box,
    detail: gtk::Box,
    drawn: RefCell<Option<Option<T>>>,
}

impl<T: Clone + PartialEq + 'static> Browser<T> {
    fn new(title: &str) -> Self {
        let bar = gtk::Box::builder().spacing(6).margin_start(16).margin_end(10).height_request(46).build();
        let name = rows::label(title, &["column-title"]);
        name.set_hexpand(true);
        name.set_ellipsize(pango::EllipsizeMode::End);
        bar.append(&name);
        let search = gtk::SearchEntry::builder().css_classes(["search"]).placeholder_text("Tìm nhóm");
        let search = search.margin_start(12).margin_end(12).margin_bottom(9).build();
        let list = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder().model(&list).autoselect(false).can_unselect(true).build();
        let view = gtk::ListView::builder().model(&selection).css_classes(["conversations"]).build();
        view.update_property(&[gtk::accessible::Property::Label(title)]);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view);
        let body = gtk::Overlay::builder().child(&scroll.build()).vexpand(true).build();
        let empty = column(8);
        empty.set_valign(gtk::Align::Center);
        empty.set_margin_start(24);
        empty.set_margin_end(24);
        body.add_overlay(&empty);
        let side = column(0);
        side.add_css_class("list-pane");
        side.set_size_request(312, -1);
        side.append(&gtk::WindowHandle::builder().child(&bar).build());
        side.append(&search);
        side.append(&body);

        let controls = gtk::WindowControls::new(gtk::PackType::End);
        controls.set_hexpand(true);
        controls.set_halign(gtk::Align::End);
        let top = gtk::Box::builder().height_request(46).build();
        top.append(&controls);
        let detail = column(10);
        detail.set_vexpand(true);
        detail.set_valign(gtk::Align::Center);
        detail.set_margin_bottom(46);
        detail.add_css_class("detail");
        let main = column(0);
        main.add_css_class("chat-pane");
        main.set_hexpand(true);
        main.append(&gtk::WindowHandle::builder().child(&top).build());
        main.append(&detail);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&side);
        root.append(&main);
        Self {
            root,
            bar,
            search,
            list,
            shown: RefCell::default(),
            selection,
            view,
            empty,
            detail,
            drawn: RefCell::default(),
        }
    }

    fn chosen(&self) -> Option<T> {
        self.shown.borrow().get(usize::try_from(self.selection.selected()).ok()?).cloned()
    }

    fn at(&self, position: u32) -> Option<T> {
        self.shown.borrow().get(usize::try_from(position).ok()?).cloned()
    }

    /// Shows the rows and what is chosen; the chosen row stays chosen when the list changes around it.
    fn show(&self, ui: &Rc<Ui>, new: Vec<T>, id: impl Fn(&T) -> &str, card: impl FnOnce(&gtk::Box, Option<&T>)) {
        let was = self.chosen().map(|t| id(&t).to_owned());
        if ui.splice(&self.list, &self.shown, new, &id) {
            let at = self.shown.borrow().iter().position(|t| was.as_deref() == Some(id(t)));
            let at = at.and_then(|at| u32::try_from(at).ok()).unwrap_or(gtk::INVALID_LIST_POSITION);
            if self.selection.selected() != at {
                self.selection.set_selected(at);
            }
        }
        let chosen = self.chosen();
        if self.drawn.borrow().as_ref() == Some(&chosen) {
            return;
        }
        clear(&self.detail);
        card(&self.detail, chosen.as_ref());
        self.drawn.replace(Some(chosen));
    }

    /// `None` hides it.
    fn stand_in(&self, texts: Option<(&str, &str)>, action: Option<gtk::Button>) {
        clear(&self.empty);
        self.empty.set_visible(texts.is_some());
        if let Some((title, detail)) = texts {
            centred(&self.empty, title, &["name"]);
            centred(&self.empty, detail, &["small", "dim"]);
        }
        if let Some(action) = action {
            action.set_halign(gtk::Align::Center);
            self.empty.append(&action);
        }
    }
}

fn centred(into: &gtk::Box, text: &str, classes: &[&str]) {
    if text.is_empty() {
        return;
    }
    let label = super::wrapped(text, classes);
    label.set_xalign(0.5);
    label.set_justify(gtk::Justification::Center);
    label.set_max_width_chars(46);
    into.append(&label);
}

/// Face, name and a line under it, for a row and for the card.
fn person(face: &adw::Avatar, name: &str, detail: &str, classes: &[&str]) -> gtk::Box {
    let line = gtk::Box::builder().spacing(10).css_classes(["conv"]).build();
    line.append(face);
    let text = column(1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    for (value, classes) in [(name, &["name"][..]), (detail, classes)] {
        let label = rows::label(value, classes);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_visible(!value.is_empty());
        text.append(&label);
    }
    line.append(&text);
    line
}

fn waits(i: &GroupInvitation) -> String {
    if i.pending_review {
        "Chờ phê duyệt".to_owned()
    } else {
        features::group_invitation_expiry_text(i.expired_ts, crate::now_ms())
    }
}

impl Ui {
    pub(super) fn add_group_pages(self: &Rc<Self>) {
        let groups = Browser::new("Nhóm và cộng đồng");
        let new = icon_button("list-add-symbolic", "Tạo nhóm");
        new.set_action_target_value(Some(&Vec::<String>::new().to_variant()));
        new.set_action_name(Some("win.new-group"));
        let friend = icon_button("contact-new-symbolic", "Thêm bạn");
        friend.set_action_name(Some("win.add-friend"));
        groups.bar.append(&new);
        groups.bar.append(&friend);
        groups.view.set_factory(Some(&self.factory(|ui, g: &GroupEntry| {
            let face = rows::avatar(g.avatar.as_deref(), &g.name, 36, &ui.images);
            person(&face, &g.name, &members(g.members), &["preview", "dim"]).upcast()
        })));
        let invitations = Browser::new("Lời mời vào nhóm");
        invitations.search.set_visible(false);
        let again = icon_button("view-refresh-symbolic", "Tải lại");
        self.on_click(&again, |ui| ui.load_invitations());
        invitations.bar.append(&again);
        invitations.view.set_factory(Some(&self.factory(|ui, i: &GroupInvitation| {
            let face = rows::avatar(Some(&i.avatar), &i.name, 36, &ui.images);
            let line =
                person(&face, &i.name, &format!("{} đã mời bạn tham gia nhóm", i.inviter_name), &["preview", "dim"]);
            if let Some(text) = line.last_child().and_downcast::<gtk::Box>() {
                text.append(&rows::label(&waits(i), &["small", "dim"]));
            }
            line.upcast()
        })));

        let weak = Rc::downgrade(self);
        groups.search.connect_search_changed(move |_| {
            weak.upgrade().into_iter().for_each(|ui| ui.refresh_group_pages());
        });
        for selection in [&groups.selection, &invitations.selection] {
            let weak = Rc::downgrade(self);
            selection.connect_selected_notify(move |_| {
                // After the change of the list that moved it.
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    weak.upgrade().into_iter().for_each(|ui| ui.refresh_group_pages());
                });
            });
        }
        let weak = Rc::downgrade(self);
        groups.view.connect_activate(move |_, at| {
            let Some(ui) = weak.upgrade() else { return };
            let group = ui.groups.pages.get().and_then(|p| p.groups.at(at));
            if let Some(group) = group {
                ui.open_known_group(&group);
            }
        });
        for (name, page) in [(GROUPS, &groups.root), (INVITATIONS, &invitations.root)] {
            let weak = Rc::downgrade(self);
            self.places.add_page(name, page, move || {
                let Some(ui) = weak.upgrade() else { return };
                if name == GROUPS
                    && let Some(engine) = &ui.engine
                {
                    engine.core.send(Command::RefreshContacts);
                }
                ui.load_invitations();
            });
        }
        let (received, asking) = (RefCell::default(), Cell::new(false));
        let _ = self.groups.pages.set(Pages { groups, invitations, received, asking });
    }

    /// The group's chat, also when it is not in the conversation list yet.
    fn open_known_group(self: &Rc<Self>, g: &GroupEntry) {
        if self.model.borrow().conversation(&g.id).is_none() {
            self.model.borrow_mut().newcomer = Some(olaz_core::conversations::ConversationSummary {
                id: g.id.clone(),
                is_group: true,
                name: g.name.clone(),
                avatar: g.avatar.clone(),
                pinned: false,
                members: g.members,
                unread: 0,
                preview: None,
            });
        }
        self.select(&g.id);
    }

    pub(super) fn refresh_group_pages(self: &Rc<Self>) {
        let Some(pages) = self.groups.pages.get() else { return };
        let received = pages.received.borrow().clone();
        self.places.count(Place::Page(INVITATIONS), received.as_ref().map_or(0, Vec::len));
        match self.places.now() {
            Place::Page(GROUPS) => self.refresh_group_list(&pages.groups),
            Place::Page(INVITATIONS) => self.refresh_invitations(&pages.invitations, received),
            _ => {
                // The badge should be there before the page is opened.
                if self.engine.is_none() || !self.model.borrow().contacts.friends_loaded || received.is_some() {
                    return;
                }
                if !pages.asking.get() {
                    self.load_invitations();
                }
            }
        }
    }

    fn refresh_group_list(self: &Rc<Self>, page: &Browser<GroupEntry>) {
        let (found, any, loaded) = {
            let (model, query) = (self.model.borrow(), fold(&page.search.text()));
            let all: Vec<_> = model.contacts.groups.iter().filter(|g| !model.flags.is_hidden(&g.id)).collect();
            let mut found: Vec<GroupEntry> = all
                .iter()
                .filter(|g| query.is_empty() || fold(&g.name).contains(&query))
                .map(|g| (*g).clone())
                .collect();
            found.sort_by(|a, b| by_key((&a.sort_key, &a.name), (&b.sort_key, &b.name)));
            (found, !all.is_empty(), model.contacts.groups_loaded)
        };
        match (found.is_empty(), any, loaded) {
            (false, ..) => page.stand_in(None, None),
            (true, true, _) => page.stand_in(Some(("Không tìm thấy kết quả", "")), None),
            (true, false, false) => page.stand_in(Some(("Đang tải danh sách nhóm…", "")), None),
            (true, false, true) => {
                let new = button("Tạo nhóm", "suggested-action");
                new.set_action_target_value(Some(&Vec::<String>::new().to_variant()));
                new.set_action_name(Some("win.new-group"));
                let text = "Tạo nhóm để cùng nhau trò chuyện và trao đổi với bạn bè đồng nghiệp";
                page.stand_in(Some(("Chưa tham gia nhóm nào", text)), Some(new));
            }
        }
        page.show(
            self,
            found,
            |g| &g.id,
            |into, group| {
                let Some(g) = group else {
                    centred(into, "Nhóm và cộng đồng", &["big-name"]);
                    let hint = "Chọn một nhóm ở danh sách bên cạnh, hoặc nhấn Return để mở trò chuyện.";
                    return centred(into, hint, &["dim"]);
                };
                into.append(&rows::avatar(g.avatar.as_deref(), &g.name, 96, &self.images));
                centred(into, &g.name, &["big-name"]);
                centred(into, &members(g.members), &["dim"]);
                let open = button("Mở trò chuyện", "suggested-action");
                open.set_halign(gtk::Align::Center);
                let group = g.clone();
                self.on_click(&open, move |ui| ui.open_known_group(&group));
                into.append(&open);
            },
        );
    }

    fn refresh_invitations(self: &Rc<Self>, page: &Browser<GroupInvitation>, received: Option<Vec<GroupInvitation>>) {
        match &received {
            None => page.stand_in(Some(("Đang tải lời mời…", "")), None),
            Some(list) if list.is_empty() => page.stand_in(Some(("Không còn lời mời vào nhóm", "")), None),
            Some(_) => page.stand_in(None, None),
        }
        page.show(
            self,
            received.unwrap_or_default(),
            |i| &i.group_id,
            |into, invitation| {
                let Some(i) = invitation else {
                    centred(into, "Chọn một lời mời", &["big-name"]);
                    return centred(into, "Chọn lời mời ở danh sách bên cạnh để xem và trả lời.", &["dim"]);
                };
                into.append(&rows::avatar(Some(&i.avatar), &i.name, 96, &self.images));
                centred(into, &i.name, &["big-name"]);
                centred(into, &format!("{} · {}", members(i.total_member), waits(i)), &["dim"]);
                let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
                if i.pending_review {
                    let asked = button("Đã yêu cầu tham gia", "");
                    asked.set_sensitive(false);
                    buttons.append(&asked);
                } else {
                    let (refuse, join) = (button("Từ chối", ""), button("Tham gia", "suggested-action"));
                    let (one, two) = (i.clone(), i.clone());
                    self.on_click(&refuse, move |ui| ui.refuse_invitation(one.clone()));
                    self.on_click(&join, move |ui| ui.accept_invitation(two.clone()));
                    buttons.append(&refuse);
                    buttons.append(&join);
                }
                into.append(&buttons);
                let from = column(6);
                from.set_halign(gtk::Align::Center);
                from.set_size_request(380, -1);
                from.set_margin_top(14);
                from.append(&rows::label("Lời mời từ", &["small", "dim"]));
                let face = rows::avatar(Some(&i.inviter_avatar), &i.inviter_name, 36, &self.images);
                let invited = format!("{} đã mời bạn tham gia nhóm", i.inviter_name);
                let who = column(0);
                who.add_css_class("group-list");
                who.append(&person(&face, &invited, &waits(i), &["small", "dim"]));
                from.append(&who);
                into.append(&from);
            },
        );
    }

    /// Keeps what is shown when the server does not answer.
    fn load_invitations(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(pages) = ui.groups.pages.get() else { return };
            let found = match &ui.engine {
                Some(_) if pages.asking.replace(true) => return,
                Some(engine) => {
                    let api = std::sync::Arc::clone(&engine.api);
                    let work = async move { features::load_group_invitations(&api, crate::now_ms()).await };
                    let found = engine.ask(work).await.flatten();
                    pages.asking.set(false);
                    found
                }
                None => {
                    let known = pages.received.borrow().clone();
                    known.or_else(|| Some(crate::demo::groups::invitations()))
                }
            };
            // An empty list instead of "loading" for ever; "Tải lại" asks again.
            let found = found.or_else(|| pages.received.borrow().clone()).unwrap_or_default();
            pages.received.replace(Some(found));
            ui.refresh_group_pages();
        });
    }

    fn change_invitations(self: &Rc<Self>, change: impl FnOnce(&mut Vec<GroupInvitation>)) {
        if let Some(pages) = self.groups.pages.get() {
            change(pages.received.borrow_mut().get_or_insert_default());
        }
        self.refresh_group_pages();
    }

    fn accept_invitation(self: &Rc<Self>, i: GroupInvitation) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let answer = match &ui.engine {
                Some(engine) => {
                    let (api, id) = (std::sync::Arc::clone(&engine.api), i.group_id.clone());
                    let work = async move { features::join_group_invitation(&api, &id, i.pending_review).await };
                    engine.ask(work).await.unwrap_or_default()
                }
                None => features::InvitationJoinOutcome { ok: true, remove: true, ..Default::default() },
            };
            if let Some(text) = &answer.text {
                ui.show_toast(text);
            }
            ui.change_invitations(|list| {
                if answer.remove {
                    list.retain(|x| x.group_id != i.group_id);
                } else if answer.pending_review {
                    list.iter_mut().filter(|x| x.group_id == i.group_id).for_each(|x| x.pending_review = true);
                }
            });
            if !answer.ok {
                return;
            }
            if let Some(engine) = &ui.engine {
                engine.core.send(Command::RefreshContacts);
            }
            let avatar = Some(i.avatar).filter(|a| !a.is_empty());
            let id = format!("g{}", i.group_id.trim_start_matches('g'));
            ui.open_known_group(&GroupEntry {
                id,
                name: i.name,
                avatar,
                members: i.total_member,
                sort_key: String::new(),
            });
        });
    }

    fn refuse_invitation(self: &Rc<Self>, i: GroupInvitation) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let text = "Nếu thấy phiền, bạn cũng có thể chặn người mời và nhóm này.";
            let dialog = adw::AlertDialog::new(Some("Từ chối lời mời vào nhóm?"), Some(text));
            let checks = column(4);
            let block = |text: &str| gtk::CheckButton::builder().label(text).build();
            let (group, inviter) =
                (block("Chặn tất cả lời mời tham gia nhóm này"), block(&format!("Chặn {}", i.inviter_name)));
            checks.append(&group);
            checks.append(&inviter);
            dialog.set_extra_child(Some(&checks));
            dialog.add_responses(&[("no", "Hủy"), ("yes", "Từ chối")]);
            dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
            dialog.set_close_response("no");
            if dialog.choose_future(Some(&ui.window)).await != "yes" {
                return;
            }
            let (block_group, block_inviter) = (group.is_active(), inviter.is_active());
            let answer = match &ui.engine {
                Some(engine) => {
                    let (api, id) = (std::sync::Arc::clone(&engine.api), i.group_id.clone());
                    let work = async move { features::decline_group_invitation(&api, &id, block_group).await };
                    engine.ask(work).await.unwrap_or_default()
                }
                None => features::ActionOutcome {
                    ok: true,
                    text: Some(features::GROUP_INVITATION_DELETED_TEXT.to_owned()),
                    log: None,
                },
            };
            if let Some(text) = &answer.text {
                ui.show_toast(text);
            }
            if answer.ok {
                ui.change_invitations(|list| list.retain(|x| x.group_id != i.group_id));
                if block_inviter && !i.inviter_id.is_empty() {
                    ui.act(Command::SetBlocked { uid: i.inviter_id, blocked: true, name: i.inviter_name });
                }
            }
        });
    }
}
