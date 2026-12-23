//! One card for each kind of message that is more than text or a picture.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};
use olaz_core::notify::{
    CardActionOutcomeData, ContactCardStateResult, ReminderSnapshotData, RespondReminderResult, SuggestedStickerItem,
};
use olaz_core::{Command, MentionCandidate, OpResult};
use olaz_wire::{ChatMessage, ContactCard, ECard, ECardStyle, LocationInfo, OaPart, parse_bank_card_html};

use super::media::{cover, frame};
use super::{icon, link_target, text};
use crate::model::MessageRow;
use crate::ui::Ui;
use crate::ui::parts::column;
use crate::ui::rows::{self, Paint, label, local};

/// Fixed width, the grey of a received bubble, round corners.
fn chrome(content: &impl IsA<gtk::Widget>, width: i32) -> gtk::Widget {
    content.add_css_class("card");
    content.set_overflow(gtk::Overflow::Hidden);
    content.set_width_request(width);
    // The width above is only a floor.
    adw::Clamp::builder().maximum_size(width).tightening_threshold(width).child(content).build().upcast()
}

/// A text of a card: wrapped and cut after `lines`.
fn words(value: &str, classes: &[&str], lines: i32) -> gtk::Label {
    let out = label(value, classes);
    out.set_wrap(true);
    out.set_wrap_mode(pango::WrapMode::WordChar);
    out.set_width_chars(10);
    out.set_lines(lines);
    out.set_ellipsize(pango::EllipsizeMode::End);
    out
}

fn padded(spacing: i32) -> gtk::Box {
    let out = column(spacing);
    out.add_css_class("card-text");
    out
}

/// A part of a card that opens a page. The link is checked: only http and https are opened.
fn link(content: &impl IsA<gtk::Widget>, url: Option<&str>, tip: &str) -> gtk::Widget {
    let out = gtk::Button::builder().child(content).css_classes(["bare"]).focus_on_click(false).build();
    match url.and_then(link_target) {
        Some(url) => {
            out.set_tooltip_text(Some(if tip.is_empty() { &url } else { tip }));
            out.set_action_target_value(Some(&url.to_variant()));
            out.set_action_name(Some("win.open-link"));
        }
        None => out.set_can_target(false),
    }
    out.upcast()
}

fn foot_button(title: &str, tip: &str) -> gtk::Button {
    let out = gtk::Button::builder().label(title).css_classes(["card-button"]).focus_on_click(false).build();
    out.set_hexpand(true);
    out.set_tooltip_text(Some(tip));
    out
}

fn foot() -> gtk::Box {
    gtk::Box::builder().homogeneous(true).css_classes(["card-foot"]).build()
}

/// The buttons the server put under a card.
fn buttons(m: &ChatMessage, paint: &Paint) -> Option<gtk::Widget> {
    if m.card_buttons.is_empty() {
        return None;
    }
    let out = foot();
    for one in &m.card_buttons {
        let button = foot_button(&one.label, if one.help.is_empty() { &one.label } else { &one.help });
        button.set_sensitive(one.enabled);
        let (weak, m, reference) = (paint.ui.clone(), m.clone(), one.r#ref.clone());
        button.connect_clicked(move |button| {
            if let Some(ui) = weak.upgrade() {
                ui.card_action(&m, &reference, Some(button));
            }
        });
        out.append(&button);
    }
    Some(out.upcast())
}

// MARK: Danh thiếp

/// The card of an encrypted chat names a person by the id other apps know, not by the Zalo id.
fn is_global_id(uid: &str) -> bool {
    uid.len() >= 16 && uid.bytes().all(|b| b.is_ascii_alphanumeric()) && uid.bytes().any(|b| b.is_ascii_alphabetic())
}

pub(super) fn contact(card: &ContactCard, paint: &Paint) -> gtk::Widget {
    let out = column(0);
    let head = gtk::Box::builder().spacing(12).css_classes(["card-text"]).build();
    let face = rows::avatar(card.avatar.as_deref(), &card.name, 52, &paint.images);
    face.set_valign(gtk::Align::Center);
    head.append(&face);
    let lines = column(2);
    lines.set_hexpand(true);
    lines.set_valign(gtk::Align::Center);
    lines.append(&words(if card.name.is_empty() { "Danh thiếp" } else { &card.name }, &["name"], 2));
    let extra = if card.phone.is_empty() { &card.oa_link } else { &card.phone };
    if !extra.is_empty() {
        let line = label(extra, &["small", "dim"]);
        line.set_ellipsize(pango::EllipsizeMode::End);
        lines.append(&line);
    }
    lines.append(&if card.is_official_account {
        label("Official Account", &["small", "official"])
    } else {
        label("Danh thiếp Zalo", &["small", "accent-text"])
    });
    head.append(&lines);
    if let Some(qr) = &card.qr {
        let qr = cover(Some(qr), 54, 54, paint);
        qr.add_css_class("card-qr");
        qr.set_valign(gtk::Align::Center);
        head.append(&qr);
    }
    let open = gtk::Button::builder().child(&head).css_classes(["bare"]).focus_on_click(false).build();
    open.set_tooltip_text(Some("Xem trang cá nhân"));
    out.append(&open);
    let foot = foot();
    out.append(&foot);
    let Some(ui) = paint.ui.upgrade() else { return chrome(&out, 280) };
    let known = ui.cards.contacts.borrow().get(&card.uid).cloned();
    if let Some((uid, state)) = known {
        contact_foot(&foot, &open, card, &uid, Some(state), &ui);
        return chrome(&out, 280);
    }
    contact_foot(&foot, &open, card, if is_global_id(&card.uid) { "" } else { &card.uid }, None, &ui);
    let (weak, foot, open, card) = (Rc::downgrade(&ui), foot.downgrade(), open.downgrade(), card.clone());
    glib::spawn_future_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let Some((uid, state)) = ui.who_is(&card.uid).await else { return };
        ui.cards.contacts.borrow_mut().insert(card.uid.clone(), (uid.clone(), state));
        if let (Some(foot), Some(open)) = (foot.upgrade(), open.upgrade()) {
            contact_foot(&foot, &open, &card, &uid, Some(state), &ui);
        }
    });
    chrome(&out, 280)
}

/// `uid` is empty while it is not known. The row stays as high as it was.
fn contact_foot(
    foot: &gtk::Box,
    open: &gtk::Button,
    card: &ContactCard,
    uid: &str,
    state: Option<ContactCardStateResult>,
    ui: &Rc<Ui>,
) {
    while let Some(child) = foot.first_child() {
        foot.remove(&child);
    }
    let known = !uid.is_empty();
    open.set_action_target_value(Some(&uid.to_variant()));
    open.set_action_name(known.then_some("win.person"));
    open.set_sensitive(known);
    if state.is_some_and(|s| s.is_self) {
        return foot.set_visible(false);
    }
    let person =
        MentionCandidate { id: uid.to_owned(), name: card.name.clone(), avatar: card.avatar.clone(), is_all: false };
    match state.filter(|_| !card.is_official_account) {
        Some(state) if state.is_friend => {
            let call = foot_button("GỌI ĐIỆN", "Gọi thoại");
            let person = person.clone();
            ui.on_click(&call, move |ui| {
                ui.open_person(&person);
                ui.start_call(false);
            });
            foot.append(&call);
        }
        Some(_) => {
            let add = foot_button("KẾT BẠN", "Gửi lời mời kết bạn");
            add.set_action_target_value(Some(&uid.to_variant()));
            add.set_action_name(Some("win.person"));
            foot.append(&add);
        }
        None => {}
    }
    let chat = foot_button("NHẮN TIN", &format!("Mở cuộc trò chuyện với {}", card.name));
    chat.set_sensitive(known);
    ui.on_click(&chat, move |ui| ui.open_person(&person));
    foot.append(&chat);
}

// MARK: Vị trí, liên kết

pub(super) fn location(info: &LocationInfo, paint: &Paint) -> gtk::Widget {
    let out = column(0);
    if info.coordinate.is_some() || info.thumbnail.is_some() {
        // shortcut: no map without the sender's own picture (the Mac draws one with Apple Maps); a tile server would do.
        let map = cover(info.thumbnail.as_deref(), 260, 150, paint);
        if info.thumbnail.is_none() {
            let pin = icon("mark-location-symbolic", 34, &["map-pin"]);
            pin.set_halign(gtk::Align::Center);
            pin.set_valign(gtk::Align::Center);
            map.add_overlay(&pin);
        }
        out.append(&map);
    }
    let lines = padded(2);
    let name = [&info.title, &info.address].into_iter().find(|t| !t.is_empty()).map_or("Vị trí", |t| t);
    let title = gtk::Box::builder().spacing(6).build();
    title.append(&icon("mark-location-symbolic", 16, &["map-pin"]));
    let name = words(name, &["name"], 2);
    name.set_hexpand(true);
    title.append(&name);
    lines.append(&title);
    if !info.title.is_empty() && !info.address.is_empty() {
        lines.append(&words(&info.address, &["small", "dim"], 3));
    }
    out.append(&lines);
    let map = info.coordinate.filter(|(a, b)| a.is_finite() && b.is_finite());
    let map = map.map(|(lat, lon)| format!("https://maps.google.com/maps?q={lat},{lon}&z=14&t=m"));
    chrome(&link(&out, map.as_deref(), "Mở bản đồ"), 260)
}

/// What the sender wrote over a link, and the lines of its card (`LinkParts` of the Mac).
pub(super) struct LinkParts<'a> {
    pub(super) caption: Option<&'a str>,
    title: &'a str,
    description: &'a str,
}

pub(super) fn link_parts<'a>(
    text: &'a str,
    title: &'a str,
    url: Option<&'a str>,
    description: &'a str,
) -> LinkParts<'a> {
    let url = url.unwrap_or_default();
    let caption = Some(text.trim()).filter(|t| !t.is_empty() && !t.starts_with("[Link]") && *t != url);
    let title = if title.is_empty() || caption == Some(title) { url } else { title };
    let start = description.split("...").next().unwrap_or_default().trim();
    let repeats = !start.is_empty() && caption.is_some_and(|c| c.contains(start));
    LinkParts { caption, title, description: if repeats { "" } else { description } }
}

pub(super) fn web_page(
    parts: &LinkParts,
    url: Option<&str>,
    thumb: Option<&str>,
    source: &str,
    paint: &Paint,
) -> gtk::Widget {
    let out = column(0);
    if thumb.is_some() {
        out.append(&cover(thumb, 280, 146, paint));
    }
    let lines = padded(3);
    lines.append(&words(if parts.title.is_empty() { "Liên kết" } else { parts.title }, &["name"], 2));
    if !parts.description.is_empty() {
        lines.append(&words(parts.description, &["small", "dim"], 2));
    }
    let host = url.and_then(|u| u.split("://").nth(1)).and_then(|u| u.split(['/', '?', '#']).next());
    let site = if source.is_empty() { host.unwrap_or_default() } else { source };
    if !site.is_empty() {
        lines.append(&words(site, &["status", "dim"], 1));
    }
    out.append(&lines);
    chrome(&link(&out, url, ""), 280)
}

// MARK: Official Account, bộ sticker, zinstant

pub(super) fn official(parts: &[OaPart], paint: &Paint) -> gtk::Widget {
    let out = column(0);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        let content: gtk::Widget = if part.is_header {
            let head = column(0);
            if part.thumb.is_some() {
                head.append(&cover(part.thumb.as_deref(), 300, 158, paint));
            }
            let lines = padded(3);
            lines.append(&words(&part.title, &["name"], 3));
            if !part.description.is_empty() {
                lines.append(&words(&part.description, &["small", "dim"], 3));
            }
            head.append(&lines);
            head.upcast()
        } else {
            let line = gtk::Box::builder().spacing(10).css_classes(["card-text"]).build();
            let title = words(&part.title, &[], 3);
            title.set_hexpand(true);
            line.append(&title);
            if part.thumb.is_some() {
                let thumb = cover(part.thumb.as_deref(), 52, 52, paint);
                thumb.set_valign(gtk::Align::Center);
                line.append(&thumb);
            }
            line.upcast()
        };
        out.append(&link(&content, part.url.as_deref(), &part.help));
    }
    chrome(&out, 300)
}

pub(super) fn sticker_set(title: &str, thumb: Option<&str>, paint: &Paint) -> gtk::Widget {
    let out = gtk::Box::builder().spacing(12).css_classes(["card-text"]).build();
    out.append(&cover(thumb, 60, 60, paint));
    let lines = column(2);
    lines.set_valign(gtk::Align::Center);
    lines.append(&words(if title.is_empty() { "Bộ sticker" } else { title }, &["name"], 2));
    lines.append(&label("Bộ sticker", &["small", "dim"]));
    out.append(&lines);
    chrome(&out, 260)
}

pub(super) fn zinstant(m: &ChatMessage, title: &str, body: &str, thumb: Option<&str>, paint: &Paint) -> gtk::Widget {
    let out = column(0);
    if thumb.is_some() {
        out.append(&cover(thumb, 280, 150, paint));
    }
    let lines = padded(4);
    if !title.is_empty() {
        lines.append(&words(title, &["name"], 6));
    }
    if !body.is_empty() {
        let body = ChatMessage { text: body.to_owned(), is_mine: false, ..m.clone() };
        lines.append(&text::label(&body, paint));
    }
    out.append(&lines);
    out.append_optional(buttons(m, paint));
    chrome(&out, 280)
}

// MARK: Thẻ ngân hàng

pub(super) fn bank(url: &str, paint: &Paint) -> gtk::Widget {
    let out = frame(300, 192);
    out.add_css_class("bank");
    fill_bank(&out, url, paint);
    chrome(&out, 300)
}

fn fill_bank(out: &gtk::Overlay, url: &str, paint: &Paint) {
    let wait = gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    out.add_overlay(&wait);
    let (weak, url, paint) = (out.downgrade(), url.to_owned(), paint.clone());
    glib::spawn_future_local(async move {
        let face = match url.strip_prefix("demo:") {
            Some(name) => crate::demo::bank_card(name),
            None => {
                let page = paint.images.bytes(&url).await;
                page.and_then(|page| parse_bank_card_html(&String::from_utf8_lossy(&page)))
            }
        };
        let Some(out) = weak.upgrade() else { return };
        out.remove_overlay(&wait);
        let Some(face) = face else {
            let lost = column(8);
            lost.set_halign(gtk::Align::Center);
            lost.set_valign(gtk::Align::Center);
            lost.append(&label("Tải nội dung không thành công", &[]));
            let again = gtk::Button::builder().label("Thử lại").css_classes(["again"]).build();
            again.set_halign(gtk::Align::Center);
            let (weak, gone) = (out.downgrade(), lost.downgrade());
            again.connect_clicked(move |_| {
                if let (Some(out), Some(gone)) = (weak.upgrade(), gone.upgrade()) {
                    out.remove_overlay(&gone);
                    fill_bank(&out, &url, &paint);
                }
            });
            lost.append(&again);
            return out.add_overlay(&lost);
        };
        if !face.background.is_empty() {
            out.add_overlay(&cover(Some(&face.background), 300, 192, &paint));
        }
        let page = column(10);
        page.add_css_class("bank-face");
        let head = gtk::Box::builder().spacing(8).build();
        head.append(&cover(Some(&face.logo), 32, 32, &paint));
        head.append(&words(&face.bank_name, &[], 2));
        page.append(&head);
        let line = gtk::Box::builder().spacing(10).vexpand(true).valign(gtk::Align::End).build();
        let lines = column(4);
        lines.set_hexpand(true);
        lines.set_valign(gtk::Align::End);
        let number = gtk::Box::builder().spacing(4).build();
        number.append(&label(&face.number, &["bank-number"]));
        let copy = super::icon_button("edit-copy-symbolic", "Sao chép số tài khoản");
        copy.add_css_class("bank-copy");
        copy.set_action_target_value(Some(&face.number.to_variant()));
        copy.set_action_name(Some("win.copy-text"));
        number.append(&copy);
        lines.append(&number);
        lines.append(&words(&face.caption, &[], 1));
        line.append(&lines);
        let qr = cover(Some(&face.qr), 96, 96, &paint);
        qr.add_css_class("card-qr");
        line.append(&qr);
        page.append(&line);
        // Paying is the phone's business.
        let click = gtk::GestureClick::new();
        let ui = paint.ui.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(ui) = ui.upgrade() {
                ui.show_toast("Mở Zalo quét mã QR để chuyển khoản");
            }
        });
        qr.add_controller(click);
        out.add_overlay(&page);
    });
}

// MARK: E-card

pub(super) fn ecard(r: &MessageRow, card: &ECard, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    if card.style == ECardStyle::Reminder {
        return reminder(r, card, paint);
    }
    let banner = card.style == ECardStyle::Banner;
    let out = column(0);
    let head = cover(card.image.as_deref(), 300, if banner { 170 } else { 150 }, paint);
    head.add_css_class("greeting");
    let over = column(8);
    over.add_css_class(if banner { "banner-face" } else { "greeting-face" });
    let faces = gtk::Box::builder().halign(gtk::Align::Center).css_classes(["faces"]).build();
    if !banner {
        faces.set_vexpand(true);
        faces.set_valign(gtk::Align::End);
    }
    for url in if banner { card.thumb.as_slice() } else { &card.avatars[..card.avatars.len().min(4)] } {
        faces.append(&rows::avatar(Some(url), "", if banner { 67 } else { 52 }, &paint.images));
    }
    over.append(&faces);
    let lines = column(2);
    lines.set_vexpand(true);
    lines.set_valign(if banner { gtk::Align::End } else { gtk::Align::Start });
    for (value, class) in [(&card.title, "name"), (&card.description, "small")] {
        if !value.is_empty() && (banner || class == "name") {
            let line = words(value, &[class], 2);
            line.set_justify(gtk::Justification::Center);
            line.set_xalign(0.5);
            lines.append(&line);
        }
    }
    over.append(&lines);
    head.add_overlay(&over);
    out.append(&head);
    if m.suggests_stickers {
        if !banner {
            let hint = if card.style == ECardStyle::Birthday {
                "Gửi ngay sticker dưới đây thay lời chúc mừng"
            } else {
                "Chọn một sticker dưới đây để bắt đầu trò chuyện"
            };
            let hint = words(hint, &["small", "dim", "card-text"], 2);
            hint.set_justify(gtk::Justification::Center);
            hint.set_xalign(0.5);
            out.append(&hint);
        }
        out.append(&suggested(m, paint));
    }
    out.append_optional(buttons(m, paint));
    chrome(&out, 300)
}

/// Stickers to answer a greeting card with. The core may not know them yet when the card is first drawn.
fn suggested(m: &ChatMessage, paint: &Paint) -> gtk::Widget {
    let out = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).height_request(66).build();
    out.set_margin_bottom(6);
    let (weak, m, paint) = (out.downgrade(), m.clone(), paint.clone());
    glib::spawn_future_local(async move {
        for turn in 0..4 {
            if turn > 0 {
                glib::timeout_future(std::time::Duration::from_millis(1500)).await;
            }
            let (Some(ui), Some(out)) = (paint.ui.upgrade(), weak.upgrade()) else { return };
            let stickers = ui.suggested_stickers(&m).await;
            if stickers.is_empty() {
                continue;
            }
            for sticker in stickers.into_iter().take(4) {
                let button = gtk::Button::builder().child(&cover(Some(&sticker.url), 58, 58, &paint)).build();
                button.add_css_class("bare");
                button.set_tooltip_text(Some("Gửi sticker"));
                let (weak, m) = (paint.ui.clone(), m.clone());
                button.connect_clicked(move |button| {
                    if let Some(ui) = weak.upgrade() {
                        ui.card_action(&m, &sticker.sticker_ref, Some(button));
                    }
                });
                out.append(&button);
            }
            return;
        }
    });
    out.upcast()
}

// MARK: Nhắc hẹn

fn capital(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map(|c| c.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const DAYS: [&str; 7] = ["Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy", "Chủ Nhật"];

fn weekday(d: &glib::DateTime) -> &'static str {
    usize::try_from(d.day_of_week() - 1).ok().and_then(|i| DAYS.get(i)).copied().unwrap_or_default()
}

/// "Thứ Bảy 26/12/2026 08:30"
fn moment(ms: Option<i64>) -> String {
    let Some(d) = ms.and_then(local) else { return String::new() };
    format!("{} {}", weekday(&d), d.format("%d/%m/%Y %H:%M").unwrap_or_default())
}

fn calendar(start: Option<i64>) -> gtk::Widget {
    let day = start.and_then(local);
    let out = column(0);
    out.add_css_class("calendar");
    out.set_width_request(64);
    out.set_valign(gtk::Align::Center);
    out.set_overflow(gtk::Overflow::Hidden);
    for (text, class) in [
        (day.as_ref().map(|d| weekday(d).to_owned()).unwrap_or_default(), "weekday"),
        (day.as_ref().map_or_else(|| "--".to_owned(), |d| format!("{:02}", d.day_of_month())), "number"),
        (day.as_ref().map(|d| format!("Tháng {}", d.month())).unwrap_or_default(), "month"),
    ] {
        let line = label(&text, &[class]);
        line.set_xalign(0.5);
        out.append(&line);
    }
    out.upcast()
}

fn reminder_lines(title: &str, start: Option<i64>, repeat: &str, deleted: bool) -> gtk::Widget {
    let out = gtk::Box::builder().spacing(14).build();
    out.append(&calendar(start));
    let lines = column(4);
    lines.set_hexpand(true);
    lines.set_valign(gtk::Align::Center);
    lines.append(&words(
        if title.is_empty() { "Nhắc hẹn" } else { title },
        &[if deleted { "struck" } else { "name" }],
        3,
    ));
    for (name, text) in [("alarm-symbolic", moment(start)), ("media-playlist-repeat-symbolic", repeat.to_owned())] {
        if !text.is_empty() {
            let line = gtk::Box::builder().spacing(5).css_classes(["dim"]).build();
            line.append(&icon(name, 12, &[]));
            line.append(&words(&capital(&text), &["small"], 2));
            lines.append(&line);
        }
    }
    out.append(&lines);
    out.upcast()
}

/// Opens the reminder of this message.
fn details(button: &gtk::Button, m: &ChatMessage) {
    button.set_action_target_value(Some(&m.id.to_variant()));
    button.set_action_name(Some("win.reminder"));
}

fn reminder(r: &MessageRow, card: &ECard, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    if let Some(ui) = paint.ui.upgrade() {
        ui.watch_reminder(m);
    }
    let out = column(0);
    let Some(s) = r.extra.reminder.as_ref().filter(|s| !matches!(s.variant.as_str(), "hidden" | "pending")) else {
        // The server has not told more than the message says.
        let page = padded(0);
        page.append(&reminder_lines(&card.reminder_title, card.reminder_start_ms, &card.reminder_repeat, false));
        out.append(&page);
        return chrome(&out, 300);
    };
    if s.variant.starts_with("demoted") {
        let (title, when) = (&s.title, moment(s.start_ms));
        let text = if s.variant == "demotedAlert" {
            format!("Nhắc hẹn: {title} - {when}")
        } else if s.only_me {
            format!("(Chỉ bạn nhìn thấy) Bạn đã tạo nhắc hẹn mới {title} - {when}.")
        } else {
            format!("{} tạo nhắc hẹn mới {title} - {when}.", s.creator_name)
        };
        return notice(&text, Some(("Xem", "win.reminder", m.id.to_variant())));
    }
    if s.variant == "alert" {
        let head = gtk::Box::builder().spacing(12).css_classes(["card-text"]).build();
        head.append(&icon("alarm-symbolic", 22, &["official"]));
        let lines = column(3);
        if s.only_me {
            lines.append(&label("(Chỉ bạn nhìn thấy)", &["small", "dim"]));
        }
        lines.append(&words(&format!("Nhắc hẹn: {}", s.title), &[if s.deleted { "struck" } else { "name" }], 3));
        lines.append(&label(&moment(s.start_ms), &["small", "dim"]));
        head.append(&lines);
        out.append(&head);
        let foot = foot();
        let more = foot_button("Xem chi tiết", "Xem chi tiết");
        details(&more, m);
        foot.append(&more);
        out.append(&foot);
        return chrome(&out, 300);
    }
    let page = padded(10);
    if s.only_me {
        page.append(&label("(Chỉ bạn nhìn thấy)", &["small", "dim"]));
    }
    if !s.creator_name.is_empty() {
        page.append(&words(&format!("{} tạo nhắc hẹn", s.creator_name), &["small", "dim"], 1));
    }
    page.append(&reminder_lines(&s.title, s.start_ms, &s.repeat_label, s.deleted));
    if s.deleted {
        page.append(&label("Nhắc hẹn đã bị xoá", &["small", "official"]));
    }
    let open = gtk::Button::builder().child(&page).css_classes(["bare"]).focus_on_click(false).build();
    open.set_tooltip_text(Some("Xem chi tiết"));
    details(&open, m);
    out.append(&open);
    if s.accepted_count + s.rejected_count > 0 && !s.deleted {
        let list =
            gtk::Button::builder().label("Danh sách tham gia ›").css_classes(["link-button", "card-line"]).build();
        list.set_halign(gtk::Align::Start);
        details(&list, m);
        out.append(&list);
    }
    out.append_optional(answers(m, s, paint));
    chrome(&out, 300)
}

/// "Từ chối" | "Tham gia", or my answer and a way to change it.
fn answers(m: &ChatMessage, s: &ReminderSnapshotData, paint: &Paint) -> Option<gtk::Widget> {
    if s.deleted || (!s.can_rsvp && s.mine.is_empty()) {
        return None;
    }
    let ui = paint.ui.upgrade()?;
    if s.mine.is_empty() {
        let foot = foot();
        for (title, accept) in [("Từ chối", false), ("Tham gia", true)] {
            let button = foot_button(title, title);
            if !accept {
                button.add_css_class("dim");
            }
            let m = m.clone();
            ui.on_click(&button, move |ui| ui.answer_reminder_card(&m, accept));
            foot.append(&button);
        }
        return Some(foot.upcast());
    }
    let line = gtk::Box::builder().spacing(8).css_classes(["card-foot", "card-text"]).build();
    let accepted = s.mine == "accept";
    let mine = label(if accepted { "Bạn xác nhận: Tham gia" } else { "Bạn xác nhận: Từ chối" }, &["small", "dim"]);
    mine.set_hexpand(true);
    line.append(&mine);
    if s.can_rsvp {
        let (title, m) = (if accepted { "Từ chối" } else { "Tham gia" }, m.clone());
        let change = ui.menu(
            &label("Thay đổi", &["small"]),
            "Thay đổi",
            vec![crate::ui::parts::item(title, move |ui| ui.answer_reminder_card(&m, !accepted))],
        );
        change.add_css_class("change");
        line.append(&change);
    }
    Some(line.upcast())
}

/// A line in the middle of the chat, with something to click behind it.
pub(super) fn notice(text: &str, action: Option<(&str, &str, glib::Variant)>) -> gtk::Widget {
    let out = gtk::Box::builder().spacing(6).css_classes(["notice"]).build();
    let line = label(text, &[]);
    line.set_wrap(true);
    line.set_wrap_mode(pango::WrapMode::WordChar);
    line.set_width_chars(i32::try_from(text.chars().count()).map_or(24, |n| n.min(24)));
    line.set_max_width_chars(60);
    line.set_justify(gtk::Justification::Center);
    line.set_xalign(0.5);
    // Without it the box gives a wrapped text the narrowest width that still fits, at its start.
    line.set_hexpand(true);
    out.append(&line);
    if let Some((title, action, target)) = action {
        let button = gtk::Button::builder().label(title).css_classes(["link-button"]).focus_on_click(false).build();
        button.set_action_target_value(Some(&target));
        button.set_action_name(Some(action));
        button.set_valign(gtk::Align::End);
        out.append(&button);
    }
    crate::ui::hug::Hug::new(&out, 0.5).upcast()
}

trait AppendOptional {
    fn append_optional(&self, child: Option<gtk::Widget>);
}

impl AppendOptional for gtk::Box {
    fn append_optional(&self, child: Option<gtk::Widget>) {
        if let Some(child) = child {
            self.append(&child);
        }
    }
}

// MARK: What the buttons do

impl Ui {
    /// The Zalo id behind a card and how I know that person.
    async fn who_is(&self, card: &str) -> Option<(String, ContactCardStateResult)> {
        let Some(engine) = &self.engine else {
            let is_friend = self.model.borrow().contacts.friends.iter().any(|f| f.id == card);
            return Some((card.to_owned(), ContactCardStateResult { is_self: false, is_friend }));
        };
        let mut uid = card.to_owned();
        if is_global_id(card) {
            let (api, id) = (engine.api.clone(), uid.clone());
            let found = engine.ask(async move { api.decrypt_global_ids(&[id]).await.ok() }).await??;
            uid = found.get(card)?.clone();
        }
        match engine.core.request(Command::ContactCardState { uid: uid.clone() }).await {
            Some(OpResult::ContactCardState(state)) => Some((uid, state)),
            _ => None,
        }
    }

    async fn suggested_stickers(&self, m: &ChatMessage) -> Vec<SuggestedStickerItem> {
        let Some(engine) = &self.engine else {
            let names = ["icon", "wallpaper-lotus", "wallpaper-silk"];
            return names
                .map(|n| SuggestedStickerItem { sticker_ref: format!("1_{n}"), url: format!("demo:{n}") })
                .into();
        };
        let command = Command::SuggestedStickers { conv_id: m.conversation_id.clone(), msg_id: m.id.clone() };
        match engine.core.request(command).await {
            Some(OpResult::SuggestedStickers(list)) => list,
            _ => Vec::new(),
        }
    }

    /// One button of a card, one click at a time.
    pub(in crate::ui) fn card_action(self: &Rc<Self>, m: &ChatMessage, reference: &str, button: Option<&gtk::Button>) {
        if let Some(id) = reference.strip_prefix("reminder:open:") {
            let _ = WidgetExt::activate_action(&self.window, "win.reminder", Some(&id.to_variant()));
            return;
        }
        if reference == "call:back" {
            return self.start_call(matches!(m.kind, olaz_wire::Kind::Call { video: true, .. }));
        }
        let Some(engine) = &self.engine else {
            return self.show_toast("Bản xem thử không gửi gì đi.");
        };
        let core = std::sync::Arc::clone(&engine.core);
        let command = Command::PerformCardAction {
            conv_id: m.conversation_id.clone(),
            msg_id: m.id.clone(),
            action_ref: reference.to_owned(),
        };
        if let Some(button) = button {
            button.set_sensitive(false);
        }
        let (weak, button) = (Rc::downgrade(self), button.map(ObjectExt::downgrade));
        glib::spawn_future_local(async move {
            let done = core.request(command).await;
            if let Some(button) = button.and_then(|b| b.upgrade()) {
                button.set_sensitive(true);
            }
            let Some(ui) = weak.upgrade() else { return };
            use CardActionOutcomeData::{Failed, Locked, Pending, Unsupported};
            if let Some(OpResult::CardAction(Unsupported(t) | Locked(t) | Failed(t) | Pending(t))) = done {
                ui.show_toast(&t);
            }
        });
    }

    fn answer_reminder_card(self: &Rc<Self>, m: &ChatMessage, accept: bool) {
        let command = Command::RespondReminder { conv_id: m.conversation_id.clone(), msg_id: m.id.clone(), accept };
        let Some(engine) = &self.engine else {
            if let Some(Some(s)) = self.cards.reminders.borrow_mut().get_mut(&m.id) {
                s.mine = if accept { "accept" } else { "reject" }.to_owned();
            }
            return self.refresh_chat();
        };
        let (core, weak, id) = (std::sync::Arc::clone(&engine.core), Rc::downgrade(self), m.id.clone());
        glib::spawn_future_local(async move {
            let done = core.request(command).await;
            let Some(ui) = weak.upgrade() else { return };
            let Some(OpResult::RespondReminder(RespondReminderResult { ok, text, snapshot })) = done else {
                return ui.show_toast("Có lỗi xảy ra");
            };
            if !ok {
                ui.show_toast(if text.is_empty() { "Có lỗi xảy ra" } else { &text });
            }
            if snapshot.is_some() {
                ui.cards.reminders.borrow_mut().insert(id, snapshot);
                ui.refresh_chat();
            }
        });
    }

    /// Follows the state of a reminder card while its chat is open.
    fn watch_reminder(self: &Rc<Self>, m: &ChatMessage) {
        if self.cards.reminders.borrow().contains_key(&m.id) {
            return;
        }
        let Some(engine) = &self.engine else {
            self.cards.reminders.borrow_mut().insert(m.id.clone(), crate::demo::reminder(&m.id));
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh_chat();
                }
            });
            return;
        };
        self.cards.reminders.borrow_mut().insert(m.id.clone(), None);
        let (core, weak) = (std::sync::Arc::clone(&engine.core), Rc::downgrade(self));
        let (conv_id, msg_id) = (m.conversation_id.clone(), m.id.clone());
        glib::spawn_future_local(async move {
            let (mut signature, mut misses) = (String::new(), 0);
            loop {
                let command = Command::ReminderWatch {
                    conv_id: conv_id.clone(),
                    msg_id: msg_id.clone(),
                    signature: signature.clone(),
                };
                let answer = core.request(command).await;
                let Some(ui) = weak.upgrade() else { return };
                if ui.selected.borrow().as_deref() != Some(&conv_id) {
                    // Asked again when the chat is opened again.
                    ui.cards.reminders.borrow_mut().remove(&msg_id);
                    return;
                }
                if let Some(OpResult::ReminderSnapshot(Some(snapshot))) = answer {
                    misses = 0;
                    signature.clone_from(&snapshot.sig);
                    ui.cards.reminders.borrow_mut().insert(msg_id.clone(), Some(snapshot));
                    ui.refresh_chat();
                } else {
                    misses += 1;
                    if misses >= 3 {
                        return;
                    }
                    drop(ui);
                    glib::timeout_future_seconds(4).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_card_does_not_repeat_the_caption() {
        let url = Some("https://a.example/x");
        let p = link_parts("[Link] A", "Trang A", url, "");
        assert!(p.caption.is_none() && p.title == "Trang A");
        let p = link_parts("https://a.example/x", "", url, "mô tả");
        assert!(p.caption.is_none() && p.title == "https://a.example/x" && p.description == "mô tả");
        let p = link_parts("Trang A hay lắm", "Trang A hay lắm", url, "Trang A... còn nữa");
        assert_eq!((p.caption, p.title, p.description), (Some("Trang A hay lắm"), "https://a.example/x", ""));
    }

    #[test]
    fn the_id_of_a_card() {
        assert!(is_global_id("a1b2c3d4e5f60718"));
        assert!(!is_global_id("1234567890123456789"));
        assert!(!is_global_id("11"));
    }
}
