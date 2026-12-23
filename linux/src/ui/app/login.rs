//! The page of someone who is not signed in yet, and the card around it that the first start goes on with
//! (the Mac's `LoginView`, `SetupFlowView`, `SplashView`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use olaz_core::state::{FailReason, LoginState, LoginStep};
use olaz_core::{Command, Phase};

use super::setup::Step;
use crate::ui::{Ui, parts, rows};
use crate::{demo, ui};

/// Shown in Settings and before the login while Zalo asks for its own app's signature.
pub(super) const ATTEST: &str = "Zalo đã bật xác thực ứng dụng cho tài khoản hoặc phiên bản này. Olaz có thể không \
     đăng nhập được nữa.";

pub(in crate::ui) struct Login {
    pub(in crate::ui) page: gtk::Box,
    /// The steps, beside the current one.
    side: gtk::Box,
    pub(super) body: adw::Bin,
    /// What is drawn: the page is built again only when it changes.
    pub(super) drawn: RefCell<String>,
    pub(super) keyring_locked: Cell<bool>,
}

/// A big line, a grey text below, both centred.
pub(super) fn words(title: &str, text: &str) -> gtk::Box {
    let out = parts::column(8);
    out.set_halign(gtk::Align::Center);
    for (text, class, width) in [(title, "page-title", 30), (text, "dim", 48)] {
        let label = gtk::Label::builder().label(text).css_classes([class]).wrap(true).max_width_chars(width);
        out.append(&label.justify(gtk::Justification::Center).visible(!text.is_empty()).build());
    }
    out
}

pub(super) fn main_button(text: &str) -> gtk::Button {
    let button = gtk::Button::builder().label(text).css_classes(["suggested-action", "pill"]);
    button.halign(gtk::Align::Center).build()
}

/// A page of the card: its parts one below the other in the middle.
pub(super) fn page(children: &[&gtk::Widget]) -> gtk::Box {
    let out = parts::column(16);
    out.set_valign(gtk::Align::Center);
    out.set_vexpand(true);
    children.iter().for_each(|c| out.append(*c));
    out
}

/// A picture of the program in a box of that size.
pub(super) fn image(name: &str, side: i32) -> gtk::Widget {
    let picture =
        gtk::Picture::builder().paintable(&demo::picture(name).unwrap_or_else(blank)).can_shrink(true).build();
    // The box decides the size: a picture beside `halign` takes the size of its file.
    let frame = gtk::Box::builder().width_request(side).height_request(side).build();
    let over = gtk::Overlay::builder().child(&frame).halign(gtk::Align::Center).build();
    over.add_overlay(&picture);
    over.upcast()
}

fn blank() -> gdk::Texture {
    let bytes = glib::Bytes::from_static(&[0; 4]);
    gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &bytes, 4).upcast()
}

impl Login {
    pub(in crate::ui) fn new() -> Self {
        let page = parts::column(0);
        page.add_css_class("chat-pane");
        page.append(&super::window_bar());
        let side = parts::column(0);
        side.add_css_class("setup-side");
        side.set_size_request(276, -1);
        let body = adw::Bin::builder().css_classes(["setup-body"]).hexpand(true).build();
        let card = gtk::Box::builder().css_classes(["setup-card"]).build();
        card.append(&side);
        card.append(&body);
        let clamp = adw::Clamp::builder().maximum_size(880).tightening_threshold(880).child(&card).build();
        clamp.set_valign(gtk::Align::Center);
        clamp.set_vexpand(true);
        card.set_size_request(-1, 580);
        page.append(&clamp);
        Self { page, side, body, drawn: RefCell::default(), keyring_locked: Cell::new(false) }
    }

    /// The steps on the left; none on a page that is only passed through.
    pub(super) fn show_steps(&self, now: Option<Step>, skipped: bool) {
        self.side.set_visible(now.is_some());
        let Some(now) = now else { return };
        while let Some(child) = self.side.first_child() {
            self.side.remove(&child);
        }
        let icon = image("icon", 64);
        icon.set_halign(gtk::Align::Start);
        self.side.append(&icon);
        let hello = rows::label("Chào mừng đến Olaz", &["page-title"]);
        hello.set_margin_top(12);
        hello.set_margin_bottom(22);
        self.side.append(&hello);
        let sync = if skipped { "Đã để sau" } else { "Từ điện thoại sang máy tính" };
        for (at, (step, title, detail)) in [
            (Step::SignIn, "Đăng nhập", "Quét mã QR bằng Zalo"),
            (Step::Sync, "Đồng bộ tin nhắn", sync),
            (Step::Welcome, "Làm quen với Olaz", "Hướng dẫn nhanh, 1 phút"),
        ]
        .into_iter()
        .enumerate()
        {
            let left_out = step == Step::Sync && skipped;
            let (class, sign, said) = match step.cmp(&now) {
                std::cmp::Ordering::Equal => ("now", format!("{}", at + 1), "đang thực hiện"),
                std::cmp::Ordering::Greater => ("later", format!("{}", at + 1), "sắp tới"),
                std::cmp::Ordering::Less if left_out => ("later", "–".to_owned(), "đã để sau"),
                std::cmp::Ordering::Less => ("done", "✓".to_owned(), "đã xong"),
            };
            let row = gtk::Box::builder().spacing(12).css_classes(["step", class]).build();
            let dot = gtk::Label::builder().label(sign).css_classes(["dot"]).valign(gtk::Align::Start).build();
            row.append(&dot);
            let text = parts::column(1);
            text.append(&rows::label(title, &["name"]));
            text.append(&rows::label(detail, &["small", "dim"]));
            row.append(&text);
            row.update_property(&[gtk::accessible::Property::Label(&format!("{title}: {said}"))]);
            self.side.append(&row);
        }
        let note = rows::label(
            "Olaz là ứng dụng độc lập, không liên kết với VNG hay Zalo. Tin nhắn đi thẳng tới máy chủ Zalo.",
            &["small", "dim"],
        );
        note.set_wrap(true);
        note.set_max_width_chars(30);
        note.set_vexpand(true);
        note.set_valign(gtk::Align::End);
        self.side.append(&note);
    }

    /// Draws `body` unless it is there already.
    pub(super) fn draw(&self, key: String, body: impl FnOnce() -> gtk::Widget) {
        if *self.drawn.borrow() != key {
            self.drawn.replace(key);
            self.body.set_child(Some(&body()));
        }
    }
}

impl Ui {
    /// Everything before the window's own content is there.
    pub(in crate::ui) fn show_login(self: &Rc<Self>, phase: &Phase) {
        let (notice, attest) = {
            let session = &self.model.borrow().session;
            (session.sign_out_notice.clone(), session.attest_enforced)
        };
        let keyring = self.login.keyring_locked.get();
        let known = !self.prefs.bool(super::setup::PENDING, false);
        let (step, key) = match phase {
            Phase::Login(login) => {
                // The code itself, or a new one would not be drawn.
                let code = (&login.step, &login.qr_payload, login.qr_png.as_ref().map(Vec::len));
                (Some(Step::SignIn), format!("{code:?} {notice:?} {attest}"))
            }
            Phase::SigningIn if !known => (Some(Step::SignIn), "signing in".to_owned()),
            Phase::SigningIn => (None, "opening".to_owned()),
            _ => (None, format!("starting {keyring}")),
        };
        self.login.show_steps(step, false);
        self.login.draw(key, || {
            let content = match phase {
                Phase::Login(login) => self.login_page(login),
                _ if keyring => self.keyring_page(),
                _ => {
                    let spinner = gtk::Spinner::builder().spinning(true).height_request(32).build();
                    let text = match phase {
                        Phase::SigningIn if known => words("", "Đang đăng nhập và đồng bộ dữ liệu…"),
                        Phase::SigningIn => {
                            words("Đang đăng nhập…", "Đang tải dữ liệu từ Zalo. Việc này có thể mất một lúc.")
                        }
                        _ => words("", "Đang khởi động Olaz…"),
                    };
                    page(&[&image("icon", 84), spinner.upcast_ref(), text.upcast_ref()])
                }
            };
            let warnings = notice.into_iter().chain(attest.then(|| ATTEST.to_owned()));
            for (at, text) in warnings.enumerate() {
                let label = rows::label(&text, &["warning-box"]);
                label.set_wrap(true);
                label.set_max_width_chars(56);
                content.insert_child_after(&label, None::<&gtk::Widget>);
                label.set_margin_top(if at == 0 { 12 } else { 0 });
            }
            content.upcast()
        });
        self.pages.set_visible_child_name("login");
    }

    pub(super) fn new_qr(&self) {
        if let Some(engine) =
            self.engine.as_ref().filter(|_| matches!(self.model.borrow().session.phase, Phase::Login(_)))
        {
            engine.core.send(Command::RefreshQr);
        }
    }

    fn login_page(self: &Rc<Self>, login: &LoginState) -> gtk::Box {
        let again = |text: &str| {
            let button = main_button(text);
            self.on_click(&button, |ui| ui.new_qr());
            button
        };
        let title = "Đăng nhập bằng Zalo";
        match &login.step {
            LoginStep::WaitingConfirm { name, avatar } => {
                let who = parts::column(12);
                who.add_css_class("scanned");
                who.set_halign(gtk::Align::Center);
                let face = rows::avatar(avatar.as_deref(), name, 84, &self.images);
                face.set_halign(gtk::Align::Center);
                who.append(&face);
                let label = gtk::Label::builder().label(name).css_classes(["big-name"]).wrap(true).max_width_chars(24);
                who.append(&label.justify(gtk::Justification::Center).build());
                who.append(&gtk::Label::builder().label("✓ Đã quét mã").css_classes(["accent-text"]).build());
                let other = parts::link_button("Dùng mã QR khác");
                other.set_halign(gtk::Align::Center);
                self.on_click(&other, |ui| ui.new_qr());
                page(&[
                    words("Xác nhận trên điện thoại", "Chọn Đăng nhập trên điện thoại của bạn để tiếp tục.")
                        .upcast_ref(),
                    who.upcast_ref(),
                    busy("Đang chờ xác nhận trên điện thoại…").upcast_ref(),
                    other.upcast_ref(),
                ])
            }
            LoginStep::Failed(reason) => {
                let text = match reason {
                    FailReason::Text(text) => text.as_str(),
                    FailReason::Core(_) => "Không kết nối được tới Zalo. Kiểm tra mạng rồi thử lại.",
                };
                let sign = sign("dialog-warning-symbolic", "warn");
                let text = words(title, text);
                page(&[text.upcast_ref(), sign.upcast_ref(), again("Thử lại").upcast_ref()])
            }
            step => {
                let text = match step {
                    LoginStep::Generating => "Đang tạo mã QR…",
                    LoginStep::Expired => "Mã QR đã hết hạn.",
                    _ => "Mở Zalo trên điện thoại, chạm biểu tượng quét mã QR rồi quét mã dưới đây.",
                };
                let frame = gtk::Box::builder().css_classes(["qr"]).width_request(216).height_request(216).build();
                let area = gtk::Overlay::builder().child(&frame).halign(gtk::Align::Center).build();
                let png = login.qr_png.as_ref().and_then(|p| gdk::Texture::from_bytes(&glib::Bytes::from(p)).ok());
                let code = png.or_else(|| login.qr_payload.as_deref().and_then(qr_texture));
                let expired = *step == LoginStep::Expired;
                if let Some(code) = &code {
                    let picture = gtk::Picture::builder().paintable(code).css_classes(["qr-code"]).build();
                    picture.set_alternative_text(Some("Mã QR đăng nhập Zalo"));
                    picture.set_opacity(if expired { 0.12 } else { 1.0 });
                    area.add_overlay(&picture);
                } else if !expired {
                    area.add_overlay(&gtk::Spinner::builder().spinning(true).css_classes(["on-white"]).build());
                }
                if expired {
                    let button = again("Lấy mã mới");
                    button.set_valign(gtk::Align::Center);
                    area.add_overlay(&button);
                }
                let help = parts::column(7);
                help.set_halign(gtk::Align::Center);
                for (at, text) in
                    ["Mở Zalo trên điện thoại", "Nhấn biểu tượng QR ở thanh tìm kiếm", "Quét mã và xác nhận đăng nhập"]
                        .into_iter()
                        .enumerate()
                {
                    let row = gtk::Box::builder().spacing(10).css_classes(["step", "done"]).build();
                    row.append(&gtk::Label::builder().label((at + 1).to_string()).css_classes(["dot"]).build());
                    row.append(&rows::label(text, &["dim"]));
                    help.append(&row);
                }
                page(&[words(title, text).upcast_ref(), area.upcast_ref(), help.upcast_ref()])
            }
        }
    }

    /// The saved login waits for the password of the desktop's keyring.
    fn keyring_page(self: &Rc<Self>) -> gtk::Box {
        let text = "Phiên đăng nhập được khóa trong kho khóa của máy tính. Hãy nhập mật khẩu kho khóa trong cửa sổ vừa \
                    hiện ra để tiếp tục.";
        let skip = parts::link_button("Đăng nhập lại bằng mã QR");
        skip.set_halign(gtk::Align::Center);
        self.on_click(&skip, |ui| {
            if let Some(engine) = &ui.engine {
                engine.vault.give_up();
            }
        });
        page(&[
            &image("icon", 84),
            words("Kho khóa đang khóa", text).upcast_ref(),
            busy("Đang chờ mở khóa…").upcast_ref(),
            skip.upcast_ref(),
        ])
    }
}

/// A spinner with what is awaited.
pub(super) fn busy(text: &str) -> gtk::Box {
    let out = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).css_classes(["busy"]).build();
    out.append(&gtk::Spinner::builder().spinning(true).build());
    out.append(&ui::rows::label(text, &["dim"]));
    out
}

/// A round sign: `ok` or `warn`.
pub(super) fn sign(icon: &str, class: &str) -> gtk::Image {
    let out = gtk::Image::builder().icon_name(icon).css_classes(["big-sign", class]).halign(gtk::Align::Center);
    out.build()
}

/// Black modules on white, about 240 px wide.
pub(in crate::ui) fn qr_texture(payload: &str) -> Option<gdk::Texture> {
    let code = qrcode::QrCode::new(payload).ok()?;
    let modules = code.width();
    let scale = (240 / modules).max(3);
    let side = modules * scale;
    let colors = code.to_colors();
    let mut pixels = Vec::with_capacity(side * side * 3);
    for y in 0..side {
        for x in 0..side {
            let dark = colors[(y / scale) * modules + x / scale] == qrcode::Color::Dark;
            pixels.extend([if dark { 0 } else { 255 }; 3]);
        }
    }
    let width = i32::try_from(side).ok()?;
    let texture =
        gdk::MemoryTexture::new(width, width, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(pixels), side * 3);
    Some(texture.upcast())
}
