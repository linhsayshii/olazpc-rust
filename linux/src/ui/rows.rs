//! One message row, and the small widgets of all rows. A row is used again for the next message (`kept.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use olaz_core::conversations::message_preview_label;
use olaz_wire::{ChatMessage, Kind, Status};

use super::cards;
use super::hug::Hug;
use super::images::Images;
use super::kept::{Kept, column, row, set_class};
use crate::download::Received;
use crate::model::{MessageRow, is_bubble};

#[derive(Clone)]
pub struct Paint {
    pub dark: bool,
    pub images: Rc<Images>,
    /// For what a widget of a row does when it is clicked.
    pub ui: std::rc::Weak<super::Ui>,
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(classes.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>())
        .xalign(0.0)
        .build()
}

pub fn avatar(url: Option<&str>, name: &str, size: i32, images: &Rc<Images>) -> adw::Avatar {
    let face = Face::new(size);
    face.show(url, name, images);
    face.view
}

// MARK: Times (local, Vietnamese)

pub fn local(ms: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(ms.div_euclid(1000)).ok()
}

/// Days since year 1 in local time: equal for two moments of one day.
pub fn day_number(ms: i64) -> i64 {
    local(ms).map_or(0, |d| i64::from(d.year()) * 400 + i64::from(d.day_of_year()))
}

pub(super) fn clock(ms: i64) -> String {
    local(ms).and_then(|d| d.format("%H:%M").ok()).map(Into::into).unwrap_or_default()
}

/// Whole days from the day of `ms` to today; negative for the future.
fn days_ago(d: &glib::DateTime, now: &glib::DateTime) -> i64 {
    let midnight =
        |t: &glib::DateTime| glib::DateTime::from_local(t.year(), t.month(), t.day_of_month(), 12, 0, 0.0).ok();
    match (midnight(d), midnight(now)) {
        (Some(a), Some(b)) => (b.to_unix() - a.to_unix() + 43_200).div_euclid(86_400),
        _ => 0,
    }
}

const WEEKDAYS: [(&str, &str); 7] = [
    ("T2", "Thứ Hai"),
    ("T3", "Thứ Ba"),
    ("T4", "Thứ Tư"),
    ("T5", "Thứ Năm"),
    ("T6", "Thứ Sáu"),
    ("T7", "Thứ Bảy"),
    ("CN", "Chủ Nhật"),
];

/// "T2" and "Thứ Hai".
pub fn weekday(d: &glib::DateTime) -> (&'static str, &'static str) {
    WEEKDAYS.get(usize::try_from(d.day_of_week() - 1).unwrap_or(0)).copied().unwrap_or(WEEKDAYS[0])
}

/// List time: today "HH:mm", then "Hôm qua", "T2…CN" within the week, otherwise "dd/MM".
pub fn list_time(ms: i64, now: &glib::DateTime) -> String {
    let Some(d) = local(ms) else { return String::new() };
    match days_ago(&d, now) {
        0 => clock(ms),
        1 => "Hôm qua".to_owned(),
        2..=6 => weekday(&d).0.to_owned(),
        _ => format!("{:02}/{:02}", d.day_of_month(), d.month()),
    }
}

/// The line of the conversation list, for a kind that has no look of its own.
pub fn plain(m: &ChatMessage) -> gtk::Widget {
    let line = label(&message_preview_label(m), &[]);
    line.set_wrap(true);
    line.set_max_width_chars(58);
    line.set_width_chars(8);
    line.upcast()
}

pub(super) fn day_title(ms: i64, now: &glib::DateTime) -> String {
    let Some(d) = local(ms) else { return String::new() };
    match days_ago(&d, now) {
        0 => "Hôm nay".to_owned(),
        1 => "Hôm qua".to_owned(),
        _ if d.year() == now.year() => format!("{}, {:02}/{:02}", weekday(&d).1, d.day_of_month(), d.month()),
        _ => format!("{:02}/{:02}/{}", d.day_of_month(), d.month(), d.year()),
    }
}

// MARK: Conversation list

pub fn unread_badge(count: i64, muted: bool) -> gtk::Label {
    let badge = gtk::Label::builder().css_classes(["badge"]).valign(gtk::Align::Center).build();
    count_unread(&badge, count, muted);
    badge
}

pub fn count_unread(badge: &gtk::Label, count: i64, muted: bool) {
    badge.set_label(&if count > 99 { "99+".to_owned() } else { count.to_string() });
    set_class(badge, "muted", muted);
    badge.set_tooltip_text(Some(&format!("{count} tin chưa đọc")));
}

pub fn size_text(bytes: i64) -> String {
    glib::format_size(u64::try_from(bytes).unwrap_or(0)).into()
}

/// A received file, and what a click on it does.
pub fn file_card(name: &str, size: i64, received: Option<&Received>) -> (gtk::Widget, &'static str) {
    let (icon, state, tip) = match received {
        None => ("folder-download-symbolic", None, "Tải về"),
        Some(Received::Loading) => ("folder-download-symbolic", Some("Đang tải…"), "Đang tải…"),
        Some(Received::Saved(_)) => ("text-x-generic-symbolic", Some("Đã tải về"), "Mở thư mục chứa tệp"),
    };
    let size = size_text(size);
    let detail = state.map_or_else(|| size.clone(), |s| format!("{size} · {s}"));
    (card(icon, name, &detail), tip)
}

/// Icon tile, title and a line under it: files, calls, links.
pub fn card(icon: &str, title: &str, detail: &str) -> gtk::Widget {
    let out = row(10);
    let tile = gtk::Image::from_icon_name(icon);
    tile.add_css_class("file-icon");
    tile.set_pixel_size(18);
    tile.set_valign(gtk::Align::Center);
    out.append(&tile);
    let text = column(1);
    text.set_valign(gtk::Align::Center);
    for (value, class) in [(title, "name"), (detail, "status")] {
        if !value.is_empty() {
            let line = label(value, &[class]);
            line.set_ellipsize(pango::EllipsizeMode::Middle);
            line.set_max_width_chars(34);
            text.append(&line);
        }
    }
    out.append(&text);
    out.upcast()
}

/// Makes `content` a button that opens this message.
pub(super) fn opens(m: &ChatMessage, content: &gtk::Widget, tip: &str) -> gtk::Widget {
    let out =
        gtk::Button::builder().child(content).css_classes(["bare"]).tooltip_text(tip).focus_on_click(false).build();
    out.set_action_target_value(Some(&m.id.to_variant()));
    out.set_action_name(Some("win.open-message"));
    out.upcast()
}

pub(super) fn duration(seconds: i64) -> String {
    format!("{}:{:02}", seconds.max(0) / 60, seconds.max(0) % 60)
}

fn status_text(r: &MessageRow) -> &'static str {
    // A receipt says more than a message that was sent.
    let sent = matches!(r.message.status, Status::Sent | Status::Delivered);
    match r.extra.read.filter(|_| sent).unwrap_or(r.message.status) {
        Status::Sending => "Đang gửi",
        Status::Sent => "Đã gửi",
        Status::Delivered => "Đã nhận",
        Status::Seen => "Đã xem",
        Status::Failed if r.extra.cancelled => "Đã hủy",
        Status::Failed => "Gửi thất bại",
    }
}

pub(super) fn quote(m: &ChatMessage) -> Option<gtk::Widget> {
    let q = m.quote.as_ref()?;
    let out = column(0);
    out.add_css_class("quote");
    out.append(&label(&q.sender_name, &["who"]));
    let what = label(&q.text, &["what"]);
    what.set_ellipsize(pango::EllipsizeMode::End);
    what.set_max_width_chars(40);
    what.set_single_line_mode(true);
    out.append(&what);
    let button = gtk::Button::builder()
        .child(&out)
        .css_classes(["bare"])
        .tooltip_text("Xem tin nhắn gốc")
        .focus_on_click(false)
        .build();
    button.set_action_target_value(Some(&m.id.to_variant()));
    button.set_action_name(Some("win.quoted"));
    Some(button.upcast())
}

/// "Tự xóa sau 3 giờ"; drawn again when the row is, at the latest with the next message.
fn lifetime(m: &ChatMessage) -> Option<String> {
    let left = (m.date_ms + m.ttl_ms - crate::now_ms()).max(0) / 1000;
    let left = match left {
        86_400.. => format!("{} ngày", left / 86_400),
        3_600.. => format!("{} giờ", left / 3_600),
        60.. => format!("{} phút", left / 60),
        _ => format!("{} giây", left.max(1)),
    };
    (m.ttl_ms > 0).then(|| format!("Tự xóa sau {left}"))
}

/// A small icon and a word, over or under a bubble.
fn remark(icon: &str, text: &str, classes: &[&str]) -> gtk::Box {
    let out = row(4);
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(12);
    out.append(&image);
    out.append(&label(text, &[]));
    classes.iter().for_each(|c| out.add_css_class(c));
    out.set_margin_start(9);
    out.set_margin_end(9);
    out
}

/// Makes a sender's face or name a button that opens the profile; whose, the row says.
fn profile(content: &impl IsA<gtk::Widget>) -> gtk::Button {
    let out = gtk::Button::builder().child(content).css_classes(["bare"]).focus_on_click(false).build();
    out.set_tooltip_text(Some("Xem trang cá nhân"));
    out
}

/// A face that can become another's.
pub(super) struct Face {
    pub(super) view: adw::Avatar,
    url: Rc<RefCell<String>>,
}

impl Face {
    pub(super) fn new(size: i32) -> Self {
        Self { view: adw::Avatar::new(size, None, true), url: Rc::default() }
    }

    pub(super) fn show(&self, url: Option<&str>, name: &str, images: &Rc<Images>) {
        self.view.set_text(Some(name));
        let url = url.unwrap_or_default();
        if self.url.replace(url.to_owned()) != url {
            self.view.set_custom_image(gdk::Paintable::NONE);
        }
        if url.is_empty() || self.view.custom_image().is_some() {
            return;
        }
        let (view, now, wanted) = (self.view.downgrade(), Rc::clone(&self.url), url.to_owned());
        images.load(url, (self.view.size(), self.view.size()), move |picture| {
            // By now it can be someone else's.
            if let Some(view) = view.upgrade().filter(|_| *now.borrow() == wanted) {
                view.set_custom_image(Some(picture));
            }
        });
    }
}

/// What every message row has. What only some have is built for each message and put between these.
struct Row {
    day: gtk::Label,
    /// The check mark of a selection and the line beside it.
    whole: gtk::Box,
    check: gtk::Image,
    side: Hug,
    line: gtk::Box,
    face: Face,
    face_button: gtk::Button,
    /// In the place of the face, over the last message of a run.
    gap: gtk::Box,
    inside: Hug,
    stack: gtk::Box,
    sender: gtk::Label,
    sender_button: gtk::Button,
    words: cards::Words,
    words_over: gtk::Overlay,
    words_side: Hug,
    /// Whose profile the face and the name open.
    who: RefCell<String>,
    /// The widgets of this message only: under `parent`, or laid over the text.
    own: RefCell<Vec<gtk::Widget>>,
}

impl Row {
    fn new(out: &Kept, paint: &Paint) -> Self {
        out.set_orientation(gtk::Orientation::Vertical);
        // How a click finds its message while several are chosen.
        out.add_css_class("message");
        let day = label("", &["day"]);
        day.set_halign(gtk::Align::Center);
        day.set_margin_top(14);
        day.set_margin_bottom(6);
        out.append(&day);

        let line = row(6);
        let face = Face::new(28);
        let face_button = profile(&face.view);
        face_button.set_valign(gtk::Align::End);
        line.append(&face_button);
        let gap = row(0);
        gap.set_size_request(28, 1);
        line.append(&gap);
        let stack = column(2);
        let sender = label("", &["sender", "dim"]);
        let sender_button = profile(&sender);
        sender_button.set_halign(gtk::Align::Start);
        sender_button.set_margin_start(17);
        stack.append(&sender_button);
        let words = cards::Words::new(paint);
        let words_over = gtk::Overlay::builder().child(&words.bubble).build();
        let words_side = Hug::new(&words_over, 0.0);
        stack.append(&words_side);
        let inside = Hug::new(&stack, 0.0);
        line.append(&inside);
        let side = Hug::new(&line, 0.0);
        side.set_hexpand(true);

        let whole = row(0);
        let check = gtk::Image::builder().pixel_size(12).valign(gtk::Align::Center).css_classes(["check"]).build();
        whole.append(&check);
        whole.append(&side);
        out.append(&whole);
        Self {
            day,
            whole,
            check,
            side,
            line,
            face,
            face_button,
            gap,
            inside,
            stack,
            sender,
            sender_button,
            words,
            words_over,
            words_side,
            who: RefCell::default(),
            own: RefCell::default(),
        }
    }

    fn show(&self, out: &Kept, r: &MessageRow, paint: &Paint) {
        let m = &r.message;
        for old in self.own.take() {
            match old.parent().and_downcast::<gtk::Overlay>() {
                Some(over) => over.remove_overlay(&old),
                None => old.unparent(),
            }
        }
        out.set_id(&m.id);
        set_class(out, "highlighted", r.highlighted);
        let now = glib::DateTime::now_local().ok().filter(|_| r.new_day);
        self.day.set_visible(now.is_some());
        if let Some(now) = now {
            self.day.set_label(&format!("{}  {}", day_title(m.date_ms, &now), clock(m.date_ms)));
        }
        let bubble = is_bubble(m);
        self.whole.set_visible(bubble);
        let chosen = r.extra.selected.filter(|_| bubble);
        set_class(out, "chosen", chosen == Some(true));
        if !bubble {
            let centre = cards::centre(r, paint);
            centre.set_margin_top(6);
            centre.set_margin_bottom(6);
            out.append(&centre);
            return self.own.borrow_mut().push(centre);
        }

        self.check.set_visible(chosen.is_some() && cards::selectable(m));
        if let Some(chosen) = chosen {
            self.check.set_icon_name(chosen.then_some("object-select-symbolic"));
            set_class(&self.check, "on", chosen);
        }
        let at = if m.is_mine { 1.0 } else { 0.0 };
        for side in [&self.side, &self.inside, &self.words_side] {
            side.set_at(at);
        }
        self.line.set_margin_top(if r.first { 8 } else { 2 });
        self.line.set_margin_start(if m.is_mine { 100 } else { 14 });
        self.line.set_margin_end(if m.is_mine { 14 } else { 100 });
        let theirs = r.is_group && !m.is_mine;
        self.face_button.set_visible(theirs && r.last);
        self.gap.set_visible(theirs && !r.last);
        self.sender_button.set_visible(theirs && r.first);
        if theirs && r.last {
            self.face.show(m.sender_avatar.as_deref(), &m.sender_name, &paint.images);
        }
        if theirs && r.first {
            self.sender.set_label(&m.sender_name);
        }
        if theirs && self.who.replace(m.sender_id.clone()) != m.sender_id {
            for button in [&self.face_button, &self.sender_button] {
                button.set_action_target_value(Some(&m.sender_id.to_variant()));
                button.set_action_name(Some("win.person"));
            }
        }

        let mut own = Vec::new();
        let mut after: gtk::Widget = self.sender_button.clone().upcast();
        let mut add = |widget: Hug| {
            self.stack.insert_child_after(&widget, Some(&after));
            after = widget.clone().upcast();
            own.push(widget.upcast());
        };
        if m.urgency > 0 {
            let (icon, text, class) = if m.urgency == 2 {
                ("dialog-warning-symbolic", "Khẩn cấp", "urgent")
            } else {
                ("mail-mark-important-symbolic", "Quan trọng", "important")
            };
            add(Hug::new(&remark(icon, text, &["small", class]), at));
        }
        let text = m.kind == Kind::Text;
        self.words_side.set_visible(text);
        let starred = m.menu.starred && m.kind != Kind::Recalled;
        let marked = starred || !m.reactions.is_empty();
        let mut marks = Vec::new();
        if text {
            self.words.show(r, paint);
            self.words.bubble.set_margin_top(if marked { 11 } else { 0 });
            if marked {
                marks = mark(&self.words_over, m, starred);
            }
        } else {
            let body = cards::body(r, paint);
            body.add_css_class("message-body");
            if marked {
                body.set_margin_top(11);
                let over = gtk::Overlay::builder().child(&body).build();
                mark(&over, m, starred);
                add(Hug::new(&over, at));
            } else {
                add(Hug::new(&body, at));
            }
        }
        // The text stands behind what is over it.
        if text {
            self.stack.reorder_child_after(&self.words_side, Some(&after));
            after = self.words_side.clone().upcast();
        }
        let mut add = |widget: Hug| {
            self.stack.insert_child_after(&widget, Some(&after));
            after = widget.clone().upcast();
            own.push(widget.upcast());
        };
        if let Some(left) = lifetime(m) {
            add(Hug::new(&remark("alarm-symbolic", &left, &["status", "dim"]), at));
        }
        if r.shows_status || (m.is_mine && m.status == Status::Failed) {
            add(Hug::new(&foot(r, paint), at));
        }
        own.append(&mut marks);
        self.own.replace(own);
    }
}

/// Reactions and the star: on the upper corners, half over the bubble.
fn mark(over: &gtk::Overlay, m: &ChatMessage, starred: bool) -> Vec<gtk::Widget> {
    let (inside, outside) =
        if m.is_mine { (gtk::Align::Start, gtk::Align::End) } else { (gtk::Align::End, gtk::Align::Start) };
    let mut out = Vec::new();
    if !m.reactions.is_empty() {
        let chips = cards::chips(m);
        chips.set_halign(inside);
        chips.set_valign(gtk::Align::Start);
        over.add_overlay(&chips);
        // A short bubble grows to hold its chips.
        over.set_measure_overlay(&chips, true);
        out.push(chips.upcast());
    }
    if starred {
        let star = gtk::Image::from_icon_name("starred-symbolic");
        star.set_pixel_size(11);
        star.add_css_class("star");
        star.set_halign(outside);
        star.set_valign(gtk::Align::Start);
        star.set_margin_top(5);
        star.set_tooltip_text(Some("Đã đánh dấu"));
        over.add_overlay(&star);
        out.push(star.upcast());
    }
    out
}

/// "Đã xem", or the faces of who has.
fn foot(r: &MessageRow, paint: &Paint) -> gtk::Box {
    let m = &r.message;
    let status: gtk::Widget = if r.extra.seen.is_empty() {
        let failed = m.status == Status::Failed && !r.extra.cancelled;
        label(status_text(r), &["status", if failed { "error" } else { "dim" }]).upcast()
    } else {
        cards::faces(&r.extra.seen, &m.id, paint)
    };
    let foot = row(4);
    if m.is_e2ee {
        let lock = gtk::Image::from_icon_name("system-lock-screen-symbolic");
        lock.set_pixel_size(10);
        lock.add_css_class("dim");
        lock.set_tooltip_text(Some("Mã hóa đầu cuối"));
        foot.append(&lock);
    }
    foot.append(&status);
    foot.set_margin_end(9);
    foot
}

/// `old`: the widget this row of the list had until now.
pub fn message(r: &MessageRow, paint: &Paint, old: Option<gtk::Widget>) -> gtk::Widget {
    let (out, parts) = Kept::or_new(old, |out| Row::new(out, paint));
    parts.show(&out, r, paint);
    out.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_says_how_long_it_stays() {
        let mut m = crate::demo::message("c", "1", ("2", "An"), crate::now_ms(), "x");
        assert_eq!(lifetime(&m), None);
        m.ttl_ms = 86_400_000 + 60_000;
        assert_eq!(lifetime(&m).as_deref(), Some("Tự xóa sau 1 ngày"));
        m.ttl_ms = 3 * 3_600_000 + 60_000;
        assert_eq!(lifetime(&m).as_deref(), Some("Tự xóa sau 3 giờ"));
        m.date_ms = 0;
        assert_eq!(lifetime(&m).as_deref(), Some("Tự xóa sau 1 giây"));
    }
}
