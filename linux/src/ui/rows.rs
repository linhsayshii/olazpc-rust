//! One conversation row, one pinned tile, one message row: plain functions from data to widgets.
//!
//! shortcut: a row is built again every time the list binds it; reuse widgets if `--bench-scroll` ever shows dropped frames.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};
use olaz_core::conversations::{ConversationSummary, message_preview_label};
use olaz_wire::{ChatMessage, Kind, Status};

use super::cards;
use super::hug::Hug;
use super::images::Images;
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

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn avatar(url: Option<&str>, name: &str, size: i32, images: &Rc<Images>) -> adw::Avatar {
    let view = adw::Avatar::new(size, Some(name), true);
    if let Some(url) = url.filter(|u| !u.is_empty()) {
        let weak = view.downgrade();
        images.load(url, move |picture| {
            if let Some(view) = weak.upgrade() {
                view.set_custom_image(Some(picture));
            }
        });
    }
    view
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

fn weekday(d: &glib::DateTime) -> (&'static str, &'static str) {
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
    let text = if count > 99 { "99+".to_owned() } else { count.to_string() };
    let badge = gtk::Label::builder().label(text).css_classes(["badge"]).valign(gtk::Align::Center).build();
    if muted {
        badge.add_css_class("muted");
    }
    badge.set_tooltip_text(Some(&format!("{count} tin chưa đọc")));
    badge
}

pub struct ConversationExtrasOfRow {
    pub pinned: bool,
    pub muted: bool,
    pub typing: Option<String>,
}

pub fn conversation(c: &ConversationSummary, extra: &ConversationExtrasOfRow, paint: &Paint) -> gtk::Widget {
    let out = row(10);
    out.add_css_class("conv");
    if c.unread > 0 {
        out.add_css_class("unread");
    }
    let avatar = avatar(c.avatar.as_deref(), &c.name, 44, &paint.images);
    avatar.set_valign(gtk::Align::Center);
    let face = gtk::Overlay::builder().child(&avatar).valign(gtk::Align::Center).build();
    if c.is_group {
        let badge = gtk::Image::from_icon_name("system-users-symbolic");
        badge.set_pixel_size(10);
        badge.add_css_class("group-badge");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::End);
        badge.set_tooltip_text(Some("Nhóm"));
        face.add_overlay(&badge);
    }
    out.append(&face);

    let text = column(1);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let top = row(4);
    let name = label(&c.name, &["name"]);
    name.set_ellipsize(pango::EllipsizeMode::End);
    top.append(&name);
    if extra.muted {
        let icon = gtk::Image::from_icon_name("notifications-disabled-symbolic");
        icon.set_pixel_size(12);
        icon.add_css_class("dim");
        icon.set_tooltip_text(Some("Đã tắt thông báo"));
        top.append(&icon);
    }
    let time = c.preview.as_ref().and_then(|p| p.date_ms).zip(glib::DateTime::now_local().ok());
    let time = label(&time.map(|(ms, now)| list_time(ms, &now)).unwrap_or_default(), &["time", "dim"]);
    time.set_hexpand(true);
    time.set_halign(gtk::Align::End);
    top.append(&time);
    text.append(&top);

    let bottom = row(6);
    let preview = match (&extra.typing, &c.preview) {
        (Some(who), _) => label(who, &["preview", "typing"]),
        (None, Some(p)) if p.from_me => label(&format!("Bạn: {}", p.text), &["preview", "dim"]),
        (None, Some(p)) => label(&p.text, &["preview", "dim"]),
        (None, None) => label("", &["preview"]),
    };
    preview.set_ellipsize(pango::EllipsizeMode::End);
    preview.set_wrap(true);
    preview.set_wrap_mode(pango::WrapMode::WordChar);
    preview.set_lines(2);
    preview.set_hexpand(true);
    bottom.append(&preview);
    if c.unread > 0 {
        bottom.append(&unread_badge(c.unread, extra.muted));
    } else if extra.pinned {
        let pin = gtk::Image::from_icon_name("view-pin-symbolic");
        pin.set_pixel_size(13);
        pin.add_css_class("dim");
        pin.set_tooltip_text(Some("Đã ghim"));
        bottom.append(&pin);
    }
    text.append(&bottom);
    out.append(&text);
    out.upcast()
}

/// A pinned chat above the list: a person's given name (the last word), a group's full name.
pub fn tile(c: &ConversationSummary, paint: &Paint) -> gtk::Widget {
    let out = column(4);
    out.add_css_class("tile");
    let stack = gtk::Overlay::new();
    stack.set_halign(gtk::Align::Center);
    stack.set_child(Some(&avatar(c.avatar.as_deref(), &c.name, 54, &paint.images)));
    if c.unread > 0 {
        let badge = unread_badge(c.unread, false);
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        stack.add_overlay(&badge);
    }
    out.append(&stack);
    let short = if c.is_group { c.name.as_str() } else { c.name.split_whitespace().last().unwrap_or(&c.name) };
    let name = gtk::Label::builder().label(short).ellipsize(pango::EllipsizeMode::End).max_width_chars(9).build();
    out.append(&name);
    out.set_tooltip_text(Some(&c.name));
    out.upcast()
}

// MARK: Messages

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

/// Makes a sender's face or name a button that opens the profile.
fn profile(content: &impl IsA<gtk::Widget>, m: &ChatMessage) -> gtk::Button {
    let out = gtk::Button::builder().child(content).css_classes(["bare"]).focus_on_click(false).build();
    out.set_tooltip_text(Some("Xem trang cá nhân"));
    out.set_action_target_value(Some(&m.sender_id.to_variant()));
    out.set_action_name(Some("win.person"));
    out
}

pub fn message(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let out = column(0);
    // How a click finds its message while several are chosen.
    out.add_css_class("message");
    out.set_widget_name(&m.id);
    if r.highlighted {
        out.add_css_class("highlighted");
    }
    if r.new_day
        && let Ok(now) = glib::DateTime::now_local()
    {
        let day = label(&format!("{}  {}", day_title(m.date_ms, &now), clock(m.date_ms)), &["day"]);
        day.set_halign(gtk::Align::Center);
        day.set_margin_top(14);
        day.set_margin_bottom(6);
        out.append(&day);
    }
    if !is_bubble(m) {
        let centre = cards::centre(r, paint);
        centre.set_margin_top(6);
        centre.set_margin_bottom(6);
        out.append(&centre);
        return out.upcast();
    }

    let line = row(6);
    line.set_margin_top(if r.first { 8 } else { 2 });
    line.set_margin_start(14);
    line.set_margin_end(14);
    if m.is_mine {
        line.set_margin_start(100);
    } else {
        line.set_margin_end(100);
        if r.is_group {
            if r.last {
                let face = profile(&avatar(m.sender_avatar.as_deref(), &m.sender_name, 28, &paint.images), m);
                face.set_valign(gtk::Align::End);
                line.append(&face);
            } else {
                let gap = row(0);
                gap.set_size_request(28, 1);
                line.append(&gap);
            }
        }
    }
    let stack = column(2);
    let at = if m.is_mine { 1.0 } else { 0.0 };
    if r.is_group && !m.is_mine && r.first {
        let sender = profile(&label(&m.sender_name, &["sender", "dim"]), m);
        sender.set_halign(gtk::Align::Start);
        sender.set_margin_start(17);
        stack.append(&sender);
    }
    if m.urgency > 0 {
        let (icon, text, class) = if m.urgency == 2 {
            ("dialog-warning-symbolic", "Khẩn cấp", "urgent")
        } else {
            ("mail-mark-important-symbolic", "Quan trọng", "important")
        };
        stack.append(&Hug::new(&remark(icon, text, &["small", class]), at));
    }
    let body = cards::body(r, paint);
    body.add_css_class("message-body");
    let starred = m.menu.starred && m.kind != Kind::Recalled;
    if m.reactions.is_empty() && !starred {
        stack.append(&Hug::new(&body, at));
    } else {
        // On the upper corners, half over the bubble.
        let (inside, outside) =
            if m.is_mine { (gtk::Align::Start, gtk::Align::End) } else { (gtk::Align::End, gtk::Align::Start) };
        body.set_margin_top(11);
        let over = gtk::Overlay::builder().child(&body).build();
        if !m.reactions.is_empty() {
            let chips = cards::chips(m);
            chips.set_halign(inside);
            chips.set_valign(gtk::Align::Start);
            over.add_overlay(&chips);
            // A short bubble grows to hold its chips.
            over.set_measure_overlay(&chips, true);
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
        }
        stack.append(&Hug::new(&over, at));
    }
    if let Some(left) = lifetime(m) {
        stack.append(&Hug::new(&remark("alarm-symbolic", &left, &["status", "dim"]), at));
    }
    if r.shows_status || (m.is_mine && m.status == Status::Failed) {
        let status: gtk::Widget = if r.extra.seen.is_empty() {
            let failed = m.status == Status::Failed && !r.extra.cancelled;
            let status = label(status_text(r), &["status", if failed { "error" } else { "dim" }]);
            status.upcast()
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
        stack.append(&Hug::new(&foot, at));
    }
    line.append(&Hug::new(&stack, at));
    let line = Hug::new(&line, at);
    let Some(chosen) = r.extra.selected else {
        out.append(&line);
        return out.upcast();
    };
    let whole = row(0);
    let check = gtk::Image::from_icon_name(if chosen { "object-select-symbolic" } else { "" });
    check.set_pixel_size(12);
    check.set_valign(gtk::Align::Center);
    check.add_css_class("check");
    if chosen {
        check.add_css_class("on");
        out.add_css_class("chosen");
    }
    check.set_visible(cards::selectable(m));
    whole.append(&check);
    line.set_hexpand(true);
    whole.append(&line);
    out.append(&whole);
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
