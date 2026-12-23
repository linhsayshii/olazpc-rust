//! "Đồng bộ tin nhắn" from the phone (the Mac's `TransferView`). `olaz_core::phone_sync` does the work; this is the offer,
//! the buttons and what the card shows. During the first start the same pages stand in the setup.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Phase;
use olaz_core::phone_sync::{TransferPhase, TransferState};

use super::login::{busy, main_button, page, sign, words};
use crate::ui::{Ui, parts, rows};

#[derive(Default)]
pub(super) struct Transfer {
    state: RefCell<TransferState>,
    card: RefCell<Option<Card>>,
    /// What moves while messages come in, so the page itself stays.
    live: RefCell<Option<Live>>,
    /// The user put the card away; the sync goes on.
    hidden: Cell<bool>,
    demo: Cell<u32>,
}

struct Card {
    dialog: adw::Dialog,
    body: adw::Bin,
    /// `None` is the offer.
    phase: Cell<Option<TransferPhase>>,
}

struct Live {
    bar: gtk::ProgressBar,
    count: gtk::Label,
    percent: gtk::Label,
    stage: gtk::Label,
}

fn running(state: &TransferState) -> bool {
    matches!(state.phase, TransferPhase::WaitingForPhone | TransferPhase::Transferring)
}

fn stage_title(stage: u8) -> &'static str {
    match stage {
        1 => "Đang tải danh sách hội thoại",
        2 => "Đang đồng bộ tin nhắn gần đây",
        3 => "Đang đồng bộ các tin nhắn cũ hơn",
        _ => "Đang đồng bộ",
    }
}

/// Only the numbers the sync really has.
fn count_text(state: &TransferState) -> String {
    match (state.received_messages, state.total_conversations, state.synced_conversations) {
        (0, Some(total), done) if total > 0 => format!("Đã nhận {done}/{total} cuộc trò chuyện"),
        (0, _, 0) => String::new(),
        (0, _, done) => format!("Đã nhận {done} cuộc trò chuyện"),
        (messages, ..) => format!("Đã nhận {messages} tin nhắn"),
    }
}

fn percent(state: &TransferState) -> i64 {
    (state.progress.clamp(0.0, 1.0) * 100.0).round() as i64
}

impl Live {
    fn show(&self, state: &TransferState) {
        self.bar.set_fraction(state.progress.clamp(0.0, 1.0));
        self.count.set_label(&count_text(state));
        self.percent.set_label(&format!("{}%", percent(state)));
        self.stage.set_label(&format!("{} · Bước {}/3", stage_title(state.stage), state.stage.clamp(1, 3)));
    }
}

/// The phone, the way, this computer.
fn route(moving: bool) -> gtk::Box {
    let out = gtk::Box::builder().spacing(14).halign(gtk::Align::Center).css_classes(["route"]).build();
    for icon in ["phone-symbolic", "go-next-symbolic", "computer-symbolic"] {
        let image = gtk::Image::from_icon_name(icon);
        if icon.starts_with("go") {
            image.add_css_class("arrow");
        } else {
            image.add_css_class("device");
        }
        if moving && !icon.starts_with("computer") {
            image.add_css_class("moving");
        }
        out.append(&image);
    }
    out
}

impl Ui {
    /// The line under the name at the foot of the sidebar. It changes while a sync runs; `refresh_account` follows.
    #[allow(dead_code, reason = "for the footer of the sidebar, which another part draws")]
    pub(in crate::ui) fn account_status(&self) -> String {
        self.sync_line().unwrap_or_else(|| "Đã kết nối".to_owned())
    }

    /// `None` while no sync runs.
    pub(super) fn sync_line(&self) -> Option<String> {
        let state = self.app.transfer.state.borrow();
        running(&state).then(|| match state.phase {
            TransferPhase::Transferring => format!("Đang đồng bộ… {}%", percent(&state)),
            _ => "Đang đồng bộ…".to_owned(),
        })
    }

    pub(super) fn offer_sync(self: &Rc<Self>) {
        // The first start asks itself.
        if !self.in_setup() && !self.is_locked() && !running(&self.app.transfer.state.borrow()) {
            self.show_card(None);
        }
    }

    pub(super) fn start_sync(self: &Rc<Self>) {
        if self.model.borrow().session.phase != Phase::Ready {
            return;
        }
        self.app.transfer.hidden.set(false);
        let state = self.app.transfer.state.borrow().clone();
        if running(&state) {
            // It was put away: show it again.
            return self.sync_changed(state);
        }
        match &self.engine {
            Some(engine) => {
                let offset = glib::DateTime::now_local().map_or(0, |now| now.utc_offset().as_seconds());
                engine.sync.start(i32::try_from(offset).unwrap_or(0));
            }
            None => self.demo_sync(),
        }
    }

    fn cancel_sync(self: &Rc<Self>) {
        self.app.transfer.demo.set(self.app.transfer.demo.get() + 1);
        if let Some(engine) = &self.engine {
            let sync = std::sync::Arc::clone(&engine.sync);
            engine.handle().spawn(async move { sync.cancel().await });
        }
        self.sync_changed(TransferState::default());
    }

    pub(super) fn sync_changed(self: &Rc<Self>, state: TransferState) {
        let phase = state.phase;
        self.app.transfer.state.replace(state);
        if self.in_setup() {
            return self.refresh();
        }
        let away = self.is_locked() || self.app.transfer.hidden.get() && phase != TransferPhase::Failed;
        if phase == TransferPhase::Idle || away {
            self.close_card();
        } else {
            self.show_card(Some(phase));
        }
        if !matches!(phase, TransferPhase::WaitingForPhone | TransferPhase::Transferring) {
            self.app.transfer.hidden.set(false);
        }
        self.refresh_account();
    }

    pub(super) fn draw_setup_sync(self: &Rc<Self>) {
        let state = self.app.transfer.state.borrow().clone();
        self.login.draw(format!("sync {:?}", state.phase), || {
            match state.phase {
                TransferPhase::Idle => self.sync_intro(),
                phase => self.sync_page(phase, &state, true),
            }
            .upcast()
        });
        if let Some(live) = &*self.app.transfer.live.borrow() {
            live.show(&state);
        }
    }

    fn show_card(self: &Rc<Self>, phase: Option<TransferPhase>) {
        let transfer = &self.app.transfer;
        if transfer.card.borrow().is_none() {
            let body = adw::Bin::new();
            let holder = parts::column(0);
            holder.add_css_class("olaz");
            holder.add_css_class("sync-card");
            holder.append(&body);
            let dialog = adw::Dialog::builder().title("Đồng bộ tin nhắn").child(&holder).content_width(420).build();
            let weak = Rc::downgrade(self);
            // Escape: "Để sau" of the offer, "Ẩn" of everything else.
            dialog.connect_closed(move |_| {
                let Some(ui) = weak.upgrade() else { return };
                if ui.app.transfer.card.take().is_some() && running(&ui.app.transfer.state.borrow()) {
                    ui.app.transfer.hidden.set(true);
                }
            });
            dialog.present(Some(&self.window));
            // Not a phase that is ever shown first, so the page below is drawn.
            let phase = Cell::new(Some(TransferPhase::Idle));
            transfer.card.replace(Some(Card { dialog, body, phase }));
        }
        let state = transfer.state.borrow().clone();
        let new = transfer.card.borrow().as_ref().is_some_and(|c| c.phase.replace(phase) != phase);
        if new {
            let content = match phase {
                None => self.offer_page(),
                Some(phase) => self.sync_page(phase, &state, false),
            };
            if let Some(card) = &*transfer.card.borrow() {
                card.body.set_child(Some(&content));
            }
            if phase == Some(TransferPhase::Finished) {
                let weak = Rc::downgrade(self);
                glib::timeout_add_seconds_local_once(4, move || {
                    if let Some(ui) = weak.upgrade()
                        && ui.app.transfer.state.borrow().phase == TransferPhase::Finished
                    {
                        ui.close_card();
                    }
                });
            }
        }
        if let Some(live) = &*transfer.live.borrow() {
            live.show(&state);
        }
    }

    fn close_card(&self) {
        let card = self.app.transfer.card.take();
        if let Some(card) = card {
            card.dialog.close();
        }
    }

    fn offer_page(self: &Rc<Self>) -> gtk::Box {
        let text = "Đồng bộ toàn bộ cuộc trò chuyện và tin nhắn từ Zalo trên điện thoại về máy tính.\nĐồng bộ từ điện \
                    thoại để xem đầy đủ nội dung các cuộc trò chuyện.";
        let start = main_button("Đồng bộ ngay");
        self.on_click(&start, |ui| ui.start_sync());
        let later = gtk::Button::builder().label("Để sau").css_classes(["pill"]).halign(gtk::Align::Center).build();
        self.on_click(&later, |ui| ui.close_card());
        let words = words("Đồng bộ tin nhắn từ điện thoại?", text);
        page(&[route(false).upcast_ref(), words.upcast_ref(), start.upcast_ref(), later.upcast_ref()])
    }

    /// `setup`: in the first start, which goes on by itself and cannot be put away.
    fn sync_page(self: &Rc<Self>, phase: TransferPhase, state: &TransferState, setup: bool) -> gtk::Box {
        self.app.transfer.live.take();
        let cancel = gtk::Button::builder().label("Hủy đồng bộ").css_classes(["pill", "destructive-text"]).build();
        self.on_click(&cancel, |ui| ui.cancel_sync());
        let foot = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
        if !setup {
            let hide = gtk::Button::builder().label("Ẩn").css_classes(["pill"]).build();
            self.on_click(&hide, |ui| {
                ui.app.transfer.hidden.set(true);
                ui.close_card();
            });
            foot.append(&hide);
        }
        foot.append(&cancel);
        let over = move |ui: &Rc<Self>, skipped: bool| {
            ui.app.transfer.state.replace(TransferState::default());
            if setup { ui.sync_step_over(skipped) } else { ui.close_card() }
        };
        match phase {
            TransferPhase::WaitingForPhone => {
                let text =
                    "Yêu cầu đồng bộ đã được gửi. Hãy chấp nhận yêu cầu trong thông báo của Zalo trên điện thoại.";
                page(&[
                    route(true).upcast_ref(),
                    words("Mở Zalo trên điện thoại để xác nhận", text).upcast_ref(),
                    busy("Đang chờ xác nhận từ điện thoại…").upcast_ref(),
                    foot.upcast_ref(),
                ])
            }
            TransferPhase::Transferring => {
                let bar = gtk::ProgressBar::new();
                let (count, percent) = (rows::label("", &["small", "dim"]), rows::label("", &["small", "dim"]));
                count.set_hexpand(true);
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                line.append(&count);
                line.append(&percent);
                let stage = rows::label("", &["small", "dim"]);
                let numbers = parts::column(6);
                numbers.set_size_request(340, -1);
                numbers.set_halign(gtk::Align::Center);
                for widget in [bar.upcast_ref::<gtk::Widget>(), line.upcast_ref(), stage.upcast_ref()] {
                    numbers.append(widget);
                }
                self.app.transfer.live.replace(Some(Live { bar, count, percent, stage }));
                let (title, text) = if setup {
                    ("Đang nhận tin nhắn…", "Giữ Zalo mở trên điện thoại. Olaz sẽ mở ngay khi đồng bộ xong.")
                } else {
                    ("Đang đồng bộ tin nhắn", "Giữ Zalo mở trên điện thoại cho đến khi hoàn tất.")
                };
                page(&[
                    route(true).upcast_ref(),
                    words(title, text).upcast_ref(),
                    numbers.upcast_ref(),
                    foot.upcast_ref(),
                ])
            }
            TransferPhase::Finished => {
                let (title, text, button) = if setup {
                    let text = match state.synced_conversations {
                        0 => "Tin nhắn từ điện thoại đã được đồng bộ sang máy tính này.".to_owned(),
                        n => format!("{n} cuộc trò chuyện từ điện thoại đã có trên máy tính này."),
                    };
                    ("Đã đồng bộ xong", text, "Tiếp tục")
                } else {
                    ("Hoàn tất", "Tin nhắn từ điện thoại đã được đồng bộ sang máy tính.".to_owned(), "Xong")
                };
                let done = main_button(button);
                self.on_click(&done, move |ui| over(ui, false));
                let sign = sign("object-select-symbolic", "ok");
                page(&[sign.upcast_ref(), words(title, &text).upcast_ref(), done.upcast_ref()])
            }
            TransferPhase::Idle | TransferPhase::Failed => {
                let retry = main_button("Thử lại");
                self.on_click(&retry, |ui| ui.start_sync());
                let leave = gtk::Button::builder().css_classes(["pill"]).halign(gtk::Align::Center).build();
                leave.set_label(if setup { "Để sau" } else { "Đóng" });
                self.on_click(&leave, move |ui| over(ui, true));
                let sign = sign("dialog-warning-symbolic", "warn");
                let words = words("Đồng bộ không thành công", &state.message);
                page(&[sign.upcast_ref(), words.upcast_ref(), retry.upcast_ref(), leave.upcast_ref()])
            }
        }
    }

    fn demo_sync(self: &Rc<Self>) {
        let turn = self.app.transfer.demo.get() + 1;
        self.app.transfer.demo.set(turn);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            for at in 0..=40_usize {
                let Some(ui) = weak.upgrade().filter(|ui| ui.app.transfer.demo.get() == turn) else { return };
                let phase = match at {
                    0..=5 => TransferPhase::WaitingForPhone,
                    40 => TransferPhase::Finished,
                    _ => TransferPhase::Transferring,
                };
                let progress = at.saturating_sub(6) as f64 / 34.0;
                ui.sync_changed(TransferState {
                    phase,
                    progress,
                    stage: 1 + u8::try_from(at.saturating_sub(6) / 12).unwrap_or(0),
                    stage_progress: progress,
                    synced_conversations: at.min(24),
                    total_conversations: Some(24),
                    received_messages: at.saturating_sub(18) * 137,
                    ..TransferState::default()
                });
                drop(ui);
                glib::timeout_future(std::time::Duration::from_millis(350)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_only_what_is_known() {
        let state = |messages, total, done| TransferState {
            received_messages: messages,
            total_conversations: total,
            synced_conversations: done,
            ..TransferState::default()
        };
        assert_eq!(count_text(&state(0, None, 0)), "");
        assert_eq!(count_text(&state(0, None, 3)), "Đã nhận 3 cuộc trò chuyện");
        assert_eq!(count_text(&state(0, Some(9), 3)), "Đã nhận 3/9 cuộc trò chuyện");
        assert_eq!(count_text(&state(20, Some(9), 9)), "Đã nhận 20 tin nhắn");
    }
}
