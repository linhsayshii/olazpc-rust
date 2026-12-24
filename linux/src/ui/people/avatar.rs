//! An avatar in full size, to copy or save, and the square picture for a new one.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::super::images::WHOLE;
use super::super::{Ui, icon_button, rows};

/// Whether there is a picture to show large: not for a missing or the default avatar ("…/default").
fn is_viewable(url: &str) -> bool {
    let known = ["http://", "https://", "demo:"].iter().any(|scheme| url.starts_with(scheme));
    let path = url.split(['?', '#']).next().unwrap_or_default();
    known && !path.to_lowercase().contains("default")
}

/// The biggest copy the picture server has of a small avatar. The size stands in the host name (`s120-ava-talk`,
/// `s160-26-ava-talk`, `s120-ava-grp-talk`), which the signature does not cover; 240 is the largest that exists.
fn largest(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://s")?;
    let digits = rest.find(|c: char| !c.is_ascii_digit()).filter(|n| *n > 0)?;
    let rest = &rest[digits..];
    let host = rest.split('/').next()?;
    let version = host.strip_prefix('-')?;
    let version = &version[version.find(|c: char| !c.is_ascii_digit())?..];
    let version = version.strip_prefix('-').unwrap_or(version);
    ["ava-talk.zadn.vn", "ava-grp-talk.zadn.vn"].contains(&version).then(|| format!("https://s240{rest}"))
}

impl Ui {
    /// An avatar that opens large on a click, when there is a picture. `id`: the person, none for a group.
    pub(in crate::ui) fn face_button(
        self: &Rc<Self>,
        id: Option<&str>,
        url: Option<&str>,
        name: &str,
        size: i32,
    ) -> gtk::Widget {
        let face = rows::avatar(url, name, size, &self.images);
        let Some(url) = url.filter(|url| is_viewable(url)) else {
            face.set_halign(gtk::Align::Center);
            return face.upcast();
        };
        let tip = "Xem ảnh đại diện";
        let button = gtk::Button::builder()
            .child(&face)
            .css_classes(["bare", "face"])
            .halign(gtk::Align::Center)
            .tooltip_text(tip)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        let (id, url, name) = (id.map(str::to_owned), url.to_owned(), name.to_owned());
        self.on_click(&button, move |ui| ui.show_avatar(id.as_deref(), &url, &name));
        button.upcast()
    }

    pub(in crate::ui) fn show_avatar(self: &Rc<Self>, id: Option<&str>, url: &str, name: &str) {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .alternative_text(format!("Ảnh đại diện của {name}"))
            .build();
        // The small one is there at once; each larger copy takes its place when it arrives.
        let weak = picture.downgrade();
        let images = Rc::clone(&self.images);
        let grow = move |url: &str| {
            let weak = weak.clone();
            images.load(url, WHOLE, move |new| {
                if let Some(picture) = weak.upgrade()
                    && picture.paintable().is_none_or(|old| old.intrinsic_width() < new.width())
                {
                    picture.set_paintable(Some(new));
                }
            });
        };
        grow(url);
        if let Some(large) = largest(url) {
            grow(&large);
        }
        if let (Some(engine), Some(uid)) = (&self.engine, id) {
            let (api, uid) = (std::sync::Arc::clone(&engine.api), uid.to_owned());
            let ui = Rc::clone(self);
            glib::spawn_future_local(async move {
                let Some(engine) = &ui.engine else { return };
                // shortcut: the server's second address (`backup`) is not tried; `Images` would have to tell of a failure.
                if let Some(Ok(Some(full))) = engine.ask(async move { api.fetch_full_avatar(&uid).await }).await {
                    grow(&full.url);
                }
            });
        }
        let bar = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(name, "Ảnh đại diện")).build();
        for button in self.picture_buttons(&picture, name) {
            bar.pack_start(&button);
        }
        let page = adw::ToolbarView::builder().content(&picture).build();
        page.add_top_bar(&bar);
        let side = (self.window.height() * 9 / 10).min(1024);
        let dialog = adw::Dialog::builder()
            .title("Ảnh đại diện")
            .child(&page)
            .content_width(side.min(self.window.width() * 9 / 10))
            .content_height(side)
            .build();
        dialog.present(Some(&self.window));
    }

    /// "Lưu ảnh" and "Copy hình ảnh" for what `picture` shows by then.
    pub(super) fn picture_buttons(self: &Rc<Self>, picture: &gtk::Picture, name: &str) -> [gtk::Button; 2] {
        let texture = |picture: &gtk::Picture| {
            let weak = picture.downgrade();
            move || weak.upgrade()?.paintable().and_downcast::<gdk::Texture>()
        };
        let save = icon_button("document-save-symbolic", "Lưu ảnh");
        let (shown, name) = (texture(picture), name.replace(['/', '\0'], "-"));
        self.on_click(&save, move |ui| {
            let Some(texture) = shown() else { return };
            let file = gtk::FileDialog::builder().title("Lưu ảnh").modal(true).initial_name(format!("{name}.png"));
            let file = file.initial_folder(&gio::File::for_path(crate::download::folder())).build();
            let ui = Rc::clone(ui);
            glib::spawn_future_local(async move {
                // An error is the user closing the dialog.
                let Ok(to) = file.save_future(Some(&ui.window)).await else { return };
                let Some(path) = to.path() else { return ui.show_toast("Không lưu được ảnh") };
                let saved = gio::spawn_blocking(move || texture.save_to_png(path).is_ok()).await;
                ui.show_toast(if saved.unwrap_or(false) { "Đã lưu ảnh" } else { "Không lưu được ảnh" });
            });
        });
        let copy = icon_button("edit-copy-symbolic", "Copy hình ảnh");
        let shown = texture(picture);
        self.on_click(&copy, move |ui| {
            if let Some(texture) = shown() {
                ui.window.clipboard().set_texture(&texture);
                ui.show_toast("Đã copy hình ảnh");
            }
        });
        [save, copy]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_copy_of_an_avatar() {
        let of = |url: &str| largest(url);
        assert_eq!(
            of("https://s120-ava-talk.zadn.vn/a/b?key=1").as_deref(),
            Some("https://s240-ava-talk.zadn.vn/a/b?key=1")
        );
        assert_eq!(of("https://s160-26-ava-talk.zadn.vn/a").as_deref(), Some("https://s240-26-ava-talk.zadn.vn/a"));
        assert_eq!(of("https://s120-ava-grp-talk.zadn.vn/a").as_deref(), Some("https://s240-ava-grp-talk.zadn.vn/a"));
        for other in
            ["https://f1.example/a", "https://s120-ava-talk.zadn.vn.example/a", "https://s-ava-talk.zadn.vn/a", ""]
        {
            assert_eq!(of(other), None, "{other}");
        }
    }

    #[test]
    fn only_a_real_picture_opens() {
        assert!(is_viewable("https://a/b.jpg?x=default"));
        assert!(!is_viewable("https://a/Default"));
        assert!(!is_viewable("file:///etc/passwd"));
        assert!(!is_viewable(""));
    }
}
