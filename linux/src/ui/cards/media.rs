//! Photos, moving pictures, videos and voice messages inside the chat.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::media::FileResolution;
use olaz_wire::{ChatMessage, Kind};

use super::{icon, icon_button};
use crate::download::Received;
use crate::model::MessageRow;
use crate::ui::images::{Frame, Room, WHOLE, on_screen};
use crate::ui::rows::{Paint, duration, label, opens};
use crate::ui::{Ui, kept, received};

/// The Mac's largest photo and GIF in a chat, and the size of a video.
const PHOTO: (f64, f64) = (280.0, 340.0);
const GIF: (i32, i32) = (240, 180);
const VIDEO: (i32, i32) = (260, 160);
const STICKER: i32 = 130;

#[derive(Clone, Copy, PartialEq)]
enum Subject {
    Photo,
    Sticker,
    Video,
}

/// A box of a fixed size, whatever is loaded into it: the list measures a row before its pictures arrive.
pub(super) fn frame(width: i32, height: i32) -> gtk::Overlay {
    let floor = kept::builder().width_request(width).height_request(height).build();
    gtk::Overlay::builder().child(&floor).overflow(gtk::Overflow::Hidden).css_classes(["media"]).build()
}

/// The size of a `frame`.
fn room(frame: &gtk::Overlay) -> Room {
    frame.child().map_or(WHOLE, |floor| floor.size_request())
}

/// A picture that fills a `frame`.
pub(super) fn cover(url: Option<&str>, width: i32, height: i32, paint: &Paint) -> gtk::Overlay {
    let out = frame(width, height);
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    if let Some(url) = url {
        let weak = view.downgrade();
        paint.images.load(url, (width, height), move |texture| {
            if let Some(view) = weak.upgrade() {
                view.set_paintable(Some(texture));
            }
        });
    }
    out.add_overlay(&view);
    out
}

/// The smallest picture there is of a photo or video.
pub(in crate::ui) fn thumbnail(m: &ChatMessage) -> Option<&str> {
    match &m.kind {
        Kind::Video { thumbnail, .. } => thumbnail.as_deref(),
        // The candidates go from the largest to the thumbnail.
        Kind::Photo { url, .. } => m.fallback_urls.last().or(url.as_ref()).map(String::as_str),
        _ => None,
    }
}

/// `size` in pixels as the message gives it, 0 when unknown.
fn photo_size(size: (i64, i64)) -> (i32, i32) {
    let (w, h) = if size.0 > 0 && size.1 > 0 { (size.0 as f64, size.1 as f64) } else { (240.0, 180.0) };
    let scale = (PHOTO.0 / w).min(PHOTO.1 / h).min(1.5);
    #[expect(clippy::cast_possible_truncation, reason = "bounded by `PHOTO`")]
    ((w * scale).max(80.0) as i32, (h * scale).max(60.0) as i32)
}

/// Loads the first of `urls` that works into `view`; when none does, `frame` says why.
fn fill(
    m: &ChatMessage,
    frame: &gtk::Overlay,
    view: &gtk::Picture,
    mut urls: Vec<String>,
    what: Subject,
    paint: &Paint,
) {
    if urls.is_empty() {
        return ask_why(m, frame, view, what, paint);
    }
    let url = urls.remove(0);
    let (m, weak, view, paint2) = (m.clone(), frame.downgrade(), view.downgrade(), paint.clone());
    paint.images.try_load(&url, room(frame), move |texture| {
        let (Some(frame), Some(view)) = (weak.upgrade(), view.upgrade()) else { return };
        match texture {
            Some(texture) => view.set_paintable(Some(texture)),
            None => fill(&m, &frame, &view, urls, what, &paint2),
        }
    });
}

/// The core knows other sources of a photo, and whether it is past Zalo's keeping.
fn ask_why(m: &ChatMessage, frame: &gtk::Overlay, view: &gtk::Picture, what: Subject, paint: &Paint) {
    let live = paint.ui.upgrade().is_some_and(|ui| ui.engine.is_some());
    if !live || what != Subject::Photo {
        let expired = own_url(m).is_some_and(|u| u == "demo:expired");
        return failed(m, frame, view, what, expired, paint);
    }
    let room = on_screen(room(frame));
    let (m, frame, view, paint) = (m.clone(), frame.downgrade(), view.downgrade(), paint.clone());
    glib::spawn_future_local(async move {
        let Some(ui) = paint.ui.upgrade() else { return };
        let Some(engine) = &ui.engine else { return };
        let found = engine.fetch_file(m.conversation_id.clone(), m.id.clone(), own_url(&m)).await;
        let expired = matches!(found, FileResolution::Expired);
        let texture = match found {
            FileResolution::Ready(path) => {
                let read = move || crate::picture::texture_for(&std::fs::read(path).ok()?, room);
                gio::spawn_blocking(read).await.ok().flatten().map(|(texture, _)| texture)
            }
            _ => None,
        };
        let (Some(frame), Some(view)) = (frame.upgrade(), view.upgrade()) else { return };
        match texture {
            Some(texture) => view.set_paintable(Some(&texture)),
            None => failed(&m, &frame, &view, what, expired, &paint),
        }
    });
}

fn own_url(m: &ChatMessage) -> Option<String> {
    match &m.kind {
        Kind::Photo { url, .. } | Kind::Sticker { url } | Kind::Gif { url } => url.clone(),
        _ => None,
    }
}

fn sources(m: &ChatMessage) -> Vec<String> {
    own_url(m).into_iter().chain(m.fallback_urls.iter().cloned()).collect()
}

fn failed(m: &ChatMessage, frame: &gtk::Overlay, view: &gtk::Picture, what: Subject, expired: bool, paint: &Paint) {
    let title = match (what, expired) {
        (Subject::Photo, true) => "Ảnh đã hết hạn",
        (Subject::Sticker, true) => "Sticker đã hết hạn",
        (Subject::Video, true) => "Video đã hết hạn",
        (Subject::Photo, false) => "Không tải được ảnh",
        (Subject::Sticker, false) => "Không tải được sticker",
        (Subject::Video, false) => "Không tải được ảnh xem trước",
    };
    let out = kept::builder().orientation(gtk::Orientation::Vertical).spacing(5).css_classes(["lost"]).build();
    out.set_valign(if what == Subject::Video { gtk::Align::Start } else { gtk::Align::Center });
    out.set_halign(gtk::Align::Center);
    out.set_tooltip_text(Some(title));
    if what != Subject::Video {
        out.append(&icon(if expired { "alarm-symbolic" } else { "image-missing-symbolic" }, 22, &["dim"]));
    }
    if what == Subject::Photo {
        out.append(&gtk::Label::builder().label(title).css_classes(["small", "dim"]).build());
        if expired {
            out.append(
                &gtk::Label::builder().label("Không còn trên máy chủ Zalo").css_classes(["status", "dim"]).build(),
            );
        }
    }
    if !expired {
        let again = gtk::Button::builder().label("Thử lại").css_classes(["again"]).focus_on_click(false).build();
        again.set_halign(gtk::Align::Center);
        let (m, frame, view, paint) = (m.clone(), frame.downgrade(), view.downgrade(), paint.clone());
        let weak = out.downgrade();
        again.connect_clicked(move |_| {
            let (Some(frame), Some(view), Some(out)) = (frame.upgrade(), view.upgrade(), weak.upgrade()) else {
                return;
            };
            frame.remove_overlay(&out);
            let urls = if let Kind::Video { thumbnail, .. } = &m.kind {
                thumbnail.iter().cloned().collect()
            } else {
                sources(&m)
            };
            fill(&m, &frame, &view, urls, what, &paint);
        });
        out.append(&again);
    }
    frame.add_overlay(&out);
}

pub(super) fn photo(m: &ChatMessage, size: (i64, i64), paint: &Paint) -> gtk::Widget {
    let (w, h) = photo_size(size);
    let out = frame(w, h);
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    out.add_overlay(&opens(m, view.upcast_ref(), "Xem ảnh"));
    fill(m, &out, &view, sources(m), Subject::Photo, paint);
    out.upcast()
}

pub(super) fn sticker(m: &ChatMessage, paint: &Paint) -> gtk::Widget {
    let out = frame(STICKER, STICKER);
    out.remove_css_class("media");
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).can_shrink(true).build();
    view.set_alternative_text(Some("Sticker"));
    out.add_overlay(&view);
    fill(m, &out, &view, sources(m), Subject::Sticker, paint);
    out.upcast()
}

pub(super) fn gif(m: &ChatMessage, paint: &Paint) -> gtk::Widget {
    let out = frame(GIF.0, GIF.1);
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).can_shrink(true).build();
    view.set_alternative_text(Some("GIF"));
    out.add_overlay(&view);
    let tag = gtk::Label::builder().label("GIF").css_classes(["over", "small"]).build();
    tag.set_halign(gtk::Align::Start);
    tag.set_valign(gtk::Align::End);
    out.add_overlay(&tag);
    fill(m, &out, &view, sources(m), Subject::Photo, paint);
    // The desktop's "reduce animations" switch.
    if out.settings().is_gtk_enable_animations()
        && let Some(url) = own_url(m)
    {
        let (images, playing) = (Rc::clone(&paint.images), Rc::new(Cell::new(false)));
        // Not before the row is on the screen: the frames of all rows would be a lot of memory.
        view.connect_map(move |view| {
            if playing.replace(true) {
                return;
            }
            let (weak, playing) = (view.downgrade(), Rc::clone(&playing));
            images.moving(&url, GIF, move |frames| {
                if let Some(view) = weak.upgrade() {
                    play(&view, frames, 0, playing);
                }
            });
        });
    }
    out.upcast()
}

/// Until the row leaves the screen.
fn play(view: &gtk::Picture, frames: Rc<[Frame]>, at: usize, playing: Rc<Cell<bool>>) {
    if !view.is_mapped() {
        return playing.set(false);
    }
    let (texture, time) = &frames[at % frames.len()];
    view.set_paintable(Some(texture));
    let weak = view.downgrade();
    glib::timeout_add_local_once(*time, move || {
        if let Some(view) = weak.upgrade() {
            play(&view, frames, at + 1, playing);
        }
    });
}

pub(super) fn video(r: &MessageRow, paint: &Paint) -> gtk::Widget {
    let Kind::Video { thumbnail, duration: seconds, .. } = &r.message.kind else { return frame(1, 1).upcast() };
    let out = frame(VIDEO.0, VIDEO.1);
    let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    out.add_overlay(&opens(&r.message, view.upcast_ref(), "Xem video"));
    if thumbnail.is_some() {
        fill(&r.message, &out, &view, thumbnail.iter().cloned().collect(), Subject::Video, paint);
    }
    let badge: gtk::Widget = if r.received == Some(Received::Loading) {
        gtk::Spinner::builder().spinning(true).css_classes(["play-badge"]).build().upcast()
    } else {
        icon("media-playback-start-symbolic", 20, &["play-badge"]).upcast()
    };
    badge.set_halign(gtk::Align::Center);
    badge.set_valign(gtk::Align::Center);
    badge.set_can_target(false);
    out.add_overlay(&badge);
    if *seconds > 0 {
        let time = gtk::Label::builder().label(duration(*seconds)).css_classes(["over", "small"]).build();
        time.set_halign(gtk::Align::End);
        time.set_valign(gtk::Align::End);
        time.set_can_target(false);
        out.add_overlay(&time);
    }
    out.upcast()
}

// MARK: Players

/// GTK's player ends the whole program when GStreamer lacks its `playbin` (`gstreamer1.0-plugins-base`): look first.
fn can_play() -> bool {
    static FOUND: LazyLock<bool> = LazyLock::new(|| {
        let set = ["GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0"];
        let set = set.into_iter().filter_map(std::env::var_os);
        let mut dirs: Vec<PathBuf> = set.flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>()).collect();
        let libs = ["/usr/lib", "/usr/lib64"].map(PathBuf::from);
        // Debian and Ubuntu have one more folder between, named after the machine.
        let inner = std::fs::read_dir("/usr/lib").into_iter().flatten().flatten().map(|d| d.path());
        dirs.extend(inner.chain(libs).map(|d| d.join("gstreamer-1.0")));
        dirs.iter().any(|d| d.join("libgstplayback.so").exists())
    });
    *FOUND
}

/// A sound or video ready to play, `None` when this computer cannot.
pub(super) fn film(path: &Path) -> Option<gtk::MediaFile> {
    can_play().then(|| gtk::MediaFile::for_filename(path))
}

// MARK: Voice messages

/// The voice message that plays or waits at some place.
pub(super) struct Voice {
    chat: String,
    id: String,
    film: gtk::MediaFile,
}

pub(super) fn voice(r: &MessageRow, seconds: i64, paint: &Paint) -> gtk::Widget {
    let out = kept::builder().spacing(8).css_classes(["voice"]).build();
    let loading = r.received == Some(Received::Loading);
    let button = icon_button("media-playback-start-symbolic", "Phát tin nhắn thoại");
    button.add_css_class("voice-button");
    if loading {
        button.set_child(Some(&gtk::Spinner::builder().spinning(true).build()));
        button.set_sensitive(false);
    }
    button.set_action_target_value(Some(&r.message.id.to_variant()));
    button.set_action_name(Some("win.voice"));
    let place = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, (seconds.max(1)) as f64, 1.0);
    place.set_width_request(120);
    place.set_sensitive(false);
    place.set_focusable(false);
    place.update_property(&[gtk::accessible::Property::Label("Vị trí")]);
    let time = label(&duration(seconds), &["time"]);
    time.set_width_chars(4);
    out.append(&button);
    out.append(&place);
    out.append(&time);
    if let Some(ui) = paint.ui.upgrade()
        && let Some(voice) = ui.cards.voice.borrow().as_ref().filter(|v| v.id == r.message.id)
    {
        follow(&voice.film, &button, &place, &time, seconds);
    }
    out.upcast()
}

/// Keeps the player of a row in step with what plays.
fn follow(film: &gtk::MediaFile, button: &gtk::Button, place: &gtk::Scale, time: &gtk::Label, seconds: i64) {
    let show = {
        let (button, place, time) = (button.downgrade(), place.downgrade(), time.downgrade());
        move |film: &gtk::MediaFile| {
            let (Some(button), Some(place), Some(time)) = (button.upgrade(), place.upgrade(), time.upgrade()) else {
                return;
            };
            let on = film.is_playing();
            let tip = if on { "Tạm dừng" } else { "Phát tin nhắn thoại" };
            button.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
            button.set_tooltip_text(Some(tip));
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            let at = if film.is_ended() { 0 } else { film.timestamp() / 1_000_000 };
            place.set_sensitive(true);
            #[expect(clippy::cast_precision_loss, reason = "seconds of a voice message")]
            place.set_value(at as f64);
            time.set_label(&duration(if at > 0 { at } else { seconds }));
        }
    };
    show(film);
    let show = Rc::new(show);
    let (a, b) = (Rc::clone(&show), Rc::clone(&show));
    film.connect_timestamp_notify(move |film| a(film));
    film.connect_playing_notify(move |film| b(film));
    film.connect_ended_notify(move |film| show(film));
    let film = film.downgrade();
    place.connect_change_value(move |_, _, to| {
        if let Some(film) = film.upgrade() {
            #[expect(clippy::cast_possible_truncation, reason = "seconds of a voice message")]
            film.seek((to.max(0.0) * 1e6) as i64);
        }
        glib::Propagation::Proceed
    });
}

impl Ui {
    /// Plays a voice message, or pauses it.
    pub(in crate::ui) fn toggle_voice(self: &Rc<Self>, m: &ChatMessage) {
        let known = self.cards.voice.borrow().as_ref().filter(|v| v.id == m.id).map(|v| v.film.clone());
        if let Some(film) = known {
            if film.is_playing() {
                film.pause();
            } else {
                if film.is_ended() {
                    film.seek(0);
                }
                film.play();
            }
            return;
        }
        let Kind::Voice { url: Some(url), .. } = &m.kind else { return };
        if self.model.borrow().received.get(&m.id) == Some(&Received::Loading) {
            return;
        }
        self.stop_voice();
        self.mark(&m.id, Some(Received::Loading));
        let (ui, m, url) = (Rc::clone(self), m.clone(), url.clone());
        glib::spawn_future_local(async move {
            let ready = ui.fetch(&m, Some(url)).await;
            let path = match ready {
                Ok(path) if !received::is_media(&path) => Err("Tệp này không phải video hay âm thanh.".to_owned()),
                other => other,
            };
            let path = match path {
                Ok(path) => path,
                Err(why) => {
                    ui.mark(&m.id, None);
                    return ui.show_toast(&why);
                }
            };
            if ui.selected.borrow().as_deref() != Some(&m.conversation_id) {
                return ui.mark(&m.id, None);
            }
            let Some(film) = film(&path) else {
                ui.mark(&m.id, None);
                return ui.play_elsewhere(&path);
            };
            ui.cards.voice.replace(Some(Voice {
                chat: m.conversation_id.clone(),
                id: m.id.clone(),
                film: film.clone(),
            }));
            ui.mark(&m.id, None);
            // No GStreamer here, or not for this kind of sound: the desktop's own player.
            let weak = Rc::downgrade(&ui);
            let give_up = move || {
                if let Some(ui) = weak.upgrade()
                    && ui.cards.voice.take().is_some()
                {
                    ui.play_elsewhere(&path);
                }
            };
            film.play();
            if film.error().is_some() {
                return give_up();
            }
            film.connect_error_notify(move |_| give_up());
        });
    }

    pub(super) fn stop_voice(&self) {
        if let Some(voice) = self.cards.voice.take() {
            voice.film.pause();
            voice.film.seek(0);
            // The seek ends later and puts the row back to its start.
            glib::timeout_add_seconds_local_once(1, move || drop(voice));
        }
    }

    /// Another chat is open: nothing of the last one plays on.
    pub(super) fn leave_voice(&self) {
        let gone = self.cards.voice.borrow().as_ref().is_some_and(|v| Some(&v.chat) != self.selected.borrow().as_ref());
        if gone {
            self.stop_voice();
        }
    }
}
