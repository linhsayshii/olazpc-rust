//! The window: sidebar, conversation list, chat, and the login page.

mod actions;
mod app;
mod bench;
mod bench_memory;
mod blank;
mod bubble;
mod call;
mod cards;
mod compose;
mod devices;
mod groups;
mod hug;
pub(crate) mod images;
mod info;
mod kept;
mod lists;
mod paragraph;
mod parts;
mod people;
mod places;
mod received;
mod rows;
mod search;
mod stickers;
mod style;
mod tray;
mod wheel;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::conversations::ConversationSummary;
use olaz_core::state::{LoginState, LoginStep};
use olaz_core::{Command, Phase};
use olaz_wire::{ChatMessage, strip_user_prefix};

use crate::engine::{Engine, Event};
use crate::model::{Mailbox, MessageRow, Model, diff};
use crate::prefs::Prefs;
use crate::{Options, demo};
use actions::Reply;
use app::qr_texture;
use call::CallWindow;
use images::Images;
use info::Info;
use parts::clear;
use places::{Place, Places};
use rows::Paint;
use search::Find;
use tray::Tray;

struct Ui {
    window: adw::ApplicationWindow,
    css: gtk::CssProvider,
    /// Above the user's gtk.css, see [`style::surfaces`].
    surfaces: gtk::CssProvider,
    images: Rc<Images>,
    engine: Option<Engine>,
    model: RefCell<Model>,
    mailbox: Cell<Mailbox>,
    selected: RefCell<Option<String>>,
    /// The chat stays on its newest message until the user scrolls away from it.
    at_end: Cell<bool>,
    /// The chat goes to its end before the next frame is drawn.
    to_end: Cell<bool>,
    /// How to draw each row on the screen again.
    bound: RefCell<HashMap<glib::BoxedAnyObject, Rc<dyn Fn()>>>,
    /// True while the program itself changes the list, so that is not taken for a click.
    syncing: Cell<bool>,

    pages: gtk::Stack,
    login: app::Login,
    sidebar: gtk::Box,
    places: Places,
    account: gtk::Box,
    search: gtk::SearchEntry,
    list_title: gtk::Label,
    conversations: gio::ListStore,
    shown_conversations: RefCell<Vec<lists::Entry>>,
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
    attach: gtk::MenuButton,
    smile: gtk::Button,
    tray: Rc<Tray>,
    find: Find,
    /// The message to scroll to as soon as it is in the list.
    jump: RefCell<Option<String>>,
    reply_bar: Reply,
    reply: RefCell<Option<ChatMessage>>,
    /// Files dropped here join the tray.
    canvas: gtk::Overlay,
    blank: blank::Blank,
    /// Back to the newest message.
    newest: gtk::Button,
    toast: gtk::Revealer,
    toast_text: gtk::Label,
    /// Counts the toasts: only the last one hides the line.
    toast_turn: Rc<Cell<u32>>,
    /// The core's last toast that was shown.
    toast_seen: Cell<i64>,
    info: Info,
    call: RefCell<Option<Rc<CallWindow>>>,
    /// Who is in a group call whose window is not open yet.
    call_members: RefCell<(u32, Vec<olaz_call::GroupMember>)>,
    /// The microphones, loudspeakers and cameras the system last told of.
    devices_known: RefCell<[Option<Vec<olaz_call_devices::Device>>; 3]>,
    prefs: Prefs,

    // One part of the app each; what a part keeps is its own business.
    people: people::People,
    groups: groups::Groups,
    cards: cards::Cards,
    compose: compose::Compose,
    lists: lists::Lists,
    app: app::App,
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
    if let Some(engine) = &engine {
        devices::restore(&prefs, &engine.devices);
    }
    let pictures = match &engine {
        Some(engine) => Some((images::from_net(std::sync::Arc::clone(&engine.media)), engine.handle())),
        None => options.bench_memory.then(bench_memory::pictures).flatten(),
    };
    let ui = Ui::build(app, engine, prefs, pictures);
    ui.read_all_devices();
    if options.demo {
        ui.model.replace(match options {
            Options { bench: true, .. } => demo::model(5000),
            Options { bench_memory: true, .. } => demo::pictures::model(),
            _ => demo::model(0),
        });
        if options.login_preview {
            ui.model.borrow_mut().session.phase = Phase::Login(LoginState {
                step: LoginStep::WaitingScan,
                qr_payload: Some("https://example.org/olaz-demo".to_owned()),
                qr_png: None,
            });
        }
    }
    // The graphics driver alone leaves some 40 MB behind when it has made its shaders.
    glib::timeout_add_seconds_local(30, || {
        images::trim();
        glib::ControlFlow::Continue
    });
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
        ui.bench_scroll(app);
    }
    if options.bench_memory {
        ui.bench_memory(app);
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
                        Event::Host(event) => ui.on_host(event),
                        Event::Call(news) => ui.on_call(news),
                        Event::Agent(news) => ui.on_agent(news),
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

impl Ui {
    fn build(
        app: &adw::Application,
        engine: Option<Engine>,
        prefs: Prefs,
        pictures: Option<(images::Fetch, tokio::runtime::Handle)>,
    ) -> Rc<Self> {
        let (css, surfaces) = (gtk::CssProvider::new(), gtk::CssProvider::new());
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            gtk::style_context_add_provider_for_display(&display, &surfaces, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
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
        title_row.append(&groups::new_menu());
        title_row.set_size_request(-1, 46);
        list.append(&gtk::WindowHandle::builder().child(&title_row).build());
        let search_row = gtk::Box::builder().margin_start(12).margin_end(12).margin_bottom(9).build();
        search_row.append(&search);
        let lists = lists::Lists::new(&conversation_view);
        lists.fill(&search_row, &list);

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
        let attach = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Thêm")
            .direction(gtk::ArrowType::Up)
            .build();
        attach.update_property(&[gtk::accessible::Property::Label("Thêm")]);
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
        let blank = blank::Blank::new();
        list_and_toast.add_overlay(&blank.root);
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
        canvas.add_overlay(&blank.drop);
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
        let login = app::Login::new();
        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        pages.add_named(&login.page, Some("login"));
        pages.add_named(&shell, Some("shell"));
        // Over everything: the pages beside the chat have something to say too.
        let everything = gtk::Overlay::builder().child(&pages).build();
        everything.add_overlay(&toast);
        window.set_content(Some(&everything));

        let images = Images::new(pictures);
        let ui = Rc::new(Self {
            window,
            css,
            surfaces,
            images,
            engine,
            model: RefCell::default(),
            mailbox: Cell::new(Mailbox::Inbox),
            selected: RefCell::default(),
            at_end: Cell::new(true),
            to_end: Cell::default(),
            bound: RefCell::default(),
            syncing: Cell::new(false),
            pages,
            login,
            sidebar,
            places,
            account,
            search,
            list_title,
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
            blank,
            newest,
            toast,
            toast_text,
            toast_turn: Rc::default(),
            toast_seen: Cell::new(0),
            info,
            call: RefCell::default(),
            call_members: RefCell::default(),
            devices_known: RefCell::default(),
            prefs,
            people: people::People::default(),
            groups: groups::Groups::default(),
            cards: cards::Cards::default(),
            compose: compose::Compose::default(),
            lists,
            app: app::App::default(),
        });
        ui.connect(&conversation_view);
        ui.restyle();
        wheel::smooth(&ui.window);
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

        let entries = self.keeping_factory(|ui, entry: &lists::Entry, old| ui.draw_entry(entry, old));
        // Only a chat can be the open one; the other lines hold their own buttons.
        entries.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let data = item.item().and_downcast::<glib::BoxedAnyObject>();
            let chat = data.is_some_and(|d| d.borrow::<lists::Entry>().chat_id().is_some());
            item.set_selectable(chat);
            item.set_focusable(chat);
        });
        conversation_view.set_factory(Some(&entries));
        let messages = self.keeping_factory(|ui, row: &MessageRow, old| rows::message(row, &ui.paint(), old));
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
                let id = item.borrow::<lists::Entry>().chat_id().map(str::to_owned);
                if let Some(id) = id {
                    ui.select(&id);
                }
            }
        }));
        for (name, video) in [("call", false), ("video-call", true)] {
            let call = gio::SimpleAction::new(name, None);
            call.connect_activate(on!(|ui, _, _| ui.start_call(video)));
            self.window.add_action(&call);
        }
        self.add_message_actions();
        self.add_message_menu();
        self.add_find_actions();
        self.add_info_actions();
        self.connect_people();
        self.connect_groups();
        self.connect_cards();
        self.connect_compose();
        self.connect_lists();
        self.connect_app();
        self.connect_places();

        // Composer: Enter sends, Shift+Enter breaks the line. The input method sees the key first: Enter also ends a
        // word that is still being composed (Telex, VNI). The line break is inserted here too: GTK's own handling
        // commits that word twice with ibus.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(on!(or glib::Propagation::Proceed, |ui, keys, key, _, modifiers| {
            if !matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && ui.compose_key(key, modifiers) {
                return glib::Propagation::Stop;
            }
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
            } else if !ui.compose_key(key, modifiers) {
                ui.send_draft();
            }
            glib::Propagation::Stop
        }));
        self.composer.add_controller(keys);
        self.composer.buffer().connect_changed(on!(|ui, _| ui.draft_changed()));
        self.send.connect_clicked(on!(|ui, _| ui.press_send()));
        self.newest.connect_clicked(on!(|ui, _| {
            ui.set_at_end(true);
            ui.scroll_to_end();
        }));
        self.tray.on_change(on!(|ui| ui.refresh_send()));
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
            ui.blank.drop.set_visible(false);
            ui.attach_files(&files)
        }));
        drop.connect_enter(on!(or gdk::DragAction::empty(), |ui, _, _, _| {
            ui.blank.drop.set_visible(true);
            gdk::DragAction::COPY
        }));
        drop.connect_leave(on!(|ui, _| ui.blank.drop.set_visible(false)));
        self.canvas.add_controller(drop);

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
        self.message_view.connect_realize(on!(|ui, view| {
            let weak = Rc::downgrade(&ui);
            if let Some(clock) = view.frame_clock() {
                clock.connect_layout(move |_| weak.upgrade().into_iter().for_each(|ui| ui.go_to_end()));
            }
        }));
    }

    /// A list factory that draws each item with `draw`.
    fn factory<T: 'static>(
        self: &Rc<Self>,
        draw: impl Fn(&Rc<Self>, &T) -> gtk::Widget + 'static,
    ) -> gtk::SignalListItemFactory {
        self.keeping_factory(move |ui, data, _| draw(ui, data))
    }

    /// `draw` also gets the widget this row had until now, and may give it back with something new in it (`kept.rs`).
    fn keeping_factory<T: 'static>(
        self: &Rc<Self>,
        draw: impl Fn(&Rc<Self>, &T, Option<gtk::Widget>) -> gtk::Widget + 'static,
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
                        let old = item.child();
                        let new = draw(&ui, &data.borrow::<T>(), old.clone());
                        if old.as_ref() != Some(&new) {
                            item.set_child(Some(&new));
                        }
                    }
                }
            };
            redraw();
            ui.bound.borrow_mut().insert(data, Rc::new(redraw));
        });
        let weak = Rc::downgrade(self);
        factory.connect_unbind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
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
        self.surfaces.load_from_string(&style::surfaces(dark, gtk::check_version(4, 16, 0).is_none()));
        let picture = demo::picture(style::wallpaper(dark));
        self.wallpaper.set_paintable(picture.as_ref());
    }

    /// Draws every row again (the bubble colours are not in the style sheet). The rows stay in their lists: emptying the
    /// chat put it at its oldest message.
    fn redraw(self: &Rc<Self>) {
        let rows: Vec<_> = self.bound.borrow().values().cloned().collect();
        for draw in rows {
            draw();
        }
        self.refresh();
    }

    fn refresh(self: &Rc<Self>) {
        self.share_agents();
        let phase = self.model.borrow().session.phase.clone();
        if self.covered(&phase) {
            return;
        }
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
            self.forget_drafts();
            self.model.borrow_mut().newcomer = None;
            self.show_login(&phase);
        }
    }

    fn refresh_account(&self) {
        let model = self.model.borrow();
        let Some(profile) = &model.session.profile else { return };
        let picture = profile.avatar.as_deref().unwrap_or_default();
        let key = format!("{}\u{1f}{picture}\u{1f}{}", profile.display_name, self.account_status());
        // A menu that is open stays: the next step of a sync draws it again.
        let open = self.account.first_child().and_downcast::<gtk::MenuButton>().is_some_and(|b| b.is_active());
        if open || self.account.widget_name() == key {
            return;
        }
        self.account.set_widget_name(&key);
        clear(&self.account);
        self.account.append(&self.account_button(profile));
    }

    fn refresh_list(self: &Rc<Self>) {
        let query = self.search.text();
        let searching = !query.trim().is_empty();
        let mailbox = self.mailbox.get();
        let title = if searching { "Tìm kiếm" } else { places::title(Place::Mail(mailbox)) };
        self.list_title.set_label(title);
        self.people.strangers.note.set_visible(!searching && mailbox == Mailbox::Strangers);
        self.fill_list();
    }

    /// Opens a chat, from wherever the user is.
    fn select(self: &Rc<Self>, id: &str) {
        self.places.show_chats();
        if self.selected.borrow().as_deref() == Some(id) {
            return;
        }
        if !self.may_open(id) {
            return;
        }
        self.keep_draft();
        self.selected.replace(Some(id.to_owned()));
        self.follow_my_cloud(id);
        self.set_at_end(true);
        self.messages.remove_all();
        self.shown_messages.borrow_mut().clear();
        self.restore_draft(id);
        self.close_find();
        if let Some(engine) = &self.engine {
            engine.core.send(Command::OpenConversation {
                id: id.to_owned(),
                preloaded: Vec::new(),
                skip_local_read: false,
            });
        } else {
            self.read_open_chat();
        }
        self.keep_lifetimes(id.to_owned());
        self.refresh_list();
        self.refresh_chat();
        self.refresh_cards();
        self.ask_about_chat();
        self.composer.grab_focus();
    }

    fn leave_chat(self: &Rc<Self>) {
        self.keep_draft();
        // The core neither counts nor announces the messages of an open chat.
        if self.selected.take().is_some() {
            self.core_leaves_chat();
        }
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
    }

    fn refresh_chat(self: &Rc<Self>) {
        let selected = self.selected.borrow().clone();
        let model = self.model.borrow();
        let Some(mut conversation) = selected.as_deref().and_then(|id| model.conversation(id)).cloned() else {
            return self.chat.set_visible_child_name("empty");
        };
        if model.self_chat() == Some(&conversation.id) {
            lists::MY_CLOUD.clone_into(&mut conversation.name);
        }
        let mut rows = model.rows(&conversation.id, rows::day_number);
        self.dress(&model, &mut rows);
        let typing = model.typing_text(&conversation);
        let messages = model.windows.get(&conversation.id).map(Vec::len);
        self.blank.refresh(&conversation.name, messages.or(self.engine.is_none().then_some(0)));
        drop(model);
        self.chat.set_visible_child_name("chat");
        self.dress_composer(&conversation);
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

    fn scroll_to_end(&self) {
        self.to_end.set(true);
        if let Some(clock) = self.message_view.frame_clock() {
            clock.request_phase(gdk::FrameClockPhase::LAYOUT);
        }
    }

    /// Runs when the rows have their sizes and are not drawn yet, and GTK then lays them out again: any later, and the
    /// chat is seen in the wrong place for a frame, which flickers while older messages come in.
    fn go_to_end(&self) {
        // A jump can have started meanwhile.
        if self.message_view.is_mapped()
            && self.to_end.take()
            && self.at_end.get()
            && let Some(last) = self.messages.n_items().checked_sub(1)
        {
            self.message_view.scroll_to(last, gtk::ListScrollFlags::NONE, None);
        }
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
        clear(&self.header);
        let myself = self.model.borrow().self_chat() == Some(c.id.as_str());
        let face = gtk::Button::builder()
            .child(&if myself {
                lists::cloud_face(32)
            } else {
                rows::avatar(c.avatar.as_deref(), &c.name, 32, &self.images).upcast()
            })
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

    fn show_toast(&self, text: &str) {
        self.toast_text.set_label(text);
        // Under a dialog, which hides what is behind it; else above the text field.
        self.toast.set_margin_bottom(if self.window.visible_dialog().is_some() { 14 } else { 76 });
        self.toast.set_reveal_child(true);
        let (toast, turn) = (self.toast.clone(), Rc::clone(&self.toast_turn));
        let mine = turn.get().wrapping_add(1);
        turn.set(mine);
        glib::timeout_add_seconds_local_once(4, move || {
            if turn.get() == mine {
                toast.set_reveal_child(false);
            }
        });
    }
}

fn composer_row(
    attach: &gtk::MenuButton,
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
        // One line. Squeezed below it for a moment, the field would keep its text scrolled out of sight.
        .min_content_height(36)
        .max_content_height(140)
        .child(composer)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    // GTK scrolls to a new line before the field has grown for it, and stays there: the first line is cut.
    grows.vadjustment().connect_value_changed(|bar| {
        if bar.value() > 0.0 && bar.upper() <= 140.0 {
            bar.set_value(0.0);
        }
    });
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
