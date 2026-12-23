//! The card of a person: who it is, what we share, and what can be done. Order and wording of the Mac's
//! `ContactProfileSheet` and `FriendCard`, with the safety entries of the chat panel.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{glib, pango};
use olaz_core::effect::OpResult;
use olaz_core::messages::GroupEntry;
use olaz_core::{Command, ContactProfileResult, FriendRequestOriginKind, MentionCandidate, features, suggestions};
use olaz_wire::{is_group_id, normalize_contact_uid};

use super::super::info::Part;
use super::super::parts::{column, line, list, nothing, row, section, waiting};
use super::super::{Ui, icon_button, rows};
use super::{centred, clear, friends, note};
use crate::demo;

/// A person whose name is not known.
const NOBODY: &str = "Người dùng Zalo";

/// What only the server knows of a person; empty when it does not tell.
#[derive(Clone, Default, PartialEq)]
struct Details {
    phone: String,
    birthday: String,
    bio: String,
}

/// Everything the card shows, compared before it is drawn again.
#[derive(PartialEq)]
struct Face {
    name: String,
    zalo_name: String,
    avatar: Option<String>,
    status: Option<String>,
    details: Details,
    myself: bool,
    official: bool,
    /// `None` until the friends or the profile are known.
    friend: Option<bool>,
    can_name: bool,
    blocked: Option<bool>,
    asking: bool,
}

pub(super) struct Card {
    id: String,
    dialog: adw::Dialog,
    top: Part<Face>,
    /// The friend request being written: never drawn again under the user's hands.
    request: gtk::Box,
    asking: Cell<bool>,
    groups: Part<Option<Vec<GroupEntry>>>,
    safety: Part<(Option<bool>, bool, String)>,
    profile: RefCell<Option<ContactProfileResult>>,
    details: RefCell<Details>,
    shared: RefCell<Option<Vec<GroupEntry>>>,
}

/// The answer to a friend request.
pub(super) struct Sent {
    pub(super) ok: bool,
    pub(super) text: String,
    /// It may still go out: it must not be sent again from here.
    pub(super) pending: bool,
}

/// Phone, birthday ("05/09/1999") and introduction from a row of the server's profiles.
fn details(profile: &serde_json::Map<String, serde_json::Value>) -> Details {
    let text = |key: &str| olaz_json::string(profile.get(key)).trim().to_owned();
    // A hidden birthday comes as "00/00/0000" or without a year.
    let day = text("sdob");
    let known = day.len() <= 10 && day.contains('/') && !day.starts_with("00");
    Details { phone: text("phoneNumber"), birthday: if known { day } else { String::new() }, bio: text("status") }
}

/// `text` in UTF-16 units, as Zalo counts.
pub(super) fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

impl Ui {
    /// Opens the card of a person, from anywhere. A group has none.
    pub(in crate::ui) fn show_person(self: &Rc<Self>, id: &str) {
        let id = normalize_contact_uid(id);
        if id.is_empty() || is_group_id(&id) {
            return;
        }
        let content = column(0);
        content.add_css_class("people");
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        let (top, groups, safety) = (Part::new(), Part::new(), Part::new());
        top.root.set_margin_top(0);
        let request = column(6);
        for part in [&top.root, &request, &groups.root, &safety.root] {
            content.append(part);
        }
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&content).build();
        let dialog = Self::sheet("Thông tin tài khoản", 380, 620, &scroll);
        let card = Rc::new(Card {
            id: id.clone(),
            dialog: dialog.clone(),
            top,
            request,
            asking: Cell::new(false),
            groups,
            safety,
            profile: RefCell::default(),
            details: RefCell::default(),
            shared: RefCell::default(),
        });
        // Only one: a card opened from another takes its place.
        if let Some(old) = self.people.card.replace(Some(Rc::clone(&card))) {
            old.dialog.close();
        }
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |closed| {
            if let Some(ui) = weak.upgrade() {
                let mine = ui.people.card.borrow().as_ref().is_some_and(|c| c.dialog == *closed);
                if mine {
                    ui.people.card.replace(None);
                }
            }
        });
        self.refresh_card();
        dialog.present(Some(&self.window));

        let ui = Rc::clone(self);
        let of_profile = Rc::clone(&card);
        glib::spawn_future_local(async move {
            let (profile, more) = ui.read_person(&of_profile.id).await;
            of_profile.profile.replace(profile);
            of_profile.details.replace(more);
            ui.refresh_card();
        });
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let found = ui.shared_groups_with(&card.id).await;
            card.shared.replace(Some(found));
            ui.refresh_card();
        });
        if self.model.borrow().contacts.blocked_users.is_none() {
            self.act(Command::LoadBlockedUsers);
        }
    }

    async fn read_person(self: &Rc<Self>, id: &str) -> (Option<ContactProfileResult>, Details) {
        let Some(engine) = &self.engine else {
            let (profile, row) = demo::people::profile(&self.model.borrow(), id);
            return (Some(profile), row.as_object().map(details).unwrap_or_default());
        };
        let (api, uid) = (Arc::clone(&engine.api), id.to_owned());
        let more = engine.ask(async move { api.fetch_profiles(&[uid]).await.ok() });
        let profile = engine.core.request(Command::ContactProfile { uid: id.to_owned() });
        let (more, profile) = (more.await.flatten(), profile.await);
        let rows = more.map(|answer| olaz_wire::extract_profiles_map(&answer)).unwrap_or_default();
        let more = rows.values().next().and_then(|row| row.as_object()).map(details).unwrap_or_default();
        let profile = match profile {
            Some(OpResult::ContactProfile(profile)) => profile,
            _ => None,
        };
        (profile, more)
    }

    /// "Nhóm chung" that this account knows and has not hidden.
    async fn shared_groups_with(self: &Rc<Self>, id: &str) -> Vec<GroupEntry> {
        let ids = match &self.engine {
            Some(engine) => {
                let (api, uid) = (Arc::clone(&engine.api), id.to_owned());
                engine.ask(async move { suggestions::mutual_group_ids(&api, &uid).await }).await.flatten()
            }
            None => Some(demo::people::groups_of(&self.model.borrow(), id)),
        };
        self.known_groups(&ids.unwrap_or_default())
    }

    pub(super) fn known_groups(&self, raw: &[String]) -> Vec<GroupEntry> {
        let model = self.model.borrow();
        let id = |raw: &String| if raw.starts_with('g') { raw.clone() } else { format!("g{raw}") };
        let known = |id: String| model.contacts.groups.iter().find(|g| g.id == id && !model.flags.is_hidden(&id));
        raw.iter().filter_map(|raw| known(id(raw)).cloned()).collect()
    }

    /// The best name known here: my own for them, else theirs.
    pub(in crate::ui) fn person_name(&self, id: &str) -> String {
        self.known_person(id).0
    }

    fn known_person(&self, id: &str) -> (String, Option<String>) {
        let model = self.model.borrow();
        let same = |other: &str| normalize_contact_uid(other) == normalize_contact_uid(id);
        let friend = model.contacts.friends.iter().find(|f| same(&f.id)).map(|f| (f.name.clone(), f.avatar.clone()));
        let found = friend
            .or_else(|| {
                let chats = model.conversations.iter().chain(&model.newcomer);
                chats.into_iter().find(|c| !c.is_group && same(&c.id)).map(|c| (c.name.clone(), c.avatar.clone()))
            })
            .or_else(|| {
                let asked = model.contacts.received.iter().chain(&model.contacts.sent);
                asked.into_iter().find(|r| same(&r.id)).map(|r| (r.name.clone(), r.avatar.clone()))
            })
            .or_else(|| {
                let members = model.groups.member_cache.values().flatten();
                members.into_iter().find(|m| same(&m.id)).map(|m| (m.name.clone(), m.avatar.clone()))
            })
            .or_else(|| {
                let known = model.profiles.get(&normalize_contact_uid(id))?;
                Some((known.name.clone(), Some(known.avatar.clone())))
            });
        let (name, avatar) = found.unwrap_or_default();
        let name = model.alias(id).map(str::to_owned).unwrap_or(name);
        let name = if name.trim().is_empty() { NOBODY.to_owned() } else { name };
        (name, avatar.filter(|a| !a.is_empty()))
    }

    // MARK: Drawing

    pub(super) fn refresh_card(self: &Rc<Self>) {
        let Some(card) = self.people.card.borrow().clone() else { return };
        let (known_name, known_avatar) = self.known_person(&card.id);
        let (face, blocked) = {
            let model = self.model.borrow();
            let profile = card.profile.borrow();
            let profile = profile.as_ref();
            let friend = model.contacts.friends.iter().find(|f| normalize_contact_uid(&f.id) == card.id);
            let own_name = profile.map(|p| p.name.as_str()).filter(|n| !n.is_empty());
            let name = match (model.alias(&card.id), own_name) {
                (None, Some(name)) => name.to_owned(),
                _ => known_name,
            };
            let zalo_name = profile.map(|p| &p.zalo_name).filter(|n| !n.is_empty()).cloned();
            let zalo_name = zalo_name.or_else(|| friend.map(|f| f.zalo_name.clone()).filter(|n| !n.is_empty()));
            let zalo_name = zalo_name.or_else(|| own_name.map(str::to_owned)).filter(|n| *n != name);
            let mut details = card.details.borrow().clone();
            if details.bio.is_empty() {
                details.bio = profile.map(|p| p.bio.clone()).unwrap_or_default();
            }
            let official = profile.is_some_and(|p| p.is_oa);
            let blocked = model.is_blocked(&card.id);
            let face = Face {
                name,
                zalo_name: zalo_name.unwrap_or_default(),
                avatar: profile.and_then(|p| p.avatar.clone()).or(known_avatar),
                status: friend.and_then(friends::status),
                details,
                myself: normalize_contact_uid(&model.my_uid()) == card.id || profile.is_some_and(|p| p.is_self),
                official,
                friend: (friend.is_some() || model.contacts.friends_loaded || profile.is_some())
                    .then_some(friend.is_some()),
                can_name: model.can_name(&card.id) && !official,
                blocked,
                asking: card.asking.get(),
            };
            (face, blocked)
        };
        let (myself, can_name, name) = (face.myself, face.can_name, face.name.clone());
        let groups = (!myself && !face.official).then(|| card.shared.borrow().clone());
        card.top.show(Some(face), |into, face| self.draw_face(into, &card, face));
        card.groups.show(groups, |into, groups| self.draw_shared(into, groups.as_deref()));
        card.safety.show((!myself).then_some((blocked, can_name, name)), |into, (blocked, friend, name)| {
            let list = list(into);
            list.append(&self.report_row(&card.id, name));
            let title = if *blocked == Some(true) { "Bỏ chặn" } else { "Chặn tin nhắn" };
            let button = row(&line("action-unavailable-symbolic", title, ""));
            button.set_sensitive(blocked.is_some());
            let (id, name, to) = (card.id.clone(), name.clone(), *blocked != Some(true));
            if to {
                button.add_css_class("danger");
            }
            self.on_click(&button, move |ui| ui.block(&id, &name, to));
            list.append(&button);
            if *friend {
                list.append(&self.unfriend_row(&card.id));
            }
        });
    }

    fn draw_face(self: &Rc<Self>, into: &gtk::Box, card: &Rc<Card>, face: &Face) {
        into.append(&self.face_button(Some(&card.id), face.avatar.as_deref(), &face.name, 96));
        let name = centred(&face.name, &["big-name"]);
        into.append(&self.with_pencil(&name, face.can_name.then_some(card.id.as_str())));
        if !face.zalo_name.is_empty() {
            into.append(&centred(&face.zalo_name, &["small", "dim"]));
        }
        if let Some(status) = &face.status {
            into.append(&centred(status, &["small", "dim"]));
        }
        if face.official {
            into.append(&centred("Tài khoản chính thức", &["small", "dim"]));
        }
        if !face.myself {
            into.append(&self.draw_doings(card, face));
        }
        if face.blocked == Some(true) {
            into.append(&centred("Bạn đã chặn người này.", &["small", "dim"]));
        }
        let more = [
            ("Giới thiệu", &face.details.bio),
            ("Số điện thoại", &face.details.phone),
            ("Ngày sinh", &face.details.birthday),
        ];
        if more.iter().any(|(_, text)| !text.is_empty()) {
            let list = list(into);
            for (title, text) in more.into_iter().filter(|(_, text)| !text.is_empty()) {
                let fact = column(0);
                fact.add_css_class("row");
                fact.append(&rows::label(title, &["small", "dim"]));
                let text = rows::label(text, &[]);
                text.set_wrap(true);
                text.set_wrap_mode(pango::WrapMode::WordChar);
                text.set_width_chars(20);
                text.set_selectable(true);
                fact.append(&text);
                list.append(&fact);
            }
        }
    }

    fn draw_doings(self: &Rc<Self>, card: &Rc<Card>, face: &Face) -> gtk::Box {
        let doings = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).margin_top(8).margin_bottom(8).build();
        let button = |icon: &str, title: &str| {
            let inside = adw::ButtonContent::builder().icon_name(icon).label(title).build();
            let button = gtk::Button::builder().child(&inside).css_classes(["pill-button"]).build();
            doings.append(&button);
            button
        };
        let chat = button("chat-message-new-symbolic", "Nhắn tin");
        chat.add_css_class("main");
        let id = card.id.clone();
        self.on_click(&chat, move |ui| ui.chat_with(&id));
        if face.friend == Some(true) && !face.official {
            for (icon, title, video) in
                [("call-start-symbolic", "Gọi thoại", false), ("camera-video-symbolic", "Gọi video", true)]
            {
                let call = icon_button(icon, title);
                call.add_css_class("round");
                let id = card.id.clone();
                self.on_click(&call, move |ui| ui.call_person(&id, video));
                doings.append(&call);
            }
        } else if face.friend == Some(false) && !face.official && !face.asking {
            let add = button("contact-new-symbolic", "Kết bạn");
            let card = Rc::downgrade(card);
            self.on_click(&add, move |ui| {
                if let Some(card) = card.upgrade() {
                    ui.ask_friendship(&card);
                }
            });
        }
        doings
    }

    fn draw_shared(self: &Rc<Self>, into: &gtk::Box, groups: Option<&[GroupEntry]>) {
        let title = groups.map_or("Nhóm chung".to_owned(), |g| format!("Nhóm chung ({})", g.len()));
        let list = section(into, &title, None);
        match groups {
            None => list.append(&waiting()),
            Some([]) => list.append(&nothing("Không có nhóm chung")),
            Some(groups) => {
                for group in groups {
                    let open = row(&self.group_line(group));
                    open.set_tooltip_text(Some("Mở trò chuyện"));
                    let id = group.id.clone();
                    self.on_click(&open, move |ui| {
                        ui.close_cards();
                        ui.select(&id);
                    });
                    list.append(&open);
                }
            }
        }
    }

    fn group_line(&self, group: &GroupEntry) -> gtk::Box {
        let out = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        out.append(&rows::avatar(group.avatar.as_deref(), &group.name, 30, &self.images));
        let text = column(0);
        text.set_valign(gtk::Align::Center);
        let name = rows::label(&group.name, &[]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        text.append(&name);
        if group.members > 0 {
            text.append(&rows::label(&format!("{} thành viên", group.members), &["small", "dim"]));
        }
        out.append(&text);
        out
    }

    /// A name and, for a friend, the pencil that gives them another.
    pub(in crate::ui) fn with_pencil(self: &Rc<Self>, name: &gtk::Label, friend: Option<&str>) -> gtk::Widget {
        let Some(id) = friend else { return name.clone().upcast() };
        // The pencil keeps the name in the middle.
        let out = gtk::CenterBox::new();
        out.set_center_widget(Some(name));
        let pencil = icon_button("document-edit-symbolic", "Đặt tên gợi nhớ");
        pencil.add_css_class("pencil");
        let id = id.to_owned();
        self.on_click(&pencil, move |ui| ui.name_person(&id));
        out.set_end_widget(Some(&pencil));
        out.upcast()
    }

    pub(in crate::ui) fn report_row(self: &Rc<Self>, id: &str, name: &str) -> gtk::Button {
        let button = row(&line("dialog-warning-symbolic", "Báo xấu", ""));
        let (id, name) = (id.to_owned(), name.to_owned());
        self.on_click(&button, move |ui| ui.report(&id, &name));
        button
    }

    pub(in crate::ui) fn unfriend_row(self: &Rc<Self>, id: &str) -> gtk::Button {
        let button = row(&line("user-trash-symbolic", "Xóa khỏi danh sách bạn bè", ""));
        button.add_css_class("danger");
        let id = id.to_owned();
        self.on_click(&button, move |ui| ui.unfriend(&id));
        button
    }

    // MARK: Doing

    /// Closes what lies over the window, to show a chat.
    pub(super) fn close_cards(&self) {
        let card = self.people.card.take();
        let finder = self.people.finder.borrow().clone();
        for dialog in card.iter().map(|c| &c.dialog).chain(finder.iter().map(|f| &f.dialog)) {
            dialog.close();
        }
    }

    pub(super) fn chat_with(self: &Rc<Self>, id: &str) {
        let (name, avatar) = self.known_person(id);
        // Someone met only through their card: the server's profile is all there is.
        let card = self.people.card.borrow().clone().filter(|c| c.id == normalize_contact_uid(id));
        let shown = card.and_then(|c| c.profile.borrow().clone());
        let name = shown.as_ref().filter(|p| name == NOBODY && !p.name.is_empty()).map_or(name, |p| p.name.clone());
        self.chat_as(id, &name, shown.and_then(|p| p.avatar).or(avatar));
    }

    pub(super) fn chat_as(self: &Rc<Self>, id: &str, name: &str, avatar: Option<String>) {
        self.close_cards();
        self.places.show_chats();
        self.open_person(&MentionCandidate {
            id: normalize_contact_uid(id),
            name: name.to_owned(),
            avatar,
            is_all: false,
        });
    }

    pub(super) fn call_person(self: &Rc<Self>, id: &str, video: bool) {
        self.chat_with(id);
        self.start_call(video);
    }

    /// Blocks after a yes; unblocks at once.
    pub(in crate::ui) fn block(self: &Rc<Self>, id: &str, name: &str, blocked: bool) {
        let command = Command::SetBlocked { uid: id.to_owned(), blocked, name: name.to_owned() };
        if !blocked {
            return self.act(command);
        }
        let text = format!("{name} sẽ không thể nhắn tin hay gọi điện cho bạn.");
        self.act_if("Chặn tin nhắn và cuộc gọi?".to_owned(), text, "Chặn", command);
    }

    pub(in crate::ui) fn unfriend(self: &Rc<Self>, id: &str) {
        let title = format!("Xóa {} khỏi danh sách bạn bè?", self.person_name(id));
        self.act_if(title, String::new(), "Xóa", Command::RemoveFriend { uid: id.to_owned() });
    }

    /// "Đặt tên gợi nhớ": an empty name takes mine away.
    pub(in crate::ui) fn name_person(self: &Rc<Self>, id: &str) {
        const MAX: usize = 50;
        let (old, theirs) = {
            let model = self.model.borrow();
            let same = normalize_contact_uid(id);
            let friend = model.contacts.friends.iter().find(|f| normalize_contact_uid(&f.id) == same);
            let theirs = friend.map(|f| if f.zalo_name.is_empty() { &f.name } else { &f.zalo_name });
            (model.alias(id).unwrap_or_default().to_owned(), theirs.cloned().unwrap_or_default())
        };
        let who = if theirs.is_empty() { "người này" } else { &theirs };
        let text = format!("Hãy đặt cho {who} một cái tên dễ nhớ.\nLưu ý: Tên gợi nhớ sẽ chỉ hiển thị riêng với bạn.");
        let dialog = adw::AlertDialog::new(Some("Đặt tên gợi nhớ"), Some(&text));
        let hint = if theirs.is_empty() { "Nhập tên gợi nhớ" } else { &theirs };
        let field = gtk::Entry::builder().text(&old).placeholder_text(hint).activates_default(true).build();
        let count = gtk::Label::builder().css_classes(["small", "dim"]).halign(gtk::Align::End).build();
        let inside = column(4);
        inside.add_css_class("olaz");
        inside.append(&field);
        inside.append(&count);
        dialog.set_extra_child(Some(&inside));
        dialog.add_responses(&[("cancel", "Hủy"), ("save", "Xác nhận")]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let (weak, had) = (dialog.downgrade(), !old.is_empty());
        let check = move |field: &gtk::Entry| {
            let Some(dialog) = weak.upgrade() else { return };
            let text = field.text();
            let (empty, length) = (text.trim().is_empty(), units(&text));
            count.set_label(&format!("{length}/{MAX}"));
            dialog.set_response_label("save", if empty && had { "Xoá tên gợi nhớ" } else { "Xác nhận" });
            dialog.set_response_enabled("save", length <= MAX && (!empty || had));
        };
        check(&field);
        field.connect_changed(check);
        let (ui, uid) = (Rc::clone(self), normalize_contact_uid(id));
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await != "save" {
                return;
            }
            let name: String = field.text().chars().filter(|c| *c > '\u{7}').collect();
            let text = match &ui.engine {
                Some(engine) => engine.core.request_save_alias(uid, name).await.text,
                None => {
                    let text = if name.trim().is_empty() {
                        "Đã xóa tên gợi nhớ."
                    } else {
                        "Đã lưu tên gợi nhớ."
                    };
                    ui.run(Command::SaveAlias { uid, name }).await;
                    text.to_owned()
                }
            };
            ui.show_toast(&text);
        });
    }

    /// "Báo xấu" a person or a group.
    pub(in crate::ui) fn report(self: &Rc<Self>, id: &str, name: &str) {
        const REASONS: [(i64, &str); 4] =
            [(1, "Nội dung nhạy cảm"), (2, "Làm phiền"), (3, "Lừa đảo"), (0, "Lý do khác")];
        let dialog = adw::AlertDialog::new(Some("Báo xấu"), Some(&format!("Chọn lý do báo xấu {name}")));
        let inside = column(6);
        inside.add_css_class("olaz");
        let choices = REASONS.map(|(_, title)| gtk::CheckButton::with_label(title));
        for choice in &choices {
            choice.set_group(Some(&choices[0]).filter(|first| *first != choice));
            inside.append(choice);
        }
        choices[0].set_active(true);
        let why = gtk::Entry::builder().placeholder_text("Nhập lý do").visible(false).build();
        inside.append(&why);
        dialog.set_extra_child(Some(&inside));
        dialog.add_responses(&[("cancel", "Hủy"), ("yes", "Báo xấu")]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let other = choices[3].downgrade();
        let (weak, field) = (dialog.downgrade(), why.downgrade());
        let check = Rc::new(move || {
            let (Some(dialog), Some(field), Some(other)) = (weak.upgrade(), field.upgrade(), other.upgrade()) else {
                return;
            };
            field.set_visible(other.is_active());
            dialog.set_response_enabled("yes", !other.is_active() || !field.text().trim().is_empty());
        });
        let again = Rc::clone(&check);
        choices[3].connect_toggled(move |_| again());
        why.connect_changed(move |_| check());
        let (ui, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await != "yes" {
                return;
            }
            let reason = choices.iter().zip(REASONS).find(|(c, _)| c.is_active()).map_or(0, |(_, r)| r.0);
            let content = if reason == 0 { why.text().trim().to_owned() } else { String::new() };
            let told = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    let told = engine.ask(async move { features::report(&api, &id, reason, &content).await }).await;
                    told.unwrap_or_default()
                }
                None => features::report_outcome(&Ok(())),
            };
            note(told.log);
            ui.show_toast(told.text.as_deref().unwrap_or(features::REPORT_FAILED_TEXT));
        });
    }

    // MARK: Friend request

    /// The card of a person with the friend request open.
    pub(super) fn befriend(self: &Rc<Self>, id: &str) {
        self.show_person(id);
        let card = self.people.card.borrow().clone();
        if let Some(card) = card {
            self.ask_friendship(&card);
        }
    }

    /// "Kết bạn" on a card: where we stand with this person, or the form.
    fn ask_friendship(self: &Rc<Self>, card: &Rc<Card>) {
        card.asking.set(true);
        self.refresh_card();
        let (ui, card) = (Rc::clone(self), Rc::clone(card));
        glib::spawn_future_local(async move {
            let command = Command::PrepareFriendRequest {
                uid: card.id.clone(),
                conv_id: String::new(),
                via: FriendRequestOriginKind::None,
            };
            let prep = match &ui.engine {
                Some(engine) => engine.core.request(command).await,
                None => Some(OpResult::FriendRequestPrep(demo::people::prepare(&ui.model.borrow(), &card.id))),
            };
            let Some(OpResult::FriendRequestPrep(prep)) = prep else {
                return card.request.append(&centred(state_text("error"), &["small", "dim"]));
            };
            if prep.state != "ready" {
                return card.request.append(&centred(state_text(&prep.state), &["small", "dim"]));
            }
            let max = usize::try_from(prep.max_message.clamp(1, 500)).unwrap_or(150);
            let uid = card.id.clone();
            let form = ui.greeting(&prep.default_message, max, async move |ui, text| {
                ui.request_friendship(uid.clone(), text).await
            });
            card.request.append(&form);
            form.child_focus(gtk::DirectionType::TabForward);
        });
    }

    pub(super) async fn request_friendship(self: &Rc<Self>, uid: String, message: String) -> Sent {
        let command = Command::SubmitFriendRequest { uid: uid.clone(), message: message.clone() };
        let Some(engine) = &self.engine else {
            self.run(Command::SendFriendRequest { uid, message }).await;
            return Sent { ok: true, text: "Đã gửi lời mời kết bạn.".to_owned(), pending: false };
        };
        let Some(OpResult::SubmitFriend(answer)) = engine.core.request(command).await else {
            return Sent { ok: false, text: "Không thể gửi lời mời kết bạn.".to_owned(), pending: false };
        };
        if answer.ok {
            // So that "Đã gửi" shows it.
            engine.core.send(Command::RefreshContacts);
        }
        Sent { ok: answer.ok, text: answer.text, pending: answer.pending }
    }

    /// "Lời nhắn" and the button that sends it. Nothing goes out before the click; a refusal keeps the text.
    pub(super) fn greeting(
        self: &Rc<Self>,
        text: &str,
        max: usize,
        send: impl AsyncFn(Rc<Self>, String) -> Sent + 'static,
    ) -> gtk::Box {
        let out = column(6);
        out.append(&rows::label("Lời nhắn", &["small", "dim"]));
        let field = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .build();
        field.update_property(&[gtk::accessible::Property::Label("Lời nhắn")]);
        field.buffer().set_text(text);
        let frame = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&field)
            .height_request(84)
            .css_classes(["greeting"])
            .build();
        out.append(&frame);
        let count = gtk::Label::builder().css_classes(["small", "dim"]).halign(gtk::Align::End).build();
        out.append(&count);
        let button = gtk::Button::builder().css_classes(["pill-button", "main"]).halign(gtk::Align::Center).build();
        button.set_child(Some(
            &adw::ButtonContent::builder().icon_name("contact-new-symbolic").label("Gửi lời mời kết bạn").build(),
        ));
        out.append(&button);
        let problem = centred("", &["small", "problem"]);
        problem.set_visible(false);
        out.append(&problem);

        let typed =
            |buffer: &gtk::TextBuffer| buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).trim().to_owned();
        let weak = button.downgrade();
        let check = move |buffer: &gtk::TextBuffer| {
            let text = typed(buffer);
            count.set_label(&format!("{}/{max}", units(&text)));
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(!text.is_empty() && units(&text) <= max);
            }
        };
        check(&field.buffer());
        field.buffer().connect_changed(check);
        let (send, whole, pressed) = (Rc::new(send), out.downgrade(), button.downgrade());
        self.on_click(&button, move |ui| {
            let Some(button) = pressed.upgrade() else { return };
            let (ui, send, whole) = (Rc::clone(ui), Rc::clone(&send), whole.clone());
            let (field, problem) = (field.clone(), problem.clone());
            field.set_sensitive(false);
            button.set_sensitive(false);
            glib::spawn_future_local(async move {
                let answer = send(ui, typed(&field.buffer())).await;
                if let Some(whole) = whole.upgrade().filter(|_| answer.ok) {
                    clear(&whole);
                    whole.append(&centred("Đã gửi lời mời kết bạn.", &["small", "dim"]));
                    return;
                }
                problem.set_label(&answer.text);
                problem.set_visible(true);
                field.set_sensitive(true);
                button.set_sensitive(!answer.pending);
            });
        });
        out
    }
}

/// Why no request can be sent now.
fn state_text(state: &str) -> &'static str {
    match state {
        "requested" => "Bạn đã gửi yêu cầu kết bạn và đang chờ người này đồng ý",
        "requesting" => "Người này đã gửi lời mời kết bạn cho bạn. Hãy chấp nhận ở mục “Lời mời kết bạn”.",
        "friend" => "Đã là bạn bè.",
        "self" => "Đây là tài khoản của bạn.",
        _ => "Không thể kiểm tra trạng thái kết bạn lúc này. Hãy thử lại sau.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_server_tells_of_a_person() {
        let read = |row: serde_json::Value| details(row.as_object().unwrap());
        let full = read(serde_json::json!({"phoneNumber": "0900000000", "sdob": "05/09/1999", "status": " Chào "}));
        assert_eq!(
            (full.phone.as_str(), full.birthday.as_str(), full.bio.as_str()),
            ("0900000000", "05/09/1999", "Chào")
        );
        assert!(read(serde_json::json!({"sdob": "00/00/0000", "dob": 0})) == Details::default());
        assert!(read(serde_json::json!({"sdob": "", "status": null})) == Details::default());
    }

    #[test]
    fn length_is_counted_as_zalo_does() {
        assert_eq!((units("Đỗ"), units("👍")), (2, 2));
    }
}
