//! The window: sidebar, conversation list, chat, and the login page.

mod actions;
mod app;
mod bubble;
mod call;
mod cards;
mod compose;
mod groups;
mod hug;
mod images;
mod info;
mod lists;
mod parts;
mod people;
mod places;
mod received;
mod rows;
mod search;
mod stickers;
mod style;
mod tray;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::composer::ComposerOutcome;
use olaz_core::conversations::{ConversationPrompt, ConversationSummary, PIN_LIMIT};
use olaz_core::state::{LoginState, LoginStep};
use olaz_core::{Command, Phase};
use olaz_wire::{ChatMessage, strip_user_prefix};

use crate::engine::{Engine, Event};
use crate::host::HostEvent;
use crate::model::{Mailbox, MessageRow, Model, diff};
use crate::prefs::Prefs;
use crate::{Options, demo};
use actions::Reply;
use call::CallWindow;
use images::Images;
use info::Info;
use places::{Place, Places};
use rows::Paint;
use search::Find;
use tray::{Tray, Waiting};

/// What a conversation row shows; compared to redraw only the rows that changed.
#[derive(Clone, PartialEq)]
struct ConversationRow {
    conversation: ConversationSummary,
    pinned: bool,
    muted: bool,
    typing: Option<String>,
}

struct Ui {
    window: adw::ApplicationWindow,
    css: gtk::CssProvider,
    images: Rc<Images>,
    engine: Option<Engine>,
    model: RefCell<Model>,
    mailbox: Cell<Mailbox>,
    selected: RefCell<Option<String>>,
    /// The chat stays on its newest message until the user scrolls away from it.
    at_end: Cell<bool>,
    /// How to draw each row on the screen again.
    bound: RefCell<HashMap<glib::BoxedAnyObject, Rc<dyn Fn()>>>,
    /// True while the program itself changes the list, so that is not taken for a click.
    syncing: Cell<bool>,

    pages: gtk::Stack,
    login: Login,
    sidebar: gtk::Box,
    places: Places,
    account: gtk::Box,
    search: gtk::SearchEntry,
    list_title: gtk::Label,
    tiles: gtk::FlowBox,
    conversations: gio::ListStore,
    shown_conversations: RefCell<Vec<ConversationRow>>,
    selection: gtk::SingleSelection,

    chat: gtk::Stack,
    header: gtk::Box,
    wallpaper: gtk::Picture,
    messages: gio::ListStore,
    shown_messages: RefCell<Vec<MessageRow>>,
    message_view: gtk::ListView,
    message_scroll: gtk::ScrolledWindow,
    composer: gtk::TextView,
    placeholder: gtk::Label,
    send: gtk::Button,
    attach: gtk::Button,
    smile: gtk::Button,
    tray: Rc<Tray>,
    find: Find,
    /// The message to scroll to as soon as it is in the list.
    jump: RefCell<Option<String>>,
    reply_bar: Reply,
    reply: RefCell<Option<ChatMessage>>,
    /// Files dropped here join the tray.
    canvas: gtk::Overlay,
    /// Back to the newest message.
    newest: gtk::Button,
    toast: gtk::Revealer,
    toast_text: gtk::Label,
    /// The core's last toast that was shown.
    toast_seen: Cell<i64>,
    info: Info,
    call: RefCell<Option<Rc<CallWindow>>>,
    /// Who is in a group call whose window is not open yet.
    call_members: RefCell<(u32, Vec<olaz_call::GroupMember>)>,
    prefs: Prefs,

    // One part of the app each; what a part keeps is its own business.
    people: people::People,
    groups: groups::Groups,
    cards: cards::Cards,
    compose: compose::Compose,
    lists: lists::Lists,
    app: app::App,
}

struct Login {
    page: gtk::Box,
    title: gtk::Label,
    text: gtk::Label,
    qr: gtk::Picture,
    button: gtk::Button,
    spinner: gtk::Spinner,
}

pub fn open(app: &adw::Application, options: &Options) {
    adw::StyleManager::default().set_color_scheme(options.scheme);
    let (engine, events) = if options.demo {
        (None, None)
    } else {
        match Engine::start(crate::data_dir()) {
            Ok((engine, events)) => (Some(engine), Some(events)),
            Err(e) => {
                eprintln!("olaz: cannot start: {e}");
                return app.quit();
            }
        }
    };
    // The demo starts from the defaults and leaves nothing behind.
    let prefs = Prefs::open((!options.demo).then(|| crate::data_dir().join("settings.json")));
    let ui = Ui::build(app, engine, prefs);
    if options.demo {
        ui.model.replace(demo::model(if options.bench { 5000 } else { 0 }));
        if options.login_preview {
            ui.model.borrow_mut().session.phase = Phase::Login(LoginState {
                step: LoginStep::WaitingScan,
                qr_payload: Some("https://example.org/olaz-demo".to_owned()),
                qr_png: None,
            });
        }
    }
    ui.refresh();
    if options.demo && !options.login_preview {
        let first = ui.model.borrow().conversations.first().map(|c| c.id.clone());
        if let Some(id) = first {
            ui.select(&id);
        }
        let person = ui.model.borrow().conversations.iter().find(|c| !c.is_group).map(|c| c.id.clone());
        if let Some(id) = person.filter(|_| options.call_preview) {
            ui.demo_ring(&id);
        }
    }
    // The handlers hold the state weakly; the window owns it until it is closed.
    let owned = RefCell::new(Some(Rc::clone(&ui)));
    ui.window.connect_destroy(move |_| drop(owned.take()));
    ui.window.present();
    if options.bench {
        ui.bench_scroll();
    }
    for (own, film) in ui.engine.iter().flat_map(|e| e.films.clone()).enumerate() {
        let (ui, mut film) = (Rc::downgrade(&ui), film);
        glib::spawn_future_local(async move {
            while film.changed().await.is_ok() {
                let picture = film.borrow_and_update().clone();
                let Some(ui) = ui.upgrade() else { return };
                if let Some(call) = &*ui.call.borrow() {
                    call.show_picture(own == 1, picture.as_ref());
                }
            }
        });
    }
    if let Some(mut faces) = ui.engine.as_ref().map(|e| e.faces.clone()) {
        let ui = Rc::downgrade(&ui);
        glib::spawn_future_local(async move {
            while faces.changed().await.is_ok() {
                let pictures = faces.borrow_and_update().clone();
                let Some(ui) = ui.upgrade() else { return };
                if let Some(call) = &*ui.call.borrow() {
                    call.show_faces(pictures);
                }
            }
        });
    }
    if let Some(mut events) = events {
        let ui = Rc::clone(&ui);
        glib::spawn_future_local(async move {
            while let Some(event) = events.recv().await {
                // Everything already waiting is applied before one redraw.
                let mut next = Some(event);
                while let Some(event) = next {
                    match event {
                        Event::Changes(changes) => {
                            ui.announce(&changes);
                            ui.model.borrow_mut().apply(*changes);
                        }
                        Event::Host(HostEvent::Card(text)) => ui.show_toast(&text),
                        Event::Host(HostEvent::Banner(b)) => ui.notify(&b),
                        Event::Call(news) => ui.on_call(news),
                    }
                    next = events.try_recv().ok();
                }
                ui.refresh();
            }
        });
    }
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tip));
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    button.set_valign(gtk::Align::Center);
    button
}

const SOON: &str = "Phần này chưa có trên Linux";

/// A control of a part that is not written for Linux yet: it says so when clicked.
fn pending(button: gtk::Button) -> gtk::Button {
    button.set_action_name(Some("win.soon"));
    button
}

impl Ui {
    fn build(app: &adw::Application, engine: Option<Engine>, prefs: Prefs) -> Rc<Self> {
        let css = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Olaz")
            .default_width(1180)
            .default_height(780)
            .css_classes(["olaz"])
            .build();

        // Sidebar
        let places = Places::new();
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.add_css_class("sidebar-pane");
        sidebar.set_size_request(212, -1);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        top.append(&gtk::WindowControls::new(gtk::PackType::Start));
        top.set_size_request(-1, 46);
        sidebar.append(&gtk::WindowHandle::builder().child(&top).build());
        sidebar.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&places.list)
                .vexpand(true)
                .build(),
        );
        let account = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        account.add_css_class("account");
        sidebar.append(&account);

        // Conversation list
        let list_title =
            gtk::Label::builder().label("Tin nhắn").css_classes(["column-title"]).xalign(0.0).hexpand(true).build();
        let search =
            gtk::SearchEntry::builder().placeholder_text("Tìm kiếm").css_classes(["search"]).hexpand(true).build();
        let tiles = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(4)
            .max_children_per_line(4)
            .homogeneous(true)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(4)
            .build();
        let conversations = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection =
            gtk::SingleSelection::builder().model(&conversations).autoselect(false).can_unselect(true).build();
        let conversation_view =
            gtk::ListView::builder().model(&selection).css_classes(["conversations"]).vexpand(true).build();
        conversation_view.update_property(&[gtk::accessible::Property::Label("Cuộc trò chuyện")]);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("list-pane");
        list.set_size_request(312, -1);
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        title_row.set_margin_start(16);
        title_row.set_margin_end(10);
        title_row.append(&list_title);
        title_row.append(&pending(icon_button("document-edit-symbolic", "Tin nhắn mới")));
        title_row.set_size_request(-1, 46);
        list.append(&gtk::WindowHandle::builder().child(&title_row).build());
        let search_row = gtk::Box::builder().margin_start(12).margin_end(12).margin_bottom(9).build();
        search_row.append(&search);
        list.append(&search_row);
        list.append(&tiles);
        list.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&conversation_view)
                .vexpand(true)
                .build(),
        );

        // Chat
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("chat-header");
        let wallpaper = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
        let messages = gio::ListStore::new::<glib::BoxedAnyObject>();
        let message_view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(messages.clone())))
            .css_classes(["messages"])
            .build();
        message_view.update_property(&[gtk::accessible::Property::Label("Tin nhắn")]);
        let message_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&message_view)
            .vexpand(true)
            .build();
        let composer = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(9)
            .bottom_margin(9)
            .hexpand(true)
            .build();
        composer.update_property(&[gtk::accessible::Property::Label("Nhập tin nhắn")]);
        let placeholder = gtk::Label::builder()
            .css_classes(["dim"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .can_target(false)
            .build();
        let send = icon_button("go-up-symbolic", "Gửi");
        send.add_css_class("send");
        send.set_valign(gtk::Align::End);
        let attach = icon_button("list-add-symbolic", "Gửi ảnh hoặc file");
        let tray = Tray::new();
        let smile = icon_button("face-smile-symbolic", "Gửi Sticker");
        let compose_row = composer_row(&attach, &composer, &placeholder, &smile, &send);
        let toast_text = gtk::Label::builder().css_classes(["toast-line"]).wrap(true).build();
        let toast = gtk::Revealer::builder()
            .child(&toast_text)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .can_target(false)
            .build();
        let over = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let list_and_toast = gtk::Overlay::builder().child(&message_scroll).build();
        let newest = icon_button("go-down-symbolic", "Cuộn xuống tin nhắn mới nhất");
        newest.add_css_class("round");
        newest.set_halign(gtk::Align::End);
        newest.set_valign(gtk::Align::End);
        newest.set_margin_end(14);
        newest.set_margin_bottom(14);
        newest.set_visible(false);
        list_and_toast.add_overlay(&newest);
        let find = Find::new();
        over.append(&find.root);
        over.append(&list_and_toast);
        let reply_bar = Reply::new();
        over.append(&reply_bar.root);
        over.append(&tray.root);
        over.append(&compose_row);
        let canvas = gtk::Overlay::builder().child(&wallpaper).vexpand(true).css_classes(["canvas"]).build();
        canvas.add_overlay(&over);
        let open_chat = gtk::Box::new(gtk::Orientation::Vertical, 0);
        open_chat.append(&gtk::WindowHandle::builder().child(&header).build());
        open_chat.append(&canvas);
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let empty_top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        empty_top.set_size_request(-1, 46);
        let empty_controls = gtk::WindowControls::new(gtk::PackType::End);
        empty_controls.set_hexpand(true);
        empty_controls.set_halign(gtk::Align::End);
        empty_top.append(&empty_controls);
        empty.append(&gtk::WindowHandle::builder().child(&empty_top).build());
        empty.append(
            &adw::StatusPage::builder()
                .icon_name("chat-message-new-symbolic")
                .title("Chọn một cuộc trò chuyện")
                .vexpand(true)
                .build(),
        );
        let chat = gtk::Stack::builder().css_classes(["chat-pane"]).hexpand(true).build();
        chat.add_named(&empty, Some("empty"));
        chat.add_named(&open_chat, Some("chat"));

        let chats = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        chats.append(&list);
        chats.append(&chat);
        let info = Info::new();
        chats.append(&info.root);
        places.body.add_named(&chats, Some("chats"));
        let shell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        shell.append(&sidebar);
        shell.append(&places.body);
        let login = Login::new();
        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        pages.add_named(&login.page, Some("login"));
        pages.add_named(&shell, Some("shell"));
        // Over everything: the pages beside the chat have something to say too.
        let everything = gtk::Overlay::builder().child(&pages).build();
        everything.add_overlay(&toast);
        window.set_content(Some(&everything));

        let images = Images::new(engine.as_ref().map(|e| (std::sync::Arc::clone(&e.media), e.handle())));
        let ui = Rc::new(Self {
            window,
            css,
            images,
            engine,
            model: RefCell::default(),
            mailbox: Cell::new(Mailbox::Inbox),
            selected: RefCell::default(),
            at_end: Cell::new(true),
            bound: RefCell::default(),
            syncing: Cell::new(false),
            pages,
            login,
            sidebar,
            places,
            account,
            search,
            list_title,
            tiles,
            conversations,
            shown_conversations: RefCell::default(),
            selection,
            chat,
            header,
            wallpaper,
            messages,
            shown_messages: RefCell::default(),
            message_view,
            message_scroll,
            composer,
            placeholder,
            send,
            attach,
            smile,
            tray,
            find,
            jump: RefCell::default(),
            reply_bar,
            reply: RefCell::default(),
            canvas,
            newest,
            toast,
            toast_text,
            toast_seen: Cell::new(0),
            info,
            call: RefCell::default(),
            call_members: RefCell::default(),
            prefs,
            people: people::People::default(),
            groups: groups::Groups::default(),
            cards: cards::Cards::default(),
            compose: compose::Compose::default(),
            lists: lists::Lists::default(),
            app: app::App::default(),
        });
        ui.connect(&conversation_view);
        ui.restyle();
        ui
    }

    fn connect(self: &Rc<Self>, conversation_view: &gtk::ListView) {
        /// Turns a method call into a signal handler that does not keep the window alive.
        macro_rules! on {
            (|$ui:ident $(, $arg:pat_param)*| $body:expr) => { on!(or (), |$ui $(, $arg)*| $body) };
            (or $gone:expr, |$ui:ident $(, $arg:pat_param)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                move |$($arg),*| {
                    let Some($ui) = weak.upgrade() else { return $gone };
                    $body
                }
            }};
        }
        adw::StyleManager::default().connect_dark_notify(on!(|ui, _| {
            ui.restyle();
            ui.redraw();
        }));

        conversation_view.set_factory(Some(&self.factory(|ui, row: &ConversationRow| {
            let extra =
                rows::ConversationExtrasOfRow { pinned: row.pinned, muted: row.muted, typing: row.typing.clone() };
            rows::conversation(&row.conversation, &extra, &ui.paint())
        })));
        let messages = self.factory(|ui, row: &MessageRow| {
            let view = rows::message(row, &ui.paint());
            ui.add_message_menu(&view, &row.message);
            view
        });
        // A click must not focus the row: the list scrolls to its start when a focused row goes away.
        messages.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_focusable(false);
            }
        });
        self.message_view.set_factory(Some(&messages));

        self.selection.connect_selected_item_notify(on!(|ui, selection| {
            if ui.syncing.get() {
                return;
            }
            if let Some(item) = selection.selected_item().and_downcast::<glib::BoxedAnyObject>() {
                let id = item.borrow::<ConversationRow>().conversation.id.clone();
                ui.select(&id);
            }
        }));
        self.tiles.connect_child_activated(on!(|ui, _, child| {
            let id = child.widget_name();
            ui.select(&id);
        }));
        let soon = gio::SimpleAction::new("soon", None);
        soon.connect_activate(on!(|ui, _, _| ui.show_toast(SOON)));
        self.window.add_action(&soon);
        for (name, video) in [("call", false), ("video-call", true)] {
            let call = gio::SimpleAction::new(name, None);
            call.connect_activate(on!(|ui, _, _| ui.start_call(video)));
            self.window.add_action(&call);
        }
        self.add_message_actions();
        self.add_find_actions();
        self.add_info_actions();
        self.connect_people();
        self.connect_groups();
        self.connect_cards();
        self.connect_compose();
        self.connect_lists();
        self.connect_app();
        self.connect_places();
        self.search.connect_search_changed(on!(|ui, _| ui.refresh_list()));

        // Composer: Enter sends, Shift+Enter breaks the line. The input method sees the key first: Enter also ends a
        // word that is still being composed (Telex, VNI). The line break is inserted here too: GTK's own handling
        // commits that word twice with ibus.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(on!(or glib::Propagation::Proceed, |ui, keys, key, _, modifiers| {
            if key == gdk::Key::Escape && ui.reply.borrow().is_some() {
                ui.set_reply(None);
                return glib::Propagation::Stop;
            }
            if !matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                return glib::Propagation::Proceed;
            }
            if let Some(event) = keys.current_event()
                && ui.composer.im_context_filter_keypress(&event)
            {
                return glib::Propagation::Stop;
            }
            if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
                let buffer = ui.composer.buffer();
                buffer.delete_selection(true, true);
                buffer.insert_at_cursor("\n");
                ui.composer.scroll_mark_onscreen(&buffer.get_insert());
            } else {
                ui.send_draft();
            }
            glib::Propagation::Stop
        }));
        self.composer.add_controller(keys);
        self.composer.buffer().connect_changed(on!(|ui, buffer| {
            let has_text = buffer.char_count() > 0;
            ui.placeholder.set_visible(!has_text);
            ui.refresh_send();
            if has_text
                && let Some(engine) = &ui.engine
                && let Some(id) = ui.selected.borrow().clone()
            {
                engine.core.send(Command::NotifyTyping { conv_id: id, now_ms: crate::now_ms() });
            }
        }));
        self.send.set_sensitive(false);
        self.send.connect_clicked(on!(|ui, _| ui.send_draft()));
        self.newest.connect_clicked(on!(|ui, _| {
            ui.set_at_end(true);
            ui.scroll_to_end();
        }));
        self.tray.on_change(on!(|ui| ui.refresh_send()));
        self.attach.connect_clicked(on!(|ui, _| ui.pick_files()));
        self.smile.connect_clicked(on!(|ui, button| ui.pick_sticker(button)));
        self.composer.connect_paste_clipboard(on!(|ui, view| {
            let clipboard = view.clipboard();
            // The types GTK can make of what the other program offers.
            let formats = clipboard.formats().union_deserialize_types();
            let text = formats.contains_type(glib::Type::STRING);
            if formats.contains_type(gdk::FileList::static_type())
                || (!text && formats.contains_type(gdk::Texture::static_type()))
            {
                view.stop_signal_emission_by_name("paste-clipboard");
                ui.paste(clipboard);
            }
        }));
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        // Before the text field, which would take the files' names as text.
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        drop.connect_drop(on!(or false, |ui, _, value, _, _| {
            let files = value.get::<gdk::FileList>().map(|list| list.files()).unwrap_or_default();
            ui.attach_files(files)
        }));
        self.canvas.add_controller(drop);
        self.login.button.connect_clicked(on!(|ui, _| {
            if let Some(engine) = &ui.engine {
                engine.core.send(Command::RefreshQr);
            }
        }));

        let bar = self.message_scroll.vadjustment();
        let last_upper = Cell::new(0.0);
        bar.connect_value_changed(on!(|ui, bar| {
            // The list also moves the bar while it measures new rows; only a move at a settled height is the user's.
            if last_upper.replace(bar.upper()) == bar.upper() {
                ui.check_at_end();
            }
            if bar.value() < 600.0 {
                ui.load_older();
            }
        }));
        bar.connect_changed(on!(|ui, _| {
            if ui.at_end.get() {
                ui.scroll_to_end();
            }
        }));
    }

    /// A list factory that draws each item with `draw`.
    fn factory<T: 'static>(
        self: &Rc<Self>,
        draw: impl Fn(&Rc<Self>, &T) -> gtk::Widget + 'static,
    ) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        let draw = Rc::new(draw);
        factory.connect_bind(move |_, item| {
            let (Some(ui), Some(item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else { return };
            let Some(data) = item.item().and_downcast::<glib::BoxedAnyObject>() else { return };
            let redraw = {
                let (weak, draw, item, data) = (weak.clone(), Rc::clone(&draw), item.clone(), data.clone());
                move || {
                    if let Some(ui) = weak.upgrade() {
                        item.set_child(Some(&draw(&ui, &data.borrow::<T>())));
                    }
                }
            };
            redraw();
            ui.bound.borrow_mut().insert(data, Rc::new(redraw));
        });
        let weak = Rc::downgrade(self);
        factory.connect_unbind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            item.set_child(gtk::Widget::NONE);
            if let (Some(ui), Some(data)) = (weak.upgrade(), item.item().and_downcast::<glib::BoxedAnyObject>()) {
                ui.bound.borrow_mut().remove(&data);
            }
        });
        factory
    }

    /// Shows `new` with the smallest change. Returns whether anything changed.
    fn splice<T: Clone + PartialEq + 'static>(
        &self,
        store: &gio::ListStore,
        shown: &RefCell<Vec<T>>,
        new: Vec<T>,
        id: impl Fn(&T) -> &str,
    ) -> bool {
        let old = shown.replace(new);
        let new = shown.borrow();
        let Some((at, removed, added)) = diff(&old, &new) else { return false };
        // Rows that only look different stay in the list: a replaced one loses the scroll position and the focus.
        if old.len() == new.len() && old.iter().zip(new.iter()).all(|(a, b)| id(a) == id(b)) {
            for i in added {
                let item = u32::try_from(i).ok().and_then(|i| store.item(i)).and_downcast::<glib::BoxedAnyObject>();
                let Some(item) = item else { continue };
                item.replace(new[i].clone());
                let redraw = self.bound.borrow().get(&item).cloned();
                if let Some(redraw) = redraw {
                    redraw();
                }
            }
            return true;
        }
        let items: Vec<glib::BoxedAnyObject> = new[added].iter().cloned().map(glib::BoxedAnyObject::new).collect();
        drop(new);
        if let (Ok(at), Ok(removed)) = (u32::try_from(at), u32::try_from(removed)) {
            store.splice(at, removed, &items);
        }
        true
    }

    fn paint(self: &Rc<Self>) -> Paint {
        let dark = adw::StyleManager::default().is_dark();
        Paint { dark, images: Rc::clone(&self.images), ui: Rc::downgrade(self) }
    }

    fn restyle(&self) {
        let dark = adw::StyleManager::default().is_dark();
        self.css.load_from_string(&style::css(dark));
        let picture = demo::picture(style::wallpaper(dark));
        self.wallpaper.set_paintable(picture.as_ref());
    }

    /// Draws every visible row again (the bubble colours are not in the style sheet).
    fn redraw(self: &Rc<Self>) {
        self.shown_messages.borrow_mut().clear();
        self.messages.remove_all();
        self.refresh();
    }

    fn refresh(self: &Rc<Self>) {
        let phase = self.model.borrow().session.phase.clone();
        if phase == Phase::Ready {
            self.pages.set_visible_child_name("shell");
            self.refresh_account();
            self.refresh_list();
            self.refresh_chat();
            self.refresh_people();
            self.refresh_groups();
            self.refresh_cards();
            self.refresh_compose();
            self.refresh_lists();
            self.refresh_app();
        } else {
            // Another account may sign in next: do not come back to a chat of this one.
            self.leave_chat();
            self.model.borrow_mut().newcomer = None;
            let notice = self.model.borrow().session.sign_out_notice.clone();
            self.login.show(&phase, notice.as_deref());
            self.pages.set_visible_child_name("login");
        }
    }

    fn refresh_account(&self) {
        let model = self.model.borrow();
        let Some(profile) = &model.session.profile else { return };
        let key = format!("{}\u{1f}{}", profile.display_name, profile.avatar.as_deref().unwrap_or_default());
        if self.account.widget_name() == key {
            return;
        }
        self.account.set_widget_name(&key);
        while let Some(child) = self.account.first_child() {
            self.account.remove(&child);
        }
        self.account.append(&self.account_button(profile));
    }

    fn refresh_list(self: &Rc<Self>) {
        let model = self.model.borrow();
        for mailbox in [Mailbox::Inbox, Mailbox::Other, Mailbox::Strangers] {
            // As on the Mac, the unread mailbox itself has no number.
            self.places.count(Place::Mail(mailbox), model.unread_chats(mailbox));
        }
        let query = self.search.text();
        let searching = !query.trim().is_empty();
        let mailbox = self.mailbox.get();
        let title = if searching { "Tìm kiếm" } else { places::title(Place::Mail(mailbox)) };
        self.list_title.set_label(title);
        self.people.strangers.note.set_visible(!searching && mailbox == Mailbox::Strangers);

        let muted = |id: &str| model.is_muted(id, crate::now_ms());
        let rows: Vec<ConversationRow> = model
            .listing(mailbox, &query)
            .into_iter()
            .map(|c| ConversationRow {
                pinned: model.is_pinned(&c),
                muted: muted(&c.id),
                typing: model.typing_text(&c),
                conversation: c,
            })
            .collect();
        let as_tiles = mailbox == Mailbox::Inbox && !searching;
        let (pins, rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| as_tiles && r.pinned);
        drop(model);

        self.syncing.set(true);
        self.tiles.remove_all();
        self.tiles.set_visible(!pins.is_empty());
        let selected = self.selected.borrow().clone();
        for pin in &pins {
            let tile = rows::tile(&pin.conversation, &self.paint());
            if selected.as_ref() == Some(&pin.conversation.id) {
                tile.add_css_class("selected");
            }
            let child = gtk::FlowBoxChild::builder().child(&tile).name(&pin.conversation.id).build();
            self.tiles.append(&child);
        }
        self.splice(&self.conversations, &self.shown_conversations, rows, |r| &r.conversation.id);
        let position =
            selected.and_then(|id| self.shown_conversations.borrow().iter().position(|r| r.conversation.id == id));
        self.selection.set_selected(position.and_then(|p| u32::try_from(p).ok()).unwrap_or(gtk::INVALID_LIST_POSITION));
        self.syncing.set(false);
    }

    /// Opens a chat, from wherever the user is.
    fn select(self: &Rc<Self>, id: &str) {
        self.places.show_chats();
        if self.selected.borrow().as_deref() == Some(id) {
            return;
        }
        self.selected.replace(Some(id.to_owned()));
        self.set_at_end(true);
        self.messages.remove_all();
        self.shown_messages.borrow_mut().clear();
        self.composer.buffer().set_text("");
        self.tray.take();
        self.set_reply(None);
        self.close_find();
        if let Some(engine) = &self.engine {
            engine.core.send(Command::OpenConversation {
                id: id.to_owned(),
                preloaded: Vec::new(),
                skip_local_read: false,
            });
        }
        self.keep_lifetimes(id.to_owned());
        self.refresh_list();
        self.refresh_chat();
        self.ask_about_chat();
        self.composer.grab_focus();
    }

    fn leave_chat(&self) {
        self.selected.replace(None);
        self.chat.set_visible_child_name("empty");
        self.info.root.set_visible(false);
    }

    /// What the core wants said about the last action.
    fn announce(&self, changes: &olaz_core::CoreChanges) {
        if let Some(toast) = changes.conversation_ui.as_ref().and_then(|ui| ui.toast.as_ref())
            && self.toast_seen.replace(toast.seq) != toast.seq
        {
            self.show_toast(&toast.text);
        }
        // shortcut: only says so; the Mac's `PinBoardSheet` also lets the user choose what to unpin.
        if let Some(Some(ConversationPrompt::PinBoard(_))) = &changes.conversation_prompt {
            self.show_toast(&format!(
                "Bạn chỉ được ghim tối đa {PIN_LIMIT} trò chuyện. Hãy bỏ ghim một trò chuyện trước."
            ));
            if let Some(engine) = &self.engine {
                engine.core.send(Command::DismissConversationPrompt);
            }
        }
    }

    fn refresh_chat(self: &Rc<Self>) {
        let selected = self.selected.borrow().clone();
        let model = self.model.borrow();
        let Some(conversation) = selected.as_deref().and_then(|id| model.conversation(id)).cloned() else {
            return self.chat.set_visible_child_name("empty");
        };
        let rows = model.rows(&conversation.id, rows::day_number);
        let typing = model.typing_text(&conversation);
        drop(model);
        self.chat.set_visible_child_name("chat");
        self.placeholder.set_label(&format!("Tin nhắn tới {}", conversation.name));
        self.refresh_header(&conversation, typing.as_deref());

        let newest_is_new_and_mine = rows.last().is_some_and(|r| r.message.is_mine)
            && self.shown_messages.borrow().last().map(|r| &r.message.id) != rows.last().map(|r| &r.message.id);
        if newest_is_new_and_mine {
            self.set_at_end(true);
        }
        if self.splice(&self.messages, &self.shown_messages, rows, |r| &r.message.id) && self.at_end.get() {
            self.scroll_to_end();
        }
        self.finish_jump();
        self.refresh_info();
        self.refresh_strangers();
    }

    fn set_at_end(&self, at_end: bool) {
        self.at_end.set(at_end);
        self.newest.set_visible(!at_end);
    }

    fn check_at_end(&self) {
        let bar = self.message_scroll.vadjustment();
        self.set_at_end(bar.value() + bar.page_size() >= bar.upper() - 40.0);
    }

    fn scroll_to_end(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        // After the new rows have a size.
        glib::idle_add_local_once(move || {
            // A jump can have started meanwhile.
            if let Some(ui) = ui.upgrade().filter(|ui| ui.at_end.get())
                && let Some(last) = ui.messages.n_items().checked_sub(1)
            {
                ui.message_view.scroll_to(last, gtk::ListScrollFlags::NONE, None);
            }
        });
    }

    fn refresh_header(&self, c: &ConversationSummary, typing: Option<&str>) {
        let subtitle = match typing {
            Some(text) => format!("{text}…"),
            None if c.is_group && c.members > 0 => format!("{} thành viên", c.members),
            None => String::new(),
        };
        let key = format!("{}\u{1f}{}\u{1f}{subtitle}", c.id, c.name);
        if self.header.widget_name() == key {
            return;
        }
        self.header.set_widget_name(&key);
        while let Some(child) = self.header.first_child() {
            self.header.remove(&child);
        }
        let face = gtk::Button::builder()
            .child(&rows::avatar(c.avatar.as_deref(), &c.name, 32, &self.images))
            .css_classes(["bare"])
            .valign(gtk::Align::Center)
            .tooltip_text("Xem thông tin")
            .build();
        face.update_property(&[gtk::accessible::Property::Label("Xem thông tin")]);
        if c.is_group {
            face.set_action_name(Some("win.info"));
        } else {
            face.set_action_target_value(Some(&c.id.to_variant()));
            face.set_action_name(Some("win.person"));
        }
        self.header.append(&face);
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let title = rows::label(&c.name, &["title"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title);
        if !subtitle.is_empty() {
            text.append(&rows::label(&subtitle, &["subtitle", if typing.is_some() { "typing" } else { "dim" }]));
        }
        self.header.append(&text);
        let can_call = !c.is_group && strip_user_prefix(&c.id) != self.model.borrow().my_uid();
        for (icon, tip, action) in [
            ("call-start-symbolic", "Gọi thoại", "win.call"),
            ("camera-video-symbolic", "Gọi video", "win.video-call"),
            ("edit-find-symbolic", "Tìm tin nhắn", "win.toggle-find"),
            ("sidebar-show-right-symbolic", "Thông tin", "win.info"),
        ] {
            let button = icon_button(icon, tip);
            button.set_action_name(Some(action));
            // As on the Mac: a group is called with video only, and not a large one.
            let group_call = c.is_group && action == "win.video-call";
            button.set_visible(can_call || group_call || !action.ends_with("call"));
            if group_call && c.members > 100 {
                button.set_action_name(None);
                button.set_sensitive(false);
            }
            self.header.append(&button);
        }
        // They belong to the corner of the window, which the panel takes while it is open.
        let controls = gtk::WindowControls::new(gtk::PackType::End);
        self.info.root.bind_property("visible", &controls, "visible").invert_boolean().sync_create().build();
        self.header.append(&controls);
    }

    fn load_older(&self) {
        let Some(id) = self.selected.borrow().clone() else { return };
        // The core ignores a repeat while a page is loading.
        if self.model.borrow().has_more.get(&id) == Some(&true)
            && let Some(engine) = &self.engine
        {
            engine.core.send(Command::LoadOlderMessages { id });
        }
    }

    fn draft(&self) -> String {
        let buffer = self.composer.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).trim().to_owned()
    }

    fn refresh_send(&self) {
        self.send.set_sensitive(self.composer.buffer().char_count() > 0 || !self.tray.is_empty());
    }

    fn send_draft(self: &Rc<Self>) {
        let text = self.draft();
        let Some(id) = self.selected.borrow().clone().filter(|_| !text.is_empty() || !self.tray.is_empty()) else {
            return;
        };
        self.composer.buffer().set_text("");
        let items = self.tray.take();
        let reply = self.reply.borrow().clone();
        self.set_reply(None);
        // A caption cannot carry an answer: the text then goes on its own, before the photo.
        let caption = reply.is_none() && tray::text_is_caption(&items, &text);
        if self.engine.is_none() {
            return self.send_demo(&id, &text, &items, caption, reply);
        }
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            if !caption
                && !text.is_empty()
                && !engine.send_text(id.clone(), text.clone(), reply.as_ref().map(|m| m.id.clone())).await
            {
                ui.give_back(&id, &text, reply);
            }
            for item in items {
                let caption = if caption { text.clone() } else { String::new() };
                match engine.send_file(id.clone(), &item.path, item.photo, caption).await {
                    ComposerOutcome::Failed(why) => {
                        ui.show_toast(&why);
                    }
                    // The upload still reads our copy; the next start removes it.
                    ComposerOutcome::Pending(_) => item.ours.set(false),
                    ComposerOutcome::Done | ComposerOutcome::Cancelled => {}
                }
            }
        });
    }

    /// Text that was not sent goes back into the field, unless something else was started there.
    // shortcut: lost when another chat is open by then; keep drafts per chat as the Mac's `failedDrafts` does.
    fn give_back(&self, id: &str, text: &str, reply: Option<ChatMessage>) {
        if self.selected.borrow().as_deref() == Some(id) && self.draft().is_empty() {
            self.composer.buffer().set_text(text);
            self.set_reply(reply);
        }
    }

    fn send_demo(
        self: &Rc<Self>,
        id: &str,
        text: &str,
        items: &[Rc<Waiting>],
        caption: bool,
        reply: Option<ChatMessage>,
    ) {
        let now = crate::now_ms();
        let mut model = self.model.borrow_mut();
        let window = model.windows.entry(id.to_owned()).or_default();
        if !caption && !text.is_empty() {
            let mut sent = demo::message(id, &format!("sent{now}"), ("1", "Tôi"), now, text);
            sent.quote = reply.as_ref().map(demo::quote);
            window.push(sent);
        }
        for (i, item) in items.iter().enumerate() {
            let mut sent =
                demo::message(id, &format!("sent{now}-{i}"), ("1", "Tôi"), now, if caption { text } else { "" });
            sent.kind = demo::attachment(&item.path, item.photo);
            window.push(sent);
            item.ours.set(false);
        }
        drop(model);
        self.refresh_chat();
    }

    fn pick_files(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder().title("Gửi ảnh hoặc file").modal(true).build();
            let chat = ui.selected.borrow().clone();
            // An error is the user closing the dialog.
            let Ok(picked) = dialog.open_multiple_future(Some(&ui.window)).await else { return };
            if *ui.selected.borrow() == chat {
                ui.attach_files(picked.iter::<gio::File>().flatten().collect());
            }
        });
    }

    /// Whether any of them is a file on this computer.
    fn attach_files(&self, files: Vec<gio::File>) -> bool {
        let items: Vec<Waiting> = files.iter().filter_map(gio::File::path).map(|p| Waiting::new(p, false)).collect();
        let any = !items.is_empty();
        self.tray.add(items);
        self.composer.grab_focus();
        any
    }

    fn paste(self: &Rc<Self>, clipboard: gdk::Clipboard) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let chat = ui.selected.borrow().clone();
            let list = clipboard.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await;
            let files = list.ok().and_then(|v| v.get::<gdk::FileList>().ok()).map(|l| l.files()).unwrap_or_default();
            if *ui.selected.borrow() != chat || ui.attach_files(files) {
                return;
            }
            let formats = clipboard.formats().union_deserialize_types();
            if formats.contains_type(glib::Type::STRING) {
                // Links that are not files.
                return ui.composer.buffer().paste_clipboard(&clipboard, None, true);
            }
            let Ok(Some(picture)) = clipboard.read_texture_future().await else { return };
            let save = move || {
                let dir = crate::host::make_outgoing_dir(&crate::data_dir()).ok()?;
                let copy = Waiting::new(dir.join(format!("Ảnh chụp {}.png", crate::now_ms())), true);
                picture.save_to_png(&copy.path).is_ok().then_some(copy)
            };
            // A copy that arrives after the chat was left is dropped, and its file with it.
            match gio::spawn_blocking(save).await.ok().flatten() {
                None => ui.show_toast("Không dán được ảnh này."),
                Some(copy) if *ui.selected.borrow() == chat => ui.tray.add([copy]),
                Some(_) => {}
            }
        });
    }

    fn show_toast(&self, text: &str) {
        self.toast_text.set_label(text);
        // Under a dialog, which hides what is behind it; else above the text field.
        self.toast.set_margin_bottom(if self.window.visible_dialog().is_some() { 14 } else { 76 });
        self.toast.set_reveal_child(true);
        let toast = self.toast.clone();
        glib::timeout_add_seconds_local_once(4, move || toast.set_reveal_child(false));
    }

    fn notify(&self, banner: &olaz_core::notify::NotifyBannerPayload) {
        if self.window.is_active() && self.selected.borrow().as_deref() == Some(&banner.conv_id) {
            return;
        }
        let Some(app) = self.window.application() else { return };
        let note = gio::Notification::new(&banner.title);
        note.set_body(Some(&banner.body));
        // One notification per chat: a newer message replaces the older one.
        app.send_notification(Some(&banner.conv_id), &note);
    }

    /// Scrolls the open chat from the end to the start, one step per frame, and prints the time between frames.
    fn bench_scroll(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::timeout_add_seconds_local_once(2, move || {
            let bar = ui.message_scroll.vadjustment();
            let times = RefCell::new(Vec::<i64>::new());
            ui.message_view.add_tick_callback(move |_, clock| {
                // Not laid out yet.
                if times.borrow().is_empty() && bar.value() == 0.0 {
                    return glib::ControlFlow::Continue;
                }
                times.borrow_mut().push(clock.frame_time());
                bar.set_value((bar.value() - 240.0).max(0.0));
                let ran = times.borrow().last().zip(times.borrow().first()).map_or(0, |(b, a)| b - a);
                if bar.value() > 0.0 && ran < 10_000_000 {
                    return glib::ControlFlow::Continue;
                }
                let stamps = times.borrow();
                let mut gaps: Vec<i64> = stamps.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 0).collect();
                gaps.sort_unstable();
                let at = |p: usize| gaps.get(gaps.len() * p / 100).copied().unwrap_or(0) as f64 / 1000.0;
                println!("frames {} p50 {:.1} ms p95 {:.1} ms p99 {:.1} ms", gaps.len(), at(50), at(95), at(99));
                glib::ControlFlow::Break
            });
        });
    }
}

fn composer_row(
    attach: &gtk::Button,
    composer: &gtk::TextView,
    placeholder: &gtk::Label,
    smile: &gtk::Button,
    send: &gtk::Button,
) -> gtk::Box {
    let grows = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        // No scrollbar: it would force the field to be 46 px high. The wheel and the caret still scroll it.
        .vscrollbar_policy(gtk::PolicyType::External)
        .propagate_natural_height(true)
        .max_content_height(140)
        .child(composer)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let input = gtk::Overlay::builder().child(&grows).hexpand(true).build();
    input.add_overlay(placeholder);
    let field = gtk::Box::builder().css_classes(["field"]).hexpand(true).build();
    smile.set_valign(gtk::Align::End);
    let out = gtk::Box::builder().css_classes(["composer"]).spacing(8).build();
    attach.add_css_class("round");
    attach.set_valign(gtk::Align::End);
    out.append(attach);
    field.append(&input);
    field.append(smile);
    out.append(&field);
    out.append(send);
    out
}

impl Login {
    fn new() -> Self {
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.add_css_class("chat-pane");
        let bar = gtk::CenterBox::new();
        bar.set_start_widget(Some(&gtk::WindowControls::new(gtk::PackType::Start)));
        bar.set_end_widget(Some(&gtk::WindowControls::new(gtk::PackType::End)));
        page.append(&gtk::WindowHandle::builder().child(&bar).build());
        let middle = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        let icon = gtk::Picture::builder().halign(gtk::Align::Center).build();
        icon.set_paintable(demo::picture("icon").as_ref());
        icon.set_size_request(84, 84);
        icon.set_can_shrink(true);
        let icon_box = gtk::ScrolledWindow::builder()
            .child(&icon)
            .min_content_height(84)
            .max_content_height(84)
            .halign(gtk::Align::Center)
            .min_content_width(84)
            .max_content_width(84)
            .build();
        icon_box.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        let title = gtk::Label::builder().css_classes(["title-2"]).build();
        let text = gtk::Label::builder()
            .css_classes(["dim"])
            .wrap(true)
            .max_width_chars(44)
            .justify(gtk::Justification::Center)
            .build();
        let qr = gtk::Picture::builder()
            .css_classes(["qr"])
            .halign(gtk::Align::Center)
            .can_shrink(false)
            .visible(false)
            .build();
        qr.set_alternative_text(Some("Mã QR đăng nhập"));
        let spinner = gtk::Spinner::builder().spinning(true).height_request(32).build();
        let button = gtk::Button::builder().css_classes(["pill"]).halign(gtk::Align::Center).visible(false).build();
        middle.append(&icon_box);
        middle.append(&title);
        middle.append(&text);
        middle.append(&qr);
        middle.append(&spinner);
        middle.append(&button);
        page.append(&middle);
        Self { page, title, text, qr, button, spinner }
    }

    /// Wording of the Mac's login screen.
    fn show(&self, phase: &Phase, notice: Option<&str>) {
        let (mut title, mut text, mut button, mut code) = ("Đăng nhập bằng Zalo", String::new(), None, None);
        let mut busy = false;
        match phase {
            Phase::Login(login) => match &login.step {
                LoginStep::Generating => (busy, text) = (true, "Đang tạo mã QR…".to_owned()),
                LoginStep::WaitingScan => {
                    text = "Mở Zalo trên điện thoại, chạm biểu tượng quét mã QR rồi quét mã dưới đây.".to_owned();
                    code = Some(login);
                    button = Some("Lấy mã mới");
                }
                LoginStep::WaitingConfirm { name, .. } => {
                    title = "Xác nhận trên điện thoại";
                    text = format!("{name} đã quét mã. Hãy xác nhận đăng nhập trên điện thoại.");
                    (busy, button) = (true, Some("Dùng mã QR khác"));
                }
                LoginStep::Expired => (text, button) = ("Mã QR đã hết hạn.".to_owned(), Some("Lấy mã mới")),
                LoginStep::Failed(reason) => {
                    text = match reason {
                        olaz_core::state::FailReason::Text(t) => t.clone(),
                        olaz_core::state::FailReason::Core(_) => {
                            "Không kết nối được tới Zalo. Kiểm tra mạng rồi thử lại.".to_owned()
                        }
                    };
                    button = Some("Thử lại");
                }
            },
            _ => (busy, title) = (true, "Đang mở Olaz…"),
        }
        self.title.set_label(title);
        if let Some(notice) = notice {
            text = format!("{notice}\n{text}");
        }
        self.text.set_label(&text);
        self.spinner.set_visible(busy);
        self.button.set_visible(button.is_some());
        self.button.set_label(button.unwrap_or_default());
        let picture = code.and_then(|login| {
            let server = login.qr_png.as_ref().and_then(|png| gdk::Texture::from_bytes(&glib::Bytes::from(png)).ok());
            server.or_else(|| login.qr_payload.as_deref().and_then(qr_texture))
        });
        self.qr.set_visible(picture.is_some());
        self.qr.set_paintable(picture.as_ref());
    }
}

/// Black modules on white, about 240 px wide.
fn qr_texture(payload: &str) -> Option<gdk::Texture> {
    let code = qrcode::QrCode::new(payload).ok()?;
    let modules = code.width();
    let scale = (240 / modules).max(3);
    let side = modules * scale;
    let colors = code.to_colors();
    let mut pixels = Vec::with_capacity(side * side * 3);
    for y in 0..side {
        for x in 0..side {
            let dark = colors[(y / scale) * modules + x / scale] == qrcode::Color::Dark;
            pixels.extend([if dark { 0 } else { 255 }; 3]);
        }
    }
    let width = i32::try_from(side).ok()?;
    let texture =
        gdk::MemoryTexture::new(width, width, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(pixels), side * 3);
    Some(texture.upcast())
}
