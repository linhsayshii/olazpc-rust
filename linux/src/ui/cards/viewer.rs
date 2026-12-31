//! Photos and videos over the whole window: enlarge, go through the chat's pictures, save, copy, share.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::Command;
use olaz_core::media::{FileResolution, SharedMediaKind};
use olaz_media::MediaLink;
use olaz_wire::{Availability, ChatMessage, Kind};

use super::media::{cover, film, thumbnail};
use super::zoom::Zoom;
use super::{icon, icon_button};
use crate::download;
use crate::model::{diff, shared};
use crate::ui::images::WHOLE;
use crate::ui::rows::{clock, day_title, label, local};
use crate::ui::{Ui, received};

const PAGE: usize = 100;

/// One picture or video of the viewer. Without a message: a profile picture.
#[derive(Clone)]
struct Shot {
    /// The picture, or the poster of a video.
    url: Option<String>,
    title: String,
    detail: String,
    message: Option<ChatMessage>,
}

impl Shot {
    fn is_video(&self) -> bool {
        self.message.as_ref().is_some_and(|m| matches!(m.kind, Kind::Video { .. }))
    }

    fn id(&self) -> &str {
        self.message.as_ref().map_or("", |m| &m.id)
    }
}

impl PartialEq for Shot {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id() && self.url == other.url
    }
}

pub(super) struct Viewer {
    ui: Weak<Ui>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    title: adw::WindowTitle,
    count: gtk::Label,
    /// "photo", "video", "wait" or "lost".
    stage: gtk::Stack,
    photo: Zoom,
    film_view: gtk::Picture,
    controls: gtk::MediaControls,
    lost: gtk::Label,
    elsewhere: gtk::Button,
    /// Only for photos.
    zoom_buttons: gtk::Box,
    copy: gtk::Button,
    share: gtk::Button,
    film: RefCell<Option<gtk::MediaFile>>,
    /// The downloaded video, for another player.
    path: RefCell<Option<std::path::PathBuf>>,
    store: gio::ListStore,
    shots: RefCell<Vec<Shot>>,
    chosen: gtk::SingleSelection,
    strip: gtk::ListView,
    chat: Option<String>,
    /// What the store gave so far, and where it goes on.
    stored: RefCell<Vec<ChatMessage>>,
    cursor: RefCell<Option<String>>,
    more: Cell<bool>,
    /// Goes up with every picture shown: a late download belongs to an older one.
    turn: Cell<u64>,
}

/// "Zalo_20261224_143205"
fn file_name(ms: i64) -> String {
    let time = local(ms).and_then(|d| d.format("%Y%m%d_%H%M%S").ok()).unwrap_or_default();
    format!("Zalo_{time}")
}

/// Olaz keeps the server's JPEG copy of a JPEG XL photo: other programs rarely open the original.
fn saved_link(url: &str) -> String {
    MediaLink::parse(url).and_then(|l| l.jpg_twin).unwrap_or_else(|| url.to_owned())
}

impl Ui {
    pub(in crate::ui) fn view_media(self: &Rc<Self>, m: &ChatMessage) {
        let stored = vec![m.clone()];
        let shots = self.shots(&m.conversation_id, &stored);
        let at = shots.iter().position(|s| s.id() == m.id);
        match at {
            Some(at) => self.open_viewer(shots, at, Some(m.conversation_id.clone()), stored),
            None => self.open_viewer(vec![self.shot(m)], 0, None, Vec::new()),
        }
    }

    fn shot(&self, m: &ChatMessage) -> Shot {
        let url = match &m.kind {
            Kind::Photo { url, .. } => url.clone(),
            Kind::Video { thumbnail, .. } => thumbnail.clone(),
            _ => None,
        };
        let day = glib::DateTime::now_local().map(|now| day_title(m.date_ms, &now)).unwrap_or_default();
        let mut detail = format!("{day} · {}", clock(m.date_ms));
        if let Some(chat) = self.model.borrow().conversation(&m.conversation_id).filter(|c| c.is_group) {
            detail.push_str(&format!(" · {}", chat.name));
        }
        let title = if m.is_mine { "Bạn".to_owned() } else { m.sender_name.clone() };
        Shot { url, title, detail, message: Some(m.clone()) }
    }

    /// The pictures of a chat, the oldest first.
    fn shots(&self, chat: &str, stored: &[ChatMessage]) -> Vec<Shot> {
        let model = self.model.borrow();
        let loaded = model.windows.get(chat).map(Vec::as_slice).unwrap_or_default();
        let mut found = shared(SharedMediaKind::Images, stored, false, loaded);
        found.reverse();
        found.into_iter().map(|m| self.shot(m)).collect()
    }

    fn open_viewer(self: &Rc<Self>, shots: Vec<Shot>, at: usize, chat: Option<String>, stored: Vec<ChatMessage>) {
        self.stop_voice();
        let viewer = Viewer::new(self, chat, stored);
        let items: Vec<_> = shots.iter().cloned().map(glib::BoxedAnyObject::new).collect();
        viewer.store.splice(0, 0, &items);
        viewer.shots.replace(shots);
        self.cards.viewer.replace(Some(Rc::clone(&viewer)));
        viewer.dialog.present(Some(&self.window));
        // Shows it too.
        viewer.choose(at);
        viewer.load_more();
    }

    /// "Copy hình ảnh" of the message menu.
    pub(in crate::ui) fn copy_photo(self: &Rc<Self>, m: &ChatMessage) {
        let Kind::Photo { url: Some(url), .. } = &m.kind else { return };
        let weak = Rc::downgrade(self);
        self.images.try_load(url, WHOLE, move |texture| {
            let Some(ui) = weak.upgrade() else { return };
            match texture {
                Some(texture) => {
                    ui.window.clipboard().set_texture(texture);
                    ui.show_toast("Đã sao chép");
                }
                None => ui.show_toast("Không sao chép được hình ảnh. Hãy thử lại."),
            }
        });
    }

    /// "Tải về" of a photo.
    pub(in crate::ui) fn save_photo(self: &Rc<Self>, m: &ChatMessage) {
        let Kind::Photo { url: Some(url), .. } = &m.kind else { return };
        let (ui, m, link) = (Rc::clone(self), m.clone(), saved_link(url));
        glib::spawn_future_local(async move {
            if let Some(text) = ui.save(&m, Some(link), file_name(m.date_ms)).await {
                ui.show_toast(&text);
            }
        });
    }

    /// The desktop's own player, for a sound or video GStreamer cannot play here.
    pub(super) fn play_elsewhere(self: &Rc<Self>, path: &Path) {
        if !received::is_media(path) {
            return self.show_toast("Tệp này không phải video hay âm thanh.");
        }
        let (ui, launcher) = (Rc::clone(self), gtk::FileLauncher::new(Some(&gio::File::for_path(path))));
        glib::spawn_future_local(async move {
            if launcher.launch_future(Some(&ui.window)).await.is_err() {
                ui.show_toast("Máy chưa có ứng dụng mở được tệp này.");
            }
        });
    }
}

impl Viewer {
    fn new(ui: &Rc<Ui>, chat: Option<String>, stored: Vec<ChatMessage>) -> Rc<Self> {
        let title = adw::WindowTitle::new("", "");
        let bar = adw::HeaderBar::builder().title_widget(&title).build();
        let count = label("", &["dim", "small"]);
        bar.pack_start(&count);
        let button = |name: &str, tip: &str| {
            let button = icon_button(name, tip);
            button.add_css_class("flat");
            button
        };
        let zoom_buttons = gtk::Box::default();
        let out = button("zoom-out-symbolic", "Thu nhỏ");
        let fit = button("zoom-fit-best-symbolic", "Vừa cửa sổ");
        let into = button("zoom-in-symbolic", "Phóng to");
        for b in [&out, &fit, &into] {
            zoom_buttons.append(b);
        }
        let save = button("document-save-symbolic", if chat.is_some() { "Tải về" } else { "Lưu ảnh" });
        let copy = button("edit-copy-symbolic", "Copy hình ảnh");
        let share = button("mail-forward-symbolic", "Chia sẻ");
        let full = button("view-fullscreen-symbolic", "Toàn màn hình");
        bar.pack_end(&full);
        for b in [&save, &copy, &share] {
            bar.pack_end(b);
        }
        bar.pack_end(&zoom_buttons);

        let stage = gtk::Stack::builder().vexpand(true).hexpand(true).build();
        let photo = Zoom::new();
        photo.update_property(&[gtk::accessible::Property::Label("Ảnh")]);
        let film_view = gtk::Picture::builder().can_shrink(true).vexpand(true).build();
        let controls = gtk::MediaControls::new(gtk::MediaStream::NONE);
        controls.add_css_class("film-controls");
        let film_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        film_page.append(&film_view);
        film_page.append(&controls);
        let lost_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        lost_page.set_valign(gtk::Align::Center);
        lost_page.set_halign(gtk::Align::Center);
        let lost = label("", &[]);
        let elsewhere = gtk::Button::builder().label("Mở bằng trình phát của máy").css_classes(["again"]).build();
        elsewhere.set_halign(gtk::Align::Center);
        lost_page.append(&icon("image-missing-symbolic", 40, &["dim"]));
        lost_page.append(&lost);
        lost_page.append(&elsewhere);
        let wait = gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        wait.set_size_request(32, 32);
        stage.add_named(&wait, Some("wait"));
        stage.add_named(&photo, Some("photo"));
        stage.add_named(&film_page, Some("video"));
        stage.add_named(&lost_page, Some("lost"));

        let over = gtk::Overlay::builder().child(&stage).build();
        let side = |name: &str, tip: &str, at: gtk::Align| {
            let button = icon_button(name, tip);
            button.add_css_class("side");
            button.set_halign(at);
            over.add_overlay(&button);
            button
        };
        let older = side("go-previous-symbolic", "Ảnh trước", gtk::Align::Start);
        let newer = side("go-next-symbolic", "Ảnh sau", gtk::Align::End);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let chosen = gtk::SingleSelection::builder().model(&store).autoselect(false).build();
        let strip = gtk::ListView::builder().model(&chosen).orientation(gtk::Orientation::Horizontal).build();
        strip.update_property(&[gtk::accessible::Property::Label("Ảnh và video của trò chuyện")]);
        let strip_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&strip)
            .css_classes(["strip"])
            .build();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&over);
        content.append(&strip_scroll);
        // Over the picture: a toast of the window would be behind this dialog.
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));
        let page = adw::ToolbarView::builder().content(&toasts).css_classes(["olaz", "viewer"]).build();
        page.add_top_bar(&bar);
        let dialog = adw::Dialog::builder()
            .title("Ảnh")
            .child(&page)
            // As large as the window lets it.
            .content_width(4000)
            .content_height(3000)
            .build();

        let viewer = Rc::new(Self {
            ui: Rc::downgrade(ui),
            dialog,
            toasts,
            title,
            count,
            stage,
            photo,
            film_view,
            controls,
            lost,
            elsewhere,
            zoom_buttons,
            copy,
            share,
            film: RefCell::default(),
            path: RefCell::default(),
            store,
            shots: RefCell::default(),
            chosen,
            strip,
            more: Cell::new(chat.is_some()),
            chat,
            stored: RefCell::new(stored),
            cursor: RefCell::default(),
            turn: Cell::new(0),
        });
        viewer.strip.set_factory(Some(&viewer.thumbnails()));
        let on = |button: &gtk::Button, run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(&viewer);
            button.connect_clicked(move |_| {
                if let Some(viewer) = weak.upgrade() {
                    run(&viewer);
                }
            });
        };
        on(&out, |v| v.photo.zoom_by(1.0 / 1.4));
        on(&fit, |v| v.photo.fit());
        on(&into, |v| v.photo.zoom_by(1.4));
        on(&older, |v| v.step(-1));
        on(&newer, |v| v.step(1));
        on(&full, |v| v.full_screen());
        on(&save, Self::save);
        on(&viewer.copy, |v| {
            if let (Some(ui), Some(picture)) = (v.ui.upgrade(), v.photo.picture()) {
                ui.window.clipboard().set_texture(&picture);
                v.say("Đã sao chép");
            }
        });
        on(&viewer.share, |v| {
            let message = v.current().and_then(|s| s.message);
            if let (Some(ui), Some(message)) = (v.ui.upgrade(), message) {
                v.dialog.close();
                ui.tell(Command::RequestForward { message: Box::new(message) });
            }
        });
        on(&viewer.elsewhere, |v| {
            if let (Some(ui), Some(path)) = (v.ui.upgrade(), v.path.borrow().as_ref()) {
                ui.play_elsewhere(path);
            }
        });
        let weak = Rc::downgrade(&viewer);
        viewer.chosen.connect_selected_item_notify(move |_| {
            if let Some(viewer) = weak.upgrade() {
                viewer.show();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&viewer);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(viewer) if viewer.key(key) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        page.add_controller(keys);
        let weak = Rc::downgrade(ui);
        let was_full = ui.window.is_fullscreen();
        viewer.dialog.connect_closed(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(viewer) = ui.cards.viewer.take() {
                viewer.stop();
            }
            ui.images.forget_large();
            if !was_full && ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            }
            ui.composer.grab_focus();
        });
        viewer
    }

    fn say(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    fn thumbnails(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let ui = self.ui.clone();
        factory.connect_bind(move |_, item| {
            let (Some(ui), Some(item)) = (ui.upgrade(), item.downcast_ref::<gtk::ListItem>()) else { return };
            let Some(data) = item.item().and_downcast::<glib::BoxedAnyObject>() else { return };
            let shot = data.borrow::<Shot>();
            let view = cover(shot.message.as_ref().and_then(thumbnail).or(shot.url.as_deref()), 52, 52, &ui.paint());
            if shot.is_video() {
                let play = icon("media-playback-start-symbolic", 14, &[]);
                play.set_halign(gtk::Align::Center);
                play.set_valign(gtk::Align::Center);
                view.add_overlay(&play);
            }
            item.set_child(Some(&view));
        });
        factory
    }

    fn current(&self) -> Option<Shot> {
        let at = usize::try_from(self.chosen.selected()).ok()?;
        self.shots.borrow().get(at).cloned()
    }

    fn choose(&self, at: usize) {
        let Ok(at) = u32::try_from(at) else { return };
        self.chosen.set_selected(at);
        self.strip.scroll_to(at, gtk::ListScrollFlags::NONE, None);
    }

    fn step(&self, by: i64) {
        let at = i64::from(self.chosen.selected()) + by;
        if let Ok(at) = usize::try_from(at)
            && at < self.shots.borrow().len()
        {
            self.choose(at);
        }
    }

    fn stop(&self) {
        if let Some(film) = self.film.take() {
            if let Some(ui) = self.ui.upgrade() {
                ui.cards.volume.set(Some((film.volume(), film.is_muted())));
            }
            film.pause();
        }
        self.controls.set_media_stream(gtk::MediaStream::NONE);
        self.film_view.set_paintable(gdk::Paintable::NONE);
        self.path.replace(None);
    }

    fn give_up(&self, why: &str) {
        self.lost.set_label(why);
        self.elsewhere.set_visible(self.path.borrow().is_some());
        self.stage.set_visible_child_name("lost");
    }

    fn show(self: &Rc<Self>) {
        let Some(shot) = self.current() else { return };
        self.stop();
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        self.title.set_title(&shot.title);
        self.title.set_subtitle(&shot.detail);
        let (at, len) = (self.chosen.selected() + 1, self.shots.borrow().len());
        self.count.set_label(&if len > 1 { format!("{at}/{len}") } else { String::new() });
        let video = shot.is_video();
        self.zoom_buttons.set_visible(!video);
        let open = shot.message.as_ref().is_none_or(|m| !m.menu.is_protected);
        self.copy.set_visible(!video && open);
        let forward = |m: &ChatMessage| m.menu.forward == Availability::Available;
        self.share.set_visible(shot.message.as_ref().is_some_and(forward));
        self.stage.set_visible_child_name("wait");
        if at <= 3 {
            self.load_more();
        }
        if video { self.show_film(shot, turn) } else { self.show_photo(shot, turn) }
    }

    fn show_photo(self: &Rc<Self>, shot: Shot, turn: u64) {
        let (Some(ui), Some(url)) = (self.ui.upgrade(), shot.url.clone()) else {
            return self.give_up("Không tải được ảnh");
        };
        let weak = Rc::downgrade(self);
        ui.images.try_load(&url, WHOLE, move |texture| {
            let Some(viewer) = weak.upgrade().filter(|v| v.turn.get() == turn) else { return };
            if let Some(texture) = texture {
                viewer.photo.show(Some(texture));
                viewer.stage.set_visible_child_name("photo");
                return viewer.prepare();
            }
            let Some(m) = shot.message else { return viewer.give_up("Không tải được ảnh") };
            glib::spawn_future_local(viewer.other_source(m, turn));
        });
    }

    /// The photos beside this one: they are there at once when the user goes on.
    fn prepare(&self) {
        let (Some(ui), Ok(at)) = (self.ui.upgrade(), usize::try_from(self.chosen.selected())) else { return };
        let shots = self.shots.borrow();
        for shot in [at.checked_sub(1), Some(at + 1)].into_iter().flatten().filter_map(|at| shots.get(at)) {
            if let Some(url) = shot.url.as_deref().filter(|_| !shot.is_video()) {
                ui.images.load(url, WHOLE, |_| {});
            }
        }
    }

    /// The core knows other sources of a photo, and whether it is gone for good.
    async fn other_source(self: Rc<Self>, m: ChatMessage, turn: u64) {
        let Some(ui) = self.ui.upgrade() else { return };
        let url = if let Kind::Photo { url, .. } = &m.kind { url.clone() } else { None };
        let found = match &ui.engine {
            Some(engine) => engine.fetch_file(m.conversation_id, m.id, url).await,
            None => FileResolution::Failed(String::new()),
        };
        let expired = matches!(found, FileResolution::Expired);
        let texture = match found {
            FileResolution::Ready(path) => {
                gio::spawn_blocking(move || crate::picture::texture_of(Path::new(&path))).await.ok().flatten()
            }
            _ => None,
        };
        if self.turn.get() != turn {
            return;
        }
        match texture {
            Some(texture) => {
                self.photo.show(Some(&texture));
                self.stage.set_visible_child_name("photo");
            }
            None if expired => self.give_up("Ảnh đã hết hạn. Không còn trên máy chủ Zalo."),
            None => self.give_up("Không tải được ảnh"),
        }
    }

    fn show_film(self: &Rc<Self>, shot: Shot, turn: u64) {
        const BROKEN: &str = "Không thể phát video này.";
        let (Some(ui), Some(m)) = (self.ui.upgrade(), shot.message) else { return };
        let Kind::Video { url: Some(url), .. } = &m.kind else { return self.give_up(BROKEN) };
        let (viewer, url) = (Rc::downgrade(self), url.clone());
        glib::spawn_future_local(async move {
            let ready = ui.fetch(&m, Some(url)).await;
            let Some(viewer) = viewer.upgrade().filter(|v| v.turn.get() == turn) else { return };
            let path = match ready {
                Ok(path) if received::is_media(&path) => path,
                Ok(_) => return viewer.give_up(BROKEN),
                Err(why) => return viewer.give_up(&why),
            };
            let film = film(&path);
            viewer.path.replace(Some(path));
            let Some(film) = film else { return viewer.give_up(BROKEN) };
            viewer.film_view.set_paintable(Some(&film));
            viewer.controls.set_media_stream(Some(&film));
            if let Some((volume, muted)) = ui.cards.volume.get() {
                film.set_volume(volume);
                film.set_muted(muted);
            }
            viewer.stage.set_visible_child_name("video");
            film.play();
            // No GStreamer here, or not for this kind of video.
            if film.error().is_some() {
                return viewer.give_up(BROKEN);
            }
            let weak = Rc::downgrade(&viewer);
            film.connect_error_notify(move |_| {
                if let Some(viewer) = weak.upgrade().filter(|v| v.turn.get() == turn) {
                    viewer.give_up(BROKEN);
                }
            });
            viewer.film.replace(Some(film));
        });
    }

    /// Whether the key was for the viewer.
    fn key(&self, key: gdk::Key) -> bool {
        use gdk::Key;
        if let Some(film) = &*self.film.borrow() {
            let seek = |by: i64| film.seek((film.timestamp() + by * 1_000_000).clamp(0, film.duration().max(0)));
            match key {
                Key::space => film.set_playing(!film.is_playing()),
                Key::Left => seek(-5),
                Key::Right => seek(5),
                Key::Up => film.set_volume((film.volume() + 0.1).min(1.0)),
                Key::Down => film.set_volume((film.volume() - 0.1).max(0.0)),
                Key::m => film.set_muted(!film.is_muted()),
                Key::f => self.full_screen(),
                _ => return false,
            }
            return true;
        }
        match key {
            Key::Left | Key::Up => self.step(-1),
            Key::Right | Key::Down => self.step(1),
            Key::plus | Key::equal | Key::KP_Add => self.photo.zoom_by(1.4),
            Key::minus | Key::KP_Subtract => self.photo.zoom_by(1.0 / 1.4),
            Key::_0 | Key::KP_0 => self.photo.actual_size(),
            Key::_9 | Key::KP_9 => self.photo.fit(),
            Key::f => self.full_screen(),
            _ => return false,
        }
        true
    }

    fn full_screen(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.window.set_fullscreened(!ui.window.is_fullscreen());
        }
    }

    fn save(self: &Rc<Self>) {
        let (Some(ui), Some(shot)) = (self.ui.upgrade(), self.current()) else { return };
        let viewer = Rc::clone(self);
        let Some(m) = shot.message else {
            // A profile picture belongs to no message: what is on the screen is saved.
            let Some(picture) = self.photo.picture() else { return };
            glib::spawn_future_local(async move {
                let name = file_name(crate::now_ms());
                let bytes = picture.save_to_png_bytes();
                let done = gio::spawn_blocking(move || {
                    download::save_from(&mut &bytes[..], Some("png"), &name, &download::folder())
                });
                let done = done.await.is_ok_and(|saved| saved.is_ok());
                viewer.say(if done {
                    "Đã tải ảnh về thư mục Downloads"
                } else {
                    "Không lưu được vào Downloads"
                });
            });
            return;
        };
        let link = match &m.kind {
            Kind::Photo { url: Some(url), .. } => saved_link(url),
            Kind::Video { url: Some(url), .. } => url.clone(),
            _ => return,
        };
        glib::spawn_future_local(async move {
            if let Some(text) = ui.save(&m, Some(link), file_name(m.date_ms)).await {
                viewer.say(&text);
            }
        });
    }

    /// The next hundred older pictures, from the store.
    fn load_more(self: &Rc<Self>) {
        let (Some(ui), Some(chat)) = (self.ui.upgrade(), self.chat.clone()) else { return };
        if ui.engine.is_none() || !self.more.replace(false) {
            return;
        }
        let command = Command::SharedMedia {
            conv_id: chat.clone(),
            kind: SharedMediaKind::Images,
            after_cursor: self.cursor.borrow().clone(),
            limit: PAGE,
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let page = engine.core.request_shared_media(command).await;
            let (Some(viewer), Some(page)) = (weak.upgrade(), page) else { return };
            viewer.more.set(page.more && page.cursor.is_some());
            viewer.cursor.replace(page.cursor);
            {
                let mut stored = viewer.stored.borrow_mut();
                let known: HashSet<String> = stored.iter().map(|m| m.id.clone()).collect();
                stored.extend(page.items.into_iter().filter(|m| !known.contains(&m.id)));
            }
            viewer.set_shots(ui.shots(&chat, &viewer.stored.borrow()));
        });
    }

    fn set_shots(self: &Rc<Self>, new: Vec<Shot>) {
        let shown = self.current();
        let change = diff(&self.shots.borrow(), &new);
        let Some((at, removed, added)) = change else { return };
        let items: Vec<_> = new[added].iter().cloned().map(glib::BoxedAnyObject::new).collect();
        let place = shown.and_then(|s| new.iter().position(|n| *n == s));
        self.shots.replace(new);
        if let (Ok(at), Ok(removed)) = (u32::try_from(at), u32::try_from(removed)) {
            self.store.splice(at, removed, &items);
        }
        if let Some(place) = place {
            self.choose(place);
            self.count.set_label(&format!("{}/{}", place + 1, self.shots.borrow().len()));
        }
    }
}
