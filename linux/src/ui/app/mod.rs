//! Settings, notifications, app lock, phone sync, shortcuts, first start.
//! Wording and behaviour of the Mac's `Settings*`, `AppLock*`, `DataSettings`, `TransferView`, `Commands`.

mod agents;
mod code;
mod data;
mod indicator;
mod lock;
mod login;
mod notify;
mod settings;
mod setup;
mod shortcuts;
mod tour;
mod transfer;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::{Command, Phase};

use super::{Ui, style};
use crate::host::HostEvent;
pub(super) use login::Login;
pub(super) use login::qr_texture;
pub(super) use settings::TYPING;

#[derive(Default)]
pub(super) struct App {
    lock: lock::Lock,
    notes: notify::Notes,
    indicator: indicator::Indicator,
    settings: settings::Settings,
    transfer: transfer::Transfer,
    setup: setup::Setup,
    tour: tour::Tour,
    /// The scheme was given on the command line; the setting then waits.
    forced_scheme: Cell<bool>,
}

/// The empty top of a page without a header: it moves the window and holds its buttons.
fn window_bar() -> gtk::WindowHandle {
    let bar = gtk::CenterBox::new();
    bar.set_start_widget(Some(&gtk::WindowControls::new(gtk::PackType::Start)));
    bar.set_end_widget(Some(&gtk::WindowControls::new(gtk::PackType::End)));
    gtk::WindowHandle::builder().child(&bar).build()
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_app(self: &Rc<Self>) {
        self.app.forced_scheme.set(adw::StyleManager::default().color_scheme() != adw::ColorScheme::Default);
        self.apply_look();
        self.connect_shortcuts();
        self.connect_notes();
        self.connect_background();
        self.connect_indicator();
        self.connect_setup();
        if let Some(engine) = &self.engine {
            engine.core.send(Command::SetSendTypingEnabled { enabled: self.prefs.bool(settings::TYPING, true) });
            engine.core.send(Command::SetMessagePreview { shown: self.prefs.bool(settings::PREVIEW, true) });
        }
        // Last: it puts every action to rest.
        self.connect_lock();
    }

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_app(self: &Rc<Self>) {
        self.refresh_notes();
        self.refresh_settings();
        self.read_open_chat();
    }

    /// The pages that stand before the window's content: the lock and the first start. True while one is shown.
    pub(super) fn covered(self: &Rc<Self>, phase: &Phase) -> bool {
        self.lock_follows(phase);
        if self.is_locked() && matches!(phase, Phase::Ready | Phase::SigningIn) {
            self.show_lock();
        } else if !self.show_setup(phase) {
            return false;
        }
        self.refresh_notes();
        true
    }

    pub(super) fn on_host(self: &Rc<Self>, event: HostEvent) {
        match event {
            HostEvent::Card(text) => self.show_toast(&text),
            HostEvent::Banner(banner) => self.notify(&banner),
            HostEvent::OfferSync => self.offer_sync(),
            HostEvent::Sync(state) => self.sync_changed(state),
            HostEvent::Upload(id, part) => self.upload_went(&id, part),
            HostEvent::Typing { chat, sender } => {
                let name = self.person_name(&sender);
                let state = serde_json::json!({ "typing": { "convId": chat, "name": name, "isPC": false } });
                if let (Some(engine), serde_json::Value::Object(state)) = (&self.engine, state) {
                    engine.core.send(Command::HandleTyping { state });
                }
            }
            HostEvent::KeyringLocked(locked) => self.login.keyring_locked.set(locked),
        }
    }

    /// Reads the look from the settings and draws the window with it.
    pub(super) fn apply_look(self: &Rc<Self>) {
        style::set_look(&self.prefs);
        if !self.app.forced_scheme.get() {
            adw::StyleManager::default().set_color_scheme(match self.prefs.text("olaz.appearance").as_deref() {
                Some("light") => adw::ColorScheme::ForceLight,
                Some("dark") => adw::ColorScheme::ForceDark,
                _ => adw::ColorScheme::Default,
            });
        }
        self.restyle();
    }

    /// Closing the window leaves Olaz running for the notifications, as on the Mac; Ctrl+Q ends it.
    fn connect_background(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |window| {
            let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
            window.set_visible(false);
            ui.close_settings();
            if ui.engine.is_none() {
                ui.demo_background();
            }
            glib::Propagation::Stop
        });
        // Nobody reads the open chat of a closed window.
        let weak = Rc::downgrade(self);
        self.window.connect_visible_notify(move |window| {
            let Some(ui) = weak.upgrade() else { return };
            if !window.is_visible() {
                // The shaders and textures in the graphics driver go with the surface. A window that opens gets a new one.
                WidgetExt::unrealize(window);
                ui.images.forget();
            }
            let open = ui.selected.borrow().clone();
            match (open, &ui.engine) {
                (Some(id), Some(engine)) if window.is_visible() => {
                    engine.core.send(Command::OpenConversation { id, preloaded: Vec::new(), skip_local_read: false });
                }
                (Some(_), _) => ui.core_leaves_chat(),
                _ => {}
            }
            ui.follow_front();
        });
    }

    pub(super) fn core_leaves_chat(&self) {
        if let Some(engine) = &self.engine {
            engine.core.send(Command::CloseConversation);
        }
    }

    /// A made-up message comes in while the demo is closed; the demo ends when nobody opens it again.
    fn demo_background(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            glib::timeout_future_seconds(2).await;
            let Some(ui) = weak.upgrade() else { return };
            let banner = crate::demo::app::banner(&mut ui.model.borrow_mut());
            ui.notify(&banner);
            ui.refresh();
            glib::timeout_future_seconds(30).await;
            if !ui.window.is_visible()
                && let Some(app) = ui.window.application()
            {
                app.quit();
            }
        });
    }

    pub(super) fn ask_sign_out(self: &Rc<Self>, over: &impl IsA<gtk::Widget>) {
        let mut text = "Bạn cần quét mã QR bằng điện thoại để đăng nhập lại.".to_owned();
        if lock::has_code(&self.prefs) {
            text = format!("Mã khóa sẽ được xóa. {text}");
        }
        let question = adw::AlertDialog::new(Some("Bạn có muốn đăng xuất khỏi Olaz?"), Some(&text));
        question.add_responses(&[("no", "Không"), ("yes", "Đăng xuất")]);
        question.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        question.set_close_response("no");
        let (ui, over) = (Rc::downgrade(self), over.clone());
        glib::spawn_future_local(async move {
            if question.choose_future(Some(&over)).await == "yes"
                && let Some(ui) = ui.upgrade()
            {
                ui.close_settings();
                ui.sign_out();
            }
        });
    }

    /// A plain action of the window with its keys.
    fn add_action(self: &Rc<Self>, name: &str, keys: &[&str], run: impl Fn(&Rc<Self>) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                run(&ui);
            }
        });
        self.window.add_action(&action);
        if let Some(app) = self.window.application().filter(|_| !keys.is_empty()) {
            app.set_accels_for_action(&format!("win.{name}"), keys);
        }
    }
}
