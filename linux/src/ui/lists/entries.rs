//! What the conversation list is made of, line by line, and how each line looks (the Mac's `ConversationListRows`).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use olaz_core::conversations::{ConversationLabel, ConversationSummary};
use olaz_core::messages::{ContactSearchState, ContactSearchStatus};
use olaz_core::{MentionCandidate, message_preview_label};
use olaz_wire::ChatMessage;

use super::super::compose::emoticon;
use super::super::kept::{Kept, column, row, set_class};
use super::super::places::Place;
use super::super::{Ui, rows};
use super::mentions::{self, Mention};
use crate::model::{Mailbox, Model};

pub(in crate::ui) const MY_CLOUD: &str = "Cloud của tôi";

/// One line. Lines of a kind there is once are the same row from one redraw to the next.
#[derive(Clone, PartialEq)]
pub(in crate::ui) enum Entry {
    Banner {
        icon: &'static str,
        lead: &'static str,
        text: &'static str,
        lock: bool,
    },
    /// The tiles, and which of them is open.
    Pins(Vec<ChatRow>, Option<String>),
    Section(String),
    Chat(ChatRow),
    Strangers(StrangerRow),
    Phone(String, Rc<ContactSearchState>),
    Hit(Rc<Hit>),
    More,
    Mention(Rc<Mention>),
}

/// What a conversation row or tile shows; compared to redraw only the ones that changed.
#[derive(Clone, PartialEq)]
pub(in crate::ui) struct ChatRow {
    pub(in crate::ui) chat: ConversationSummary,
    pinned: bool,
    /// "Đang tắt đến 14:30".
    muted: Option<String>,
    typing: Option<String>,
    /// Marked "chưa đọc" by hand.
    mark: bool,
    label: Option<(String, String)>,
    stranger: bool,
    myself: bool,
    archived: bool,
}

#[derive(Clone, PartialEq)]
pub(in crate::ui) struct StrangerRow {
    chats: usize,
    unread: i64,
    newest: ConversationSummary,
}

/// A message the search over every chat found.
#[derive(Clone, PartialEq)]
pub(in crate::ui) struct Hit {
    pub(super) message: ChatMessage,
    pub(super) chat: Option<ConversationSummary>,
    pub(super) myself: bool,
    /// Pieces of the text; true for the words that were looked for.
    pub(super) snippet: Vec<(String, bool)>,
}

impl Entry {
    pub(in crate::ui) fn id(&self) -> &str {
        match self {
            Self::Banner { .. } => "#banner",
            Self::Pins(..) => "#pins",
            Self::Section(title) => title,
            Self::Chat(row) => &row.chat.id,
            Self::Strangers(_) => "#strangers",
            Self::Phone(..) => "#phone",
            Self::Hit(hit) => &hit.message.id,
            Self::More => "#more",
            Self::Mention(m) => &m.message.id,
        }
    }

    pub(in crate::ui) fn chat_id(&self) -> Option<&str> {
        match self {
            Self::Chat(row) => Some(&row.chat.id),
            _ => None,
        }
    }
}

pub(super) fn chat_row(model: &Model, chat: ConversationSummary, now_ms: i64) -> ChatRow {
    let id = chat.id.as_str();
    let extras = &model.extras;
    let label = extras.label_by_conversation.get(id).and_then(|l| extras.labels.iter().find(|x| x.id == *l));
    let myself = model.self_chat() == Some(id);
    ChatRow {
        pinned: model.is_pinned(&chat),
        muted: muted_text(model, id, now_ms),
        typing: model.typing_text(&chat),
        mark: chat.unread == 0 && model.flags.has_unread_mark(id),
        label: label.map(|l| (l.name.clone(), l.color_hex.clone())),
        stranger: !myself && extras.stranger_ids.contains(id),
        archived: model.flags.flags_for(id) & olaz_core::conversations::FLAG_ARCHIVED != 0,
        myself,
        chat,
    }
}

/// "Đang tắt đến 14:30", with the day when that is not today. `None` while the chat notifies.
pub(super) fn muted_text(model: &Model, id: &str, now_ms: i64) -> Option<String> {
    let mute = model.notifications.mutes.get(id).filter(|m| m.is_active(now_ms))?;
    let until = mute.until_ms();
    let hour = until.and_then(rows::local).and_then(|d| d.format("%H:%M").ok());
    let other_day = until.filter(|ms| rows::day_number(*ms) != rows::day_number(now_ms));
    let day = other_day.and_then(rows::local).and_then(|d| d.format("%d/%m").ok());
    Some(mute.format_status_text(hour.as_deref(), day.as_deref()))
}

/// The lines of a mailbox: tiles for the pinned chats of the inbox, one line for all strangers, the other chats.
pub(super) fn mailbox_entries(mailbox: Mailbox, chats: Vec<ChatRow>, selected: Option<&str>) -> Vec<Entry> {
    let mut out = Vec::with_capacity(chats.len() + 2);
    match mailbox {
        Mailbox::Other => out.push(Entry::Banner {
            icon: "folder-symbolic",
            lead: "Khác",
            text: "giữ các nhóm đông người và tin ít quan trọng, không làm phiền bạn.",
            lock: false,
        }),
        Mailbox::Hidden => out.push(UNLOCKED),
        _ => {}
    }
    let (pins, chats): (Vec<_>, Vec<_>) = chats.into_iter().partition(|r| mailbox == Mailbox::Inbox && r.pinned);
    if !pins.is_empty() {
        let selected = selected.filter(|id| pins.iter().any(|p| p.chat.id == *id)).map(str::to_owned);
        out.push(Entry::Pins(pins, selected));
    }
    out.extend(chats.into_iter().map(|mut row| {
        // Everyone there is one.
        row.stranger &= mailbox != Mailbox::Strangers;
        Entry::Chat(row)
    }));
    out
}

/// Where the strangers' line goes: at the place of the newest of them.
pub(super) fn add_strangers(entries: &mut Vec<Entry>, model: &Model) {
    let folder: std::collections::HashSet<&str> = model.extras.stranger_folder_ids.iter().map(String::as_str).collect();
    let strangers: Vec<_> =
        model.visible().enumerate().filter(|(_, c)| folder.contains(c.id.as_str()) && !model.is_pinned(c)).collect();
    let Some((at, newest)) = strangers.first().map(|(at, c)| (*at, (*c).clone())) else { return };
    let before: std::collections::HashSet<&str> = model.visible().take(at).map(|c| c.id.as_str()).collect();
    let line = StrangerRow {
        chats: strangers.len(),
        unread: i64::try_from(strangers.iter().filter(|(_, c)| c.unread > 0).count()).unwrap_or(0),
        newest,
    };
    let place = entries.iter().rposition(|e| match e {
        Entry::Chat(row) => before.contains(row.chat.id.as_str()),
        _ => true,
    });
    entries.insert(place.map_or(0, |p| p + 1), Entry::Strangers(line));
}

pub(super) const UNLOCKED: Entry = Entry::Banner {
    icon: "changes-allow-symbolic",
    lead: "Đang mở khoá.",
    text: "Tự khoá lại khi bạn rời Olaz một phút.",
    lock: true,
};

// MARK: Drawing

/// A round coloured mark. The colour comes from the server or the phone.
pub(super) fn dot(color: &str, size: i32) -> gtk::Label {
    let color = gdk::RGBA::parse(color).unwrap_or(gdk::RGBA::BLUE);
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0 to 1")]
    let [r, g, b] = [color.red(), color.green(), color.blue()].map(|x| (x.clamp(0.0, 1.0) * 65535.0) as u16);
    let look = pango::AttrList::new();
    look.insert(pango::AttrColor::new_foreground(r, g, b));
    look.insert(pango::AttrSize::new(size * pango::SCALE));
    gtk::Label::builder().label("●").attributes(&look).valign(gtk::Align::Center).build()
}

pub(in crate::ui) fn cloud_face(size: i32) -> gtk::Widget {
    let icon = gtk::Image::builder().icon_name("weather-overcast-symbolic").pixel_size(size * 43 / 100);
    let face = icon.css_classes(["cloud-face"]).width_request(size).height_request(size);
    face.halign(gtk::Align::Center).valign(gtk::Align::Center).build().upcast()
}

/// The two lines are counted per paragraph, so a text of many short lines would show them all.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Face, name with its marks, time; two lines of text under them.
struct Frame {
    name: gtk::Label,
    marks: gtk::Box,
    time: gtk::Label,
    /// The text, and what stands at its end.
    bottom: gtk::Box,
}

impl Frame {
    fn new(out: &impl IsA<gtk::Box>, face: &impl IsA<gtk::Widget>, text: &gtk::Label) -> Self {
        let out = out.upcast_ref::<gtk::Box>();
        out.append(face);
        let words = column(1);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let top = row(5);
        let name = rows::label("", &["name"]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        top.append(&name);
        let marks = row(5);
        top.append(&marks);
        let time = rows::label("", &["time", "dim"]);
        time.set_hexpand(true);
        time.set_halign(gtk::Align::End);
        top.append(&time);
        words.append(&top);
        let bottom = row(6);
        text.add_css_class("two-lines");
        text.set_yalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_wrap(true);
        text.set_wrap_mode(pango::WrapMode::WordChar);
        text.set_lines(2);
        text.set_hexpand(true);
        bottom.append(text);
        words.append(&bottom);
        out.append(&words);
        Self { name, marks, time, bottom }
    }

    fn set_time(&self, ms: Option<i64>) {
        let time = ms.zip(glib::DateTime::now_local().ok());
        self.time.set_label(&time.map(|(ms, now)| rows::list_time(ms, &now)).unwrap_or_default());
    }
}

/// The line of a chat, kept from one chat to the next.
struct ChatLine {
    frame: Frame,
    face: rows::Face,
    person: gtk::Overlay,
    group: gtk::Image,
    /// The face of "Cloud của tôi".
    cloud: gtk::Widget,
    text: gtk::Label,
    badge: gtk::Label,
    dot: gtk::Box,
    /// What `marks` shows now: pinned, label, stranger, muted.
    marked: RefCell<Marks>,
}

type Marks = (bool, Option<(String, String)>, bool, Option<String>);

impl ChatLine {
    fn new(ui: &Rc<Ui>, out: &Kept) -> Self {
        out.set_spacing(10);
        out.add_css_class("conv");
        let faces = row(0);
        faces.set_valign(gtk::Align::Center);
        let face = rows::Face::new(44);
        let (person, group) = with_badge(&face.view);
        faces.append(&person);
        let cloud = cloud_face(44);
        faces.append(&cloud);
        let text = rows::label("", &["preview"]);
        let frame = Frame::new(out, &faces, &text);
        let badge = rows::unread_badge(1, false);
        frame.bottom.append(&badge);
        let dot = unread_dot();
        frame.bottom.append(&dot);
        ui.on_menu(out.upcast_ref(), |ui, row, x, y| {
            if let Some(line) = row.downcast_ref::<Kept>() {
                ui.chat_menu(row, &line.id(), x, y);
            }
        });
        Self { frame, face, person, group, cloud, text, badge, dot, marked: RefCell::default() }
    }

    fn show(&self, ui: &Ui, out: &Kept, row: &ChatRow) {
        let c = &row.chat;
        // Whose menu a click opens.
        out.set_id(&c.id);
        set_class(out, "unread", c.unread > 0);
        self.person.set_visible(!row.myself);
        self.cloud.set_visible(row.myself);
        if !row.myself {
            self.face.show(c.avatar.as_deref(), &c.name, &ui.images);
            self.group.set_visible(c.is_group);
        }
        self.frame.name.set_label(if row.myself { MY_CLOUD } else { &c.name });
        self.frame.set_time(c.preview.as_ref().and_then(|p| p.date_ms));
        let text = row.typing.as_ref().map_or_else(|| subtitle(row), |who| format!("{who}…"));
        self.text.set_label(&one_line(&text));
        set_class(&self.text, "typing", row.typing.is_some());
        set_class(&self.text, "dim", row.typing.is_none() && c.unread == 0);
        self.badge.set_visible(c.unread > 0);
        if c.unread > 0 {
            rows::count_unread(&self.badge, c.unread, row.muted.is_some());
        }
        self.dot.set_visible(c.unread == 0 && row.mark);
        let marks = (row.pinned, row.label.clone(), row.stranger, row.muted.clone());
        if *self.marked.borrow() != marks {
            self.mark(&marks);
            self.marked.replace(marks);
        }
        self.frame.marks.set_visible(self.frame.marks.first_child().is_some());
    }

    fn mark(&self, (pinned, label, stranger, muted): &Marks) {
        let marks = &self.frame.marks;
        while let Some(old) = marks.first_child() {
            marks.remove(&old);
        }
        let icon = |name: &str, tip: &str| {
            let icon = gtk::Image::builder().icon_name(name).pixel_size(12).css_classes(["dim"]).build();
            icon.set_tooltip_text(Some(tip));
            marks.append(&icon);
        };
        if *pinned {
            icon("view-pin-symbolic", "Đã ghim");
        }
        if let Some((name, color)) = label {
            let dot = dot(color, 8);
            dot.set_tooltip_text(Some(name));
            dot.update_property(&[gtk::accessible::Property::Label(&format!("Phân loại {name}"))]);
            marks.append(&dot);
        }
        if *stranger {
            marks.append(&rows::label("Người lạ", &["stranger"]));
        }
        if let Some(until) = muted {
            icon("notifications-disabled-symbolic", until);
        }
    }
}

/// A face with the sign of a group on it.
fn with_badge(face: &adw::Avatar) -> (gtk::Overlay, gtk::Image) {
    let over = gtk::Overlay::builder().child(face).valign(gtk::Align::Center).halign(gtk::Align::Center).build();
    let badge = gtk::Image::from_icon_name("system-users-symbolic");
    badge.set_pixel_size(10);
    badge.add_css_class("group-badge");
    badge.set_halign(gtk::Align::End);
    badge.set_valign(gtk::Align::End);
    badge.set_tooltip_text(Some("Nhóm"));
    over.add_overlay(&badge);
    (over, badge)
}

fn unread_dot() -> gtk::Box {
    let dot = row(0);
    dot.add_css_class("unread-dot");
    dot.set_valign(gtk::Align::Center);
    dot.set_tooltip_text(Some("Đánh dấu chưa đọc"));
    dot
}

impl Ui {
    pub(super) fn face(&self, c: &ConversationSummary, myself: bool, size: i32) -> gtk::Widget {
        if myself {
            return cloud_face(size);
        }
        let (face, badge) = with_badge(&rows::avatar(c.avatar.as_deref(), &c.name, size, &self.images));
        badge.set_visible(c.is_group);
        face.upcast()
    }

    pub(in crate::ui) fn draw_entry(self: &Rc<Self>, entry: &Entry, old: Option<gtk::Widget>) -> gtk::Widget {
        match entry {
            Entry::Banner { icon, lead, text, lock } => self.banner(icon, lead, text, *lock),
            Entry::Pins(pins, selected) => self.tiles(pins, selected.as_deref()),
            Entry::Section(title) => rows::label(title, &["list-section", "dim"]).upcast(),
            Entry::Chat(row) => {
                let (out, line) = Kept::or_new(old, |out| ChatLine::new(self, out));
                line.show(self, &out, row);
                out.upcast()
            }
            Entry::Strangers(line) => self.stranger_line(line),
            Entry::Phone(phone, found) => self.phone_line(phone, found),
            Entry::Hit(hit) => self.hit_line(hit),
            Entry::More => {
                let more = super::super::parts::link_button("Xem thêm");
                more.set_halign(gtk::Align::Center);
                more.add_css_class("more");
                self.on_click(&more, |ui| ui.more_hits());
                more.upcast()
            }
            Entry::Mention(m) => self.mention_line(m),
        }
    }

    /// A line that is not a chat: a click does `run`, the selection stays where it is.
    pub(super) fn entry_button(
        self: &Rc<Self>,
        content: &impl IsA<gtk::Widget>,
        run: impl Fn(&Rc<Self>) + 'static,
    ) -> gtk::Button {
        content.add_css_class("conv");
        let button = gtk::Button::builder().child(content).css_classes(["entry"]).focus_on_click(false).build();
        self.on_click(&button, run);
        button
    }

    pub(super) fn banner(self: &Rc<Self>, icon: &str, lead: &str, text: &str, lock: bool) -> gtk::Widget {
        let out = gtk::Box::builder().spacing(10).css_classes(["list-banner"]).build();
        out.append(&gtk::Image::from_icon_name(icon));
        let words = gtk::Label::builder()
            .use_markup(true)
            .label(format!("<b>{}</b> {}", glib::markup_escape_text(lead), glib::markup_escape_text(text)))
            .wrap(true)
            .width_chars(18)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["small"])
            .build();
        out.append(&words);
        if lock {
            let button = gtk::Button::builder().label("Khoá").css_classes(["lock"]).valign(gtk::Align::Center).build();
            self.on_click(&button, |ui| ui.relock_hidden());
            out.append(&button);
        }
        out.upcast()
    }

    /// A line of [`Frame`] that is built once.
    #[expect(clippy::too_many_arguments, reason = "the parts of one row")]
    fn line(
        &self,
        face: &gtk::Widget,
        name: &str,
        marks: &[gtk::Widget],
        time: Option<i64>,
        text: &gtk::Label,
        end: Option<gtk::Widget>,
        unread: bool,
    ) -> gtk::Box {
        let out = gtk::Box::builder().spacing(10).css_classes(["conv"]).build();
        set_class(&out, "unread", unread);
        let frame = Frame::new(&out, face, text);
        frame.name.set_label(name);
        marks.iter().for_each(|mark| frame.marks.append(mark));
        frame.marks.set_visible(!marks.is_empty());
        frame.set_time(time);
        text.set_label(&one_line(&text.label()));
        if let Some(end) = end {
            frame.bottom.append(&end);
        }
        out
    }

    fn tiles(self: &Rc<Self>, pins: &[ChatRow], selected: Option<&str>) -> gtk::Widget {
        let out = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(4)
            .max_children_per_line(4)
            .homogeneous(true)
            .css_classes(["pins"])
            .build();
        out.update_property(&[gtk::accessible::Property::Label("Đã ghim")]);
        for (at, pin) in pins.iter().enumerate() {
            let c = &pin.chat;
            let tile = column(4);
            tile.add_css_class("tile");
            if selected == Some(c.id.as_str()) {
                tile.add_css_class("selected");
            }
            let face = gtk::Overlay::builder().child(&self.face(c, pin.myself, 54)).halign(gtk::Align::Center).build();
            if let Some(sign) = unread_sign(pin) {
                sign.set_halign(gtk::Align::End);
                sign.set_valign(gtk::Align::Start);
                face.add_overlay(&sign);
            }
            tile.append(&face);
            // A person's given name is the last word.
            let short = match c.name.split_whitespace().last() {
                _ if pin.myself => "Cloud",
                Some(given) if !c.is_group => given,
                _ => &c.name,
            };
            let short = gtk::Label::builder().label(short).ellipsize(pango::EllipsizeMode::End).max_width_chars(9);
            tile.append(&short.build());
            let name = if pin.myself { MY_CLOUD } else { &c.name };
            let tip = if at < 9 { format!("{name} (Ctrl+{})", at + 1) } else { name.to_owned() };
            tile.set_tooltip_text(Some(&tip));
            self.add_chat_menu(&tile, &c.id);
            let child = gtk::FlowBoxChild::builder().child(&tile).name(&c.id).build();
            child.update_property(&[gtk::accessible::Property::Label(name)]);
            out.append(&child);
        }
        // The grid knows no current tile when the focus came from outside, and keeps the arrow keys to itself.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, last_line) = (Rc::downgrade(self), pins.len().saturating_sub(1) / 4);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
            let focus = gtk::prelude::GtkWindowExt::focus(&ui.window);
            let Some(tile) = focus.and_downcast::<gtk::FlowBoxChild>() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => ui.select(&tile.widget_name()),
                gdk::Key::Down if usize::try_from(tile.index()).is_ok_and(|at| at / 4 >= last_line) => {
                    ui.lists.view.scroll_to(1, gtk::ListScrollFlags::FOCUS, None);
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        out.add_controller(keys);
        let weak = Rc::downgrade(self);
        out.connect_child_activated(move |_, child| {
            if let Some(ui) = weak.upgrade() {
                ui.select(&child.widget_name());
            }
        });
        out.upcast()
    }

    fn stranger_line(self: &Rc<Self>, line: &StrangerRow) -> gtk::Widget {
        let c = &line.newest;
        let text = match &c.preview {
            Some(p) if !p.text.is_empty() => format!("{}: {}", c.name, p.text),
            _ => c.name.clone(),
        };
        let icon = gtk::Image::builder().icon_name("dialog-question-symbolic").pixel_size(20).build();
        icon.add_css_class("cloud-face");
        icon.set_size_request(44, 44);
        icon.set_valign(gtk::Align::Center);
        let time = c.preview.as_ref().and_then(|p| p.date_ms);
        let badge = (line.unread > 0).then(|| rows::unread_badge(line.unread, false).upcast());
        let text = rows::label(&text, if line.unread > 0 { &["preview"] } else { &["preview", "dim"] });
        let out = self.line(icon.upcast_ref(), "Tin nhắn từ người lạ", &[], time, &text, badge, line.unread > 0);
        out.set_tooltip_text(Some(&format!("{} hội thoại", line.chats)));
        self.entry_button(&out, |ui| ui.places.go(Place::Mail(Mailbox::Strangers))).upcast()
    }

    fn phone_line(self: &Rc<Self>, phone: &str, found: &ContactSearchState) -> gtk::Widget {
        let out = gtk::Box::builder().spacing(10).css_classes(["conv"]).build();
        let say = |text: &str| {
            let label = rows::label(text, &["preview", "dim"]);
            label.set_wrap(true);
            label.set_width_chars(16);
            label.set_hexpand(true);
            label
        };
        match (&found.status, &found.user) {
            (ContactSearchStatus::Found, Some(user)) => {
                out.append(&rows::avatar(user.avatar.as_deref(), &user.name, 44, &self.images));
                let words = column(1);
                words.set_valign(gtk::Align::Center);
                let name = rows::label(&user.name, &["name"]);
                name.set_ellipsize(pango::EllipsizeMode::End);
                words.append(&name);
                words.append(&rows::label(&format!("Số điện thoại: {phone}"), &["preview", "dim"]));
                out.append(&words);
                let (id, name, avatar) = (user.id.clone(), user.name.clone(), user.avatar.clone());
                let open = self.entry_button(&out, move |ui| {
                    let (id, name, avatar) = (id.clone(), name.clone(), avatar.clone());
                    ui.open_person(&MentionCandidate { id, name, avatar, is_all: false });
                });
                open.set_tooltip_text(Some("Nhắn tin"));
                return open.upcast();
            }
            (ContactSearchStatus::Error, _) => {
                out.append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
                let why = found.error.as_deref().unwrap_or("Không tìm thấy người dùng với số điện thoại này.");
                out.append(&say(why));
            }
            _ => {
                out.append(&gtk::Spinner::builder().spinning(true).build());
                out.append(&say("Đang tìm…"));
            }
        }
        out.upcast()
    }

    fn hit_line(self: &Rc<Self>, hit: &Rc<Hit>) -> gtk::Widget {
        let m = &hit.message;
        let name = match &hit.chat {
            _ if hit.myself => MY_CLOUD,
            Some(c) => &c.name,
            None => &m.sender_name,
        };
        let face = match &hit.chat {
            Some(c) => self.face(c, hit.myself, 44),
            None => rows::avatar(None, name, 44, &self.images).upcast(),
        };
        let text = rows::label("", &["preview", "dim"]);
        text.set_markup(&hit_markup(hit));
        let out = self.line(&face, name, &[], Some(m.date_ms), &text, None, false);
        let m = m.clone();
        self.entry_button(&out, move |ui| ui.open_at(m.clone())).upcast()
    }

    fn mention_line(self: &Rc<Self>, mention: &Rc<Mention>) -> gtk::Widget {
        let m = &mention.message;
        let face = rows::avatar(m.sender_avatar.as_deref(), &m.sender_name, 36, &self.images);
        face.set_valign(gtk::Align::Center);
        let text = rows::label(&format!("{}: {}", m.sender_name, m.text), &["preview", "dim"]);
        let (icon, class) = mentions::sign(mention.kind);
        let sign = gtk::Image::builder().icon_name(icon).pixel_size(12).css_classes([class]).build();
        sign.set_tooltip_text(Some(mention.kind.title()));
        let out = self.line(face.upcast_ref(), &mention.chat, &[sign.upcast()], Some(m.date_ms), &text, None, false);
        let m = m.clone();
        let button = self.entry_button(&out, move |ui| ui.open_at(m.clone()));
        button.set_tooltip_text(Some("Xem tin nhắn gốc"));
        button.upcast()
    }
}

fn unread_sign(row: &ChatRow) -> Option<gtk::Widget> {
    if row.chat.unread > 0 {
        return Some(rows::unread_badge(row.chat.unread, row.muted.is_some()).upcast());
    }
    row.mark.then(|| unread_dot().upcast())
}

fn subtitle(row: &ChatRow) -> String {
    let c = &row.chat;
    match &c.preview {
        Some(p) if !p.text.is_empty() => {
            format!("{}{}", if p.from_me { "Bạn: " } else { "" }, emoticon::replacing(&p.text))
        }
        _ if c.is_group && c.members > 0 => format!("{} thành viên", c.members),
        _ if row.myself => "Lưu trữ và truy cập nhanh những nội dung quan trọng".to_owned(),
        _ if c.is_group => "Nhóm".to_owned(),
        _ if row.stranger => "Chưa là bạn".to_owned(),
        _ => "Bạn bè".to_owned(),
    }
}

/// "Lan: … họp **nhóm** …": who wrote it (in a group, or me), then the text with the words that were looked for.
fn hit_markup(hit: &Hit) -> String {
    let m = &hit.message;
    let who = match &hit.chat {
        _ if m.is_mine => "Bạn: ".to_owned(),
        Some(c) if c.is_group && !m.sender_name.is_empty() => format!("{}: ", m.sender_name),
        _ => String::new(),
    };
    let mut out = glib::markup_escape_text(&who).to_string();
    if hit.snippet.is_empty() {
        out.push_str(&glib::markup_escape_text(&message_preview_label(m)));
    }
    for (text, found) in &hit.snippet {
        let text = glib::markup_escape_text(&text.replace('\n', " "));
        out.push_str(&if *found { format!("<b>{text}</b>") } else { text.to_string() });
    }
    out
}

/// The dot and the name of a label, with the number of its chats that have something unread.
pub(super) fn label_title(label: &ConversationLabel, unread: usize) -> gtk::Box {
    let out = gtk::Box::builder().spacing(8).build();
    out.append(&dot(&label.color_hex, 9));
    let name = if unread > 0 { format!("{} ({unread})", label.name) } else { label.name.clone() };
    let name = rows::label(&name, &[]);
    name.set_ellipsize(pango::EllipsizeMode::End);
    name.set_max_width_chars(30);
    out.append(&name);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::message;

    fn chat(id: &str) -> ConversationSummary {
        ConversationSummary {
            id: id.into(),
            is_group: false,
            name: id.into(),
            avatar: None,
            pinned: id == "ghim",
            members: 0,
            unread: 1,
            preview: None,
        }
    }

    #[test]
    fn strangers_share_one_line_at_the_newest() {
        let mut model = Model::default();
        model.flags.hidden_known = true;
        model.conversations = ["ghim", "a", "lạ1", "b", "lạ2"].map(chat).into();
        model.extras.stranger_folder_ids = vec!["lạ1".into(), "lạ2".into()];
        let rows = model.listing(Mailbox::Inbox, "").into_iter().map(|c| chat_row(&model, c, 0)).collect();
        let mut entries = mailbox_entries(Mailbox::Inbox, rows, Some("ghim"));
        add_strangers(&mut entries, &model);
        assert_eq!(entries.iter().map(Entry::id).collect::<Vec<_>>(), ["#pins", "a", "#strangers", "b"]);
        assert!(matches!(&entries[0], Entry::Pins(_, Some(open)) if open == "ghim"));
        assert!(matches!(&entries[2], Entry::Strangers(s) if s.unread == 2 && s.newest.id == "lạ1"));
    }

    #[test]
    fn found_words_are_escaped() {
        let hit = Hit {
            message: message("g1", "1", ("2", "<An>"), 0, "x"),
            chat: Some(ConversationSummary { is_group: true, ..chat("g1") }),
            myself: false,
            snippet: vec![("a & ".into(), false), ("<b>".into(), true)],
        };
        assert_eq!(hit_markup(&hit), "&lt;An&gt;: a &amp; <b>&lt;b&gt;</b>");
    }
}
