//! The card of a poll in its bubble, the sheet "Bình chọn" and "Chi tiết bình chọn". The Mac's `PollViews`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::polls::{
    PollAction, PollActionResult, PollCapabilities, PollConfig, PollDetail, PollOption, PollPinOutcome, PollPinState,
    PollVoteDraft, PollVoters,
};
use olaz_wire::Kind;

use super::{button, clear, column, foot, page, wrapped};
use crate::model::MessageRow;
use crate::ui::hug::Hug;
use crate::ui::parts::{item, waiting};
use crate::ui::rows::{self, Paint};
use crate::ui::{Ui, icon_button};

/// Polls of one chat that are kept up to date.
const WATCHED: usize = 20;

fn day(ms: i64, format: &str) -> String {
    rows::local(ms).and_then(|d| d.format(format).ok()).map(Into::into).unwrap_or_default()
}

/// Icon, text and whether it is a warning (official `WYKB`).
fn settings(p: &PollDetail, whole: bool) -> Vec<(&'static str, String, bool)> {
    let mut out = Vec::new();
    if let Some(end) = p.expires_ms {
        let text = format!("Kết thúc lúc {}", day(end, "%H:%M %d/%m/%Y"));
        out.push(("alarm-symbolic", text, p.is_expired_at(crate::now_ms())));
    }
    if p.multi {
        out.push(("object-select-symbolic", "Chọn nhiều phương án".to_owned(), false));
    } else if whole {
        out.push(("object-select-symbolic", "Chỉ chọn một phương án".to_owned(), false));
    }
    if p.anonymous {
        out.push(("avatar-default-symbolic", "Ẩn người bình chọn".to_owned(), false));
    }
    if p.hide_preview {
        out.push(("view-conceal-symbolic", "Ẩn kết quả khi chưa bình chọn".to_owned(), false));
    }
    out
}

fn draw_settings(into: &gtk::Box, p: &PollDetail, whole: bool) {
    for (icon, text, warns) in settings(p, whole) {
        into.append(&noted(icon, &text, if warns { "danger" } else { "faint" }));
    }
}

fn noted(icon: &str, text: &str, class: &str) -> gtk::Box {
    let line = gtk::Box::builder().spacing(5).css_classes(["small", class]).build();
    line.append(&gtk::Image::builder().icon_name(icon).pixel_size(12).build());
    line.append(&rows::label(text, &[]));
    line
}

/// The bar behind an option, its text and its votes.
#[derive(Clone)]
struct Bar {
    root: gtk::Overlay,
    fill: gtk::DrawingArea,
    weight: Rc<Cell<f64>>,
    votes: gtk::Label,
    tick: gtk::Image,
}

impl Bar {
    fn new(option: &PollOption, weight: f64) -> Self {
        let share = Rc::new(Cell::new(weight));
        let fill = gtk::DrawingArea::new();
        let known = Rc::clone(&share);
        fill.set_draw_func(move |area, cairo, width, height| {
            let (color, weight) = (area.color(), known.get().clamp(0.0, 1.0));
            let strong = if weight >= 1.0 { 0.28 } else { 0.16 };
            cairo.set_source_rgba(color.red().into(), color.green().into(), color.blue().into(), strong);
            cairo.rectangle(0.0, 0.0, f64::from(width) * weight, height.into());
            // Nothing to do about a failed fill: the bar stays empty.
            let _ = cairo.fill();
        });
        let line = gtk::Box::builder().spacing(6).css_classes(["poll-text"]).build();
        let text = Hug::new(&wrapped(&option.content, &[]), 0.0);
        text.set_hexpand(true);
        line.append(&text);
        let tick = gtk::Image::builder().icon_name("object-select-symbolic").pixel_size(13).build();
        tick.set_tooltip_text(Some("Bạn đã chọn"));
        line.append(&tick);
        let votes = rows::label("", &["small", "faint"]);
        line.append(&votes);
        // The thin colour lies over the text: the text then decides the height, which a bar as the child would not ask for.
        fill.set_can_target(false);
        let root = gtk::Overlay::builder().child(&line).css_classes(["poll-option"]).build();
        root.set_overflow(gtk::Overflow::Hidden);
        root.add_overlay(&fill);
        let bar = Self { root, fill, weight: share, votes, tick };
        bar.show(option, weight);
        bar
    }

    fn show(&self, option: &PollOption, weight: f64) {
        self.weight.set(weight);
        self.fill.queue_draw();
        self.votes.set_label(&option.votes.to_string());
        self.tick.set_visible(option.voted);
        let share = (weight * 100.0).round();
        let chosen = if option.voted { ", đã chọn" } else { "" };
        let text = format!("{}, {} phiếu, {share}%{chosen}", option.content, option.votes);
        self.root.update_property(&[gtk::accessible::Property::Label(&text)]);
    }
}

fn acts(button: &gtk::Button, action: &str, id: &str) {
    button.set_action_target_value(Some(&id.to_variant()));
    button.set_action_name(Some(action));
}

/// The inside of the bubble of a poll. `r.poll` is `None` until the core has read it (`Command::WatchPoll`).
pub(in crate::ui) fn poll_card(r: &MessageRow, _paint: &Paint) -> gtk::Widget {
    let Kind::Poll(poll) = &r.message.kind else { return rows::plain(&r.message) };
    let (id, look) = (poll.poll_id.as_str(), r.poll_look);
    let out = column(7);
    out.add_css_class("poll");
    out.set_size_request(270, -1);
    let known = !id.is_empty();
    let news = if !poll.header.is_empty() {
        poll.header.clone()
    } else if known && !look.newest {
        format!("Có thành viên tham gia cuộc bình chọn: {}", poll.question)
    } else {
        String::new()
    };
    if !news.is_empty() {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let text = wrapped(&news, &["small"]);
        text.set_hexpand(true);
        line.append(&text);
        if known && !look.newest {
            let see = gtk::Button::builder().label("Xem").css_classes(["poll-link"]).valign(gtk::Align::Center).build();
            acts(&see, "win.poll", id);
            line.append(&see);
        }
        out.append(&line);
    }
    // As the official list: only the last message about a poll carries its card.
    if known && !look.newest {
        return out.upcast();
    }
    let title = |text: &str| {
        let label = wrapped(if text.is_empty() { "Bình chọn" } else { text }, &["name"]);
        label.set_lines(4);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label
    };
    let Some(p) = r.poll.as_ref().filter(|_| known) else {
        out.append(&title(&poll.question));
        if known && look.failed {
            let again = gtk::Button::builder().label("Thử lại").css_classes(["poll-button"]).build();
            acts(&again, "win.poll-retry", id);
            out.append(&again);
        } else if known {
            out.append(&gtk::Spinner::builder().spinning(true).halign(gtk::Align::Start).build());
        }
        return out.upcast();
    };
    if look.pinned {
        out.append(&noted("view-pin-symbolic", "Đã ghim", "faint"));
    }
    out.append(&title(if p.question.is_empty() { &poll.question } else { &p.question }));
    draw_settings(&out, p, false);
    if p.voter_count > 0 {
        let who = gtk::Button::builder().label(format!("{} người bình chọn", p.voter_count));
        let who = who.css_classes(["poll-link"]).halign(gtk::Align::Start).build();
        acts(&who, if p.voters_visible() { "win.poll-voters" } else { "win.poll" }, id);
        out.append(&who);
    }
    let shown = usize::try_from(PollConfig::default().display_options).unwrap_or(3);
    for option in p.options.iter().take(shown) {
        out.append(&Bar::new(option, p.weight(option)).root);
    }
    if p.options.len() > shown {
        let rest = format!("* Còn {} lựa chọn khác", p.options.len() - shown);
        out.append(&rows::label(&rest, &["small", "faint"]));
    }
    let text = match () {
        () if p.closed || (p.joined && p.hide_preview) => "Xem lựa chọn",
        () if p.joined => "Đổi lựa chọn",
        () => "Bình chọn",
    };
    let vote = gtk::Button::builder().label(text).css_classes(["poll-button"]).build();
    acts(&vote, "win.poll", id);
    out.append(&vote);
    out.upcast()
}

struct Option_ {
    id: String,
    content: String,
    button: gtk::ToggleButton,
    mark: gtk::Image,
    bar: Bar,
}

/// A new option the user is typing.
struct Added {
    id: String,
    root: gtk::Box,
    button: gtk::ToggleButton,
    mark: gtk::Image,
    field: gtk::Entry,
    twice: gtk::Label,
}

struct Vote {
    id: String,
    conv_id: String,
    question: String,
    config: PollConfig,
    ui: std::rc::Weak<Ui>,
    dialog: glib::WeakRef<adw::Dialog>,
    head: gtk::Box,
    options: gtk::Box,
    rows: RefCell<Vec<Option_>>,
    added: gtk::Box,
    new_rows: RefCell<Vec<Added>>,
    add: gtk::Button,
    closed: gtk::Box,
    error: gtk::Label,
    leave: gtk::Button,
    send: gtk::Button,
    draft: RefCell<Option<PollVoteDraft>>,
    drawn: RefCell<Option<(Option<PollDetail>, PollPinState, bool)>>,
    busy: Cell<bool>,
    /// The program moves a button itself.
    setting: Cell<bool>,
}

fn mark(image: &gtk::Image, multi: bool, on: bool) {
    image.set_icon_name(Some(match (multi, on) {
        (true, true) => "checkbox-checked-symbolic",
        (true, false) => "checkbox-symbolic",
        (false, true) => "radio-checked-symbolic",
        (false, false) => "radio-symbolic",
    }));
}

impl Vote {
    fn detail(&self) -> Option<PollDetail> {
        self.ui.upgrade()?.model.borrow().polls.details.get(&self.id).cloned()
    }

    fn change(self: &Rc<Self>, change: impl FnOnce(&mut PollVoteDraft)) {
        if let Some(draft) = &mut *self.draft.borrow_mut() {
            change(draft);
        }
        self.show_draft();
    }

    /// Draws what the server says, when it says something new.
    fn refresh(self: &Rc<Self>, ui: &Rc<Ui>) {
        let new = {
            let polls = &ui.model.borrow().polls;
            let pin = polls.pins.get(&self.id).cloned().unwrap_or_default();
            (polls.details.get(&self.id).cloned(), pin, polls.failed.contains(&self.id))
        };
        if self.drawn.borrow().as_ref() == Some(&new) {
            return;
        }
        let (detail, pin, failed) = new.clone();
        self.drawn.replace(Some(new));
        clear(&self.head);
        let Some(p) = detail else {
            if failed {
                self.head.append(&wrapped("Có lỗi xảy ra khi lấy thông tin bình chọn", &["dim"]));
                let again = button("Thử lại", "");
                acts(&again, "win.poll-retry", &self.id);
                self.head.append(&again);
            } else {
                self.head.append(&waiting());
            }
            return self.show_draft();
        };
        // An untouched draft follows the server; a choice in progress stays.
        if self.draft.borrow().as_ref().is_none_or(|d| !d.has_changes() && d.added.is_empty()) {
            self.draft.replace(Some(PollVoteDraft::new(&p)));
        }
        self.draw_head(ui, &p, &pin);
        let same = {
            let rows = self.rows.borrow();
            rows.len() == p.options.len()
                && rows.iter().zip(&p.options).all(|(r, o)| r.id == o.id && r.content == o.content)
        };
        if !same {
            clear(&self.options);
            let rows = p.options.iter().map(|o| self.option_row(o, p.weight(o))).collect();
            self.rows.replace(rows);
        }
        clear(&self.closed);
        let end = match () {
            () if p.closed => Some(("changes-prevent-symbolic", "Bình chọn đã đóng")),
            () if p.is_expired_at(crate::now_ms()) => Some(("alarm-symbolic", "Đã hết hạn")),
            () if p.hide_preview && p.joined => Some(("changes-prevent-symbolic", "Không thể thay đổi bình chọn")),
            () => None,
        };
        if let Some((icon, text)) = end {
            self.closed.append(&noted(icon, text, "dim"));
        }
        self.show_draft();
    }

    fn draw_head(self: &Rc<Self>, ui: &Rc<Ui>, p: &PollDetail, pin: &PollPinState) {
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = wrapped(if p.question.is_empty() { &self.question } else { &p.question }, &["big-name"]);
        title.set_hexpand(true);
        top.append(&title);
        let mut items = Vec::new();
        let mut add = |title: &str, run: fn(Rc<Self>, Rc<Ui>)| {
            let weak = Rc::downgrade(self);
            items.push(item(title, move |ui: &Rc<Ui>| {
                if let Some(vote) = weak.upgrade().filter(|v| !v.busy.get()) {
                    run(vote, Rc::clone(ui));
                }
            }));
        };
        // Official order: pin, share, lock.
        if pin.offers_pin() {
            if pin.pinned {
                add("Bỏ ghim bình chọn", |vote, ui| vote.act(ui, PollAction::Unpin));
            } else {
                add("Ghim lên đầu trò chuyện", |vote, ui| vote.pin(ui, None));
            }
        }
        add("Gửi vào nhóm", |vote, ui| vote.act(ui, PollAction::Share));
        if p.can_close && !p.closed {
            add("Khóa bình chọn", |vote, ui| vote.lock(ui));
        }
        let dots = gtk::Image::from_icon_name("view-more-symbolic");
        let menu = ui.menu(&dots, "Tùy chọn bình chọn", items);
        menu.set_valign(gtk::Align::Start);
        menu.add_css_class("dots");
        top.append(&menu);
        self.head.append(&top);

        let by = (!p.creator_name.is_empty()).then(|| format!("Tạo bởi {}", p.creator_name));
        let by: Vec<String> = by.into_iter().chain(p.created_ms.map(|ms| day(ms, "%d/%m"))).collect();
        if !by.is_empty() {
            self.head.append(&wrapped(&by.join(" - "), &["small", "dim"]));
        }
        if pin.pinned {
            self.head.append(&noted("view-pin-symbolic", "Đã ghim lên đầu trò chuyện", "dim"));
        }
        draw_settings(&self.head, p, true);
        if p.voter_count > 0 {
            let text = format!("{} người bình chọn", p.voter_count);
            if p.voters_visible() {
                let who =
                    gtk::Button::builder().label(&text).css_classes(["poll-link"]).halign(gtk::Align::Start).build();
                acts(&who, "win.poll-voters", &self.id);
                self.head.append(&who);
            } else {
                self.head.append(&rows::label(&text, &["small", "dim"]));
            }
        }
        if p.results_hidden() && !p.is_voting_locked_at(crate::now_ms()) {
            let text = "Người tham gia chỉ có thể thấy kết quả sau khi bình chọn.";
            self.head.append(&wrapped(text, &["small", "dim"]));
        }
    }

    fn option_row(self: &Rc<Self>, option: &PollOption, weight: f64) -> Option_ {
        let bar = Bar::new(option, weight);
        bar.root.set_hexpand(true);
        let mark = gtk::Image::new();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&mark);
        line.append(&bar.root);
        let button = gtk::ToggleButton::builder().child(&line).css_classes(["poll-choice"]).build();
        button.update_property(&[gtk::accessible::Property::Label(&option.content)]);
        let (weak, id) = (Rc::downgrade(self), option.id.clone());
        button.connect_toggled(move |_| {
            if let Some(vote) = weak.upgrade().filter(|v| !v.setting.get()) {
                vote.change(|draft| draft.toggle(&id));
            }
        });
        self.options.append(&button);
        Option_ { id: option.id.clone(), content: option.content.clone(), button, mark, bar }
    }

    /// Shows the choice, its effect on the numbers, and which buttons can be used.
    fn show_draft(self: &Rc<Self>) {
        let (detail, draft) = (self.detail(), self.draft.borrow());
        let (Some(p), Some(draft)) = (detail, draft.as_ref()) else {
            self.add.set_visible(false);
            self.send.set_visible(false);
            self.leave.set_label("Đóng");
            return;
        };
        let locked = p.is_voting_locked_at(crate::now_ms());
        let free = !locked && !self.busy.get();
        let after = draft.applied(&p);
        self.setting.set(true);
        for (row, option) in self.rows.borrow().iter().zip(&after.options) {
            let on = draft.selected().contains(&row.id);
            row.button.set_active(on);
            row.button.set_sensitive(free);
            mark(&row.mark, p.multi, on);
            row.bar.show(option, after.weight(option));
            // The mark at the left says it already.
            row.bar.tick.set_visible(false);
        }
        for (at, row) in self.new_rows.borrow().iter().enumerate() {
            let Some(new) = draft.added.iter().find(|a| a.id == row.id) else { continue };
            row.button.set_active(new.voted);
            row.button.set_sensitive(free && !new.text.trim().is_empty());
            mark(&row.mark, p.multi, new.voted);
            row.field.set_placeholder_text(Some(&format!("Lựa chọn {}", p.options.len() + at + 1)));
            row.twice.set_visible(draft.is_duplicate(&row.id, &p));
        }
        self.setting.set(false);
        let twice = draft.has_duplicates(&p);
        self.add.set_visible(p.allow_add && !locked && self.has_room(&p, draft));
        self.add.set_sensitive(!twice && free);
        self.send.set_visible(!locked);
        self.send.set_sensitive(free && draft.can_submit() && !twice);
        self.leave.set_label(if locked { "Đóng" } else { "Hủy" });
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(locked || !draft.has_changes());
        }
    }

    fn has_room(&self, p: &PollDetail, draft: &PollVoteDraft) -> bool {
        i64::try_from(p.options.len() + draft.added.len()).unwrap_or(i64::MAX) < self.config.max_options
    }

    fn add_row(self: &Rc<Self>) {
        let mut id = String::new();
        if let Some(draft) = &mut *self.draft.borrow_mut() {
            id = draft.add_row();
        }
        if id.is_empty() {
            return;
        }
        let mark = gtk::Image::new();
        let button = gtk::ToggleButton::builder().child(&mark).css_classes(["poll-choice"]).build();
        button.set_tooltip_text(Some("Chọn lựa chọn mới"));
        button.update_property(&[gtk::accessible::Property::Label("Chọn lựa chọn mới")]);
        let max = i32::try_from(self.config.max_option).unwrap_or(120);
        let field = gtk::Entry::builder().hexpand(true).max_length(max).build();
        let remove = icon_button("window-close-symbolic", "Xóa lựa chọn");
        remove.add_css_class("flat");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&button);
        line.append(&field);
        line.append(&remove);
        let twice = wrapped("Phương án được thêm đã tồn tại", &["small", "danger"]);
        let root = column(2);
        root.append(&line);
        root.append(&twice);
        self.added.append(&root);

        let (weak, own) = (Rc::downgrade(self), id.clone());
        button.connect_toggled(move |button| {
            if let Some(vote) = weak.upgrade().filter(|v| !v.setting.get()) {
                vote.change(|draft| draft.set_added_voted(&own, button.is_active()));
            }
        });
        let (weak, own) = (Rc::downgrade(self), id.clone());
        field.connect_changed(move |field| {
            let Some(vote) = weak.upgrade() else { return };
            vote.change(|draft| {
                draft.added.iter_mut().filter(|a| a.id == own).for_each(|a| a.text = field.text().into());
            });
        });
        // Official: Enter in the last option opens the next one.
        let (weak, own) = (Rc::downgrade(self), id.clone());
        field.connect_activate(move |field| {
            let Some(vote) = weak.upgrade() else { return };
            let last = vote.new_rows.borrow().last().is_some_and(|r| r.id == own);
            if last && !field.text().trim().is_empty() && vote.add.is_visible() && vote.add.is_sensitive() {
                vote.add_row();
            }
        });
        let (weak, own) = (Rc::downgrade(self), id.clone());
        remove.connect_clicked(move |_| {
            let Some(vote) = weak.upgrade() else { return };
            let gone = {
                let mut rows = vote.new_rows.borrow_mut();
                rows.iter().position(|r| r.id == own).map(|at| rows.remove(at))
            };
            if let Some(gone) = gone {
                vote.added.remove(&gone.root);
            }
            vote.change(|draft| draft.remove_added(&own));
        });
        field.grab_focus();
        self.new_rows.borrow_mut().push(Added { id, root, button, mark, field, twice });
        self.show_draft();
    }

    fn say(&self, error: Option<&str>) {
        self.error.set_visible(error.is_some());
        self.error.set_label(error.unwrap_or_default());
    }

    fn set_busy(self: &Rc<Self>, busy: bool) {
        self.busy.set(busy);
        if busy {
            self.say(None);
        }
        self.show_draft();
    }

    /// Everything but a pin: one request, then the sheet closes (or stays for an unpin).
    fn act(self: Rc<Self>, ui: Rc<Ui>, action: PollAction) {
        let (id, conv_id, now_ms) = (self.id.clone(), self.conv_id.clone(), crate::now_ms());
        let command = match action {
            PollAction::Vote => {
                let Some(draft) = self.draft.borrow().clone() else { return };
                Command::VotePoll { id, conv_id, draft, detail: self.detail(), now_ms }
            }
            PollAction::Lock => Command::LockPoll { id, conv_id, now_ms },
            PollAction::Share => Command::SharePoll { id, conv_id },
            PollAction::Unpin => Command::UnpinPoll { id, conv_id },
            PollAction::Create | PollAction::Pin => return,
        };
        glib::spawn_future_local(async move {
            self.set_busy(true);
            let result = ui.poll_action(command).await;
            self.set_busy(false);
            if !result.ok {
                self.say(Some(result.message(action)));
            } else if !matches!(action, PollAction::Unpin) {
                super::close(&self.dialog);
            }
        });
    }

    fn lock(self: Rc<Self>, ui: Rc<Ui>) {
        glib::spawn_future_local(async move {
            let text = "Sau khi khóa, bạn & các thành viên khác sẽ không thể tiếp tục tham gia bình chọn";
            if ui.question("Khóa bình chọn?", text, "Khóa bình chọn", "Không", true).await {
                self.act(ui, PollAction::Lock);
            }
        });
    }

    /// A full board asks first: `confirming` is the pin that goes for this one.
    fn pin(self: Rc<Self>, ui: Rc<Ui>, confirming: Option<String>) {
        glib::spawn_future_local(async move {
            self.set_busy(true);
            let (id, conv_id) = (self.id.clone(), self.conv_id.clone());
            let outcome = match &ui.engine {
                Some(engine) => engine.core.request_poll_pin_outcome(id, conv_id, confirming).await,
                None => {
                    ui.run(Command::PinPoll { id, conv_id, confirming }).await;
                    PollPinOutcome::Done
                }
            };
            self.set_busy(false);
            match outcome {
                PollPinOutcome::Done => {}
                PollPinOutcome::NeedsConfirmation(ask) => {
                    let title = "Cập nhật danh sách ghim";
                    if ui.question(title, &ask.message(), "Cập nhật", "Hủy", false).await {
                        self.pin(ui, Some(ask.ref_id));
                    }
                }
                PollPinOutcome::Failed(result) => self.say(Some(result.message(PollAction::Pin))),
            }
        });
    }

    fn submit(self: Rc<Self>, ui: Rc<Ui>) {
        let (Some(p), Some(draft)) = (self.detail(), self.draft.borrow().clone()) else { return };
        if p.is_expired_at(crate::now_ms()) {
            return self.say(Some(&format!("Bình chọn {} đã hết hạn", p.question)));
        }
        glib::spawn_future_local(async move {
            // With hidden results a vote is for good.
            if p.hide_preview && !draft.votes_nothing() {
                let title = "Ẩn kết quả khi chưa bình chọn";
                if !ui.question(title, "Bạn không thể thay đổi lựa chọn", "Xác nhận", "Hủy", false).await
                {
                    return;
                }
            }
            self.act(ui, PollAction::Vote);
        });
    }
}

impl Ui {
    async fn poll_action(self: &Rc<Self>, command: Command) -> PollActionResult {
        match &self.engine {
            Some(engine) => engine.core.request_poll_action(command).await,
            None => {
                self.run(command).await;
                PollActionResult::ok()
            }
        }
    }

    /// Asks for the polls of the open chat, each once per visit: the core keeps them up to date from then on.
    pub(super) fn watch_polls(self: &Rc<Self>) {
        let Some(engine) = &self.engine else { return };
        let Some(chat) = self.selected.borrow().clone() else { return };
        let mut asked = self.groups.watched.borrow_mut();
        if asked.0 != chat {
            *asked = (chat.clone(), Default::default());
        }
        let model = self.model.borrow();
        let messages = model.windows.get(&chat).into_iter().flatten().rev();
        let polls = messages.filter_map(|m| match &m.kind {
            Kind::Poll(p) if !p.poll_id.is_empty() => Some(p),
            _ => None,
        });
        // shortcut: the newest messages only; an older poll is read once the newer ones are out of the loaded chat.
        for p in polls.take(WATCHED) {
            if asked.1.insert(p.poll_id.clone()) {
                let (id, now_ms) = (p.poll_id.clone(), crate::now_ms());
                let conv_id = if p.conversation_id.is_empty() { chat.clone() } else { p.conversation_id.clone() };
                engine.core.send(Command::WatchPoll { id: id.clone(), conv_id: conv_id.clone(), now_ms });
                engine.core.send(Command::RefreshPollPin { id, conv_id });
            }
        }
    }

    /// The chat of a poll and its question, as its message says.
    fn poll_home(&self, id: &str) -> (String, String) {
        let chat = self.selected.borrow().clone().unwrap_or_default();
        let model = self.model.borrow();
        let found = model.windows.get(&chat).into_iter().flatten().find_map(|m| match &m.kind {
            Kind::Poll(p) if p.poll_id == id => Some((p.conversation_id.clone(), p.question.clone())),
            _ => None,
        });
        let (conv_id, question) = found.unwrap_or_default();
        (if conv_id.is_empty() { chat } else { conv_id }, question)
    }

    pub(super) fn retry_poll(self: &Rc<Self>, id: &str) {
        let (conv_id, _) = self.poll_home(id);
        if let Some(engine) = &self.engine {
            engine.core.send(Command::RetryPoll { id: id.to_owned(), conv_id, now_ms: crate::now_ms() });
        }
    }

    pub(super) fn open_poll(self: &Rc<Self>, id: &str) {
        let (conv_id, question) = self.poll_home(id);
        if let Some(engine) = &self.engine {
            let (id, conv_id) = (id.to_owned(), conv_id.clone());
            engine.core.send(Command::WatchPoll { id: id.clone(), conv_id: conv_id.clone(), now_ms: crate::now_ms() });
            engine.core.send(Command::RefreshPollPin { id, conv_id });
        }
        let body = column(8);
        let [head, options, added, closed] = [6, 6, 6, 0].map(column);
        let add = button("Thêm lựa chọn", "");
        add.set_halign(gtk::Align::Start);
        for part in [head.upcast_ref::<gtk::Widget>(), options.upcast_ref(), added.upcast_ref()] {
            body.append(part);
        }
        body.append(&add);
        body.append(&closed);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&body);
        let content = page();
        content.append(&scroll.vexpand(true).build());
        let error = wrapped("", &["small", "danger"]);
        error.set_visible(false);
        content.append(&error);
        let (leave, send) = (button("Hủy", ""), button("Xác nhận", "suggested-action"));
        content.append(&foot(None, &[&leave, &send]));
        let dialog = Self::sheet("Bình chọn", 440, 560, &content);
        let vote = Rc::new(Vote {
            id: id.to_owned(),
            config: PollCapabilities::for_conversation(&conv_id).config,
            conv_id,
            question,
            ui: Rc::downgrade(self),
            dialog: dialog.downgrade(),
            head,
            options,
            rows: RefCell::default(),
            added,
            new_rows: RefCell::default(),
            add,
            closed,
            error,
            leave,
            send,
            draft: RefCell::default(),
            drawn: RefCell::default(),
            busy: Cell::new(false),
            setting: Cell::new(false),
        });
        let weak = Rc::downgrade(&vote);
        vote.add.connect_clicked(move |_| weak.upgrade().into_iter().for_each(|v| v.add_row()));
        super::closes(&vote.leave, &dialog);
        let weak = Rc::downgrade(&vote);
        self.on_click(&vote.send, move |ui| weak.upgrade().into_iter().for_each(|v| v.submit(Rc::clone(ui))));
        self.ask_before_closing(&dialog, "Bạn chưa lưu bình chọn của mình. Thoát bình chọn?", "Thoát", "Hủy");
        self.keep_drawn(&dialog, move |ui| vote.refresh(ui));
        dialog.present(Some(&self.window));
    }

    // MARK: Who voted

    pub(super) fn open_voters(self: &Rc<Self>, id: &str) {
        let content = page();
        let body = column(12);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&body);
        content.append(&scroll.vexpand(true).build());
        let dialog = Self::sheet("Chi tiết bình chọn", 400, 520, &content);
        dialog.present(Some(&self.window));
        self.load_voters(&body, id.to_owned());
    }

    fn load_voters(self: &Rc<Self>, body: &gtk::Box, id: String) {
        clear(body);
        body.append(&waiting());
        let (ui, body) = (Rc::clone(self), body.clone());
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => engine.core.request_poll_voters(id.clone()).await,
                None => Some(crate::demo::groups::voters(&ui.model.borrow(), &id)),
            };
            clear(&body);
            match found {
                Some(voters) => ui.draw_voters(&body, &voters),
                None => {
                    body.append(&wrapped("Không tải được danh sách người bình chọn", &["dim"]));
                    let again = button("Thử lại", "");
                    again.set_halign(gtk::Align::Start);
                    let weak = body.downgrade();
                    ui.on_click(&again, move |ui| {
                        weak.upgrade().into_iter().for_each(|body| ui.load_voters(&body, id.clone()));
                    });
                    body.append(&again);
                }
            }
        });
    }

    fn draw_voters(self: &Rc<Self>, body: &gtk::Box, voters: &PollVoters) {
        if voters.restricted || voters.groups.is_empty() {
            let text = if voters.restricted {
                "Danh sách người bình chọn không được hiển thị."
            } else {
                "Chưa có ai bình chọn."
            };
            return body.append(&wrapped(text, &["dim"]));
        }
        for group in &voters.groups {
            let part = column(6);
            part.append(&wrapped(&format!("{} ({})", group.content, group.votes), &["name"]));
            // shortcut: every voter is a widget; a list view if polls with thousands of votes turn out slow.
            for user in &group.users {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                line.append(&rows::avatar(user.avatar.as_deref(), &user.name, 28, &self.images));
                line.append(&rows::label(&user.name, &[]));
                if user.is_me {
                    line.append(&rows::label("Bạn", &["small", "dim"]));
                }
                part.append(&line);
            }
            body.append(&part);
        }
    }
}
