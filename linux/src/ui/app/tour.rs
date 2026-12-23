//! "Hướng dẫn sử dụng Olaz": five balloons that point at the real window (the Mac's `Shell/Tour.swift`).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::ui::{Ui, parts, rows};

pub(super) struct TourStep {
    pub(super) title: &'static str,
    pub(super) icon: &'static str,
    text: &'static str,
}

pub(super) const STEPS: [TourStep; 5] = [
    TourStep {
        title: "Hộp thư ở thanh bên",
        icon: "mail-unread-symbolic",
        text: "Tin nhắn, Khác, Chưa đọc và Người lạ là các hộp thư. Cloud của tôi và Danh bạ cũng nằm ở đây. Lọc theo \
               thẻ phân loại bằng nút thẻ cạnh ô tìm kiếm.",
    },
    TourStep {
        title: "Tìm mọi thứ với Ctrl+K",
        icon: "edit-find-symbolic",
        text: "Gõ tên một người hoặc nhóm để mở ngay. Nhấn Ctrl+K ở bất kỳ đâu để mở bảng tìm nhanh.",
    },
    TourStep {
        title: "Rê chuột lên tin nhắn",
        icon: "face-smile-symbolic",
        text: "Rê chuột lên tin nhắn để thả cảm xúc hoặc trả lời. Chuột phải để chuyển tiếp, ghim, thu hồi và hơn thế \
               nữa.",
    },
    TourStep {
        title: "Nhắn tin, sticker và bình chọn",
        icon: "chat-message-new-symbolic",
        text: "Nhấn + để chọn sticker, emoji hoặc tạo bình chọn trong nhóm. Enter để gửi, Shift+Enter để xuống dòng, gõ \
               @ để nhắc tên thành viên.",
    },
    TourStep {
        title: "Gọi điện và xem thông tin",
        icon: "call-start-symbolic",
        text: "Gọi thoại, gọi video và mở bảng thông tin (Ctrl+Alt+I) với thành viên, ảnh, tệp và liên kết trong cuộc \
               trò chuyện.",
    },
];

#[derive(Default)]
pub(super) struct Tour {
    /// The step, and its balloon once the window has its new shape.
    now: RefCell<Option<(usize, Option<gtk::Popover>)>>,
    keys: RefCell<Option<gtk::EventControllerKey>>,
}

impl Ui {
    pub(super) fn start_tour(self: &Rc<Self>) {
        self.end_tour();
        let keys = gtk::EventControllerKey::new();
        // Before the composer: Enter must never send a message in the middle of the tour.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(ui) = weak.upgrade().filter(|_| modifiers.is_empty()) else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => ui.end_tour(),
                gdk::Key::Right | gdk::Key::Return | gdk::Key::KP_Enter => ui.step_tour(1),
                gdk::Key::Left => ui.step_tour(-1),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys.clone());
        self.app.tour.keys.replace(Some(keys));
        self.places.show_chats();
        self.show_tour(0);
    }

    pub(super) fn end_tour(&self) {
        let now = self.app.tour.now.take();
        if let Some((_, Some(balloon))) = now {
            balloon.popdown();
            balloon.unparent();
        }
        if let Some(keys) = self.app.tour.keys.take() {
            self.window.remove_controller(&keys);
        }
    }

    fn step_tour(self: &Rc<Self>, by: isize) {
        let now = self.app.tour.now.borrow().as_ref().map(|(at, _)| *at);
        let Some(next) = now.and_then(|at| at.checked_add_signed(by)) else { return };
        if next >= STEPS.len() {
            return self.end_tour();
        }
        let old = self.app.tour.now.take();
        if let Some((_, Some(balloon))) = old {
            balloon.unparent();
        }
        self.show_tour(next);
    }

    fn show_tour(self: &Rc<Self>, at: usize) {
        if at >= 2 && self.selected.borrow().is_none() {
            // Opening it never marks anybody else's messages read.
            self.open_my_cloud();
        }
        self.app.tour.now.replace(Some((at, None)));
        let weak = Rc::downgrade(self);
        // A page that was just opened has no size yet.
        glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
            if let Some(ui) =
                weak.upgrade().filter(|ui| matches!(&*ui.app.tour.now.borrow(), Some((a, None)) if *a == at))
            {
                ui.show_balloon(at);
            }
        });
    }

    fn show_balloon(self: &Rc<Self>, at: usize) {
        let step = &STEPS[at];
        let body = parts::column(8);
        body.add_css_class("tour");
        body.append(&rows::label(&format!("Bước {}/{}", at + 1, STEPS.len()), &["small", "accent-text"]));
        body.append(&rows::label(step.title, &["name"]));
        let text = rows::label(step.text, &["dim"]);
        text.set_wrap(true);
        text.set_width_chars(38);
        text.set_max_width_chars(38);
        body.append(&text);
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let skip = parts::link_button("Bỏ qua");
        skip.set_hexpand(true);
        skip.set_halign(gtk::Align::Start);
        self.on_click(&skip, |ui| ui.end_tour());
        foot.append(&skip);
        if at > 0 {
            let back = gtk::Button::with_label("Quay lại");
            self.on_click(&back, |ui| ui.step_tour(-1));
            foot.append(&back);
        }
        let next = gtk::Button::with_label(if at + 1 == STEPS.len() { "Xong" } else { "Tiếp" });
        next.add_css_class("suggested-action");
        self.on_click(&next, |ui| ui.step_tour(1));
        foot.append(&next);
        body.append(&foot);
        let balloon = gtk::Popover::builder().child(&body).autohide(false).css_classes(["tour-balloon"]).build();
        let (side, over): (_, &gtk::Widget) = match at {
            0 => (gtk::PositionType::Right, self.places.list.upcast_ref()),
            1 => (gtk::PositionType::Bottom, self.search.upcast_ref()),
            2 => (gtk::PositionType::Top, self.message_scroll.upcast_ref()),
            3 => (gtk::PositionType::Top, self.composer.upcast_ref()),
            _ => (gtk::PositionType::Bottom, self.header.upcast_ref()),
        };
        // Without an open chat its parts are not there.
        let shown = over.is_mapped();
        let over = if shown { over } else { self.chat.upcast_ref() };
        // On the page itself: inside the anchor the buttons would take the look of its buttons.
        let Some(bounds) = over.compute_bounds(&self.pages) else { return };
        #[expect(clippy::cast_possible_truncation, reason = "places on the screen")]
        let [x, y, width, height] = [bounds.x(), bounds.y(), bounds.width(), bounds.height()].map(|v| v as i32);
        let (left, top, wide, high) = match at {
            // The first rows, not the empty space below them.
            0 => (0, 0, width, 160.min(height)),
            _ if !shown => (width / 2, height / 2, 1, 1),
            // The newest message, which stands above the composer.
            2 => (width / 2, (height - 60).max(0), 1, 1),
            4 => ((width - 160).max(0), 0, 120, height),
            _ => (0, 0, width, height),
        };
        balloon.set_position(side);
        balloon.set_parent(&self.pages);
        balloon.set_pointing_to(Some(&gdk::Rectangle::new(x + left, y + top, wide, high)));
        balloon.popup();
        self.app.tour.now.replace(Some((at, Some(balloon))));
    }
}
