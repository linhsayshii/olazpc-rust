//! After a fresh sign-in: bring the messages over from the phone, then a word of welcome (the Mac's `SetupSyncStep`,
//! `SetupWelcomeStep`). Someone whose session was only restored goes straight to the window.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Phase;
use olaz_core::state::{LoginState, LoginStep};

use super::login::{image, main_button, page, words};
use super::tour::STEPS;
use crate::ui::{Ui, parts, rows};

pub(super) const PENDING: &str = "olaz.setupPending";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(super) enum Step {
    SignIn,
    #[default]
    Sync,
    Welcome,
}

#[derive(Default)]
pub(super) struct Setup {
    /// After the sign-in.
    step: Cell<Step>,
    skipped: Cell<bool>,
}

impl Ui {
    pub(super) fn connect_setup(self: &Rc<Self>) {
        if self.engine.is_none() {
            let weak = Rc::downgrade(self);
            // Once the demo's options are read.
            glib::idle_add_local_once(move || {
                if let Some(ui) = weak.upgrade().filter(|ui| matches!(ui.model.borrow().session.phase, Phase::Login(_)))
                {
                    ui.demo_login();
                }
            });
        }
    }

    /// True while a step after the sign-in stands before the window.
    pub(super) fn show_setup(self: &Rc<Self>, phase: &Phase) -> bool {
        match phase {
            Phase::Login(_) => {
                if !self.prefs.bool(PENDING, false) {
                    self.prefs.set(PENDING, true);
                }
                self.app.setup.step.set(Step::Sync);
                self.app.setup.skipped.set(false);
                return false;
            }
            Phase::Ready if self.prefs.bool(PENDING, false) => {}
            _ => return false,
        }
        let (step, skipped) = (self.app.setup.step.get(), self.app.setup.skipped.get());
        self.login.show_steps(Some(step), skipped);
        if step == Step::Welcome {
            self.login.draw(format!("welcome {skipped}"), || self.welcome_page(skipped).upcast());
        } else {
            self.draw_setup_sync();
        }
        self.pages.set_visible_child_name("login");
        true
    }

    /// The sync step is on the screen, so the sync needs no card of its own.
    pub(super) fn in_setup(&self) -> bool {
        self.prefs.bool(PENDING, false) && self.app.setup.step.get() == Step::Sync
    }

    pub(super) fn sync_step_over(self: &Rc<Self>, skipped: bool) {
        self.app.setup.skipped.set(skipped);
        self.app.setup.step.set(Step::Welcome);
        self.refresh();
    }

    /// The first page of the sync step.
    pub(super) fn sync_intro(self: &Rc<Self>) -> gtk::Box {
        let text = "Máy tính này mới chỉ có “Cloud của tôi”. Lịch sử trò chuyện nằm trên điện thoại của bạn; đồng bộ sẽ \
                    gửi yêu cầu tới điện thoại và chờ bạn xác nhận ở đó.";
        let facts = parts::column(7);
        facts.set_halign(gtk::Align::Center);
        for (icon, text) in [
            ("phone-symbolic", "Chỉ bắt đầu khi bạn chọn Đồng ý trên điện thoại."),
            ("preferences-system-time-symbolic", "Thường mất vài phút, tuỳ số lượng tin nhắn."),
            ("network-wireless-symbolic", "Giữ Zalo mở và có mạng cho đến khi xong."),
        ] {
            let row = gtk::Box::builder().spacing(8).css_classes(["fact"]).build();
            row.append(&gtk::Image::from_icon_name(icon));
            row.append(&rows::label(text, &["dim"]));
            facts.append(&row);
        }
        let start = main_button("Đồng bộ ngay");
        self.on_click(&start, |ui| ui.start_sync());
        let later = parts::link_button("Để sau, chỉ nhận tin nhắn mới");
        later.set_halign(gtk::Align::Center);
        self.on_click(&later, |ui| ui.sync_step_over(true));
        let words = words("Đưa lịch sử trò chuyện sang máy tính", text);
        page(&[
            &image("illo-sync", 170),
            words.upcast_ref(),
            facts.upcast_ref(),
            start.upcast_ref(),
            later.upcast_ref(),
        ])
    }

    fn welcome_page(self: &Rc<Self>, skipped: bool) -> gtk::Box {
        let who = self.model.borrow().session.profile.as_ref().map(|p| (p.display_name.clone(), p.avatar.clone()));
        let face = match who {
            Some((name, avatar)) => rows::avatar(avatar.as_deref(), &name, 64, &self.images).upcast(),
            None => image("icon", 64),
        };
        face.set_halign(gtk::Align::Center);
        let mut text = format!("Xem nhanh {} điều giúp bạn dùng Olaz thuận tay nhất, chưa tới một phút.", STEPS.len());
        if skipped {
            text = format!("Bạn có thể đồng bộ tin nhắn cũ bất cứ lúc nào trong Cài đặt. {text}");
        }
        let list = parts::column(6);
        list.add_css_class("topics");
        list.set_halign(gtk::Align::Center);
        for step in STEPS {
            let row = gtk::Box::builder().spacing(10).css_classes(["fact"]).build();
            row.append(&gtk::Image::from_icon_name(step.icon));
            row.append(&rows::label(step.title, &[]));
            list.append(&row);
        }
        let start = main_button("Bắt đầu hướng dẫn");
        self.on_click(&start, |ui| ui.finish_setup(true));
        let skip = parts::link_button("Bỏ qua, vào Olaz");
        skip.set_halign(gtk::Align::Center);
        self.on_click(&skip, |ui| ui.finish_setup(false));
        let words = words("Olaz đã sẵn sàng", &text);
        page(&[&face, words.upcast_ref(), list.upcast_ref(), start.upcast_ref(), skip.upcast_ref()])
    }

    fn finish_setup(self: &Rc<Self>, tour: bool) {
        self.prefs.set(PENDING, false);
        self.refresh();
        if tour {
            self.start_tour();
        }
    }

    /// `--demo-login`: the phone scans and confirms by itself.
    fn demo_login(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let confirm = LoginStep::WaitingConfirm { name: "Tài khoản thử".to_owned(), avatar: None };
            let scanned = LoginState { step: confirm, qr_payload: None, qr_png: None };
            for (wait, phase) in [(5, Phase::Login(scanned)), (3, Phase::SigningIn), (2, Phase::Ready)] {
                glib::timeout_future_seconds(wait).await;
                let Some(ui) = weak.upgrade() else { return };
                ui.model.borrow_mut().session.phase = phase;
                ui.refresh();
            }
        });
    }
}
