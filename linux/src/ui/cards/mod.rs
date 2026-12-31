//! What a message looks like beyond plain text, and what can be done with it.
//! Wording and behaviour of the Mac's `MessageCards`, `MessageActionViews`, `MediaViewer`.

mod forward;
mod hover;
mod kinds;
mod media;
mod pins;
mod seen;
mod select;
mod text;
mod viewer;
mod zoom;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::notify::{ContactCardStateResult, ReminderSnapshotData};
use olaz_wire::{ChatMessage, Kind, Status};

use super::bubble::{Bubble, OVERHANG, Shape};
use super::compose::uploads;
use super::hug::Hug;
use super::kept::{self, column};
use super::paragraph::Paragraph;
use super::rows::{self, Paint};
use super::{Ui, icon_button, style};
use crate::model::{MessageRow, Model};

pub(super) use media::thumbnail;
pub(super) use seen::{chips, faces};
pub(super) use select::selectable;

#[derive(Default)]
pub(super) struct Cards {
    voice: RefCell<Option<media::Voice>>,
    /// The people behind contact cards, by the id on the card.
    contacts: RefCell<HashMap<String, (String, ContactCardStateResult)>>,
    /// The state of reminder cards by message id; `None` until the server told it.
    reminders: RefCell<HashMap<String, Option<ReminderSnapshotData>>>,
    selection: select::Selection,
    hover: hover::Hover,
    pins: pins::PinBar,
    forward: Cell<u64>,
    viewer: RefCell<Option<Rc<viewer::Viewer>>>,
    seen: RefCell<Option<(String, i64)>>,
    /// Of the video player, for the next video.
    volume: Cell<Option<(f64, bool)>>,
}

fn icon(name: &str, size: i32, classes: &[&str]) -> gtk::Image {
    let out = gtk::Image::from_icon_name(name);
    out.set_pixel_size(size);
    classes.iter().for_each(|c| out.add_css_class(c));
    out
}

/// The link when it may be opened: http and https only, whatever the server sent.
fn link_target(url: &str) -> Option<String> {
    let scheme = url.split_once("://")?.0.to_ascii_lowercase();
    (matches!(scheme.as_str(), "http" | "https") && !url.chars().any(char::is_control)).then(|| url.to_owned())
}

/// A link that invites into a group.
fn is_invite(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else { return false };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    ["zalo.me", "zaloapp.com"].iter().any(|h| host == *h || host.ends_with(&format!(".{h}"))) && path.starts_with("g/")
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_cards(self: &Rc<Self>) {
        let text = |name: &str, run: fn(&Rc<Self>, &str)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, value| {
                if let (Some(ui), Some(value)) = (weak.upgrade(), value.and_then(|v| v.get::<String>())) {
                    run(&ui, &value);
                }
            });
            self.window.add_action(&action);
        };
        text("open-link", |ui, url| ui.open_link(url));
        text("copy-text", |ui, text| {
            ui.window.clipboard().set_text(text);
            ui.show_toast("Đã sao chép");
        });
        // Before the composer, which has the focus and takes Ctrl+C even with nothing selected.
        let keys = gtk::ShortcutController::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        let copy = gtk::CallbackAction::new(move |_, _| match weak.upgrade() {
            Some(ui) if ui.window.visible_dialog().is_none() && text::copy_selected(ui.message_view.upcast_ref()) => {
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        let trigger = gtk::ShortcutTrigger::parse_string("<Control>c|<Control>Insert");
        keys.add_shortcut(gtk::Shortcut::new(trigger, Some(copy)));
        self.window.add_controller(keys);
        self.connect_selection();
        self.connect_pins();
        self.connect_hover();
    }

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_cards(self: &Rc<Self>) {
        self.leave_voice();
        self.refresh_selection();
        self.refresh_pins();
        self.refresh_confirm();
        self.refresh_undo();
        self.refresh_forward();
        self.ask_who_read();
    }

    /// Fills in what a row needs besides its message.
    pub(super) fn dress(&self, model: &Model, rows: &mut [MessageRow]) {
        self.dress_selection(rows);
        let reminders = self.cards.reminders.borrow();
        for row in rows {
            let m = &row.message;
            match &m.kind {
                Kind::Ecard(_) => row.extra.reminder = reminders.get(&m.id).cloned().flatten(),
                Kind::File { .. } => {
                    row.extra.cancelled = model.cancelled_uploads.iter().any(|id| *id == m.id || *id == m.client_id)
                }
                _ => {}
            }
            if row.shows_status {
                let read = seen::readers(model, m, row.is_group);
                row.extra.read = read.status();
                row.extra.seen = read.faces(model);
            }
        }
    }

    /// Opens a link of a message: a person, a group, or the browser.
    pub(super) fn open_link(self: &Rc<Self>, url: &str) {
        if let Some(uid) = url.strip_prefix(text::PERSON) {
            let _ = WidgetExt::activate_action(&self.window, "win.person", Some(&uid.to_variant()));
        } else if is_invite(url) && self.window.lookup_action("group-link").is_some() {
            let _ = WidgetExt::activate_action(&self.window, "win.group-link", Some(&url.to_variant()));
        } else if link_target(url).is_some() || url.starts_with("mailto:") {
            gtk::UriLauncher::new(url).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
        }
    }
}

fn shape(r: &MessageRow, paint: &Paint, tail: bool) -> (Shape, Option<gtk::gdk::RGBA>) {
    let mine = r.message.is_mine;
    let (radius, joined) = style::BUBBLE;
    let shape = Shape { mine, first: r.first || !tail, last: r.last || !tail, tail, radius, joined };
    (shape, (r.message.kind != Kind::Recalled).then(|| style::fill(mine, paint.dark)))
}

fn bubble(r: &MessageRow, paint: &Paint, content: &impl IsA<gtk::Widget>, tail: bool) -> gtk::Widget {
    let inner = column(6);
    inner.append(content);
    let (shape, fill) = shape(r, paint, tail);
    Bubble::new(shape, fill, &inner).upcast()
}

/// The bubble of a text message, kept from one message to the next: most of a chat is text.
pub(super) struct Words {
    pub(super) bubble: Bubble,
    inner: gtk::Box,
    quote: RefCell<Option<gtk::Widget>>,
    text: Paragraph,
}

impl Words {
    pub(super) fn new(paint: &Paint) -> Self {
        let inner = column(6);
        let text = text::empty(paint);
        inner.append(&text);
        let bubble = Bubble::new(Shape::default(), None, &inner);
        bubble.add_css_class("message-body");
        Self { bubble, inner, quote: RefCell::default(), text }
    }

    pub(super) fn show(&self, r: &MessageRow, paint: &Paint) {
        let quote = rows::quote(&r.message);
        if let Some(old) = self.quote.replace(quote.clone()) {
            self.inner.remove(&old);
        }
        if let Some(quote) = quote {
            self.inner.prepend(&quote);
        }
        text::write(&self.text, &r.message, paint);
        let (shape, fill) = shape(r, paint, true);
        self.bubble.reshape(shape, fill);
        self.bubble.set_opacity(if r.message.status == Status::Sending { 0.7 } else { 1.0 });
    }
}

/// What was written under a photo or a video. "[Hình ảnh]" only names the kind for lists.
pub(in crate::ui) fn caption(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && !(text.starts_with('[') && text.ends_with(']'))).then_some(text)
}

/// Something without a bubble, in line with the bubbles around it.
fn bare(r: &MessageRow, content: gtk::Widget) -> gtk::Widget {
    #[expect(clippy::cast_possible_truncation, reason = "a small constant")]
    if r.message.is_mine {
        content.set_margin_end(OVERHANG as i32);
    } else {
        content.set_margin_start(OVERHANG as i32);
    }
    content
}

fn line(name: &str, text: &str) -> gtk::Widget {
    let out = kept::builder().spacing(6).css_classes(["muted"]).build();
    if !name.is_empty() {
        out.append(&icon(name, 14, &[]));
    }
    let label = rows::label(text, &[]);
    label.set_wrap(true);
    label.set_width_chars(8);
    label.set_max_width_chars(50);
    out.append(&label);
    out.upcast()
}

/// Everything of one message that carries its content: a bubble, a card, or a picture and its caption.
pub(super) fn body(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let mut parts: Vec<gtk::Widget> = Vec::new();
    let quote = rows::quote(m);
    let has_text = caption(&m.text).is_some();
    let words = |paint: &Paint, tail: bool| {
        let inner = column(6);
        if let Some(q) = &quote {
            inner.append(q);
        }
        inner.append(&text::label(m, paint));
        bubble(r, paint, &inner, tail)
    };
    match &m.kind {
        Kind::Text => parts.push(words(paint, true)),
        Kind::Photo { width, height, .. } => {
            parts.push(bare(r, media::photo(m, (*width, *height), paint)));
            if has_text {
                parts.push(words(paint, false));
            }
        }
        Kind::Video { .. } => {
            parts.push(bare(r, media::video(r, paint)));
            if has_text {
                parts.push(words(paint, false));
            }
        }
        Kind::Sticker { .. } => parts.push(bare(r, media::sticker(m, paint))),
        Kind::Gif { .. } => parts.push(bare(r, media::gif(m, paint))),
        Kind::Voice { duration, .. } => parts.push(bubble(r, paint, &media::voice(r, *duration, paint), true)),
        Kind::File { name, size, .. } => parts.push(bare(r, file(r, name, *size, paint))),
        Kind::Link { title, url, thumbnail, description, source } => {
            let page = kinds::link_parts(&m.text, title, url.as_deref(), description);
            if page.caption.is_some() {
                parts.push(words(paint, false));
            }
            parts.push(bare(r, kinds::web_page(&page, url.as_deref(), thumbnail.as_deref(), source, paint)));
        }
        Kind::Call { .. } => parts.push(bubble(r, paint, &call(m), true)),
        Kind::ContactCard(card) => parts.push(bare(r, kinds::contact(card, paint))),
        Kind::Location(info) => parts.push(bare(r, kinds::location(info, paint))),
        Kind::OaMessage(list) if !list.is_empty() => parts.push(bare(r, kinds::official(list, paint))),
        Kind::StickerSet { title, thumbnail } => {
            parts.push(bare(r, kinds::sticker_set(title, thumbnail.as_deref(), paint)));
        }
        Kind::Zinstant { title, text, thumbnail }
            if !(title.is_empty() && text.is_empty() && thumbnail.is_none() && m.card_buttons.is_empty()) =>
        {
            parts.push(bare(r, kinds::zinstant(m, title, text, thumbnail.as_deref(), paint)));
        }
        Kind::Zinstant { .. } if !has_text => {
            let text = "Tin nhắn chưa hỗ trợ hiển thị trên phiên bản hiện tại";
            parts.push(bubble(r, paint, &line("", text), true));
        }
        Kind::BankCard { url } => parts.push(bare(r, kinds::bank(url, paint))),
        Kind::Poll(_) => parts.push(bubble(r, paint, &super::groups::poll_card(r), true)),
        Kind::Placeholder { text, .. } => {
            parts.push(bubble(r, paint, &line("system-lock-screen-symbolic", text), true))
        }
        Kind::Recalled => {
            let text = rows::label("Tin nhắn đã được thu hồi", &["dim", "recalled"]);
            parts.push(bubble(r, paint, &text, false));
        }
        Kind::Unsupported { raw_type } => {
            parts.push(bubble(
                r,
                paint,
                &line("", &format!("[{}]", raw_type.chars().take(40).collect::<String>())),
                true,
            ));
        }
        Kind::Zinstant { .. } | Kind::OaMessage(_) | Kind::Ecard(_) | Kind::Notice { .. } | Kind::System => {
            parts.push(words(paint, true));
        }
    }
    // An answer without words of its own still says what it answers.
    if let Some(q) = quote.filter(|q| q.parent().is_none()) {
        parts.insert(0, bubble(r, paint, &q, false));
    }
    if m.status == Status::Sending {
        parts.iter().for_each(|p| p.set_opacity(0.7));
    }
    if parts.len() == 1 {
        return parts.remove(0);
    }
    let out = column(3);
    for part in parts {
        out.append(&Hug::new(&part, if m.is_mine { 1.0 } else { 0.0 }));
    }
    out.upcast()
}

/// The middle of the chat: system lines, greeting cards, reminders.
pub(super) fn centre(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let text = match &m.kind {
        Kind::Notice { text, .. } if !text.is_empty() => text,
        _ => &m.text,
    };
    match &m.kind {
        Kind::Ecard(card) => Hug::new(&kinds::ecard(r, card, paint), 0.5).upcast(),
        _ => {
            // "Xem" of a system line is the first button the server gave with it.
            let button = m.card_buttons.iter().find(|b| b.enabled);
            match button {
                Some(b) => kinds::notice(
                    text,
                    Some((&b.label, "win.card-button", (m.id.as_str(), b.r#ref.as_str()).to_variant())),
                ),
                None => kinds::notice(text, None),
            }
        }
    }
}

const FOLDER: &str = "[Thư mục] ";

/// The name of a folder that was sent packed as one file.
fn folder<'a>(m: &'a ChatMessage, name: &str) -> Option<&'a str> {
    m.text.strip_prefix(FOLDER).filter(|t| !t.is_empty() && name.to_lowercase().ends_with(".zip"))
}

fn file(r: &MessageRow, name: &str, size: i64, paint: &Paint) -> gtk::Widget {
    let m = &r.message;
    let folder = folder(m, name);
    let (name, sign) = folder.map_or((name, "text-x-generic-symbolic"), |f| (f, "folder-symbolic"));
    let card = uploads::card(m, name, sign, size, paint).unwrap_or_else(|| {
        let (card, tip) = rows::file_card(name, size, r.received.as_ref());
        if folder.is_some()
            && let Some(tile) = card.first_child().and_downcast::<gtk::Image>()
        {
            tile.set_icon_name(Some(sign));
        }
        rows::opens(m, &card, tip).upcast()
    });
    let out = kept::builder().orientation(gtk::Orientation::Vertical).css_classes(["card", "file"]).build();
    out.append(&card);
    out.upcast()
}

fn call(m: &ChatMessage) -> gtk::Widget {
    let Kind::Call { video, missed, title, detail, .. } = &m.kind else { return line("", "") };
    let name = match (missed, video) {
        (true, _) => "call-missed-symbolic",
        (false, true) => "camera-video-symbolic",
        (false, false) => "call-start-symbolic",
    };
    let card = rows::card(name, title, detail);
    if *missed && let Some(tile) = card.first_child() {
        tile.add_css_class("missed");
    }
    let out = column(8);
    out.append(&card);
    for one in m.card_buttons.iter().filter(|b| b.enabled) {
        let button = gtk::Button::builder().label(&one.label).css_classes(["call-back"]).focus_on_click(false).build();
        let tip = if one.r#ref != "call:back" {
            one.label.as_str()
        } else if *video {
            "Gọi lại video"
        } else {
            "Gọi lại"
        };
        button.set_tooltip_text(Some(tip));
        button.set_action_target_value(Some(&(m.id.as_str(), one.r#ref.as_str()).to_variant()));
        button.set_action_name(Some("win.card-button"));
        out.append(&button);
    }
    out.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_links_are_opened() {
        assert!(link_target("HTTPS://a.vn/x").is_some());
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "ssh://a", "a.vn", "https://a\nb"] {
            assert!(link_target(bad).is_none(), "{bad}");
        }
        assert!(is_invite("https://zalo.me/g/abc12") && is_invite("http://chat.zaloapp.com/g/x"));
        assert!(!is_invite("https://zalo.me/0900") && !is_invite("https://evilzalo.me/g/x"));
    }

    #[test]
    fn a_folder_comes_as_a_packed_file() {
        let m = crate::demo::message("c", "1", ("2", "An"), 0, "[Thư mục] Ảnh cưới");
        assert_eq!(folder(&m, "Ảnh cưới.ZIP"), Some("Ảnh cưới"));
        assert_eq!(folder(&m, "Ảnh cưới.pdf"), None);
    }
}
