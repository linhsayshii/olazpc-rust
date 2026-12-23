//! The conversation list and what hangs on it: search over all chats, labels, hidden chats, the menu of a chat, the
//! quick switcher, "Nhắc bạn", zCloud. Wording and behaviour of the Mac's `ConversationList*`, `QuickSwitcher`,
//! `HiddenChatViews`, `ConversationLabelViews`, `MentionListView` and `Cloud*`.

mod cloud;
mod cloud_media;
mod entries;
mod find;
mod hidden;
mod labels;
mod mentions;
mod menu;
mod switcher;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::Command;
use olaz_core::conversations::{ConversationActionResult, ConversationLabel, ConversationSummary};
use olaz_store::Store;
use olaz_wire::ChatMessage;

use super::parts::column;
use super::places::Place;
use super::{Ui, rows};
use crate::demo;
use crate::model::Mailbox;
pub(super) use entries::{Entry, MY_CLOUD, cloud_face};
use entries::{add_strangers, chat_row, mailbox_entries};

/// What a button or an action does.
type Run = Box<dyn Fn(&Rc<Ui>)>;

pub(super) struct Lists {
    pub(super) view: gtk::ListView,
    /// The label button beside the search field.
    filter: gtk::MenuButton,
    /// Under the search field: the label that filters the inbox, the kinds of "Nhắc bạn", no network.
    pub(super) under: gtk::Box,
    chip: gtk::Box,
    offline: gtk::Label,
    /// "list", or "instead" when there is nothing to list.
    body: gtk::Stack,
    instead: gtk::Box,
    instead_drawn: RefCell<Option<Instead>>,
    /// The label that filters the inbox.
    label: RefCell<Option<String>>,
    /// The open label manager and what it shows.
    manager: RefCell<Option<labels::Manager>>,
    manager_drawn: RefCell<Vec<ConversationLabel>>,
    removal_seen: Cell<i64>,
    hidden: hidden::Hidden,
    find: find::Found,
    mentions: mentions::Mentions,
    cloud: cloud::Cloud,
}

/// What stands in the place of an empty list.
#[derive(Clone, PartialEq)]
enum Instead {
    Loading {
        stalled: bool,
    },
    Searching,
    /// The PIN field of "Trò chuyện ẩn".
    Locked,
    Empty {
        icon: &'static str,
        title: String,
        text: &'static str,
        unlocked: bool,
        /// Nothing can be hidden before there is a PIN: offer to set it.
        set_pin: bool,
    },
}

impl Lists {
    pub(super) fn new(view: &gtk::ListView) -> Self {
        let filter = gtk::MenuButton::builder().icon_name("user-bookmarks-symbolic").valign(gtk::Align::Center).build();
        filter.set_tooltip_text(Some("Lọc theo thẻ phân loại"));
        filter.update_property(&[gtk::accessible::Property::Label("Lọc theo thẻ phân loại")]);
        let chip =
            gtk::Box::builder().spacing(6).css_classes(["chip"]).halign(gtk::Align::Start).visible(false).build();
        let offline = rows::label("Không có kết nối mạng.", &["small", "offline"]);
        offline.set_visible(false);
        let under = column(6);
        under.set_margin_start(12);
        under.set_margin_end(12);
        under.append(&offline);
        under.append(&chip);
        let mentions = mentions::Mentions::new();
        under.append(&mentions.filter);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(view).vexpand(true);
        let instead = column(12);
        instead.set_valign(gtk::Align::Fill);
        let body = gtk::Stack::builder().vexpand(true).build();
        body.add_named(&scroll.build(), Some("list"));
        body.add_named(&instead, Some("instead"));
        Self {
            view: view.clone(),
            filter,
            under,
            chip,
            offline,
            body,
            instead,
            instead_drawn: RefCell::default(),
            label: RefCell::default(),
            manager: RefCell::default(),
            manager_drawn: RefCell::default(),
            removal_seen: Cell::new(0),
            hidden: hidden::Hidden::default(),
            find: find::Found::default(),
            mentions,
            cloud: cloud::Cloud::default(),
        }
    }

    /// The parts of the list column, from the top.
    pub(super) fn fill(&self, search_row: &gtk::Box, list: &gtk::Box) {
        search_row.append(&self.filter);
        list.append(search_row);
        list.append(&self.under);
        list.append(&self.body);
    }

    pub(super) fn scroll_to_top(&self) {
        if self.view.model().is_some_and(|m| m.n_items() > 0) {
            self.view.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
    }
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_lists(self: &Rc<Self>) {
        self.connect_labels();
        self.connect_hidden();
        self.connect_find();
        self.connect_mentions();
        self.connect_switcher();
        self.connect_cloud();
        self.connect_network();
        let go = |name: &str, keys: &[&str], run: Run| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    run(&ui);
                }
            });
            self.window.add_action(&action);
            if let Some(app) = self.window.application() {
                app.set_accels_for_action(&format!("win.{name}"), keys);
            }
        };
        for (at, place) in [
            Place::Mail(Mailbox::Inbox),
            Place::Mail(Mailbox::Other),
            Place::Mail(Mailbox::Unread),
            Place::Mail(Mailbox::Strangers),
            Place::Page("friends"),
            Place::Page("zcloud"),
            Place::Mail(Mailbox::Mentions),
        ]
        .into_iter()
        .enumerate()
        {
            let at = at + 1;
            go(&format!("go-{at}"), &[&format!("<Control><Alt>{at}")], Box::new(move |ui| ui.places.go(place)));
        }
        for at in 1..=9_usize {
            go(&format!("pin-{at}"), &[&format!("<Control>{at}")], Box::new(move |ui| ui.open_pinned_chat(at - 1)));
        }
        go(
            "search-chats",
            &["<Control><Shift>f"],
            Box::new(|ui| {
                ui.places.show_chats();
                ui.search.grab_focus();
            }),
        );
        go("toggle-pin", &["<Control><Shift>p"], Box::new(|ui| ui.toggle_open(true)));
        go("toggle-read", &["<Control><Shift>u"], Box::new(|ui| ui.toggle_open(false)));
        // Escape empties the search field first.
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |search| {
            if let Some(ui) = weak.upgrade()
                && search.text().is_empty()
            {
                ui.composer.grab_focus();
            }
            search.set_text("");
        });
        // The arrow keys go on from the field into the results.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let view = self.lists.view.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| match view.upgrade() {
            Some(view) if key == gdk::Key::Down => {
                view.child_focus(gtk::DirectionType::TabForward);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.search.add_controller(keys);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let shifted = key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK);
            match weak.upgrade() {
                Some(ui) if shifted || key == gdk::Key::Menu => {
                    ui.chat_menu_by_key();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.lists.view.add_controller(keys);
    }

    /// Without a network the list says so. The core finds out by itself that its connection died.
    // shortcut: the connection comes back with the core's next ping, up to a minute late; reconnect here once `Engine`
    // keeps the socket driver, as the Mac's `ZaloEngine+Reconnect` does.
    fn connect_network(self: &Rc<Self>) {
        if self.engine.is_none() {
            return;
        }
        let monitor = gio::NetworkMonitor::default();
        self.lists.offline.set_visible(!monitor.is_network_available());
        let offline = self.lists.offline.downgrade();
        monitor.connect_network_changed(move |_, available| {
            if let Some(offline) = offline.upgrade() {
                offline.set_visible(!available);
            }
        });
    }

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_lists(self: &Rc<Self>) {
        self.answer_prompt();
        let gone = {
            let model = self.model.borrow();
            let removal = model.ui.removal.as_ref();
            let new = removal.filter(|r| self.lists.removal_seen.replace(r.seq) != r.seq);
            self.selected.borrow().as_ref().is_some_and(|id| new.is_some_and(|r| r.ids.contains(id)))
        };
        // A deleted or hidden chat leaves the window; one that got locked too, but never under a running call.
        let locked = self.selected.borrow().as_deref().is_some_and(|id| self.model.borrow().is_locked(id));
        if gone || (locked && self.call.borrow().is_none()) {
            self.close_chat();
        }
        self.refresh_labels();
        self.refresh_hidden();
        self.refresh_mentions();
        self.refresh_cloud();
        let model = self.model.borrow();
        self.places.show_row(Place::Mail(Mailbox::Other), model.extras.archived_enabled);
        self.places.show_row(Place::MyCloud, model.self_chat().is_some());
    }

    /// The rows of the list, for the open mailbox or the search.
    pub(super) fn fill_list(self: &Rc<Self>) {
        let query = self.search.text().trim().to_owned();
        let mailbox = self.mailbox.get();
        let selected = self.selected.borrow().clone();
        let (entries, instead) = {
            let model = self.model.borrow();
            let now = crate::now_ms();
            for (mailbox, count) in
                [Mailbox::Inbox, Mailbox::Other, Mailbox::Strangers].into_iter().zip(model.unread_chats())
            {
                // As on the Mac, the unread mailbox itself has no number.
                self.places.count(Place::Mail(mailbox), count);
            }
            let row = |c: ConversationSummary| chat_row(&model, c, now);
            let waits = model.conversations.is_empty() || !model.flags.hidden_known;
            if waits {
                (Vec::new(), Some(Instead::Loading { stalled: self.lists.hidden.stalled.get() }))
            } else if !query.is_empty() {
                self.found_entries(&model, &query, now)
            } else if mailbox == Mailbox::Mentions {
                self.mention_entries(&model)
            } else if mailbox == Mailbox::Hidden {
                self.hidden_entries(&model, now)
            } else if let Some(label) = self.active_label(&model).filter(|_| mailbox == Mailbox::Inbox) {
                let chats: Vec<_> = model
                    .visible()
                    .filter(|c| model.extras.label_by_conversation.get(&c.id) == Some(&label.id))
                    .map(|c| Entry::Chat(row(c.clone())))
                    .collect();
                (chats, None)
            } else {
                let chats = model.listing(mailbox, "").into_iter().map(row).collect();
                let mut entries = mailbox_entries(mailbox, chats, selected.as_deref());
                if mailbox == Mailbox::Inbox {
                    add_strangers(&mut entries, &model);
                }
                (entries, None)
            }
        };
        let only_banner = entries.iter().all(|e| matches!(e, Entry::Banner { .. }));
        self.show_instead(instead.or_else(|| only_banner.then(|| self.empty_copy(mailbox))));

        self.syncing.set(true);
        self.splice(&self.conversations, &self.shown_conversations, entries, Entry::id);
        let position = selected
            .and_then(|id| self.shown_conversations.borrow().iter().position(|e| e.chat_id() == Some(id.as_str())));
        self.selection.set_selected(position.and_then(|p| u32::try_from(p).ok()).unwrap_or(gtk::INVALID_LIST_POSITION));
        self.syncing.set(false);
    }

    /// Copies of the Mac's `ConversationListEmpty`.
    fn empty_copy(&self, mailbox: Mailbox) -> Instead {
        let label = self.lists.label.borrow().is_some() && mailbox == Mailbox::Inbox;
        let (icon, title, text) = match mailbox {
            Mailbox::Unread => {
                ("object-select-symbolic", "Không có tin nhắn chưa đọc", "Bạn đã đọc hết mọi cuộc trò chuyện.")
            }
            Mailbox::Strangers => (
                "dialog-question-symbolic",
                "Không có tin nhắn từ người lạ",
                "Tin nhắn từ người chưa kết bạn sẽ hiện ở đây.",
            ),
            Mailbox::Hidden => (
                "view-conceal-symbolic",
                "Chưa có trò chuyện ẩn",
                "Chuột phải vào một cuộc trò chuyện và chọn Ẩn trò chuyện.",
            ),
            Mailbox::Other => {
                ("folder-symbolic", "Mục Khác đang trống", "Chuột phải vào một cuộc trò chuyện để chuyển nó sang Khác.")
            }
            Mailbox::Inbox if label => (
                "user-bookmarks-symbolic",
                "Chưa có cuộc trò chuyện",
                "Chuột phải vào một cuộc trò chuyện và chọn Phân loại để gắn nhãn này.",
            ),
            Mailbox::Inbox | Mailbox::Mentions => {
                ("chat-message-new-symbolic", "Chưa có cuộc trò chuyện", "Cuộc trò chuyện mới sẽ hiện ở đây.")
            }
        };
        let hidden = mailbox == Mailbox::Hidden;
        let set_pin = hidden && !self.model.borrow().flags.has_hidden_pin;
        Instead::Empty { icon, title: title.to_owned(), text, unlocked: hidden && !set_pin, set_pin }
    }

    fn show_instead(self: &Rc<Self>, new: Option<Instead>) {
        let lists = &self.lists;
        lists.body.set_visible_child_name(if new.is_some() { "instead" } else { "list" });
        if *lists.instead_drawn.borrow() == new {
            return;
        }
        while let Some(child) = lists.instead.first_child() {
            lists.instead.remove(&child);
        }
        let middle = column(10);
        middle.set_valign(gtk::Align::Center);
        middle.set_vexpand(true);
        middle.set_margin_start(20);
        middle.set_margin_end(20);
        let words = |text: &str, classes: &[&str]| {
            let label = gtk::Label::builder().label(text).wrap(true).width_chars(20).max_width_chars(34);
            let classes: Vec<_> = classes.iter().map(|c| (*c).to_owned()).collect();
            label.justify(gtk::Justification::Center).css_classes(classes).build()
        };
        let wait = |text: &str| {
            middle.append(&super::parts::waiting());
            middle.append(&words(text, &["dim"]));
        };
        match &new {
            None => {}
            Some(Instead::Loading { stalled: true }) => {
                wait("Không đọc được trạng thái trò chuyện ẩn — đang thử lại");
            }
            Some(Instead::Loading { stalled: false }) => wait("Đang đồng bộ hội thoại…"),
            Some(Instead::Searching) => wait("Đang tìm kiếm..."),
            Some(Instead::Locked) => self.draw_locked(&middle),
            Some(Instead::Empty { icon, title, text, unlocked, set_pin }) => {
                if *unlocked && let Entry::Banner { icon, lead, text, lock } = entries::UNLOCKED {
                    lists.instead.append(&self.banner(icon, lead, text, lock));
                }
                middle.append(&gtk::Image::builder().icon_name(*icon).pixel_size(40).css_classes(["dim"]).build());
                middle.append(&words(title, &["instead-title"]));
                if !text.is_empty() {
                    middle.append(&words(text, &["dim"]));
                }
                if *set_pin {
                    let button = gtk::Button::builder().label("Cài đặt mã PIN").css_classes(["wide"]).build();
                    button.set_halign(gtk::Align::Center);
                    button.set_action_name(Some("win.hidden-pin-set"));
                    middle.append(&button);
                }
            }
        }
        lists.instead.append(&middle);
        if new == Some(Instead::Locked) {
            // After the click in the sidebar, which takes the focus itself.
            let middle = middle.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(middle) = middle.upgrade() {
                    middle.child_focus(gtk::DirectionType::TabForward);
                }
            });
        }
        lists.instead_drawn.replace(new);
    }

    /// Whether `id` may be opened now. A hidden chat asks for its PIN first and is opened by that.
    pub(super) fn may_open(self: &Rc<Self>, id: &str) -> bool {
        let (known, locked, unlocked_other) = {
            let model = self.model.borrow();
            let other = model.ui.unlocked_id.as_deref().is_some_and(|open| open != id);
            (model.flags.hidden_known, model.is_locked(id), other)
        };
        if known && !locked {
            // The bypass belongs to the one chat that was opened with the PIN.
            if unlocked_other {
                self.model.borrow_mut().ui.unlocked_id = None;
                self.act(Command::DropHiddenUnlock);
            }
            return true;
        }
        // Until it is known which chats are hidden, any could be.
        if known {
            self.unlock_chat(id);
        }
        false
    }

    /// Empties the chat side of the window, and the core stops reading there.
    fn close_chat(self: &Rc<Self>) {
        self.leave_chat();
        if let Some(engine) = &self.engine {
            engine.core.send(Command::CloseConversation);
        }
        self.refresh_list();
    }

    /// "Cloud của tôi" is the chat with myself.
    pub(super) fn open_my_cloud(self: &Rc<Self>) {
        let me = self.model.borrow().self_chat().map(str::to_owned);
        let Some(id) = me else { return };
        if self.model.borrow().conversation(&id).is_none() {
            self.model.borrow_mut().newcomer = Some(ConversationSummary {
                id: id.clone(),
                is_group: false,
                name: entries::MY_CLOUD.to_owned(),
                avatar: None,
                pinned: false,
                members: 0,
                unread: 0,
                preview: None,
            });
        }
        self.select(&id);
    }

    /// The sidebar follows: the chat with myself is a place of its own.
    pub(super) fn follow_my_cloud(&self, id: &str) {
        let mine = self.model.borrow().self_chat() == Some(id);
        if !self.search.text().is_empty() {
            return;
        }
        match self.places.now() {
            Place::Mail(Mailbox::Inbox) if mine => self.places.go(Place::MyCloud),
            Place::MyCloud if !mine => self.places.go(Place::Mail(Mailbox::Inbox)),
            _ => {}
        }
    }

    /// Opens the chat of a message and flashes it there.
    pub(super) fn open_at(self: &Rc<Self>, m: ChatMessage) {
        let (chat, id) = (m.conversation_id.clone(), m.id.clone());
        self.select(&chat);
        if self.selected.borrow().as_ref() != Some(&chat) {
            return;
        }
        self.jump_to(m);
        let ui = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(3000), move || {
            if let Some(ui) = ui.upgrade()
                && !ui.find.root.reveals_child()
                && ui.model.borrow().highlighted.as_ref() == Some(&id)
            {
                ui.highlight(None);
            }
        });
    }

    fn open_pinned_chat(self: &Rc<Self>, at: usize) {
        let id = self.shown_conversations.borrow().iter().find_map(|e| match e {
            Entry::Pins(pins, _) => Some(pins.get(at)?.chat.id.clone()),
            _ => None,
        });
        if let Some(id) = id {
            self.select(&id);
        }
    }

    /// The history of the account, once it is open.
    fn store(&self) -> Option<Arc<Mutex<Store>>> {
        self.engine.as_ref()?.store.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A command that answers with a text, done by the core or by the demo.
    async fn action(self: &Rc<Self>, command: Command) -> ConversationActionResult {
        if let Some(engine) = &self.engine {
            return engine.core.request_action(command).await;
        }
        let out = demo::hidden_action(&mut self.model.borrow_mut(), command);
        self.refresh();
        out
    }

    fn told(&self, result: ConversationActionResult) {
        match &self.engine {
            Some(engine) => engine.core.send(Command::ReportConversationActionResult(result)),
            None => self.show_toast(&result.text),
        }
    }
}
