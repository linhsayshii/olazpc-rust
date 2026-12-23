//! A click on a received photo, video, voice message or file.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::{gio, glib};
use olaz_core::media::FileResolution;
use olaz_wire::{ChatMessage, Kind};

use super::Ui;
use crate::download::{self, Received};

impl Ui {
    /// The action of a message's card or picture.
    pub(super) fn open_message(self: &Rc<Self>, m: &ChatMessage) {
        match &m.kind {
            Kind::Photo { url: Some(_), .. } | Kind::Video { url: Some(_), .. } => self.view_media(m),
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
            Kind::Voice { url: Some(_), .. } => self.toggle_voice(m),
            Kind::Link { url: Some(url), .. } if url.starts_with("https://") || url.starts_with("http://") => {
                gtk::UriLauncher::new(url).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
            }
            _ => {}
        }
    }

    /// The file in the media cache; `Err` is the text for the user.
    pub(super) async fn fetch(&self, m: &ChatMessage, url: Option<String>) -> Result<PathBuf, String> {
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

    pub(super) fn mark(self: &Rc<Self>, id: &str, state: Option<Received>) {
        let mut model = self.model.borrow_mut();
        match state {
            Some(state) => model.received.insert(id.to_owned(), state),
            None => model.received.remove(id),
        };
        drop(model);
        self.refresh_chat();
    }

    /// Puts a copy in Downloads. Returns what to tell the user, nothing when this message is already being fetched.
    pub(super) async fn save(self: &Rc<Self>, m: &ChatMessage, url: Option<String>, name: String) -> Option<String> {
        if self.model.borrow().received.get(&m.id) == Some(&Received::Loading) {
            return None;
        }
        self.mark(&m.id, Some(Received::Loading));
        let saved = match self.fetch(m, url).await {
            Ok(path) => {
                let photo = matches!(m.kind, olaz_wire::Kind::Photo { .. });
                gio::spawn_blocking(move || match photo.then(|| crate::picture::converted(&path, "jpeg")).flatten() {
                    Some(jpeg) => download::save_from(&mut &jpeg[..], Some("jpg"), &name, &download::folder()),
                    None => download::save(&path, &name, &download::folder()),
                })
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| "Không lưu được vào Downloads".to_owned())
            }
            Err(why) => Err(why),
        };
        let text = saved.as_ref().map_or_else(Clone::clone, |_| "Đã tải về thư mục Downloads".to_owned());
        self.mark(&m.id, saved.ok().map(Received::Saved));
        Some(text)
    }

    /// Shows the file in the file manager. It is not opened: a click in a chat must not run what someone sent.
    pub(super) fn reveal(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = launcher.open_containing_folder_future(Some(&window)).await {
                eprintln!("olaz: folder not opened: {:?}", e.kind::<gtk::DialogError>());
            }
        });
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
