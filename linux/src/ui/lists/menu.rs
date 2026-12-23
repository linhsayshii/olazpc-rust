//! The menu of a chat (right click on a row or a tile), and what the core asks before doing some of it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use olaz_core::Command;
use olaz_core::conversations::{
    ConversationActionsState, ConversationPrompt, FLAG_ARCHIVED, FLAG_CANNOT_ARCHIVE, FLAG_CANNOT_DELETE,
    FLAG_CANNOT_HIDE, FLAG_CANNOT_MUTE, FLAG_CANNOT_PIN, FLAG_HIDDEN, FLAG_NO_PIN_MENU, FLAG_UNREAD_MARK, PIN_LIMIT,
    PinBoard,
};

use super::super::parts::column;
use super::super::{Ui, rows};
use super::entries::muted_text;
use super::hidden::Kind;

/// What the menu offers (the Mac's `ConversationMenuPlan`, sidebar preset). `Some(true)` is the first of each pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Plan {
    /// Pin, or take the pin away.
    pin: Option<bool>,
    /// To "Khác", or back to "Tin nhắn".
    archive: Option<bool>,
    label: bool,
    /// Mark read, or unread.
    read: Option<bool>,
    /// Mute, or unmute.
    mute: Option<bool>,
    /// Hide, or show again.
    hide: Option<bool>,
    delete: bool,
}

impl Plan {
    fn new(state: &ConversationActionsState, id: &str, pinned: bool, unread: bool, muted: bool) -> Self {
        let flags = state.flags_for(id);
        let has = |flag: i32| flags & flag != 0;
        // Only the chat with myself cannot be deleted.
        let delete = !has(FLAG_CANNOT_DELETE);
        // A group I am no longer in can only be deleted.
        if state.left.contains_key(id) {
            return Self { delete, ..Self::default() };
        }
        let hidden = has(FLAG_HIDDEN) || state.hidden_ids.contains(id);
        let read =
            if unread || has(FLAG_UNREAD_MARK) { Some(true) } else { state.mark_unread_enabled.then_some(false) };
        Self {
            pin: if has(FLAG_NO_PIN_MENU) || (!pinned && has(FLAG_CANNOT_PIN)) { None } else { Some(!pinned) },
            archive: (!has(FLAG_CANNOT_ARCHIVE)).then_some(!has(FLAG_ARCHIVED)),
            label: true,
            read: read.filter(|_| !hidden && delete),
            mute: if muted { Some(false) } else { (!has(FLAG_CANNOT_MUTE)).then_some(true) },
            hide: if !state.hidden_enabled || (!hidden && has(FLAG_CANNOT_HIDE)) { None } else { Some(!hidden) },
            delete,
        }
    }
}

/// Seconds until the next 8:00.
fn until_eight() -> i64 {
    let Ok(now) = glib::DateTime::now_local() else { return 3600 };
    let second = i64::from(now.hour()) * 3600 + i64::from(now.minute()) * 60 + i64::from(now.second());
    (8 * 3600 - second).rem_euclid(86_400).max(1)
}

/// A menu whose items run closures.
pub(super) struct Items {
    pub(super) section: gio::Menu,
    actions: gio::SimpleActionGroup,
    ui: std::rc::Weak<Ui>,
    next: Cell<u32>,
}

impl Items {
    pub(super) fn new(ui: &Rc<Ui>) -> Self {
        Self {
            section: gio::Menu::new(),
            actions: gio::SimpleActionGroup::new(),
            ui: Rc::downgrade(ui),
            next: Cell::new(0),
        }
    }

    pub(super) fn add(&self, into: &gio::Menu, title: &str, checked: Option<bool>, run: impl Fn(&Rc<Ui>) + 'static) {
        let name = self.next.replace(self.next.get() + 1).to_string();
        into.append(Some(title), Some(&format!("chat.{name}")));
        let action = match checked {
            Some(on) => gio::SimpleAction::new_stateful(&name, None, &on.to_variant()),
            None => gio::SimpleAction::new(&name, None),
        };
        let ui = std::rc::Weak::clone(&self.ui);
        action.connect_activate(move |_, _| {
            if let Some(ui) = ui.upgrade() {
                run(&ui);
            }
        });
        self.actions.add_action(&action);
    }

    fn command(&self, title: &str, command: Command) {
        self.add(&self.section, title, None, move |ui| ui.act(command.clone()));
    }

    /// Opens `menu` at a point of `row`. It hangs on `holder`: a row can be drawn again while its menu is open.
    pub(super) fn pop_up(&self, menu: &gio::Menu, holder: &gtk::Widget, row: &gtk::Widget, x: f64, y: f64) {
        let popover = gtk::PopoverMenu::from_model(Some(menu));
        popover.insert_action_group("chat", Some(&self.actions));
        popover.set_parent(holder);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(at) = row.compute_point(holder, &gtk::graphene::Point::new(x as f32, y as f32)) {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1)));
        }
        let before = self.ui.upgrade().and_then(|ui| gtk::prelude::GtkWindowExt::focus(&ui.window));
        let (weak, before) = (std::rc::Weak::clone(&self.ui), before.map(|w| w.downgrade()));
        popover.connect_closed(move |popover| {
            let (popover, weak, before) = (popover.clone(), std::rc::Weak::clone(&weak), before.clone());
            // The chosen action still runs after this signal. It can redraw what had the focus, which would then go to
            // any button.
            glib::idle_add_local_once(move || {
                popover.unparent();
                let Some(ui) = weak.upgrade().filter(|ui| ui.window.visible_dialog().is_none()) else { return };
                match before.and_then(|w| w.upgrade()).filter(gtk::prelude::WidgetExt::is_mapped) {
                    Some(before) => before.grab_focus(),
                    None => ui.composer.grab_focus(),
                };
            });
        });
        // GTK adds the lines between sections when idle; a menu opened before that is too short for them.
        glib::idle_add_local_once(move || popover.popup());
    }
}

impl Ui {
    /// Right click or long press opens the menu of a chat; the menu key does it for the open one.
    pub(super) fn add_chat_menu(self: &Rc<Self>, row: &gtk::Box, id: &str) {
        let id = id.to_owned();
        self.on_menu(row.upcast_ref(), move |ui, row, x, y| ui.chat_menu(row, &id, x, y));
    }

    /// Right click or long press on `row` runs `open` with the point.
    pub(super) fn on_menu(
        self: &Rc<Self>,
        row: &gtk::Widget,
        open: impl Fn(&Rc<Self>, &gtk::Widget, f64, f64) + 'static,
    ) {
        let open = {
            let (weak, row) = (Rc::downgrade(self), row.downgrade());
            Rc::new(move |x: f64, y: f64| {
                if let (Some(ui), Some(row)) = (weak.upgrade(), row.upgrade()) {
                    open(&ui, &row, x, y);
                }
            })
        };
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let on_click = Rc::clone(&open);
        click.connect_pressed(move |click, _, x, y| {
            click.set_state(gtk::EventSequenceState::Claimed);
            on_click(x, y);
        });
        row.add_controller(click);
        let press = gtk::GestureLongPress::builder().touch_only(true).build();
        press.connect_pressed(move |_, x, y| open(x, y));
        row.add_controller(press);
    }

    /// The menu key and Shift+F10: the tile with the focus, or else the open row.
    pub(super) fn chat_menu_by_key(self: &Rc<Self>) {
        let Some(focus) = gtk::prelude::GtkWindowExt::focus(&self.window) else { return };
        let tile = focus.downcast_ref::<gtk::FlowBoxChild>().map(|tile| tile.widget_name().to_string());
        if let Some(id) = tile.or_else(|| self.selected.borrow().clone()) {
            self.chat_menu(&focus, &id, 30.0, 30.0);
        }
    }

    fn plan(&self, id: &str) -> Option<Plan> {
        let model = self.model.borrow();
        let c = model.conversation(id)?;
        let muted = model.is_muted(id, crate::now_ms());
        Some(Plan::new(&model.flags, id, model.is_pinned(c), c.unread > 0, muted))
    }

    pub(super) fn chat_menu(self: &Rc<Self>, row: &gtk::Widget, id: &str, x: f64, y: f64) {
        let Some(plan) = self.plan(id) else { return };
        let (labels, label, muted) = {
            let model = self.model.borrow();
            let label = model.extras.label_by_conversation.get(id).cloned();
            (model.extras.labels.clone(), label, muted_text(&model, id, crate::now_ms()))
        };
        let (menu, own) = (gio::Menu::new(), || id.to_owned());
        let mut items = Items::new(self);
        let next_section = |items: &mut Items| {
            let section = std::mem::take(&mut items.section);
            if section.n_items() > 0 {
                menu.append_section(None, &section);
            }
        };
        match plan.pin {
            Some(true) => items.command("Ghim hội thoại", Command::PinConversation { id: own() }),
            Some(false) => items.command("Bỏ ghim hội thoại", Command::UnpinConversation { id: own() }),
            None => {}
        }
        next_section(&mut items);
        if let Some(to_other) = plan.archive {
            let title = if to_other { "Chuyển sang mục Khác" } else { "Chuyển sang Tin nhắn" };
            items.command(title, Command::MoveConversation { id: own(), to_other });
        }
        if plan.label {
            let (sub, list, last) = (gio::Menu::new(), gio::Menu::new(), gio::Menu::new());
            let choices = std::iter::once((None, "Không có phân loại".to_owned()));
            for (label_id, title) in choices.chain(labels.into_iter().map(|l| (Some(l.id), l.name))) {
                let (id, on) = (own(), label == label_id);
                items.add(&list, &title, Some(on), move |ui| {
                    let (conversation_id, label_id) = (id.clone(), label_id.clone());
                    ui.act(Command::SetConversationLabel { conversation_id, label_id });
                });
            }
            items.add(&last, "Quản lý thẻ phân loại…", None, |ui| ui.manage_labels());
            sub.append_section(None, &list);
            sub.append_section(None, &last);
            items.section.append_submenu(Some("Phân loại"), &sub);
        }
        match plan.read {
            Some(true) => items.command("Đánh dấu đã đọc", Command::MarkRead { id: own() }),
            Some(false) => items.command("Đánh dấu chưa đọc", Command::MarkConversationUnread { id: own() }),
            None => {}
        }
        next_section(&mut items);
        match plan.mute {
            Some(true) => {
                type Seconds = fn() -> i64;
                let sub = gio::Menu::new();
                let choices: [(&str, Seconds); 4] = [
                    ("Trong 1 giờ", || 3600),
                    ("Trong 4 giờ", || 4 * 3600),
                    ("Cho đến 8:00 AM", until_eight),
                    ("Cho đến khi được mở lại", || -1),
                ];
                for (title, seconds) in choices {
                    let id = own();
                    items.add(&sub, title, None, move |ui| {
                        let (conv_id, now_ms) = (id.clone(), crate::now_ms());
                        ui.act(Command::MuteConversation { conv_id, duration_secs: seconds(), now_ms });
                    });
                }
                items.section.append_submenu(Some("Tắt thông báo"), &sub);
            }
            Some(false) => {
                if let Some(until) = muted {
                    // An action that does not exist: a line that cannot be chosen.
                    items.section.append(Some(&until), Some("chat.none"));
                }
                let id = own();
                items.add(&items.section, "Bật thông báo", None, move |ui| {
                    ui.act(Command::UnmuteConversation { conv_id: id.clone(), now_ms: crate::now_ms() });
                });
            }
            None => {}
        }
        if let Some(hide) = plan.hide {
            let (id, title) = (own(), if hide { "Ẩn trò chuyện" } else { "Bỏ ẩn trò chuyện" });
            items.add(&items.section, title, None, move |ui| {
                let open = ui.model.borrow().ui.is_unlocked(&id);
                ui.hidden_sheet(if hide { Kind::Hide(id.clone()) } else { Kind::Unhide(id.clone(), !open) });
            });
        }
        next_section(&mut items);
        if plan.delete {
            items.command("Xóa hội thoại", Command::RequestDeleteConversation { id: own() });
        }
        next_section(&mut items);

        items.pop_up(&menu, self.lists.body.upcast_ref(), row, x, y);
    }

    /// Ctrl+Shift+P and Ctrl+Shift+U on the open chat.
    pub(super) fn toggle_open(self: &Rc<Self>, pin: bool) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let Some(plan) = self.plan(&id) else { return };
        match if pin { plan.pin } else { plan.read } {
            Some(true) if pin => self.act(Command::PinConversation { id }),
            Some(false) if pin => self.act(Command::UnpinConversation { id }),
            Some(true) => self.act(Command::MarkRead { id }),
            Some(false) => self.act(Command::MarkConversationUnread { id }),
            None => {}
        }
    }

    // MARK: What the core asks

    pub(super) fn answer_prompt(self: &Rc<Self>) {
        let Some(prompt) = self.model.borrow_mut().prompt.take() else { return };
        if let Some(engine) = &self.engine {
            engine.core.send(Command::DismissConversationPrompt);
        }
        match prompt {
            ConversationPrompt::Delete(id) => self.ask_delete(id),
            ConversationPrompt::PinBoard(id) => self.pin_board(id),
            ConversationPrompt::Hide(id) => self.hidden_sheet(Kind::Hide(id)),
            ConversationPrompt::Unhide(id) => {
                let open = self.model.borrow().ui.is_unlocked(&id);
                self.hidden_sheet(Kind::Unhide(id, !open));
            }
            ConversationPrompt::Unlock(id) => self.hidden_sheet(Kind::Open(id)),
        }
    }

    fn ask_delete(self: &Rc<Self>, id: String) {
        let dialog = adw::AlertDialog::new(
            Some("Toàn bộ nội dung trò chuyện sẽ bị xóa vĩnh viễn."),
            Some("Bạn có chắc chắn muốn xóa?"),
        );
        dialog.add_responses(&[("no", "Không"), ("yes", "Xóa")]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("no"));
        dialog.set_close_response("no");
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await == "yes" {
                ui.act(Command::ConfirmDeleteConversation { id });
            }
        });
    }

    fn name_of(&self, id: &str) -> String {
        let model = self.model.borrow();
        // A hidden chat keeps its name to itself here too.
        if model.flags.is_hidden(id) {
            return "Trò chuyện ẩn".to_owned();
        }
        let other = if id.starts_with('g') { "Nhóm" } else { "Người dùng Zalo" };
        model.conversation(id).map_or_else(|| other.to_owned(), |c| c.name.clone())
    }

    async fn read_board(&self, id: &str) -> Option<PinBoard> {
        if let Some(engine) = &self.engine {
            return engine.core.request_pin_board(id.to_owned()).await;
        }
        let model = self.model.borrow();
        let items: Vec<String> =
            model.conversations.iter().filter(|c| model.is_pinned(c)).map(|c| c.id.clone()).collect();
        let (limit, total) = (i32::try_from(PIN_LIMIT).ok()?, i32::try_from(items.len()).ok()?);
        Some(PinBoard { tab: 0, limit, total, need: total + 1 - limit, items })
    }

    /// No room for another pin: the user chooses what makes place.
    fn pin_board(self: &Rc<Self>, id: String) {
        let content = column(10);
        content.add_css_class("pin-board");
        let dialog = Self::sheet("Ghim hội thoại", 440, 480, &content);
        let board: Rc<RefCell<(Option<PinBoard>, BTreeSet<String>)>> = Rc::default();
        let words = gtk::Label::builder()
            .use_markup(true)
            .wrap(true)
            .width_chars(30)
            .justify(gtk::Justification::Center)
            .build();
        let list = column(0);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        let foot = gtk::Box::builder().spacing(10).halign(gtk::Align::End).build();
        let (no, yes) = (gtk::Button::with_label("Hủy"), gtk::Button::with_label("Ghim hội thoại"));
        yes.add_css_class("suggested-action");
        yes.set_sensitive(false);
        foot.append(&no);
        foot.append(&yes);
        content.append(&words);
        content.append(&scroll.vexpand(true).build());
        content.append(&foot);
        let closing = dialog.downgrade();
        no.connect_clicked(move |_| {
            if let Some(dialog) = closing.upgrade() {
                dialog.close();
            }
        });
        let draw = {
            let (weak, board, id) = (Rc::downgrade(self), Rc::clone(&board), id.clone());
            let (words, yes) = (words.downgrade(), yes.downgrade());
            Rc::new(move || {
                let (Some(ui), Some(words), Some(yes)) = (weak.upgrade(), words.upgrade(), yes.upgrade()) else {
                    return;
                };
                let (shown, removed) = &*board.borrow();
                let Some(shown) = shown else {
                    yes.set_sensitive(false);
                    return words.set_label("Không tải được danh sách ghim");
                };
                words.set_label(&format!(
                    "Bạn chỉ được ghim tối đa {} trò chuyện.\nĐể ghim trò chuyện <b>{}</b>, vui lòng bỏ ghim ít nhất \
                     {} trò chuyện bên dưới.",
                    shown.limit,
                    glib::markup_escape_text(&ui.name_of(&id)),
                    shown.need
                ));
                let left = shown.items.iter().filter(|x| !removed.contains(*x)).count();
                yes.set_sensitive(i32::try_from(left).is_ok_and(|left| left < shown.limit));
            })
        };
        let fill = {
            let (weak, board, list, draw) =
                (Rc::downgrade(self), Rc::clone(&board), list.downgrade(), Rc::clone(&draw));
            move || {
                draw();
                let (Some(ui), Some(list)) = (weak.upgrade(), list.upgrade()) else { return };
                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }
                let items = board.borrow().0.as_ref().map(|b| b.items.clone()).unwrap_or_default();
                for item in items {
                    let line = ui.board_line(&item);
                    let remove = gtk::Button::builder().label("Bỏ ghim").valign(gtk::Align::Center).build();
                    let (board, draw, gone) = (Rc::clone(&board), Rc::clone(&draw), line.downgrade());
                    remove.connect_clicked(move |_| {
                        board.borrow_mut().1.insert(item.clone());
                        if let Some(line) = gone.upgrade() {
                            line.set_visible(false);
                        }
                        draw();
                    });
                    line.append(&remove);
                    list.append(&line);
                }
            }
        };
        let fill = Rc::new(fill);
        let load = {
            let (weak, board, id) = (Rc::downgrade(self), Rc::clone(&board), id.clone());
            let fill = Rc::clone(&fill);
            move || {
                let (weak, board, id, fill) = (weak.clone(), Rc::clone(&board), id.clone(), Rc::clone(&fill));
                glib::spawn_future_local(async move {
                    let Some(ui) = weak.upgrade() else { return };
                    let new = ui.read_board(&id).await;
                    board.replace((new, BTreeSet::new()));
                    fill();
                });
            }
        };
        load();
        let (weak, closing) = (Rc::downgrade(self), dialog.downgrade());
        yes.connect_clicked(move |yes| {
            let Some(ui) = weak.upgrade() else { return };
            yes.set_sensitive(false);
            let unpin_ids = board.borrow().1.iter().cloned().collect();
            let command = Command::PinReplacing { unpin_ids, pin_id: id.clone() };
            let (closing, load) = (closing.clone(), load.clone());
            glib::spawn_future_local(async move {
                let result = ui.action(command).await;
                if result.ok
                    && let Some(dialog) = closing.upgrade()
                {
                    dialog.close();
                } else {
                    // Some of the pins may be gone although the new one failed: start again from what is there now.
                    load();
                }
            });
        });
        dialog.present(Some(&self.window));
    }

    fn board_line(&self, id: &str) -> gtk::Box {
        let line = gtk::Box::builder().spacing(10).css_classes(["board-line"]).build();
        let (hidden, avatar) = {
            let model = self.model.borrow();
            (model.flags.is_hidden(id), model.conversation(id).and_then(|c| c.avatar.clone()))
        };
        let name = self.name_of(id);
        if hidden {
            let lock = gtk::Image::from_icon_name("changes-prevent-symbolic");
            lock.set_size_request(34, 34);
            line.append(&lock);
        } else {
            line.append(&rows::avatar(avatar.as_deref(), &name, 34, &self.images));
        }
        let name = rows::label(&name, &[]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        name.set_hexpand(true);
        line.append(&name);
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olaz_core::ConversationLeaveType;

    #[test]
    fn what_a_chat_offers() {
        let mut state =
            ConversationActionsState { mark_unread_enabled: true, hidden_enabled: true, ..Default::default() };
        let plain = Plan::new(&state, "5", false, false, false);
        let all = Plan {
            pin: Some(true),
            archive: Some(true),
            label: true,
            read: Some(false),
            mute: Some(true),
            hide: Some(true),
            delete: true,
        };
        assert_eq!(plain, all);
        let other = Plan { pin: Some(false), read: Some(true), mute: Some(false), ..all };
        assert_eq!(Plan::new(&state, "5", true, true, true), other);
        // "Cloud của tôi".
        state.flags.insert("1".into(), FLAG_CANNOT_DELETE | FLAG_CANNOT_HIDE | FLAG_CANNOT_ARCHIVE);
        let mine = Plan { archive: None, read: None, hide: None, delete: false, ..all };
        assert_eq!(Plan::new(&state, "1", false, false, false), mine);
        state.hidden_ids.insert("7".into());
        assert_eq!(Plan::new(&state, "7", false, true, false), Plan { read: None, hide: Some(false), ..all });
        state.left.insert("g9".into(), ConversationLeaveType::Kick);
        assert_eq!(Plan::new(&state, "g9", true, true, true), Plan { delete: true, ..Default::default() });
    }
}
