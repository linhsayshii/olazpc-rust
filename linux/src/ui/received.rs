//! A click on a received photo, video, voice message or file.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::media::FileResolution;
use olaz_media::MediaLink;
use olaz_wire::{ChatMessage, Kind};

use super::{Ui, icon_button, rows};
use crate::download::{self, Received};

impl Ui {
    /// The action of a message's card or picture.
    pub(super) fn open_message(self: &Rc<Self>, m: &ChatMessage) {
        match &m.kind {
            Kind::Photo { url: Some(url), .. } => self.show_photo(m, url),
            Kind::File { name, url, .. } => {
                let known = self.model.borrow().received.get(&m.id).cloned();
                match known {
                    Some(Received::Saved(path)) if path.exists() => self.reveal(&path),
                    _ => {
                        let (ui, m, url, name) = (Rc::clone(self), m.clone(), url.clone(), name.clone());
                        glib::spawn_future_local(async move {
                            if let Some(text) = ui.save(&m, url, name).await {
                                ui.show_toast(&text);
                            }
                        });
                    }
                }
            }
            // shortcut: the desktop's own player plays these; play in the chat once GStreamer is a dependency.
            Kind::Video { url: Some(url), .. } | Kind::Voice { url: Some(url), .. } => self.play(m, url.clone()),
            Kind::Link { url: Some(url), .. } if url.starts_with("https://") || url.starts_with("http://") => {
                gtk::UriLauncher::new(url).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
            }
            _ => {}
        }
    }

    /// The file in the media cache; `Err` is the text for the user.
    async fn fetch(&self, m: &ChatMessage, url: Option<String>) -> Result<PathBuf, String> {
        let Some(engine) = &self.engine else {
            // The demo's files are on this computer.
            let path = url.as_deref().and_then(|u| u.strip_prefix("demo:"));
            return path.map(PathBuf::from).ok_or_else(|| "Bản xem thử không có tệp này.".to_owned());
        };
        match engine.fetch_file(m.conversation_id.clone(), m.id.clone(), url).await {
            FileResolution::Ready(path) => Ok(path.into()),
            FileResolution::Expired => Err("Tệp đã quá hạn trên máy chủ".to_owned()),
            FileResolution::Failed(why) => Err(why),
        }
    }

    fn mark(self: &Rc<Self>, id: &str, state: Option<Received>) {
        let mut model = self.model.borrow_mut();
        match state {
            Some(state) => model.received.insert(id.to_owned(), state),
            None => model.received.remove(id),
        };
        drop(model);
        self.refresh_chat();
    }

    /// Puts a copy in Downloads. Returns what to tell the user, nothing when this message is already being fetched.
    async fn save(self: &Rc<Self>, m: &ChatMessage, url: Option<String>, name: String) -> Option<String> {
        if self.model.borrow().received.get(&m.id) == Some(&Received::Loading) {
            return None;
        }
        self.mark(&m.id, Some(Received::Loading));
        let saved = match self.fetch(m, url).await {
            Ok(path) => gio::spawn_blocking(move || download::save(&path, &name, &download::folder()))
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| "Không lưu được vào Downloads".to_owned()),
            Err(why) => Err(why),
        };
        let text = saved.as_ref().map_or_else(Clone::clone, |_| "Đã tải về thư mục Downloads".to_owned());
        self.mark(&m.id, saved.ok().map(Received::Saved));
        Some(text)
    }

    /// Shows the file in the file manager. It is not opened: a click in a chat must not run what someone sent.
    fn reveal(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = launcher.open_containing_folder_future(Some(&window)).await {
                eprintln!("olaz: folder not opened: {:?}", e.kind::<gtk::DialogError>());
            }
        });
    }

    fn play(self: &Rc<Self>, m: &ChatMessage, url: String) {
        let (ui, m) = (Rc::clone(self), m.clone());
        if ui.model.borrow().received.get(&m.id) == Some(&Received::Loading) {
            return;
        }
        ui.mark(&m.id, Some(Received::Loading));
        glib::spawn_future_local(async move {
            let ready = ui.fetch(&m, Some(url)).await;
            ui.mark(&m.id, None);
            match ready {
                Err(why) => ui.show_toast(&why),
                Ok(path) if !is_media(&path) => ui.show_toast("Tệp này không phải video hay âm thanh."),
                Ok(path) => {
                    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
                    if launcher.launch_future(Some(&ui.window)).await.is_err() {
                        ui.show_toast("Máy chưa có ứng dụng mở được tệp này.");
                    }
                }
            }
        });
    }

    fn show_photo(self: &Rc<Self>, m: &ChatMessage, url: &str) {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .alternative_text("Ảnh")
            .build();
        let weak = picture.downgrade();
        self.images.load(url, move |texture: &gdk::Texture| {
            if let Some(picture) = weak.upgrade() {
                picture.set_paintable(Some(texture));
            }
        });
        let time = rows::local(m.date_ms).and_then(|d| d.format("%d/%m/%Y %H:%M").ok()).unwrap_or_default();
        let bar = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(&m.sender_name, &time)).build();
        let save = icon_button("document-save-symbolic", "Lưu ảnh về máy");
        bar.pack_start(&save);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&picture));
        let page = adw::ToolbarView::builder().content(&toasts).build();
        page.add_top_bar(&bar);
        // Olaz keeps the server's JPEG copy of a JPEG XL photo: other programs rarely open the original.
        let link = MediaLink::parse(url).and_then(|l| l.jpg_twin).unwrap_or_else(|| url.to_owned());
        let name = format!("Ảnh {}", time.replace(['/', ':'], "-"));
        let (weak, m) = (Rc::downgrade(self), m.clone());
        save.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            let (m, link, name, toasts) = (m.clone(), link.clone(), name.clone(), toasts.clone());
            glib::spawn_future_local(async move {
                if let Some(text) = ui.save(&m, Some(link), name).await {
                    toasts.add_toast(adw::Toast::new(&text));
                }
            });
        });
        let (width, height) = (self.window.width(), self.window.height());
        let dialog = adw::Dialog::builder()
            .title("Ảnh")
            .child(&page)
            .content_width(width * 9 / 10)
            .content_height(height * 9 / 10)
            .build();
        dialog.present(Some(&self.window));
    }
}

/// By name and by content: only sound and video go straight to another program.
pub(super) fn is_media(path: &Path) -> bool {
    let mut head = [0; 512];
    let Ok(read) = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)) else {
        return false;
    };
    let playable = |name: Option<&Path>| {
        let kind = gio::content_type_guess(name, &head[..read]).0;
        kind.starts_with("video/") || kind.starts_with("audio/")
    };
    playable(None) && playable(Some(path))
}

#[cfg(test)]
mod tests {
    use super::is_media;

    #[test]
    fn only_sound_and_video_are_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let check = |name: &str, bytes: &[u8]| {
            let path = tmp.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            is_media(&path)
        };
        let mp4 = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
        assert!(check("a.mp4", mp4));
        assert!(!check("a.sh", mp4));
        assert!(!check("a.mp4", b"#!/bin/sh\nrm -rf ~\n"));
        assert!(!check("a.desktop", b"[Desktop Entry]\nExec=sh\n"));
    }
}
