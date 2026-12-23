//! "Trò chuyện ẩn": chats behind a PIN of 4 digits. The PIN goes to the core and is neither kept nor logged here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::Command;

use super::super::Ui;
use super::super::parts::{column, link_button};
use super::super::places::Place;
use super::Instead;
use super::entries::{Entry, chat_row, mailbox_entries};
use crate::demo;
use crate::model::{Mailbox, Model};

/// The PIN counts for a minute after the window was left.
const RELOCK_AFTER_MS: i64 = 60_000;

#[derive(Default)]
pub(super) struct Hidden {
    /// The chats the mailbox lists since its PIN was typed.
    unlocked: RefCell<Option<Vec<String>>>,
    /// The chats the search lists because its text is the PIN.
    pub(super) matches: RefCell<Vec<String>>,
    /// Since when another window has the keyboard.
    left_at: Cell<Option<i64>>,
    /// Which chats are hidden did not arrive for a long while.
    pub(super) stalled: Cell<bool>,
    watched: Cell<bool>,
    /// The lock beside the sidebar row.
    lock: RefCell<Option<gtk::Image>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Hide(String),
    /// True when the PIN has to be typed; false when the chat is open with it already.
    Unhide(String, bool),
    Open(String),
    SetPin,
    ChangePin,
    ResetPin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Introduce,
    CreatePin,
    ConfirmPin,
    EnterPin,
    UnhideConfirm,
    OldPin,
    NewPin,
    RepeatPin,
    ResetConfirm,
    HideSuccess,
    SetPinSuccess,
    ChangeSuccess,
}

/// What has to be done after a PIN was typed.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    None,
    Do(Work),
}

#[derive(Debug, PartialEq, Eq)]
enum Work {
    Hide(String),
    HideWithNewPin(String),
    Unhide(Option<String>),
    CheckToOpen(String),
    CheckOld(String),
    SetPin { pin: String, changed: bool },
}

const WRONG_PIN: &str = "Mã PIN không đúng. Vui lòng thử lại.";
const PIN_ALREADY_SET: &str = "Đã có mã PIN cho trò chuyện ẩn. Hãy dùng “Đổi mã PIN” nếu muốn đổi.";

/// The screens of one dialog and how they lead into each other (the Mac's `HiddenChatFlow`).
struct Flow {
    kind: Kind,
    screen: Screen,
    error: Option<String>,
    /// A new PIN that has to be typed once more.
    pending: Option<String>,
}

impl Flow {
    fn new(kind: Kind, has_pin: bool) -> Self {
        let screen = match &kind {
            Kind::Hide(_) if has_pin => Screen::EnterPin,
            Kind::Hide(_) => Screen::Introduce,
            Kind::Unhide(_, false) => Screen::UnhideConfirm,
            Kind::Unhide(..) | Kind::Open(_) => Screen::EnterPin,
            Kind::SetPin => Screen::CreatePin,
            Kind::ChangePin => Screen::OldPin,
            Kind::ResetPin => Screen::ResetConfirm,
        };
        Self { kind, screen, error: None, pending: None }
    }

    fn chat(&self) -> Option<&str> {
        match &self.kind {
            Kind::Hide(id) | Kind::Unhide(id, _) | Kind::Open(id) => Some(id),
            _ => None,
        }
    }

    fn title(&self) -> &'static str {
        match (self.screen, &self.kind) {
            (Screen::Introduce, _) => "Ẩn trò chuyện",
            (Screen::CreatePin, _) => "Đặt mã PIN",
            (Screen::ConfirmPin, _) => "Xác nhận lại mã PIN",
            (Screen::EnterPin, Kind::Hide(_)) => "Nhập mã PIN để ẩn trò chuyện",
            (Screen::EnterPin, Kind::Open(_)) => "Nhập mã PIN để mở trò chuyện",
            (Screen::EnterPin | Screen::UnhideConfirm, _) => "Bỏ ẩn trò chuyện",
            (Screen::OldPin | Screen::NewPin | Screen::RepeatPin, _) => "Đổi mã PIN",
            (Screen::ResetConfirm, _) => "Đặt lại mã PIN",
            (Screen::HideSuccess, _) => "Ẩn trò chuyện thành công",
            (Screen::SetPinSuccess, _) => "Cài đặt mã PIN thành công",
            (Screen::ChangeSuccess, _) => "Đổi mã PIN thành công",
        }
    }

    fn turn(&mut self, screen: Screen) -> Step {
        self.error = None;
        self.screen = screen;
        Step::None
    }

    fn submit(&mut self, pin: String) -> Step {
        let again = self.pending.as_ref() == Some(&pin);
        match (self.screen, &self.kind) {
            (Screen::CreatePin, _) => {
                self.pending = Some(pin);
                self.turn(Screen::ConfirmPin)
            }
            (Screen::NewPin, _) => {
                self.pending = Some(pin);
                self.turn(Screen::RepeatPin)
            }
            (Screen::ConfirmPin | Screen::RepeatPin, _) if !again => {
                self.error = Some(WRONG_PIN.to_owned());
                Step::None
            }
            (Screen::ConfirmPin, Kind::SetPin) => Step::Do(Work::SetPin { pin, changed: false }),
            (Screen::ConfirmPin, _) => Step::Do(Work::HideWithNewPin(pin)),
            (Screen::RepeatPin, _) => Step::Do(Work::SetPin { pin, changed: true }),
            (Screen::EnterPin, Kind::Hide(_)) => Step::Do(Work::Hide(pin)),
            (Screen::EnterPin, Kind::Unhide(..)) => Step::Do(Work::Unhide(Some(pin))),
            (Screen::EnterPin, Kind::Open(_)) => Step::Do(Work::CheckToOpen(pin)),
            (Screen::OldPin, _) => Step::Do(Work::CheckOld(pin)),
            _ => Step::None,
        }
    }

    fn back(&mut self) {
        self.pending = None;
        self.turn(if self.screen == Screen::RepeatPin { Screen::NewPin } else { Screen::CreatePin });
    }

    /// There is a PIN after all: ask for it, never put another in its place.
    fn pin_exists(&mut self) {
        self.pending = None;
        if matches!(self.kind, Kind::Hide(_)) {
            self.turn(Screen::EnterPin);
        } else {
            self.error = Some(PIN_ALREADY_SET.to_owned());
        }
    }

    /// The work is done. False when nothing more is to be said.
    fn succeeded(&mut self) -> bool {
        self.pending = None;
        let screen = match (&self.kind, self.screen) {
            (Kind::Hide(_), Screen::ConfirmPin) => Screen::HideSuccess,
            (Kind::SetPin, _) => Screen::SetPinSuccess,
            (Kind::ChangePin, _) => Screen::ChangeSuccess,
            _ => return false,
        };
        self.turn(screen);
        true
    }
}

/// Four digits, shown as dots. `done` runs with the fourth.
fn pin_field(done: impl Fn(String) + 'static) -> gtk::Entry {
    let field = gtk::Entry::builder()
        .visibility(false)
        .input_purpose(gtk::InputPurpose::Pin)
        .max_length(4)
        .width_chars(5)
        .max_width_chars(5)
        .xalign(0.5)
        .halign(gtk::Align::Center)
        .css_classes(["pin"])
        .build();
    field.update_property(&[gtk::accessible::Property::Label("Mã PIN")]);
    let done = Rc::new(done);
    field.connect_changed(move |field| {
        let text = field.text();
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        if digits != text {
            return field.set_text(&digits);
        }
        if digits.len() == 4 {
            let (field, done) = (field.downgrade(), Rc::clone(&done));
            // The fourth dot is drawn first.
            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                if let Some(field) = field.upgrade() {
                    field.set_text("");
                    done(digits);
                }
            });
        }
    });
    field
}

type Press = Box<dyn Fn(&Rc<Ui>, &Rc<Sheet>)>;

struct Sheet {
    flow: RefCell<Flow>,
    dialog: adw::Dialog,
    body: gtk::Box,
}

impl Ui {
    pub(super) fn connect_hidden(self: &Rc<Self>) {
        for (name, kind) in [
            ("hidden-pin-set", Kind::SetPin),
            ("hidden-pin-change", Kind::ChangePin),
            ("hidden-pin-reset", Kind::ResetPin),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.hidden_sheet(kind.clone());
                }
            });
            self.window.add_action(&action);
        }
        let weak = Rc::downgrade(self);
        // A short look at another window (a call, a dialog of the system) keeps the chats open.
        self.window.connect_is_active_notify(move |window| {
            let Some(ui) = weak.upgrade() else { return };
            if !window.is_active() {
                return ui.lists.hidden.left_at.set(Some(crate::now_ms()));
            }
            let left = ui.lists.hidden.left_at.take();
            if left.is_some_and(|at| crate::now_ms() - at >= RELOCK_AFTER_MS) {
                ui.relock_hidden();
            }
        });
        if let Some(line) = self.places.content(Place::Mail(Mailbox::Hidden)) {
            let lock = gtk::Image::from_icon_name("changes-prevent-symbolic");
            lock.set_tooltip_text(Some("Đang khoá"));
            line.append(&lock);
            self.lists.hidden.lock.replace(Some(lock));
        }
    }

    pub(super) fn refresh_hidden(self: &Rc<Self>) {
        let hidden = &self.lists.hidden;
        let (enabled, has_pin, known, covered) = {
            let model = self.model.borrow();
            // Any other search of four letters takes the PIN's place in the core: the mailbox is locked again then.
            let listed = hidden.unlocked.borrow();
            let covered = listed.as_ref().is_none_or(|ids| ids.iter().all(|id| model.ui.pin_search_ids.contains(id)));
            (model.flags.hidden_enabled, model.flags.has_hidden_pin, model.flags.hidden_known, covered)
        };
        if !covered {
            hidden.unlocked.take();
            self.refresh_list();
        }
        self.places.show_row(Place::Mail(Mailbox::Hidden), enabled);
        if let Some(lock) = &*hidden.lock.borrow() {
            lock.set_visible(has_pin && hidden.unlocked.borrow().is_none());
        }
        if known {
            hidden.stalled.set(false);
        } else if !hidden.watched.replace(true) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_seconds_local_once(30, move || {
                let Some(ui) = weak.upgrade() else { return };
                ui.lists.hidden.watched.set(false);
                let known = ui.model.borrow().flags.hidden_known;
                ui.lists.hidden.stalled.set(!known);
                ui.refresh_list();
            });
        }
    }

    pub(super) fn hidden_entries(&self, model: &Model, now: i64) -> (Vec<Entry>, Option<Instead>) {
        let unlocked = self.lists.hidden.unlocked.borrow();
        let Some(ids) = &*unlocked else {
            let locked = model.flags.has_hidden_pin.then_some(Instead::Locked);
            return (Vec::new(), Some(locked.unwrap_or_else(|| self.empty_hidden())));
        };
        let chats = ids.iter().filter(|id| model.flags.is_hidden(id)).filter_map(|id| model.conversation(id));
        (mailbox_entries(Mailbox::Hidden, chats.map(|c| chat_row(model, c.clone(), now)).collect(), None), None)
    }

    fn empty_hidden(&self) -> Instead {
        self.empty_copy(Mailbox::Hidden)
    }

    /// The chats the PIN opens; `None` when it is not the PIN. Nothing is unlocked by asking.
    pub(super) async fn hidden_search(&self, text: String) -> Option<Vec<String>> {
        let found = match &self.engine {
            Some(engine) => engine.core.request_hidden_search(text).await,
            None => demo::hidden_search(&self.model.borrow(), &text),
        };
        // The answer overtakes the change that carries this.
        self.model.borrow_mut().ui.pin_search_ids = found.clone().unwrap_or_default();
        found
    }

    async fn check_pin(&self, pin: String) -> bool {
        match &self.engine {
            Some(engine) => engine.core.request_bool(Command::CheckHiddenPin { pin }).await,
            None => demo::hidden_search(&self.model.borrow(), &pin).is_some(),
        }
    }

    /// The mailbox while it is locked.
    pub(super) fn draw_locked(self: &Rc<Self>, into: &gtk::Box) {
        if let Some(picture) = lock_picture() {
            let picture = gtk::Image::builder().paintable(&picture).pixel_size(132).build();
            into.append(&picture);
        }
        into.append(&gtk::Label::builder().label("Trò chuyện ẩn đang khoá").css_classes(["instead-title"]).build());
        into.append(&centred("Nhập mã PIN gồm 4 chữ số để xem các trò chuyện ẩn.", &["dim"]));
        let wrong = gtk::Label::builder().label("Mã PIN không đúng").css_classes(["error", "small"]).build();
        wrong.set_opacity(0.0);
        let (weak, says) = (Rc::downgrade(self), wrong.downgrade());
        let field = pin_field(move |pin| {
            let (weak, says) = (weak.clone(), says.clone());
            glib::spawn_future_local(async move {
                let Some(ui) = weak.upgrade() else { return };
                if let Some(ids) = ui.hidden_search(pin).await {
                    ui.lists.hidden.unlocked.replace(Some(ids));
                    ui.refresh_list();
                    return ui.refresh_hidden();
                }
                drop(ui);
                let Some(says) = says.upgrade() else { return };
                says.set_opacity(1.0);
                says.announce("Mã PIN không đúng", gtk::AccessibleAnnouncementPriority::Medium);
                glib::timeout_future(Duration::from_millis(2500)).await;
                says.set_opacity(0.0);
            });
        });
        into.append(&field);
        into.append(&wrong);
    }

    /// Forgets the PIN, and leaves a hidden chat that is open. For the app lock too.
    pub(in crate::ui) fn relock_hidden(self: &Rc<Self>) {
        self.lists.hidden.unlocked.take();
        self.lists.hidden.matches.take();
        self.model.borrow_mut().ui.relock();
        if let Some(engine) = &self.engine {
            engine.core.send(Command::RelockHidden);
        }
        let open = self.selected.borrow().clone();
        if open.is_some_and(|id| self.model.borrow().flags.is_hidden(&id)) {
            self.close_chat();
        }
        self.refresh_list();
        self.refresh_hidden();
    }

    /// The text of the search field changed: it may be the PIN, or no longer be it.
    pub(super) async fn search_pin(self: &Rc<Self>, text: &str) {
        let found = match text.chars().count() {
            4 => self.hidden_search(text.to_owned()).await,
            _ => None,
        };
        if self.search.text().trim() != text {
            return;
        }
        let ended = found.is_none() && self.lists.hidden.unlocked.borrow().is_none() && {
            let model = self.model.borrow();
            model.ui.unlocked_id.is_some() || !self.lists.hidden.matches.borrow().is_empty()
        };
        self.lists.hidden.matches.replace(found.unwrap_or_default());
        // Not while the mailbox itself is open: that lasts until "Khoá" or a minute away.
        if ended {
            self.relock_hidden();
        } else {
            self.refresh_list();
            self.refresh_hidden();
        }
    }

    /// Opens a hidden chat: at once when the search or the mailbox had the PIN, else after asking for it.
    pub(super) fn unlock_chat(self: &Rc<Self>, id: &str) {
        let id = id.to_owned();
        if !self.model.borrow().ui.pin_search_ids.contains(&id) {
            self.leave_chat();
            return self.hidden_sheet(Kind::Open(id));
        }
        self.model.borrow_mut().ui.unlocked_id = Some(id.clone());
        if let Some(engine) = &self.engine {
            engine.core.send(Command::UnlockFromPinSearch { id: id.clone() });
        }
        self.select(&id);
    }

    pub(super) fn hidden_sheet(self: &Rc<Self>, kind: Kind) {
        let body = column(14);
        body.add_css_class("hidden-sheet");
        let dialog = Self::sheet("", 400, -1, &body);
        let flow = RefCell::new(Flow::new(kind, self.model.borrow().flags.has_hidden_pin));
        let sheet = Rc::new(Sheet { flow, dialog, body });
        // The widgets know the sheet weakly: it lives as long as its dialog is open.
        let hold = Cell::new(Some(Rc::clone(&sheet)));
        sheet.dialog.connect_closed(move |_| drop(hold.take()));
        self.draw_sheet(&sheet);
        sheet.dialog.present(Some(&self.window));
        focus_field(&sheet.body);
    }

    fn draw_sheet(self: &Rc<Self>, sheet: &Rc<Sheet>) {
        let body = &sheet.body;
        while let Some(child) = body.first_child() {
            body.remove(&child);
        }
        let flow = sheet.flow.borrow();
        sheet.dialog.set_title(flow.title());
        let name = flow.chat().map(|id| {
            let model = self.model.borrow();
            model.conversation(id).map_or_else(
                || if id.starts_with('g') { "Nhóm" } else { "Người dùng Zalo" }.to_owned(),
                |c| c.name.clone(),
            )
        });
        let name = glib::markup_escape_text(&name.unwrap_or_default());
        let say = |text: &str| body.append(&centred(text, &[]));
        let small = |text: &str| body.append(&centred(text, &["dim", "small"]));
        let field = || {
            let (weak, sheet) = (Rc::downgrade(self), Rc::downgrade(sheet));
            body.append(&pin_field(move |pin| {
                if let (Some(ui), Some(sheet)) = (weak.upgrade(), sheet.upgrade()) {
                    let step = sheet.flow.borrow_mut().submit(pin);
                    ui.go_on(&sheet, step);
                }
            }));
        };
        let notice = || {
            small("<b>Chú ý:</b> Ghi nhớ mã PIN để xem lại trò chuyện. Trò chuyện sẽ mất nếu bạn cài đặt lại mã PIN.");
        };
        match flow.screen {
            Screen::Introduce => say(
                "Trò chuyện sẽ được ẩn khỏi danh sách tin nhắn. Chỉ có bạn mới có thể tìm thấy và mở lại chúng bằng \
                 cách sử dụng mã PIN.",
            ),
            Screen::CreatePin => {
                say("Nhập mã PIN");
                field();
                notice();
            }
            Screen::ConfirmPin => {
                say("Nhập lại mã PIN của bạn");
                field();
                notice();
            }
            Screen::EnterPin => {
                field();
                small("Quên mã PIN? Bạn phải cài đặt lại mã.");
                let reset = link_button("Đặt lại mã PIN");
                reset.set_halign(gtk::Align::Center);
                let (weak, dialog) = (Rc::downgrade(self), sheet.dialog.downgrade());
                reset.connect_clicked(move |_| {
                    if let (Some(ui), Some(dialog)) = (weak.upgrade(), dialog.upgrade()) {
                        dialog.close();
                        ui.hidden_sheet(Kind::ResetPin);
                    }
                });
                body.append(&reset);
            }
            Screen::UnhideConfirm => say(&format!("Bạn có muốn hiện lại trò chuyện <b>{name}</b> ?")),
            Screen::OldPin => {
                say("Nhập mã PIN cũ");
                field();
            }
            Screen::NewPin => {
                say("Nhập mã PIN mới");
                field();
            }
            Screen::RepeatPin => {
                say("Xác nhận lại mã PIN mới");
                field();
            }
            Screen::ResetConfirm => {
                say("Khi đặt lại mã PIN, tất cả trò chuyện đang được ẩn sẽ bị xoá (bao gồm toàn bộ nội dung cuộc trò \
                 chuyện). Bạn có muốn tiếp tục?")
            }
            Screen::HideSuccess => {
                say(&format!("Bạn đã ẩn trò chuyện <b>{name}</b> thành công."));
                say("Để mở các trò chuyện đã ẩn, bạn có thể nhập <b>mã PIN đã cài đặt hoặc tên trò chuyện ẩn</b> \
                     tại khung tìm kiếm.");
            }
            Screen::SetPinSuccess => say(
                "Chúc mừng bạn đã cài mã PIN thành công, bạn có thể dùng mã PIN này để ẩn các trò chuyện và mở lại \
                 các trò chuyện đã ẩn bằng cách tìm kiếm theo tên hoặc mã PIN vừa cài đặt.",
            ),
            Screen::ChangeSuccess => say("Mã PIN của bạn đã được đổi thành công"),
        }
        if let Some(error) = &flow.error {
            body.append(&centred(&glib::markup_escape_text(error), &["error", "small"]));
        }
        let line = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).margin_top(4).build();
        let button = |title: &str, class: Option<&str>, run: Press| {
            let button = gtk::Button::with_label(title);
            if let Some(class) = class {
                button.add_css_class(class);
            }
            let (weak, sheet) = (Rc::downgrade(self), Rc::downgrade(sheet));
            button.connect_clicked(move |_| {
                if let (Some(ui), Some(sheet)) = (weak.upgrade(), sheet.upgrade()) {
                    run(&ui, &sheet);
                }
            });
            line.append(&button);
        };
        let close = |title: &str, class| {
            button(
                title,
                class,
                Box::new(|_, sheet| {
                    sheet.dialog.close();
                }),
            );
        };
        const MAIN: Option<&str> = Some("suggested-action");
        match flow.screen {
            Screen::Introduce => {
                close("Hủy", None);
                button(
                    "Đặt mã PIN",
                    MAIN,
                    Box::new(|ui, sheet| {
                        let step = sheet.flow.borrow_mut().turn(Screen::CreatePin);
                        ui.go_on(sheet, step);
                    }),
                );
            }
            Screen::UnhideConfirm => {
                close("Hủy", None);
                button("Bỏ ẩn trò chuyện", MAIN, Box::new(|ui, sheet| ui.go_on(sheet, Step::Do(Work::Unhide(None)))));
            }
            Screen::ResetConfirm => {
                close("Đóng", None);
                button("Đặt lại mã PIN", Some("destructive-action"), Box::new(|ui, sheet| ui.reset_pin(sheet)));
            }
            Screen::HideSuccess | Screen::SetPinSuccess | Screen::ChangeSuccess => close("Đóng", MAIN),
            Screen::RepeatPin | Screen::ConfirmPin => {
                button(
                    "Quay lại",
                    None,
                    Box::new(|ui, sheet| {
                        sheet.flow.borrow_mut().back();
                        ui.go_on(sheet, Step::None);
                    }),
                );
                close("Hủy", None);
            }
            _ => close("Hủy", None),
        }
        drop(flow);
        body.append(&line);
        focus_field(body);
    }

    fn reset_pin(self: &Rc<Self>, sheet: &Rc<Sheet>) {
        let (ui, sheet) = (Rc::clone(self), Rc::clone(sheet));
        glib::spawn_future_local(async move {
            sheet.body.set_sensitive(false);
            let result = ui.action(Command::ResetHiddenPin).await;
            sheet.body.set_sensitive(true);
            if result.ok {
                ui.lists.hidden.unlocked.take();
                sheet.dialog.close();
            }
            ui.report(result);
        });
    }

    fn go_on(self: &Rc<Self>, sheet: &Rc<Sheet>, step: Step) {
        let Step::Do(work) = step else { return self.draw_sheet(sheet) };
        let (ui, sheet) = (Rc::clone(self), Rc::clone(sheet));
        glib::spawn_future_local(async move {
            sheet.body.set_sensitive(false);
            let more = ui.work(&sheet, work).await;
            sheet.body.set_sensitive(true);
            if more {
                ui.draw_sheet(&sheet);
            } else {
                sheet.dialog.close();
            }
        });
    }

    /// False when the dialog is done.
    async fn work(self: &Rc<Self>, sheet: &Rc<Sheet>, work: Work) -> bool {
        let id = sheet.flow.borrow().chat().unwrap_or_default().to_owned();
        // On failure these two say why themselves, except for a wrong PIN.
        let command = match work {
            Work::Hide(pin) => Command::HideConversation { id, pin },
            Work::Unhide(pin) => Command::UnhideConversation { id, pin },
            Work::HideWithNewPin(pin) => Command::HideConversationNewPin { id, pin },
            Work::SetPin { pin, changed } => Command::SetHiddenPin { pin, changed },
            Work::CheckToOpen(pin) => {
                if !self.check_pin(pin).await {
                    sheet.flow.borrow_mut().error = Some(WRONG_PIN.to_owned());
                    return true;
                }
                self.model.borrow_mut().ui.unlocked_id = Some(id.clone());
                if let Some(engine) = &self.engine {
                    engine.core.send(Command::UnlockHiddenConversation { id: id.clone() });
                }
                self.select(&id);
                return false;
            }
            Work::CheckOld(pin) => {
                let right = self.check_pin(pin).await;
                let mut flow = sheet.flow.borrow_mut();
                if right {
                    flow.turn(Screen::NewPin);
                } else {
                    flow.error = Some(WRONG_PIN.to_owned());
                }
                return true;
            }
        };
        let quiet = matches!(command, Command::HideConversationNewPin { .. } | Command::SetHiddenPin { .. });
        let result = self.action(command).await;
        if result.pin_exists {
            sheet.flow.borrow_mut().pin_exists();
            return true;
        }
        if result.bad_pin || (quiet && !result.ok) {
            sheet.flow.borrow_mut().error = Some(result.text);
            return true;
        }
        if quiet {
            return sheet.flow.borrow_mut().succeeded();
        }
        let ok = result.ok;
        self.report(result);
        !ok
    }
}

fn centred(markup: &str, classes: &[&str]) -> gtk::Label {
    let classes: Vec<_> = classes.iter().map(|c| (*c).to_owned()).collect();
    gtk::Label::builder()
        .use_markup(true)
        .label(markup)
        .wrap(true)
        .width_chars(20)
        .max_width_chars(44)
        .justify(gtk::Justification::Center)
        .css_classes(classes)
        .build()
}

fn focus_field(body: &gtk::Box) {
    let mut child = body.first_child();
    while let Some(widget) = child {
        if widget.is::<gtk::Entry>() {
            widget.grab_focus();
            return;
        }
        child = widget.next_sibling();
    }
}

/// The picture of the Mac's locked mailbox.
fn lock_picture() -> Option<gtk::gdk::Texture> {
    let bytes = include_bytes!("../../../../Sources/Olaz/Resources/Olaz/illo-lock.png");
    gtk::gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn hiding_the_first_chat_sets_a_pin() {
        let mut flow = Flow::new(Kind::Hide("5".into()), false);
        assert_eq!(flow.screen, Screen::Introduce);
        flow.turn(Screen::CreatePin);
        assert_eq!(flow.submit(pin("1234")), Step::None);
        assert_eq!(flow.submit(pin("1235")), Step::None);
        assert_eq!((flow.screen, flow.error.as_deref()), (Screen::ConfirmPin, Some(WRONG_PIN)));
        assert_eq!(flow.submit(pin("1234")), Step::Do(Work::HideWithNewPin(pin("1234"))));
        assert!(flow.succeeded());
        assert_eq!(flow.screen, Screen::HideSuccess);
        // Another device set a PIN meanwhile: it is asked for, not replaced.
        let mut flow = Flow::new(Kind::Hide("5".into()), false);
        flow.pin_exists();
        assert_eq!(flow.screen, Screen::EnterPin);
        assert_eq!(flow.submit(pin("0000")), Step::Do(Work::Hide(pin("0000"))));
        assert!(!flow.succeeded());
    }

    #[test]
    fn changing_the_pin_checks_the_old_one_and_repeats_the_new() {
        let mut flow = Flow::new(Kind::ChangePin, true);
        assert_eq!(flow.submit(pin("1111")), Step::Do(Work::CheckOld(pin("1111"))));
        flow.turn(Screen::NewPin);
        flow.submit(pin("2222"));
        flow.back();
        assert_eq!(flow.screen, Screen::NewPin);
        flow.submit(pin("3333"));
        assert_eq!(flow.submit(pin("2222")), Step::None);
        assert_eq!(flow.submit(pin("3333")), Step::Do(Work::SetPin { pin: pin("3333"), changed: true }));
        assert!(flow.succeeded());
    }

    #[test]
    fn opening_and_unhiding() {
        let mut open = Flow::new(Kind::Open("5".into()), true);
        assert_eq!(open.submit(pin("1234")), Step::Do(Work::CheckToOpen(pin("1234"))));
        assert_eq!(Flow::new(Kind::Unhide("5".into(), false), true).screen, Screen::UnhideConfirm);
        assert_eq!(Flow::new(Kind::Unhide("5".into(), true), true).screen, Screen::EnterPin);
        assert_eq!(Flow::new(Kind::ResetPin, true).title(), "Đặt lại mã PIN");
    }
}
