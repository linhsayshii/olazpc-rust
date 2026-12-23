//! "Lời mời kết bạn": received, sent, and people Zalo suggests.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::messages::FriendRequestEntry;
use olaz_core::suggestions::{self, FriendSuggestion, MAX_SAY_HI};
use olaz_wire::normalize_contact_uid;

use super::super::info::Part;
use super::super::parts::{column, section, waiting};
use super::super::places::Place;
use super::super::{Ui, icon_button, rows};
use super::card::Sent;
use super::{Page, ago, note};
use crate::demo;

/// Requests and who of them is being answered.
type Asked = (Vec<FriendRequestEntry>, BTreeSet<String>);

pub(super) struct Requests {
    page: Page,
    states: gtk::Stack,
    received: Part<Asked>,
    sent: Part<Asked>,
    suggested: Part<(Vec<Suggestion>, BTreeSet<String>)>,
    suggestions: RefCell<Vec<Suggestion>>,
    /// Asked at least once: the page is not empty before the first answer.
    asked: Cell<bool>,
    loading: Cell<bool>,
    busy: RefCell<BTreeSet<String>>,
}

#[derive(Clone, PartialEq)]
struct Suggestion {
    entry: FriendSuggestion,
    /// "3 nhóm chung", or how Zalo found them.
    why: String,
}

impl Requests {
    pub(super) fn new() -> Self {
        let content = column(0);
        let (received, sent, suggested) = (Part::new(), Part::new(), Part::new());
        for part in [&received.root, &sent.root, &suggested.root] {
            content.append(part);
        }
        content.set_margin_start(14);
        content.set_margin_end(14);
        content.set_margin_bottom(20);
        let clamp = adw::Clamp::builder().maximum_size(720).child(&content).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();
        let loading = column(10);
        loading.set_valign(gtk::Align::Center);
        loading.append(&waiting());
        loading.append(&gtk::Label::builder().label("Đang tải lời mời…").css_classes(["dim"]).build());
        let nobody = adw::StatusPage::builder()
            .icon_name("contact-new-symbolic")
            .title("Không có lời mời mới")
            .description("Lời mời kết bạn sẽ hiện ở đây.")
            .build();
        let states = gtk::Stack::builder().vexpand(true).build();
        states.add_named(&loading, Some("loading"));
        states.add_named(&nobody, Some("nobody"));
        states.add_named(&scroll, Some("list"));
        let page = Page::new("Lời mời kết bạn", &states);
        let add = icon_button("contact-new-symbolic", "Thêm bạn bằng số điện thoại");
        add.set_action_name(Some("win.add-friend"));
        page.bar.append(&add);
        Self {
            page,
            states,
            received,
            sent,
            suggested,
            suggestions: RefCell::default(),
            asked: Cell::new(false),
            loading: Cell::new(false),
            busy: RefCell::default(),
        }
    }

    /// Another account signed in.
    pub(super) fn forget(&self) {
        self.suggestions.take();
        self.busy.take();
        self.asked.set(false);
    }
}

impl Ui {
    pub(super) fn connect_requests(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.places.add_page("requests", &self.people.requests.page.root, move || {
            if let Some(ui) = weak.upgrade() {
                ui.act(Command::RefreshContacts);
                ui.load_suggestions();
                ui.refresh_requests();
            }
        });
    }

    fn load_suggestions(self: &Rc<Self>) {
        let requests = &self.people.requests;
        if requests.loading.replace(true) {
            return;
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let (name, me) = {
                let model = ui.model.borrow();
                (model.session.profile.as_ref().map(|p| p.display_name.clone()).unwrap_or_default(), model.my_uid())
            };
            let found = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    let answer =
                        engine.ask(async move { suggestions::load_friend_suggestions(&api, &name).await }).await;
                    let (found, log) = answer.unwrap_or_default();
                    note(log);
                    found
                }
                None => Some(demo::people::suggestions()),
            };
            let requests = &ui.people.requests;
            requests.loading.set(false);
            if ui.model.borrow().my_uid() != me {
                return;
            }
            requests.asked.set(true);
            // A failed load keeps what is shown.
            if let Some(found) = found {
                let found = found.into_iter().map(|entry| {
                    let shared = ui.known_groups(&entry.group_ids).len();
                    let why = if shared > 0 { format!("{shared} nhóm chung") } else { entry.source_text.clone() };
                    Suggestion { entry, why }
                });
                requests.suggestions.replace(found.collect());
            }
            ui.refresh_requests();
        });
    }

    pub(super) fn refresh_requests(self: &Rc<Self>) {
        let requests = &self.people.requests;
        let model = self.model.borrow();
        let contacts = &model.contacts;
        let waiting = contacts.pending_request_count;
        self.places.count(Place::Page("requests"), waiting);
        if self.places.now() != Place::Page("requests") {
            return;
        }
        let received = contacts.received.clone();
        let mut known: BTreeSet<String> = received.iter().map(|r| normalize_contact_uid(&r.id)).collect();
        // Someone who asked me too is only answered.
        let sent = contacts.sent.iter().filter(|r| !known.contains(&normalize_contact_uid(&r.id)));
        let sent: Vec<_> = sent.cloned().collect();
        known.extend(sent.iter().map(|r| normalize_contact_uid(&r.id)));
        known.extend(contacts.friends.iter().map(|f| normalize_contact_uid(&f.id)));
        let loading = contacts.loading_requests || !requests.asked.get();
        drop(model);
        let suggested = requests.suggestions.borrow();
        let suggested = suggested.iter().filter(|s| !known.contains(&s.entry.row.uid));
        let suggested: Vec<Suggestion> = suggested.cloned().collect();
        let detail = if waiting > 0 { format!("{waiting} lời mời đang chờ") } else { String::new() };
        requests.page.detail.set_label(&detail);
        requests.page.detail.set_visible(!detail.is_empty());
        let empty = received.is_empty() && sent.is_empty() && suggested.is_empty();
        requests.states.set_visible_child_name(match (empty, loading) {
            (true, true) => "loading",
            (true, false) => "nobody",
            _ => "list",
        });
        let busy = requests.busy.borrow().clone();
        let received = (!received.is_empty()).then(|| (received, busy.clone()));
        requests.received.show(received, |into, (people, busy)| {
            let list = section(into, &format!("Đã nhận ({})", people.len()), None);
            for person in people {
                list.append(&self.request_row(person, true, busy.contains(&person.id)));
            }
        });
        let sent = (!sent.is_empty()).then(|| (sent, busy.clone()));
        requests.sent.show(sent, |into, (people, busy)| {
            let list = section(into, &format!("Đã gửi ({})", people.len()), None);
            for person in people {
                list.append(&self.request_row(person, false, busy.contains(&person.id)));
            }
        });
        let suggested = (!suggested.is_empty()).then_some((suggested, busy));
        requests.suggested.show(suggested, |into, (people, busy)| {
            let list = section(into, &format!("Gợi ý kết bạn ({})", people.len()), None);
            for person in people {
                list.append(&self.suggestion_row(person, busy.contains(&person.entry.row.uid)));
            }
        });
    }

    /// A person with buttons after them; the picture and name open their card.
    fn person_line(
        self: &Rc<Self>,
        (id, name, avatar): (&str, &str, Option<&str>),
        lines: &[(&str, &str)],
        buttons: &[&gtk::Button],
    ) -> gtk::Box {
        let row = gtk::Box::builder().spacing(8).css_classes(["asking"]).build();
        let who = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let face = rows::avatar(avatar, name, 42, &self.images);
        face.set_valign(gtk::Align::Center);
        who.append(&face);
        let text = column(1);
        text.set_valign(gtk::Align::Center);
        let title = rows::label(name, &["name"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title);
        for (line, class) in lines.iter().filter(|(line, _)| !line.is_empty()) {
            let label = rows::label(line, &["small", class]);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_width_chars(24);
            label.set_lines(3);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&label);
        }
        text.set_hexpand(true);
        who.append(&text);
        let open = gtk::Button::builder().child(&who).css_classes(["bare"]).hexpand(true).build();
        open.set_tooltip_text(Some("Xem thông tin"));
        open.update_property(&[gtk::accessible::Property::Label(&format!("Xem thông tin của {name}"))]);
        let id = id.to_owned();
        self.on_click(&open, move |ui| ui.show_person(&id));
        row.append(&open);
        for button in buttons {
            button.set_valign(gtk::Align::Center);
            row.append(*button);
        }
        row
    }

    fn request_row(self: &Rc<Self>, person: &FriendRequestEntry, received: bool, busy: bool) -> gtk::Box {
        let time = person.time_ms.map(|at| ago(at, crate::now_ms())).unwrap_or_default();
        let lines = [(person.message.as_str(), ""), (time.as_str(), "dim")];
        let button = |title: &str, main: bool, command: fn(String) -> Command| {
            let button = gtk::Button::builder().label(title).css_classes(["pill-button"]).sensitive(!busy).build();
            if main {
                button.add_css_class("main");
            }
            let id = person.id.clone();
            self.on_click(&button, move |ui| ui.answer(&id, command(id.clone())));
            button
        };
        let who = (person.id.as_str(), person.name.as_str(), person.avatar.as_deref());
        if !received {
            let back = button("Thu hồi lời mời", false, |uid| Command::CancelFriendRequest { uid });
            return self.person_line(who, &lines, &[&back]);
        }
        let no = button("Từ chối", false, |uid| Command::DeclineFriendRequest { uid });
        let yes = button("Đồng ý", true, |uid| Command::AcceptFriendRequest { uid });
        self.person_line(who, &lines, &[&no, &yes])
    }

    /// Runs `command` about a person once at a time. The core tells how it went.
    pub(super) fn answer(self: &Rc<Self>, id: &str, command: Command) {
        let requests = &self.people.requests;
        if !requests.busy.borrow_mut().insert(id.to_owned()) {
            return;
        }
        self.refresh_requests();
        let (ui, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            ui.run(command).await;
            ui.people.requests.busy.borrow_mut().remove(&id);
            ui.refresh_requests();
        });
    }

    fn suggestion_row(self: &Rc<Self>, person: &Suggestion, busy: bool) -> gtk::Box {
        let of = &person.entry.row;
        let skip = gtk::Button::builder().label("Bỏ qua").css_classes(["pill-button"]).sensitive(!busy).build();
        let (id, src, kind) = (of.uid.clone(), of.recomm_src, of.recomm_type);
        self.on_click(&skip, move |ui| ui.skip_suggestion(&id, src, kind));
        let add = gtk::Button::builder().label("Kết bạn").css_classes(["pill-button", "main"]).sensitive(!busy).build();
        let entry = person.entry.clone();
        self.on_click(&add, move |ui| ui.ask_suggested(&entry));
        let who = (of.uid.as_str(), of.name.as_str(), Some(of.avatar.as_str()).filter(|a| !a.is_empty()));
        self.person_line(who, &[(person.why.as_str(), "dim")], &[&skip, &add])
    }

    fn forget_suggestion(self: &Rc<Self>, id: &str) {
        self.people.requests.suggestions.borrow_mut().retain(|s| s.entry.row.uid != id);
        self.refresh_requests();
    }

    fn skip_suggestion(self: &Rc<Self>, id: &str, src: i64, kind: i64) {
        if !self.people.requests.busy.borrow_mut().insert(id.to_owned()) {
            return;
        }
        self.refresh_requests();
        let (ui, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            let done = match &ui.engine {
                Some(engine) => {
                    let (api, uid) = (Arc::clone(&engine.api), id.clone());
                    let answer = engine
                        .ask(async move { suggestions::remove_friend_suggestion(&api, &uid, src, kind).await })
                        .await
                        .unwrap_or_default();
                    note(answer.log);
                    if let Some(text) = answer.text {
                        ui.show_toast(&text);
                    }
                    answer.ok
                }
                None => true,
            };
            ui.people.requests.busy.borrow_mut().remove(&id);
            if done {
                ui.forget_suggestion(&id);
            } else {
                ui.refresh_requests();
            }
        });
    }

    fn ask_suggested(self: &Rc<Self>, entry: &FriendSuggestion) {
        let content = column(6);
        content.add_css_class("people");
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        let row = &entry.row;
        let avatar = Some(row.avatar.as_str()).filter(|a| !a.is_empty());
        content.append(&self.face_button(Some(&row.uid), avatar, &row.name, 76));
        content.append(&super::centred(&row.name, &["big-name"]));
        let (uid, source) = (row.uid.clone(), row.source);
        let dialog = Self::sheet("Kết bạn", 380, -1, &content);
        let weak = dialog.downgrade();
        content.append(&self.greeting(&entry.default_message, MAX_SAY_HI, async move |ui, text| {
            let sent = ui.send_suggested(uid.clone(), text, source).await;
            if sent.ok {
                ui.forget_suggestion(&uid);
                ui.show_toast(&sent.text);
                if let Some(dialog) = weak.upgrade() {
                    dialog.close();
                }
            }
            sent
        }));
        dialog.present(Some(&self.window));
    }

    async fn send_suggested(self: &Rc<Self>, uid: String, message: String, source: i64) -> Sent {
        let Some(engine) = &self.engine else { return self.request_friendship(uid, message).await };
        let api = Arc::clone(&engine.api);
        let answer = engine
            .ask(async move { suggestions::send_suggested_friend_request(&api, &uid, &message, source).await })
            .await
            .unwrap_or_default();
        note(answer.log);
        if answer.ok {
            engine.core.send(Command::PerformContactsSync);
        }
        Sent { ok: answer.ok, text: answer.text.unwrap_or_default(), pending: false }
    }
}
