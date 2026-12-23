//! One conversation row, one pinned tile, one message row: plain functions from data to widgets.
//!
//! shortcut: a row is built again every time the list binds it; reuse widgets if `--bench-scroll` ever shows dropped frames.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use olaz_core::conversations::{ConversationSummary, message_preview_label};
use olaz_wire::{ChatMessage, Kind, Status};

use super::bubble::{Bubble, Shape};
use super::compose::emoticon;
use super::hug::Hug;
use super::images::Images;
use super::style;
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

fn clock(ms: i64) -> String {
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

fn day_title(ms: i64, now: &glib::DateTime) -> String {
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
        (None, Some(p)) if p.from_me => label(&format!("Bạn: {}", emoticon::replacing(&p.text)), &["preview", "dim"]),
        (None, Some(p)) => label(&emoticon::replacing(&p.text), &["preview", "dim"]),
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

/// Pango markup of a text message: links and @mentions. Mention offsets count UTF-16 units, as on the wire.
/// shortcut: rich-text styles (bold, colours, lists) are shown as plain text.
pub fn markup(m: &ChatMessage, link: &str) -> String {
    let mut out = String::with_capacity(m.text.len() + 32);
    let mut mentions: Vec<(i64, i64)> =
        m.mentions.iter().map(|x| (x.pos, x.pos + x.len)).filter(|(a, b)| b > a).collect();
    mentions.sort_unstable();
    let (mut at, mut next, mut open_until) = (0_i64, mentions.into_iter().peekable(), None);
    let mut rest = m.text.as_str();
    while let Some(ch) = rest.chars().next() {
        if open_until.is_some_and(|end| at >= end) {
            out.push_str("</span>");
            open_until = None;
        }
        if open_until.is_none() {
            while next.peek().is_some_and(|(start, _)| *start < at) {
                next.next();
            }
            if let Some((_, end)) = next.next_if(|(start, _)| *start == at) {
                out.push_str(&format!("<span foreground=\"{link}\" weight=\"600\">"));
                open_until = Some(end);
            } else if rest.starts_with("https://") || rest.starts_with("http://") {
                let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let url = rest[..len].trim_end_matches(['.', ',', ')', '!', '?', ';', ':']);
                let safe = glib::markup_escape_text(url);
                out.push_str(&format!(
                    "<a href=\"{safe}\"><span foreground=\"{link}\" underline=\"single\">{safe}</span></a>"
                ));
                at += i64::try_from(url.encode_utf16().count()).unwrap_or(0);
                rest = &rest[url.len()..];
                continue;
            }
        }
        out.push_str(&glib::markup_escape_text(ch.encode_utf8(&mut [0; 4])));
        at += i64::try_from(ch.len_utf16()).unwrap_or(1);
        rest = &rest[ch.len_utf8()..];
    }
    if open_until.is_some() {
        out.push_str("</span>");
    }
    out
}

fn text_label(m: &ChatMessage, paint: &Paint) -> gtk::Label {
    let view = gtk::Label::builder()
        .use_markup(true)
        .label(markup(&emoticon::dressed(m), style::link(m.is_mine, paint.dark)))
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .max_width_chars(58)
        .xalign(0.0)
        .selectable(true)
        .build();
    // Without a floor GTK lays the text out one letter per line to find the smallest width, ten times the cost of all
    // the rest of a row. Half the letters, so a short text gets no wider.
    view.set_width_chars(i32::try_from(m.text.chars().count() / 2).map_or(16, |n| n.min(16)));
    // A label that can be selected takes the keyboard focus on click and would steal it from the composer's Tab order.
    view.set_focusable(false);
    view
}

pub fn size_text(bytes: i64) -> String {
    glib::format_size(u64::try_from(bytes).unwrap_or(0)).into()
}

/// The Mac's largest photo in a chat.
const PHOTO: (f64, f64) = (280.0, 340.0);

/// `size` in pixels as the message gives it, 0 when unknown; `limit` is the largest frame.
fn picture(url: &str, size: (i64, i64), limit: (f64, f64), paint: &Paint) -> gtk::Widget {
    let (w, h) = if size.0 > 0 && size.1 > 0 { (size.0 as f64, size.1 as f64) } else { (240.0, 180.0) };
    let scale = (limit.0 / w).min(limit.1 / h).min(1.5);
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    #[expect(clippy::cast_possible_truncation, reason = "bounded by `limit`")]
    let (w, h) = ((w * scale).max(80.0) as i32, (h * scale).max(60.0) as i32);
    view.set_size_request(w, h);
    view.set_overflow(gtk::Overflow::Hidden);
    view.add_css_class("photo-frame");
    let weak = view.downgrade();
    paint.images.load(url, move |texture: &gdk::Texture| {
        if let Some(view) = weak.upgrade() {
            view.set_paintable(Some(texture));
        }
    });
    // The size asked for above is only a floor: a loaded picture wants its own size.
    adw::Clamp::builder().maximum_size(w).tightening_threshold(w).child(&view).build().upcast()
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
fn opens(m: &ChatMessage, content: &gtk::Widget, tip: &str) -> gtk::Widget {
    let out =
        gtk::Button::builder().child(content).css_classes(["bare"]).tooltip_text(tip).focus_on_click(false).build();
    out.set_action_target_value(Some(&m.id.to_variant()));
    out.set_action_name(Some("win.open-message"));
    out.upcast()
}

fn duration(seconds: i64) -> String {
    format!("{}:{:02}", seconds.max(0) / 60, seconds.max(0) % 60)
}

fn status_text(m: &ChatMessage) -> &'static str {
    match m.status {
        Status::Sending => "Đang gửi",
        Status::Sent => "Đã gửi",
        Status::Delivered => "Đã nhận",
        Status::Seen => "Đã xem",
        Status::Failed => "Gửi lỗi",
    }
}

fn quote(m: &ChatMessage) -> Option<gtk::Widget> {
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

/// The line of the conversation list, for a kind that has no look of its own.
pub fn plain(m: &ChatMessage) -> gtk::Widget {
    let line = label(&message_preview_label(m), &[]);
    line.set_wrap(true);
    line.set_max_width_chars(58);
    line.set_width_chars(8);
    line.upcast()
}

/// The bubble (or the bare picture / sticker) of one message.
fn body(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let (radius, joined) = style::BUBBLE;
    let shape = Shape { mine: m.is_mine, first: r.first, last: r.last, tail: true, radius, joined };
    let fill = Some(style::fill(m.is_mine, paint.dark));
    let content: gtk::Widget = match &m.kind {
        Kind::Photo { url: Some(url), width, height } => {
            let photo = picture(url, (*width, *height), PHOTO, paint);
            let photo = opens(m, &photo, "Xem ảnh");
            if m.text.trim().is_empty() {
                photo.set_margin_start(5);
                photo.set_margin_end(5);
                return photo;
            }
            photo
        }
        Kind::Sticker { url: Some(url) } | Kind::Gif { url: Some(url) } => {
            return picture(url, (130, 130), (130.0, 130.0), paint);
        }
        Kind::File { name, size, .. } if let Some(going) = super::compose::uploads::card(m, name, *size, paint) => {
            going
        }
        Kind::File { name, size, .. } => {
            let (file, tip) = file_card(name, *size, r.received.as_ref());
            opens(m, &file, tip)
        }
        Kind::Voice { duration: d, .. } => {
            let detail = if r.received.is_some() { "Đang tải…".to_owned() } else { duration(*d) };
            opens(m, &card("media-playback-start-symbolic", "Tin nhắn thoại", &detail), "Nghe")
        }
        Kind::Video { duration: d, .. } => {
            let detail = if r.received.is_some() { "Đang tải…".to_owned() } else { duration(*d) };
            opens(m, &card("video-x-generic-symbolic", "Video", &detail), "Xem video")
        }
        Kind::Link { title, source, .. } => opens(m, &card("insert-link-symbolic", title, source), "Mở liên kết"),
        Kind::Call { title, detail, missed, .. } => {
            card(if *missed { "call-missed-symbolic" } else { "call-start-symbolic" }, title, detail)
        }
        Kind::Recalled => {
            let text = column(0);
            text.append(&label("Tin nhắn đã được thu hồi", &["dim"]));
            return Bubble::new(Shape { tail: false, ..shape }, None, &text).upcast();
        }
        Kind::Text => text_label(m, paint).upcast(),
        Kind::Poll(_) => super::groups::poll_card(r, paint),
        _ => super::cards::card(r, paint),
    };
    let inner = column(6);
    if let Some(q) = quote(m) {
        inner.append(&q);
    }
    let has_caption = !matches!(m.kind, Kind::Text) && matches!(m.kind, Kind::Photo { .. } | Kind::Link { .. });
    inner.append(&content);
    if has_caption && !m.text.trim().is_empty() {
        inner.append(&text_label(m, paint));
    }
    let bubble = Bubble::new(shape, fill, &inner);
    bubble.set_tooltip_text(Some(&clock(m.date_ms)));
    if m.status == Status::Sending {
        bubble.set_opacity(0.7);
    }
    bubble.upcast()
}

pub fn message(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let out = column(0);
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
        let notice = label(&message_preview_label(m), &["notice"]);
        notice.set_wrap(true);
        notice.set_max_width_chars(60);
        notice.set_justify(gtk::Justification::Center);
        notice.set_margin_top(6);
        notice.set_margin_bottom(6);
        out.append(&Hug::new(&notice, 0.5));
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
                let face = avatar(m.sender_avatar.as_deref(), &m.sender_name, 28, &paint.images);
                face.set_valign(gtk::Align::End);
                if !m.reactions.is_empty() {
                    face.set_margin_bottom(20);
                }
                line.append(&face);
            } else {
                let gap = row(0);
                gap.set_size_request(28, 1);
                line.append(&gap);
            }
        }
    }
    let stack = column(2);
    let (side, at) = if m.is_mine { (gtk::Align::End, 1.0) } else { (gtk::Align::Start, 0.0) };
    if r.is_group && !m.is_mine && r.first {
        let sender = label(&m.sender_name, &["sender", "dim"]);
        sender.set_margin_start(17);
        stack.append(&sender);
    }
    let body = body(r, paint);
    stack.append(&Hug::new(&body, at));
    if !m.reactions.is_empty() {
        let chips = row(4);
        chips.set_halign(side);
        chips.set_margin_start(10);
        chips.set_margin_end(10);
        for reaction in &m.reactions {
            let text = format!("{} {}", reaction.icon.emoji, reaction.count);
            let chip = gtk::Button::builder().label(text).css_classes(["reaction"]).focus_on_click(false).build();
            chip.set_action_target_value(Some(&(m.id.as_str(), reaction.icon.emoji.as_str()).to_variant()));
            chip.set_action_name(Some("win.react"));
            if reaction.includes_me {
                chip.add_css_class("me");
            }
            chip.set_tooltip_text(Some(&reaction.names.join(", ")));
            chips.append(&chip);
        }
        stack.append(&chips);
    }
    if r.shows_status {
        let status = label(status_text(m), &["status", "dim"]);
        status.set_halign(gtk::Align::End);
        status.set_margin_end(9);
        if m.status == Status::Failed {
            status.add_css_class("error");
        }
        stack.append(&status);
    }
    line.append(&Hug::new(&stack, at));
    out.append(&Hug::new(&line, at));
    out.upcast()
}

#[cfg(test)]
mod tests {
    use super::markup;
    use crate::demo::message;
    use olaz_wire::Mention;

    fn mention(pos: i64, len: i64) -> Mention {
        Mention { uid: "2".into(), pos, len, is_all: false }
    }

    #[test]
    fn text_becomes_safe_markup() {
        let mut m = message("c", "1", ("2", "An"), 0, "a < b & <b>đậm</b>");
        assert_eq!(markup(&m, "#00f"), "a &lt; b &amp; &lt;b&gt;đậm&lt;/b&gt;");

        m.text = "xem https://x.example/?a=1&b=\"2\". nhé".into();
        let out = markup(&m, "#00f");
        assert!(out.contains("<a href=\"https://x.example/?a=1&amp;b=&quot;2&quot;\">"), "{out}");
        assert!(
            gtk::pango::parse_markup(
                &out.replace("<a ", "<span ").replace("href=", "font_features=").replace("</a>", "</span>"),
                '\0'
            )
            .is_ok()
        );
    }

    /// Offsets are UTF-16: the emoji counts two.
    #[test]
    fn mentions_use_utf16_offsets() {
        let mut m = message("c", "1", ("2", "An"), 0, "🎒 @Hà đi & @Lan");
        m.mentions = vec![mention(3, 3), mention(12, 4)];
        let out = markup(&m, "L");
        let open = "<span foreground=\"L\" weight=\"600\">";
        assert_eq!(out, format!("🎒 {open}@Hà</span> đi &amp; {open}@Lan</span>"));
        // Ranges the server got wrong must not break the markup.
        m.mentions = vec![mention(-4, 2), mention(3, 900), mention(4, 1), mention(500, 3)];
        assert_eq!(markup(&m, "L").matches("<span").count(), markup(&m, "L").matches("</span>").count());
    }
}
