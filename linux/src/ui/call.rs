//! The call window: one at a time, for a call that rings here or that was started from the header of a chat.
//! Same layout as the macOS Olaz. A group call shows a tile for everybody instead of the one picture.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_call::{CallPhase, CallUpdate, EndReason, Group, GroupMember, MemberState, Person};
use olaz_core::Command;
use olaz_wire::strip_user_prefix;

use super::images::Images;
use super::parts::{Choice, Pick};
use super::{Ui, devices, icon_button, rows};
use crate::call::{CallNews, CallState};

/// The id of the desktop notification.
const NOTE: &str = "call";

/// How many people one can call at once (`maxUsers - 1` of the official client).
const MOST: usize = 10;

#[derive(Clone, Copy)]
enum Act {
    Answer,
    HangUp,
    Mute(bool),
    Camera(bool),
}

pub(super) struct CallWindow {
    id: u32,
    peer_id: String,
    state: RefCell<CallState>,
    pub(super) window: adw::Window,
    person: gtk::Box,
    status: gtk::Label,
    note: gtk::Label,
    peer: gtk::Picture,
    own: gtk::Picture,
    corner: gtk::Overlay,
    mute: gtk::ToggleButton,
    camera: gtk::ToggleButton,
    /// Beside the two buttons above: which device to use.
    pub(super) arrows: [gtk::MenuButton; 2],
    answer: gtk::Button,
    hang_up: gtk::Button,
    ring: RefCell<Option<Ring>>,
    /// The sound of the end has been played.
    beeped: Cell<bool>,
    images: Rc<Images>,
    /// Only shown in a group call.
    tiles: gtk::Grid,
    add: gtk::Button,
    members: RefCell<Vec<(GroupMember, Tile)>>,
}

/// One member of a group call.
struct Tile {
    root: gtk::Overlay,
    picture: gtk::Picture,
}

impl CallWindow {
    fn new(
        app: Option<&gtk::Application>,
        update: &CallUpdate,
        state: CallState,
        name: &str,
        images: &Rc<Images>,
    ) -> Self {
        let person = gtk::Box::new(gtk::Orientation::Vertical, 6);
        person.set_valign(gtk::Align::Center);
        let title = rows::label(name, &["name"]);
        title.set_xalign(0.5);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_margin_start(24);
        title.set_margin_end(24);
        title.set_margin_top(14);
        let status = gtk::Label::builder().css_classes(["status"]).build();
        let note = gtk::Label::builder()
            .css_classes(["note"])
            .halign(gtk::Align::Center)
            .justify(gtk::Justification::Center)
            .wrap(true)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        person.append(&title);
        person.append(&status);

        let peer = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).visible(false).build();
        let own = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).build();
        // As an overlay it takes the size of the box; on its own it would take the size of the camera's picture.
        let small = gtk::Box::builder().width_request(176).height_request(132).build();
        let corner = gtk::Overlay::builder()
            .child(&small)
            .css_classes(["own"])
            .overflow(gtk::Overflow::Hidden)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(48)
            .margin_end(14)
            .build();
        corner.add_overlay(&own);
        peer.update_property(&[gtk::accessible::Property::Label("Hình của người kia")]);
        own.update_property(&[gtk::accessible::Property::Label("Hình của bạn")]);

        let toggle = |on: bool| gtk::ToggleButton::builder().active(on).css_classes(["call-button"]).build();
        let (mute, camera) = (toggle(state.muted), toggle(state.camera));
        let hang_up = icon_button("call-stop-symbolic", "Kết thúc");
        hang_up.set_css_classes(&["call-button", "refuse"]);
        let answer = icon_button("call-start-symbolic", "Trả lời");
        answer.set_css_classes(&["call-button", "accept"]);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        buttons.set_halign(gtk::Align::Center);
        let add = icon_button("contact-new-symbolic", "Thêm người vào cuộc gọi");
        add.set_css_classes(&["call-button"]);
        let arrows = devices::arrows();
        for (button, arrow) in [&mute, &camera].into_iter().zip(&arrows) {
            let pair = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            pair.append(button);
            pair.append(arrow);
            buttons.append(&pair);
        }
        for button in [&add, &hang_up, &answer] {
            buttons.append(button);
        }
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 12);
        bottom.set_valign(gtk::Align::End);
        bottom.set_margin_bottom(26);
        bottom.append(&note);
        bottom.append(&buttons);

        let controls = gtk::WindowControls::new(gtk::PackType::End);
        controls.set_halign(gtk::Align::End);
        controls.set_valign(gtk::Align::Start);
        controls.set_margin_top(6);
        controls.set_margin_end(6);
        let back = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let layers = gtk::Overlay::builder().child(&back).build();
        let tiles = gtk::Grid::builder()
            .row_homogeneous(true)
            .column_homogeneous(true)
            .row_spacing(8)
            .column_spacing(8)
            .margin_start(12)
            .margin_end(12)
            .margin_top(46)
            .margin_bottom(134)
            .visible(false)
            .build();
        layers.add_overlay(&tiles);
        for layer in [peer.upcast_ref::<gtk::Widget>(), person.upcast_ref(), corner.upcast_ref(), bottom.upcast_ref()] {
            layers.add_overlay(layer);
        }
        layers.add_overlay(&controls);
        let window = adw::Window::builder()
            .title(format!("Cuộc gọi với {name}"))
            .css_classes(["olaz-call"])
            .content(&gtk::WindowHandle::builder().child(&layers).build())
            .build();
        window.set_application(app);
        let size = if state.video { (900, 640) } else { (380, 560) };
        window.set_default_size(size.0, size.1);
        Self {
            id: update.call_id,
            peer_id: update.peer_id.clone(),
            state: RefCell::new(state),
            window,
            person,
            status,
            note,
            peer,
            own,
            corner,
            mute,
            camera,
            arrows,
            answer,
            hang_up,
            ring: RefCell::default(),
            beeped: Cell::default(),
            images: Rc::clone(images),
            tiles,
            add,
            members: RefCell::default(),
        }
    }

    fn is_group(&self) -> bool {
        self.peer_id.starts_with('g')
    }

    fn show_members(&self, members: Vec<GroupMember>) {
        let old: BTreeMap<u32, Option<gdk::Paintable>> =
            self.members.take().into_iter().map(|(m, tile)| (m.id, tile.picture.paintable())).collect();
        while let Some(child) = self.tiles.first_child() {
            self.tiles.remove(&child);
        }
        let here: Vec<GroupMember> =
            members.into_iter().filter(|m| matches!(m.state, MemberState::Invited | MemberState::Joined)).collect();
        let columns = (1..).find(|n| n * n >= here.len()).unwrap_or(1).max(1);
        let tiles = here.into_iter().enumerate().map(|(i, member)| {
            let tile = self.tile(&member);
            // The id 0 stands for everybody the server has not named yet.
            let picture = if member.own { self.own.paintable() } else { old.get(&member.id).cloned().flatten() };
            tile.show(picture.filter(|_| member.camera && member.id != 0).as_ref());
            let at = |n: usize| i32::try_from(n).unwrap_or(0);
            self.tiles.attach(&tile.root, at(i % columns), at(i / columns), 1, 1);
            (member, tile)
        });
        let tiles = tiles.collect();
        self.members.replace(tiles);
        self.refresh();
    }

    fn tile(&self, member: &GroupMember) -> Tile {
        let name = if member.own { "Bạn" } else { member.name.as_str() };
        let avatar = rows::avatar(
            Some(&member.avatar).filter(|a| !a.is_empty()).map(String::as_str),
            &member.name,
            72,
            &self.images,
        );
        avatar.set_halign(gtk::Align::Center);
        avatar.set_valign(gtk::Align::Center);
        let back = gtk::Box::builder().hexpand(true).vexpand(true).build();
        let root = gtk::Overlay::builder().child(&back).css_classes(["tile"]).overflow(gtk::Overflow::Hidden).build();
        root.add_overlay(&avatar);
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).visible(false).build();
        root.add_overlay(&picture);
        let line = gtk::Box::builder().spacing(5).css_classes(["who"]).margin_start(8).margin_bottom(8);
        let line = line.halign(gtk::Align::Start).valign(gtk::Align::End).build();
        if member.muted {
            let off = gtk::Image::from_icon_name("microphone-disabled-symbolic");
            off.set_tooltip_text(Some("Đã tắt micro"));
            line.append(&off);
        }
        let ringing = if member.state == MemberState::Invited { " · Đang đổ chuông…" } else { "" };
        let text = rows::label(&format!("{name}{ringing}"), &[]);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        line.append(&text);
        root.add_overlay(&line);
        Tile { root, picture }
    }

    pub(super) fn show_faces(&self, pictures: BTreeMap<u32, gdk::Texture>) {
        for (member, tile) in self.members.borrow().iter().filter(|(m, _)| !m.own) {
            tile.show(pictures.get(&member.id).filter(|_| member.camera).map(gdk::Texture::upcast_ref));
        }
    }

    fn speaking(&self, member: u32, on: bool) {
        for (_, tile) in self.members.borrow().iter().filter(|(m, _)| m.id == member) {
            if on {
                tile.root.add_css_class("speaking");
            } else {
                tile.root.remove_css_class("speaking");
            }
        }
    }

    fn refresh(&self) {
        let state = self.state.borrow();
        let status = state.status(Instant::now());
        self.status.set_label(&status);
        let talking = state.since.is_some() && state.ended.is_none();
        let group = self.is_group() && !state.incoming && !self.members.borrow().is_empty();
        let seen = !group && talking && state.video && state.peer_camera && self.peer.paintable().is_some();
        self.peer.set_visible(seen);
        self.tiles.set_visible(group);
        self.add.set_visible(group);
        self.add.set_sensitive(talking);
        self.person.set_visible(!seen && !group);
        self.corner.set_visible(!group && state.camera && state.ended.is_none() && self.own.paintable().is_some());
        // Over the picture the clock has no other place.
        let mut notes = Vec::new();
        if seen || group {
            notes.push(status.as_str());
        }
        if talking && state.peer_muted && !group {
            notes.push("Người kia đã tắt micro");
        }
        if talking && state.no_microphone {
            notes.push("Không có micro, bạn chỉ nghe được");
        }
        if talking && state.no_camera {
            notes.push("Không dùng được camera của máy này");
        }
        self.note.set_label(&notes.join(" · "));
        self.note.set_visible(!notes.is_empty());

        paint(
            &self.mute,
            state.muted,
            ["audio-input-microphone-symbolic", "microphone-disabled-symbolic"],
            ["Tắt micro", "Bật micro"],
        );
        // As in Zalo PC: a phone refuses to turn a voice call with a computer into a video call.
        let off_tip = if state.video { "Bật camera" } else { "Camera chỉ dành cho cuộc gọi video" };
        paint(
            &self.camera,
            state.camera,
            ["camera-disabled-symbolic", "camera-video-symbolic"],
            [off_tip, "Tắt camera"],
        );
        // White is what the other side does not get, as on phones.
        for (button, off) in [(&self.mute, state.muted), (&self.camera, !state.camera)] {
            if off {
                button.add_css_class("off");
            } else {
                button.remove_css_class("off");
            }
            button.set_visible(!state.incoming);
            button.set_sensitive(talking);
        }
        self.camera.set_sensitive(talking && state.video);
        for (button, arrow) in [&self.mute, &self.camera].into_iter().zip(&self.arrows) {
            // An empty pair would push the other buttons aside.
            if let Some(pair) = arrow.parent() {
                pair.set_visible(button.get_visible());
            }
        }
        self.arrows[0].set_sensitive(state.ended.is_none());
        self.arrows[1].set_sensitive(state.ended.is_none() && state.video);
        self.answer.set_visible(state.incoming);
        self.hang_up.set_sensitive(state.ended.is_none());
        let tip = if state.incoming { "Từ chối" } else { "Kết thúc" };
        self.hang_up.set_tooltip_text(Some(tip));
        self.hang_up.update_property(&[gtk::accessible::Property::Label(tip)]);

        let sound = match (state.incoming, state.ringing) {
            (true, _) => Some(INCOMING),
            (_, true) => Some(RINGBACK),
            _ => None,
        };
        let mut ring = self.ring.borrow_mut();
        if ring.as_ref().map(|r| r.sound) != sound {
            *ring = sound.map(Ring::new);
        }
        if state.ended.is_some() && !self.beeped.replace(true) {
            // On its own: the window closes before it is over.
            play(&sound_file(ENDED));
        }
    }

    pub(super) fn show_picture(&self, own: bool, picture: Option<&gdk::Texture>) {
        let view = if own { &self.own } else { &self.peer };
        let first = view.paintable().is_none();
        view.set_paintable(picture);
        if own {
            for (_, tile) in self.members.borrow().iter().filter(|(m, _)| m.own) {
                tile.show(picture.filter(|_| self.state.borrow().camera).map(gdk::Texture::upcast_ref));
            }
        }
        if first {
            self.refresh();
        }
    }
}

impl Tile {
    fn show(&self, picture: Option<&gdk::Paintable>) {
        self.picture.set_paintable(picture);
        self.picture.set_visible(picture.is_some());
    }
}

/// `active` picks the second icon and the second tip.
fn paint(button: &gtk::ToggleButton, active: bool, icons: [&str; 2], tips: [&str; 2]) {
    button.set_active(active);
    button.set_icon_name(icons[usize::from(active)]);
    button.set_tooltip_text(Some(tips[usize::from(active)]));
    button.update_property(&[gtk::accessible::Property::Label(tips[usize::from(active)])]);
}

const INCOMING: &str = "call-incoming.wav";
const RINGBACK: &str = "/usr/share/sounds/freedesktop/stereo/phone-outgoing-calling.oga";
const ENDED: &str = "call-ended.wav";

/// Where a sound lies. Olaz's own are written out for the player, which takes no data from us.
fn sound_file(sound: &str) -> PathBuf {
    let data = match sound {
        INCOMING => &include_bytes!("../../../Sources/Olaz/Resources/Olaz/call-incoming.wav")[..],
        ENDED => &include_bytes!("../../../Sources/Olaz/Resources/Olaz/call-ended.wav")[..],
        _ => return sound.into(),
    };
    let path = glib::user_runtime_dir().join(format!("olaz-{sound}"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == data.len() as u64) {
        return path;
    }
    if let Err(error) = std::fs::write(&path, data) {
        tracing::warn!("call sound: {error}");
    }
    path
}

/// `None` where PipeWire's player is missing.
pub(super) fn play(path: &Path) -> Option<gio::Subprocess> {
    let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
    gio::Subprocess::newv(&["pw-play".as_ref(), path.as_ref()], flags).ok()
}

/// A sound repeated until dropped. Silent where the player or the desktop's sound is missing.
struct Ring {
    sound: &'static str,
    playing: Rc<RefCell<Option<gio::Subprocess>>>,
    task: glib::JoinHandle<()>,
}

impl Ring {
    fn new(sound: &'static str) -> Self {
        let playing = Rc::new(RefCell::new(None));
        let current = Rc::clone(&playing);
        let task = glib::spawn_future_local(async move {
            let path = sound_file(sound);
            while let Some(player) = play(&path) {
                current.replace(Some(player.clone()));
                if player.wait_check_future().await.is_err() {
                    return;
                }
                // Our own ring ends with its pause.
                if sound != INCOMING {
                    glib::timeout_future_seconds(1).await;
                }
            }
        });
        Self { sound, playing, task }
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(player) = self.playing.take() {
            player.force_exit();
        }
    }
}

impl Ui {
    /// From the two buttons in the header of a chat.
    pub(super) fn start_call(self: &Rc<Self>, video: bool) {
        let Some(id) = self.selected.borrow().clone() else { return };
        if self.model.borrow().conversation(&id).is_some_and(|c| c.is_group) {
            return self.start_group_call(id);
        }
        let Some(engine) = &self.engine else { return self.demo_call(&id, video) };
        if engine.calls.start(&strip_user_prefix(&id), video).is_err() {
            self.say_busy();
        }
    }

    fn say_busy(&self) {
        self.show_toast(crate::host::CALL_BUSY);
        if let Some(call) = &*self.call.borrow() {
            call.window.present();
        }
    }

    fn start_group_call(self: &Rc<Self>, id: String) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let ask = ("Tạo cuộc gọi", "Gọi");
            let Some(people) = ui.pick_callees(&ui.window, &id, ask, &[]).await else { return };
            let (name, avatar) = {
                let model = ui.model.borrow();
                let Some(chat) = model.conversation(&id) else { return };
                (chat.name.clone(), chat.avatar.clone().unwrap_or_default())
            };
            let group_id = id.strip_prefix('g').unwrap_or(&id).to_owned();
            let Some(engine) = &ui.engine else { return ui.demo_group_call(&group_id, &people) };
            if engine.calls.start_group(Group { group_id, name, avatar, people }, true).is_err() {
                ui.say_busy();
            }
        });
    }

    /// `inside`: account ids that are in the call already.
    async fn pick_callees(
        &self,
        parent: &impl IsA<gtk::Widget>,
        id: &str,
        (title, yes): (&str, &str),
        inside: &[String],
    ) -> Option<Vec<Person>> {
        let everybody = match &self.engine {
            Some(engine) => {
                let command = Command::LoadGroupMembers { group_id: id.to_owned(), now_ms: crate::now_ms() };
                engine.core.request_mention_candidates(command).await
            }
            None => self.model.borrow().groups.member_cache.get(id).cloned().unwrap_or_default(),
        };
        let me = self.model.borrow().my_uid();
        let people: BTreeMap<String, Person> = everybody
            .into_iter()
            .filter(|m| !m.is_all && m.id != "-1")
            .map(|m| Person { user_id: strip_user_prefix(&m.id), name: m.name, avatar: m.avatar.unwrap_or_default() })
            .filter(|p| p.user_id != me && !inside.contains(&p.user_id))
            .map(|p| (p.user_id.clone(), p))
            .collect();
        let choice = |p: &Person| Choice {
            id: p.user_id.clone(),
            name: p.name.clone(),
            avatar: Some(p.avatar.clone()).filter(|a| !a.is_empty()),
        };
        let limit = MOST.saturating_sub(inside.len());
        let hint = format!("Đã chọn 0/{limit}");
        let search = "Tìm kiếm thành viên";
        let ask = Pick { title, search, hint: &hint, empty: "Không có thành viên để gọi", yes, limit };
        let picked = self.pick_over(parent, ask, people.values().map(choice).collect()).await?;
        Some(picked.iter().filter_map(|id| people.get(id)).cloned().collect())
    }

    fn add_to_call(self: &Rc<Self>, call: &Rc<CallWindow>) {
        let (ui, call) = (Rc::clone(self), Rc::clone(call));
        glib::spawn_future_local(async move {
            let inside: Vec<String> =
                call.members.borrow().iter().filter(|(m, _)| !m.own).map(|(m, _)| m.user_id.clone()).collect();
            let chat = {
                let model = ui.model.borrow();
                let same = |id: &str| id == call.peer_id || call.peer_id.strip_prefix('g') == Some(id);
                model.conversations.iter().find(|c| c.is_group && same(&c.id)).map(|c| c.id.clone())
            };
            let chat = chat.unwrap_or_else(|| call.peer_id.clone());
            let ask = ("Thêm người vào cuộc gọi", "Thêm");
            let Some(people) = ui.pick_callees(&call.window, &chat, ask, &inside).await else { return };
            if let Some(engine) = &ui.engine {
                engine.calls.add_people(call.id, people);
            }
        });
    }

    pub(super) fn on_call(self: &Rc<Self>, news: CallNews) {
        let current = self.call.borrow().clone();
        match news {
            CallNews::CameraLost => {
                if let Some(call) = current {
                    self.call_act(&call, Act::Camera(false));
                    call.state.borrow_mut().no_camera = true;
                    call.refresh();
                }
            }
            CallNews::Members(id, members) => match current.filter(|c| c.id == id) {
                Some(call) => call.show_members(members),
                // Told before the call itself.
                None => drop(self.call_members.replace((id, members))),
            },
            CallNews::Speaking { call_id, member, on } => {
                if let Some(call) = current.filter(|c| c.id == call_id) {
                    call.speaking(member, on);
                }
            }
            CallNews::Changed(update) => {
                if let Some(state) = CallState::begin(&update.phase) {
                    return self.open_call(&update, state);
                }
                let Some(call) = current.filter(|c| c.id == update.call_id) else { return };
                let was_video = call.state.borrow().video;
                call.state.borrow_mut().apply(&update.phase, Instant::now());
                if !was_video && call.state.borrow().video {
                    call.window.set_default_size(900, 640);
                }
                call.refresh();
                if let Some(app) = self.window.application() {
                    app.withdraw_notification(NOTE);
                }
                if matches!(update.phase, CallPhase::Ended(_)) {
                    // Long enough to read why.
                    glib::timeout_add_local_once(Duration::from_secs(2), move || call.window.destroy());
                }
            }
        }
    }

    fn open_call(self: &Rc<Self>, update: &CallUpdate, state: CallState) {
        let known = |uid: &str| {
            let model = self.model.borrow();
            let group = uid.strip_prefix('g');
            let same = |id: &str| strip_user_prefix(id) == uid || group.is_some_and(|g| id == g);
            let chat = model.conversations.iter().find(|c| c.is_group == group.is_some() && same(&c.id));
            chat.map(|c| (c.name.clone(), c.avatar.clone()))
        };
        // The name this account gave the person comes before the one in the call.
        let (name, avatar) = known(&strip_user_prefix(&update.peer_id)).unwrap_or_else(|| match &update.phase {
            CallPhase::Incoming { name, avatar, .. } if !name.is_empty() => (name.clone(), Some(avatar.clone())),
            _ => ("Người dùng Zalo".to_owned(), None),
        });
        let app = self.window.application();
        let ringing = state.incoming.then(|| state.status(Instant::now()));
        let call = Rc::new(CallWindow::new(app.as_ref(), update, state, &name, &self.images));
        call.person.prepend(&rows::avatar(avatar.as_deref(), &name, 128, &self.images));

        macro_rules! act {
            ($act:expr) => {{
                let (ui, call) = (Rc::downgrade(self), Rc::downgrade(&call));
                move |_| {
                    if let (Some(ui), Some(call)) = (ui.upgrade(), call.upgrade()) {
                        let act: fn(&CallState) -> Act = $act;
                        let act = act(&call.state.borrow());
                        ui.call_act(&call, act);
                    }
                }
            }};
        }
        call.answer.connect_clicked(act!(|_| Act::Answer));
        call.hang_up.connect_clicked(act!(|_| Act::HangUp));
        call.mute.connect_clicked(act!(|state| Act::Mute(!state.muted)));
        call.camera.connect_clicked(act!(|state| Act::Camera(!state.camera)));
        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&call));
        call.add.connect_clicked(move |_| {
            if let (Some(ui), Some(call)) = (ui.upgrade(), weak.upgrade()) {
                ui.add_to_call(&call);
            }
        });
        self.connect_devices(&call);
        let (id, members) = self.call_members.take();
        if id == call.id {
            call.show_members(members);
        }
        let (ui, weak) = (Rc::downgrade(self), Rc::downgrade(&call));
        call.window.connect_close_request(move |_| match (ui.upgrade(), weak.upgrade()) {
            // Stays until the other side was told.
            (Some(ui), Some(call)) if call.state.borrow().ended.is_none() => {
                ui.call_act(&call, Act::HangUp);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        let (ui, id) = (Rc::downgrade(self), call.id);
        call.window.connect_destroy(move |_| {
            if let Some(ui) = ui.upgrade()
                && ui.call.borrow().as_ref().is_some_and(|c| c.id == id)
            {
                ui.call.take();
            }
        });
        let weak = Rc::downgrade(&call);
        glib::timeout_add_seconds_local(1, move || {
            let Some(call) = weak.upgrade() else { return glib::ControlFlow::Break };
            call.refresh();
            glib::ControlFlow::Continue
        });

        call.refresh();
        call.window.present();
        // The window of the call before this one, if it still says why that ended.
        if let Some(old) = self.call.replace(Some(call)) {
            old.window.destroy();
        }
        if let (Some(text), Some(app)) = (ringing, app) {
            // A desktop may keep a new window behind the others.
            let note = gio::Notification::new(if self.is_locked() { "Olaz" } else { &name });
            note.set_body(Some(&text));
            note.set_priority(gio::NotificationPriority::Urgent);
            app.send_notification(Some(NOTE), &note);
        }
    }

    /// Another camera was chosen after the one before it gave no picture.
    pub(super) fn retry_camera(self: &Rc<Self>, call: &Rc<CallWindow>) {
        let failed = {
            let state = call.state.borrow();
            state.no_camera && state.ended.is_none()
        };
        if failed {
            self.call_act(call, Act::Camera(true));
        }
    }

    fn call_act(self: &Rc<Self>, call: &Rc<CallWindow>, act: Act) {
        {
            let mut state = call.state.borrow_mut();
            match act {
                Act::Mute(muted) => state.muted = muted,
                Act::Camera(on) => (state.camera, state.no_camera) = (on, false),
                Act::Answer | Act::HangUp => {}
            }
        }
        if let Act::Camera(_) = act {
            // The next picture shows it again.
            call.show_picture(true, None);
        }
        call.refresh();
        let Some(engine) = &self.engine else { return self.demo_act(call, act) };
        match act {
            Act::Answer => engine.calls.answer(call.id, call.state.borrow().video),
            Act::HangUp => engine.calls.hang_up(call.id),
            Act::Mute(muted) => engine.calls.set_muted(call.id, muted),
            Act::Camera(on) => engine.calls.set_camera(call.id, on),
        }
    }

    // MARK: Demo: a peer that answers after three seconds

    fn demo_call(self: &Rc<Self>, id: &str, video: bool) {
        let call_id = u32::try_from(crate::now_ms() % 1_000_000_000).unwrap_or(0);
        self.demo_later(
            call_id,
            id,
            vec![
                (0, CallPhase::Calling { video }),
                (1000, CallPhase::Ringing),
                (3000, CallPhase::Connecting),
                (3500, CallPhase::Connected { video }),
            ],
        );
    }

    fn demo_group_call(self: &Rc<Self>, group_id: &str, people: &[Person]) {
        self.demo_call(&format!("g{group_id}"), true);
        let member = |i: usize, p: &Person, joined: bool| GroupMember {
            id: u32::try_from(i + 1).unwrap_or(0),
            user_id: p.user_id.clone(),
            name: p.name.clone(),
            avatar: p.avatar.clone(),
            state: if joined { MemberState::Joined } else { MemberState::Invited },
            muted: joined && i % 3 == 1,
            camera: joined && i.is_multiple_of(2),
            host: false,
            own: false,
        };
        for (after, joined) in [(100, 0), (3600, 1), (4600, people.len().saturating_sub(1).max(1))] {
            let mut members: Vec<_> = people.iter().enumerate().map(|(i, p)| member(i, p, i < joined)).collect();
            let me = Person { user_id: "1".to_owned(), name: "Tôi".to_owned(), avatar: String::new() };
            members.push(GroupMember { own: true, camera: true, muted: false, ..member(99, &me, true) });
            let ui = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(after), move || {
                let Some((ui, call)) = ui.upgrade().and_then(|ui| ui.call.borrow().clone().map(|c| (ui.clone(), c)))
                else {
                    return;
                };
                ui.on_call(CallNews::Members(call.id, members));
                let faces = (1..=12).filter_map(|i| crate::demo::picture("wallpaper-lotus").map(|p| (i, p)));
                call.show_faces(faces.collect());
                call.speaking(1, true);
            });
        }
    }

    /// `--demo-call`: somebody calls with video.
    pub(super) fn demo_ring(self: &Rc<Self>, id: &str) {
        let phase = CallPhase::Incoming { video: true, name: String::new(), avatar: String::new() };
        self.demo_later(1, id, vec![(500, phase)]);
    }

    fn demo_act(self: &Rc<Self>, call: &CallWindow, act: Act) {
        let video = call.state.borrow().video;
        let phases = match act {
            Act::Answer => vec![(0, CallPhase::Connecting), (800, CallPhase::Connected { video })],
            Act::HangUp => vec![(0, CallPhase::Ended(EndReason::HungUp))],
            Act::Mute(on) => vec![(500, CallPhase::PeerMuted(on))],
            Act::Camera(true) => vec![(0, CallPhase::Video), (700, CallPhase::PeerCamera(true))],
            Act::Camera(false) => vec![],
        };
        self.demo_later(call.id, &call.peer_id, phases);
    }

    fn demo_later(self: &Rc<Self>, call_id: u32, peer_id: &str, phases: Vec<(u64, CallPhase)>) {
        for (after, phase) in phases {
            let (ui, update) = (Rc::downgrade(self), CallUpdate { call_id, peer_id: peer_id.to_owned(), phase });
            glib::timeout_add_local_once(Duration::from_millis(after), move || {
                let Some(ui) = ui.upgrade() else { return };
                ui.on_call(CallNews::Changed(update));
                let call = ui.call.borrow().clone();
                if let Some(call) = call.filter(|c| c.state.borrow().since.is_some()) {
                    call.show_picture(false, crate::demo::picture("wallpaper-lotus").as_ref());
                    if call.state.borrow().camera {
                        call.show_picture(true, crate::demo::picture("wallpaper-silk").as_ref());
                    }
                }
            });
        }
    }
}
