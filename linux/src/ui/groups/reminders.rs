//! "Tạo ghi chú", "Tạo nhắc hẹn" and the details of a reminder. The Mac's `GroupNoteSheet`, `ReminderComposeSheet` and
//! `ReminderDetailSheet`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use olaz_core::composer::{ComposerOutcome, ReminderComposeInfo};
use olaz_core::effect::OpResult;
use olaz_core::notify::{ReminderResponderPerson, ReminderRespondersData, ReminderSnapshotData};
use olaz_core::{Command, features};

use super::when::{When, titled};
use super::{button, clear, column, foot, page, switch_line, text_area, text_of, wrapped};
use crate::ui::parts::{item, waiting};
use crate::ui::{Ui, rows};

const TIMES: [&str; 4] = ["15 phút nữa", "30 phút nữa", "9:00 ngày mai", "Khác"];
const REPEATS: [&str; 4] = ["Không lặp lại", "Hàng ngày", "Hàng tuần", "Hàng tháng"];
/// "Khác".
const OWN_TIME: usize = 3;

/// The time of a chip, without seconds.
fn time_of(chip: usize, now: &glib::DateTime) -> i64 {
    let minute = now.to_unix() - i64::from(now.second());
    let at = match chip {
        0 => minute + 15 * 60,
        2 => now
            .add_days(1)
            .and_then(|d| glib::DateTime::new(&d.timezone(), d.year(), d.month(), d.day_of_month(), 9, 0, 0.0))
            .map_or(minute, |d| d.to_unix()),
        _ => minute + 30 * 60,
    };
    at * 1000
}

fn why_not(info: &ReminderComposeInfo, title: &str, start_ms: i64, now_ms: i64) -> Option<&'static str> {
    if title.trim().is_empty() {
        Some("Vui lòng nhập nội dung nhắc hẹn")
    } else if info.title_too_long(title) {
        Some("Bạn đã nhập quá số kí tự cho phép")
    } else if start_ms < now_ms - 59_000 {
        Some("Vui lòng chọn thời gian tương lai")
    } else {
        None
    }
}

fn long_time(ms: i64) -> String {
    const DAYS: [&str; 7] = ["Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy", "Chủ Nhật"];
    let Some(d) = rows::local(ms) else { return String::new() };
    let day = usize::try_from(d.day_of_week() - 1).ok().and_then(|d| DAYS.get(d)).unwrap_or(&"");
    format!("{day}, {} tháng {:02}, {:02}:{:02}", d.day_of_month(), d.month(), d.hour(), d.minute())
}

fn answers(s: &ReminderSnapshotData) -> Option<String> {
    let part = |n: i64, what: &str| (n > 0).then(|| format!("{n} người {what}"));
    let parts: Vec<_> =
        [part(s.accepted_count, "tham gia"), part(s.rejected_count, "từ chối")].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

struct Compose {
    conv_id: String,
    info: ReminderComposeInfo,
    dialog: glib::WeakRef<adw::Dialog>,
    title: gtk::TextBuffer,
    chip: Cell<usize>,
    start: Cell<i64>,
    when: Rc<When>,
    shown: gtk::Label,
    hint: gtk::Label,
    go: gtk::Button,
    repeat: gtk::DropDown,
    pin: gtk::Switch,
    busy: Cell<bool>,
}

impl Compose {
    fn start_ms(&self) -> i64 {
        if self.chip.get() == OWN_TIME { self.when.ms() } else { self.start.get() }
    }

    fn refresh(&self) {
        let own = self.chip.get() == OWN_TIME;
        self.when.root.set_visible(own);
        self.shown.set_visible(!own);
        self.shown.set_label(&long_time(self.start_ms()));
        let title = text_of(&self.title);
        let why = why_not(&self.info, &title, self.start_ms(), crate::now_ms());
        self.hint.set_label(why.unwrap_or_default());
        self.go.set_sensitive(why.is_none() && !self.busy.get());
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(title.trim().is_empty() && !self.busy.get());
        }
    }
}

/// The sheet of one reminder.
struct Details {
    conv_id: String,
    msg_id: String,
    dialog: glib::WeakRef<adw::Dialog>,
    body: gtk::Box,
    error: gtk::Label,
    drawn: RefCell<Option<ReminderSnapshotData>>,
}

impl Ui {
    pub(super) fn create_note(self: &Rc<Self>) {
        let Some(group) = self.open_group() else { return };
        let (area, text) = text_area("Nhập nội dung ghi chú", "Nội dung ghi chú", 130);
        let (line, pin) = switch_line("Ghim lên đầu trò chuyện", "", true);
        let list = column(0);
        list.add_css_class("group-list");
        list.append(&line);
        let (cancel, go) = (button("Hủy", ""), button("Tạo ghi chú", "suggested-action"));
        go.set_sensitive(false);
        let content = page();
        content.append(&area);
        content.append(&list);
        content.append(&foot(None, &[&cancel, &go]));
        let dialog = Self::sheet("Tạo ghi chú", 440, -1, &content);
        super::closes(&cancel, &dialog);
        let ready = go.downgrade();
        text.connect_changed(move |text| {
            ready.upgrade().into_iter().for_each(|b| b.set_sensitive(!text_of(text).trim().is_empty()));
        });
        let (weak, own) = (dialog.downgrade(), go.downgrade());
        self.on_click(&go, move |ui| {
            let (ui, group, text, pin) = (Rc::clone(ui), group.clone(), text_of(&text), pin.is_active());
            let (weak, own) = (weak.clone(), own.clone());
            glib::spawn_future_local(async move {
                own.upgrade().into_iter().for_each(|b| b.set_sensitive(false));
                let answer = match &ui.engine {
                    Some(engine) => {
                        let (api, id) = (Arc::clone(&engine.api), group.clone());
                        let work = async move { features::create_group_note(&api, &id, text.trim(), pin).await };
                        engine.ask(work).await
                    }
                    None => {
                        crate::demo::groups::note(&mut ui.model.borrow_mut(), &group, text.trim());
                        ui.refresh();
                        Some(features::NoteOutcome {
                            ok: true,
                            text: features::NOTE_OK_TEXT.to_owned(),
                            refresh_pins: false,
                        })
                    }
                };
                own.upgrade().into_iter().for_each(|b| b.set_sensitive(true));
                let failed = || (false, features::NOTE_FAILED_TEXT.to_owned(), false);
                let (ok, text, pins) = answer.map_or_else(failed, |a| (a.ok, a.text, a.refresh_pins));
                if pins && let Some(engine) = &ui.engine {
                    engine.core.send(Command::RefreshBoardPins { conv_id: group });
                }
                if ok {
                    super::close(&weak);
                    ui.show_toast(&text);
                } else {
                    // What was typed stays.
                    ui.explain("Tạo ghi chú", &text, "OK").await;
                }
            });
        });
        dialog.present(Some(&self.window));
        area.child_focus(gtk::DirectionType::TabForward);
    }

    pub(super) fn create_reminder(self: &Rc<Self>) {
        let Some(conv_id) = self.selected.borrow().clone() else { return };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let info = match &ui.engine {
                Some(engine) => engine.core.request_reminder_info(conv_id.clone()).await,
                None => Some(crate::demo::groups::reminder_info(&conv_id)),
            };
            match info {
                Some(info) if info.allowed => ui.draw_reminder_form(conv_id, info),
                info => {
                    let text = info.map(|i| i.text).filter(|t| !t.is_empty());
                    let text = text.unwrap_or_else(|| "Không thể tạo nhắc hẹn trong trò chuyện này.".to_owned());
                    ui.explain("Tạo nhắc hẹn", &text, "OK").await;
                }
            }
        });
    }

    fn draw_reminder_form(self: &Rc<Self>, conv_id: String, info: ReminderComposeInfo) {
        let Ok(now) = glib::DateTime::now_local() else { return };
        let content = page();
        let (area, title) = text_area("Nhập nội dung mới hoặc dán link", "Nội dung", 60);
        content.append(&titled("Nội dung", &area));
        let chips = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).build();
        let buttons = TIMES.map(|t| gtk::ToggleButton::builder().label(t).build());
        for chip in &buttons {
            chip.set_group(Some(&buttons[0]).filter(|first| *first != chip));
            chips.append(chip);
        }
        let time = column(8);
        time.append(&chips);
        let when = When::new("Chọn ngày nhắc hẹn", time_of(1, &now));
        let shown = rows::label("", &["dim"]);
        time.append(&when.root);
        time.append(&shown);
        content.append(&titled("Chọn thời gian", &time));
        let list = column(0);
        list.add_css_class("group-list");
        let repeat = gtk::DropDown::from_strings(&REPEATS);
        repeat.update_property(&[gtk::accessible::Property::Label("Lặp lại")]);
        let line = gtk::Box::builder().css_classes(["row"]).build();
        let name = rows::label("Lặp lại", &[]);
        name.set_hexpand(true);
        line.append(&name);
        line.append(&repeat);
        list.append(&line);
        let (line, pin) = switch_line("Ghim nhắc hẹn", "", true);
        line.set_visible(info.pin_toggle);
        list.append(&line);
        content.append(&list);
        let hint = wrapped("", &["small", "dim"]);
        let (cancel, go) = (button("Hủy", ""), button("Tạo nhắc hẹn", "suggested-action"));
        content.append(&foot(Some(&hint), &[&cancel, &go]));
        let dialog = Self::sheet("Tạo nhắc hẹn", 460, -1, &content);
        let s = Rc::new(Compose {
            conv_id,
            info,
            dialog: dialog.downgrade(),
            title,
            chip: Cell::new(1),
            start: Cell::new(time_of(1, &now)),
            when,
            shown,
            hint,
            go,
            repeat,
            pin,
            busy: Cell::new(false),
        });
        buttons[1].set_active(true);
        for (at, chip) in buttons.iter().enumerate() {
            let weak = Rc::downgrade(&s);
            chip.connect_toggled(move |chip| {
                let (Some(s), Ok(now)) = (weak.upgrade().filter(|_| chip.is_active()), glib::DateTime::now_local())
                else {
                    return;
                };
                if at == OWN_TIME {
                    s.when.set(s.start.get());
                }
                s.chip.set(at);
                s.start.set(time_of(at, &now));
                s.refresh();
            });
        }
        let weak = Rc::downgrade(&s);
        s.title.connect_changed(move |_| weak.upgrade().into_iter().for_each(|s| s.refresh()));
        let weak = Rc::downgrade(&s);
        s.when.on_change(move || weak.upgrade().into_iter().for_each(|s| s.refresh()));
        super::closes(&cancel, &dialog);
        self.ask_before_closing(&dialog, "Bạn muốn huỷ nhắc hẹn đang được tạo?", "Hủy thay đổi", "Không");
        let weak = Rc::downgrade(&s);
        self.on_click(&s.go, move |ui| {
            if let Some(s) = weak.upgrade() {
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move { ui.send_reminder(&s).await });
            }
        });
        s.refresh();
        super::keep(&dialog, s);
        dialog.present(Some(&self.window));
        area.child_focus(gtk::DirectionType::TabForward);
    }

    async fn send_reminder(self: &Rc<Self>, s: &Rc<Compose>) {
        // The time may have passed while the sheet was open.
        s.refresh();
        if !s.go.is_sensitive() {
            return;
        }
        s.busy.set(true);
        s.refresh();
        let command = Command::CreateReminder {
            conv_id: s.conv_id.clone(),
            title: text_of(&s.title).trim().to_owned(),
            start_ms: s.start_ms(),
            repeat_mode: s.repeat.selected().into(),
            pin: s.info.can_pin && s.pin.is_active(),
        };
        let outcome = match &self.engine {
            Some(engine) => engine.core.request_composer_outcome(command).await,
            None => {
                self.run(command).await;
                ComposerOutcome::Done
            }
        };
        s.busy.set(false);
        s.refresh();
        match outcome {
            ComposerOutcome::Done | ComposerOutcome::Cancelled => super::close(&s.dialog),
            ComposerOutcome::Pending(text) => {
                super::close(&s.dialog);
                self.show_toast(&text);
            }
            ComposerOutcome::Failed(text) => self.explain("Tạo nhắc hẹn", &text, "OK").await,
        }
    }

    // MARK: Details

    /// `id`: the message of the reminder, or the reminder itself.
    pub(super) fn open_reminder(self: &Rc<Self>, id: &str) {
        let Some(conv_id) = self.selected.borrow().clone() else { return };
        let body = column(10);
        body.append(&waiting());
        let error = wrapped("", &["small", "danger"]);
        error.set_visible(false);
        let leave = button("Đóng", "");
        let content = page();
        content.append(&body);
        content.append(&error);
        content.append(&foot(None, &[&leave]));
        let dialog = Self::sheet("Nhắc hẹn", 400, -1, &content);
        super::closes(&leave, &dialog);
        let (msg_id, drawn) = (id.to_owned(), RefCell::default());
        let details = Rc::new(Details { conv_id, msg_id, dialog: dialog.downgrade(), body, error, drawn });
        let (home, weak) = (Rc::downgrade(self), Rc::downgrade(&details));
        super::keep(&dialog, details);
        dialog.present(Some(&self.window));
        glib::spawn_future_local(async move {
            let (mut signature, mut misses) = (String::new(), 0);
            // Ends with the sheet. The core answers when something changed, or after a while with the same.
            while let (Some(ui), Some(d)) = (home.upgrade(), weak.upgrade()) {
                let Some(core) = ui.engine.as_ref().map(|e| Arc::clone(&e.core)) else {
                    let known = crate::demo::groups::reminder(&ui.model.borrow(), &d.msg_id);
                    return ui.draw_reminder(&d, known);
                };
                let (conv_id, msg_id) = (d.conv_id.clone(), d.msg_id.clone());
                // Nothing of the window is held while the core waits.
                drop((ui, d));
                let command = Command::ReminderWatch { conv_id, msg_id, signature: signature.clone() };
                let found = match core.request(command).await {
                    Some(OpResult::ReminderSnapshot(found)) => found,
                    _ => None,
                };
                let (Some(ui), Some(d)) = (home.upgrade(), weak.upgrade()) else { return };
                if let Some(found) = found {
                    signature.clone_from(&found.sig);
                    misses = 0;
                    ui.draw_reminder(&d, found);
                    continue;
                }
                misses += 1;
                if misses >= 3 {
                    if d.drawn.borrow().is_none() {
                        clear(&d.body);
                        d.body.append(&wrapped("Không tải được chi tiết nhắc hẹn lúc này.", &["dim"]));
                    }
                    return;
                }
                drop((ui, d));
                glib::timeout_future(Duration::from_secs(4)).await;
            }
        });
    }

    fn draw_reminder(self: &Rc<Self>, d: &Rc<Details>, s: ReminderSnapshotData) {
        if d.drawn.borrow().as_ref() == Some(&s) {
            return;
        }
        clear(&d.body);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        if let Some(at) = s.start_ms.and_then(rows::local) {
            let leaf = column(0);
            leaf.add_css_class("calendar-leaf");
            leaf.set_valign(gtk::Align::Start);
            for (text, class) in [(format!("Tháng {}", at.month()), "month"), (at.day_of_month().to_string(), "number")]
            {
                let label = gtk::Label::builder().label(text).css_classes([class]).build();
                leaf.append(&label);
            }
            top.append(&leaf);
        }
        let text = column(3);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = wrapped(if s.title.is_empty() { "Nhắc hẹn" } else { &s.title }, &["big-name"]);
        if s.deleted {
            title.add_css_class("struck");
        }
        text.append(&title);
        if let Some(at) = s.start_ms {
            text.append(&wrapped(&long_time(at), &["dim"]));
        }
        if !s.repeat_label.is_empty() {
            text.append(&wrapped(&s.repeat_label, &["small", "dim"]));
        }
        top.append(&text);
        d.body.append(&top);
        let of_group = s.is_group && !s.only_me;
        if s.only_me {
            d.body.append(&rows::label("Chỉ bạn nhìn thấy", &["small", "dim"]));
        } else if !s.creator_name.is_empty() {
            d.body.append(&wrapped(&format!("{} tạo nhắc hẹn", s.creator_name), &["small", "dim"]));
        }
        if let Some(summary) = answers(&s).filter(|_| of_group) {
            let who =
                gtk::Button::builder().label(&summary).css_classes(["poll-link"]).halign(gtk::Align::Start).build();
            who.set_sensitive(!s.deleted);
            let (conv_id, msg_id) = (d.conv_id.clone(), d.msg_id.clone());
            self.on_click(&who, move |ui| ui.open_responders(conv_id.clone(), msg_id.clone()));
            d.body.append(&who);
        }
        if s.deleted {
            d.body.append(&rows::label("Nhắc hẹn đã bị xoá", &["danger"]));
        } else if of_group && s.mine.is_empty() && s.can_rsvp {
            let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
            for (text, class, accept) in [("Từ chối", "", false), ("Tham gia", "suggested-action", true)] {
                let answer = button(text, class);
                let weak = Rc::downgrade(d);
                self.on_click(&answer, move |ui| {
                    weak.upgrade().into_iter().for_each(|d| ui.answer_reminder(&d, accept));
                });
                buttons.append(&answer);
            }
            d.body.append(&buttons);
        } else if of_group && !s.mine.is_empty() {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let mine = if s.mine == "accept" { "Tham gia" } else { "Từ chối" };
            let text = rows::label(&format!("Bạn xác nhận: {mine}"), &[]);
            text.set_hexpand(true);
            line.append(&text);
            let mut items = Vec::new();
            for (title, accept) in [("Tham gia", true), ("Từ chối", false)] {
                let weak = Rc::downgrade(d);
                let mut entry = item(title, move |ui: &Rc<Self>| {
                    weak.upgrade().into_iter().for_each(|d| ui.answer_reminder(&d, accept));
                });
                entry.checked = Some((s.mine == "accept") == accept);
                items.push(entry);
            }
            if s.can_rsvp {
                line.append(&self.menu(&gtk::Label::new(Some("Thay đổi")), "Thay đổi", items));
            }
            d.body.append(&line);
        }
        d.drawn.replace(Some(s));
    }

    fn answer_reminder(self: &Rc<Self>, d: &Rc<Details>, accept: bool) {
        let (ui, d) = (Rc::clone(self), Rc::clone(d));
        glib::spawn_future_local(async move {
            d.body.set_sensitive(false);
            d.error.set_visible(false);
            let (conv_id, msg_id) = (d.conv_id.clone(), d.msg_id.clone());
            let command = Command::RespondReminder { conv_id, msg_id, accept };
            let (ok, text, new) = match &ui.engine {
                Some(engine) => match engine.core.request(command).await {
                    Some(OpResult::RespondReminder(r)) => (r.ok, r.text, r.snapshot),
                    _ => (false, String::new(), None),
                },
                None => {
                    ui.run(command).await;
                    let now = crate::demo::groups::reminder(&ui.model.borrow(), &d.msg_id);
                    (true, String::new(), Some(now))
                }
            };
            d.body.set_sensitive(true);
            if !ok {
                d.error.set_label(if text.is_empty() { "Có lỗi xảy ra. Vui lòng thử lại." } else { &text });
                d.error.set_visible(true);
            }
            if let Some(new) = new.filter(|_| d.dialog.upgrade().is_some()) {
                ui.draw_reminder(&d, new);
            }
        });
    }

    fn open_responders(self: &Rc<Self>, conv_id: String, msg_id: String) {
        let content = page();
        let body = column(10);
        content.append(&body);
        let dialog = Self::sheet("Danh sách tham gia", 380, 440, &content);
        dialog.present(Some(&self.window));
        self.load_responders(&body, conv_id, msg_id);
    }

    fn load_responders(self: &Rc<Self>, body: &gtk::Box, conv_id: String, msg_id: String) {
        clear(body);
        body.append(&waiting());
        let (ui, body) = (Rc::clone(self), body.clone());
        glib::spawn_future_local(async move {
            let command = Command::ReminderResponders { conv_id: conv_id.clone(), msg_id: msg_id.clone() };
            let found = match &ui.engine {
                Some(engine) => match engine.core.request(command).await {
                    Some(OpResult::ReminderResponders(found)) => found,
                    _ => None,
                },
                None => Some(crate::demo::groups::responders(&ui.model.borrow(), &msg_id)),
            };
            clear(&body);
            if let Some(found) = found {
                return ui.draw_responders(&body, &found);
            }
            body.append(&rows::label("Có lỗi xảy ra", &["dim"]));
            let again = button("Thử lại", "");
            again.set_halign(gtk::Align::Start);
            let weak = body.downgrade();
            ui.on_click(&again, move |ui| {
                weak.upgrade().into_iter().for_each(|b| ui.load_responders(&b, conv_id.clone(), msg_id.clone()));
            });
            body.append(&again);
        });
    }

    fn draw_responders(self: &Rc<Self>, body: &gtk::Box, all: &ReminderRespondersData) {
        let stack = gtk::Stack::builder().vexpand(true).build();
        let tabs = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).build();
        let list = |people: &[ReminderResponderPerson], more: i64, empty: &str| {
            let out = column(10);
            if people.is_empty() {
                out.append(&rows::label(empty, &["dim"]));
            }
            for person in people {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                line.append(&rows::avatar(person.avatar.as_deref(), &person.name, 30, &self.images));
                line.append(&rows::label(&person.name, &[]));
                if person.is_me {
                    line.append(&rows::label("Bạn", &["small", "dim"]));
                }
                out.append(&line);
            }
            if more > 0 {
                out.append(&rows::label(&format!("và {more} người khác"), &["small", "dim"]));
            }
            gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&out).build()
        };
        let mut first: Option<gtk::ToggleButton> = None;
        for (name, title, total, page) in [
            ("yes", "Tham gia", all.accept_total, list(&all.accept, all.accept_more, "Chưa có ai tham gia.")),
            ("no", "Từ chối", all.reject_total, list(&all.reject, all.reject_more, "Chưa có ai từ chối.")),
        ] {
            stack.add_named(&page, Some(name));
            let tab = gtk::ToggleButton::builder().label(format!("{title} {total}")).build();
            tab.set_group(first.as_ref());
            tab.set_active(first.is_none());
            let weak = stack.downgrade();
            tab.connect_toggled(move |tab| {
                if let Some(stack) = weak.upgrade().filter(|_| tab.is_active()) {
                    stack.set_visible_child_name(name);
                }
            });
            tabs.append(&tab);
            first.get_or_insert(tab);
        }
        body.append(&tabs);
        body.append(&stack);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_no_seconds_and_tomorrow_is_at_nine() {
        let now = glib::DateTime::from_utc(2026, 12, 31, 22, 40, 33.0).unwrap();
        let text = |chip| {
            let at = glib::DateTime::from_unix_utc(time_of(chip, &now) / 1000).unwrap();
            at.format("%Y-%m-%d %H:%M:%S").unwrap().to_string()
        };
        assert_eq!([0, 1, 2].map(text), ["2026-12-31 22:55:00", "2026-12-31 23:10:00", "2027-01-01 09:00:00"]);
    }

    #[test]
    fn a_reminder_needs_a_text_and_a_time_to_come() {
        let info = crate::demo::groups::reminder_info("g1");
        assert!(why_not(&info, "  ", 1_000_000, 0).is_some());
        assert!(why_not(&info, "Họp", 1_000_000, 1_050_000).is_none());
        assert_eq!(why_not(&info, "Họp", 1_000_000, 1_060_000), Some("Vui lòng chọn thời gian tương lai"));
        assert_eq!(why_not(&info, &"a".repeat(3000), 1_000_000, 0), Some("Bạn đã nhập quá số kí tự cho phép"));
    }
}
