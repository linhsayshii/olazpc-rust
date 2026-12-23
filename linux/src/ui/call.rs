//! The call window: one at a time, for a call that rings here or that was started from the header of a chat.
//! Same layout as the macOS Olaz.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_call::{CallPhase, CallUpdate, EndReason};
use olaz_wire::strip_user_prefix;

use super::{Ui, icon_button, rows};
use crate::call::{CallNews, CallState};

/// The id of the desktop notification.
const NOTE: &str = "call";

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
    answer: gtk::Button,
    hang_up: gtk::Button,
    ring: RefCell<Option<Ring>>,
}

impl CallWindow {
    fn new(app: Option<&gtk::Application>, update: &CallUpdate, state: CallState, name: &str) -> Self {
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
        for button in [mute.upcast_ref::<gtk::Widget>(), camera.upcast_ref(), hang_up.upcast_ref(), answer.upcast_ref()]
        {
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
            answer,
            hang_up,
            ring: RefCell::default(),
        }
    }

    fn refresh(&self) {
        let state = self.state.borrow();
        let status = state.status(Instant::now());
        self.status.set_label(&status);
        let talking = state.since.is_some() && state.ended.is_none();
        let seen = talking && state.video && state.peer_camera && self.peer.paintable().is_some();
        self.peer.set_visible(seen);
        self.person.set_visible(!seen);
        self.corner.set_visible(state.camera && state.ended.is_none() && self.own.paintable().is_some());
        // Over the picture the clock has no other place.
        let mut notes = Vec::new();
        if seen {
            notes.push(status.as_str());
        }
        if talking && state.peer_muted {
            notes.push("Người kia đã tắt micro");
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
        self.answer.set_visible(state.incoming);
        self.hang_up.set_sensitive(state.ended.is_none());
        let tip = if state.incoming { "Từ chối" } else { "Kết thúc" };
        self.hang_up.set_tooltip_text(Some(tip));
        self.hang_up.update_property(&[gtk::accessible::Property::Label(tip)]);

        let sound = match (state.incoming, state.ringing) {
            (true, _) => Some("phone-incoming-call"),
            (_, true) => Some("phone-outgoing-calling"),
            _ => None,
        };
        let mut ring = self.ring.borrow_mut();
        if ring.as_ref().map(|r| r.sound) != sound {
            *ring = sound.map(Ring::new);
        }
    }

    pub(super) fn show_picture(&self, own: bool, picture: Option<&gdk::Texture>) {
        let view = if own { &self.own } else { &self.peer };
        let first = view.paintable().is_none();
        view.set_paintable(picture);
        if first {
            self.refresh();
        }
    }
}

/// `active` picks the second icon and the second tip.
fn paint(button: &gtk::ToggleButton, active: bool, icons: [&str; 2], tips: [&str; 2]) {
    button.set_active(active);
    button.set_icon_name(icons[usize::from(active)]);
    button.set_tooltip_text(Some(tips[usize::from(active)]));
    button.update_property(&[gtk::accessible::Property::Label(tips[usize::from(active)])]);
}

/// A sound of the desktop's theme, repeated until dropped. Silent where PipeWire or the theme is missing.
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
            let path = format!("/usr/share/sounds/freedesktop/stereo/{sound}.oga");
            let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
            while let Ok(player) = gio::Subprocess::newv(&["pw-play".as_ref(), path.as_ref()], flags) {
                current.replace(Some(player.clone()));
                if player.wait_check_future().await.is_err() {
                    return;
                }
                glib::timeout_future_seconds(1).await;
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
        let Some(engine) = &self.engine else { return self.demo_call(&id, video) };
        if engine.calls.start(&strip_user_prefix(&id), video).is_err() {
            self.show_toast("Hãy kết thúc cuộc gọi hiện tại trước khi gọi tiếp.");
            if let Some(call) = &*self.call.borrow() {
                call.window.present();
            }
        }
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
            let same = |id: &str| strip_user_prefix(id) == uid;
            let chat = model.conversations.iter().find(|c| !c.is_group && same(&c.id));
            chat.map(|c| (c.name.clone(), c.avatar.clone()))
        };
        // The name this account gave the person comes before the one in the call.
        let (name, avatar) = known(&strip_user_prefix(&update.peer_id)).unwrap_or_else(|| match &update.phase {
            CallPhase::Incoming { name, avatar, .. } if !name.is_empty() => (name.clone(), Some(avatar.clone())),
            _ => ("Người dùng Zalo".to_owned(), None),
        });
        let app = self.window.application();
        let ringing = state.incoming.then(|| state.status(Instant::now()));
        let call = Rc::new(CallWindow::new(app.as_ref(), update, state, &name));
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
            call.own.set_paintable(gdk::Paintable::NONE);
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
