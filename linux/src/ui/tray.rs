//! Photos and files waiting above the composer (official "input preview area"); they leave with the next Enter.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::{icon_button, rows};
use crate::picture;

pub struct Waiting {
    pub path: PathBuf,
    pub photo: bool,
    /// A pasted picture: the copy on disk is ours and goes away with this value.
    pub ours: Cell<bool>,
}

impl Waiting {
    pub fn new(path: PathBuf, ours: bool) -> Self {
        // A folder named "x.png" is still a folder.
        Self { photo: picture::is_photo(&path) && !path.is_dir(), path, ours: Cell::new(ours) }
    }

    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.ours.get() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Official rule: a lone photo takes the text as its description; otherwise the text is a message of its own.
pub fn text_is_caption(items: &[Rc<Waiting>], text: &str) -> bool {
    !text.is_empty() && matches!(items, [only] if only.photo)
}

pub struct Tray {
    pub root: gtk::Box,
    title: gtk::Label,
    tiles: gtk::Box,
    items: RefCell<Vec<Rc<Waiting>>>,
    changed: RefCell<Option<Box<dyn Fn()>>>,
}

impl Tray {
    pub fn new() -> Rc<Self> {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["tray"]).spacing(6).build();
        let title = rows::label("", &["name"]);
        title.set_hexpand(true);
        let clear = gtk::Button::builder().label("Xoá tất cả").css_classes(["flat", "clear"]).build();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        head.append(&title);
        head.append(&clear);
        let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.append(&head);
        root.append(
            &gtk::ScrolledWindow::builder()
                .vscrollbar_policy(gtk::PolicyType::Never)
                .hscrollbar_policy(gtk::PolicyType::External)
                .child(&tiles)
                .build(),
        );
        root.set_visible(false);
        let tray = Rc::new(Self { root, title, tiles, items: RefCell::default(), changed: RefCell::default() });
        let weak = Rc::downgrade(&tray);
        clear.connect_clicked(move |_| {
            if let Some(tray) = weak.upgrade() {
                tray.take();
            }
        });
        tray
    }

    pub fn on_change(&self, f: impl Fn() + 'static) {
        self.changed.replace(Some(Box::new(f)));
    }

    pub fn is_empty(&self) -> bool {
        self.items.borrow().is_empty()
    }

    pub fn add(self: &Rc<Self>, new: impl IntoIterator<Item = Waiting>) {
        for item in new {
            let item = Rc::new(item);
            self.tiles.append(&self.tile(&item));
            self.items.borrow_mut().push(item);
        }
        self.refresh();
    }

    /// Empties the tray and hands over what was in it.
    pub fn take(&self) -> Vec<Rc<Waiting>> {
        while let Some(child) = self.tiles.first_child() {
            self.tiles.remove(&child);
        }
        let items = self.items.take();
        self.refresh();
        items
    }

    fn refresh(&self) {
        let (photos, all) = {
            let items = self.items.borrow();
            (items.iter().filter(|i| i.photo).count(), items.len())
        };
        let counts = [(photos, "ảnh"), (all - photos, "file")];
        let parts: Vec<String> = counts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        self.title.set_label(&parts.join(", "));
        self.root.set_visible(all > 0);
        if let Some(changed) = &*self.changed.borrow() {
            changed();
        }
    }

    fn tile(self: &Rc<Self>, item: &Rc<Waiting>) -> gtk::Widget {
        let name = item.name();
        let picture = gtk::Overlay::builder().css_classes(["tile"]).overflow(gtk::Overflow::Hidden).build();
        picture.set_size_request(72, 72);
        if item.photo {
            let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
            view.set_size_request(72, 72);
            show(&view, &item.path);
            picture.set_child(Some(&view));
        } else {
            let icon = if item.path.is_dir() {
                gio::ThemedIcon::new("folder").upcast()
            } else {
                gio::content_type_get_icon(&gio::content_type_guess(Some(&name), None).0)
            };
            let view = gtk::Image::from_gicon(&icon);
            view.set_pixel_size(40);
            picture.set_child(Some(&view));
        }
        let remove = icon_button("window-close-symbolic", if item.photo { "Xoá ảnh" } else { "Xoá file" });
        remove.add_css_class("remove");
        remove.set_halign(gtk::Align::End);
        remove.set_valign(gtk::Align::Start);
        picture.add_overlay(&remove);

        let out = gtk::Box::new(gtk::Orientation::Vertical, 3);
        out.set_tooltip_text(Some(&name));
        out.append(&picture);
        if !item.photo {
            let label = rows::label(&name, &["status"]);
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            label.set_max_width_chars(9);
            out.append(&label);
        }
        let (tray, item, tile) = (Rc::downgrade(self), Rc::downgrade(item), out.downgrade());
        remove.connect_clicked(move |_| {
            let (Some(tray), Some(item)) = (tray.upgrade(), item.upgrade()) else { return };
            tray.items.borrow_mut().retain(|i| !Rc::ptr_eq(i, &item));
            if let Some(tile) = tile.upgrade() {
                tray.tiles.remove(&tile);
            }
            tray.refresh();
        });
        out.upcast()
    }
}

/// Reads the photo off the main thread: a camera's takes a tenth of a second.
fn show(view: &gtk::Picture, path: &Path) {
    let (view, path) = (view.downgrade(), path.to_owned());
    glib::spawn_future_local(async move {
        let small = gio::spawn_blocking(move || picture::thumbnail(&path)).await.ok().flatten();
        let texture = small.and_then(|jpeg| gdk::Texture::from_bytes(&glib::Bytes::from_owned(jpeg)).ok());
        if let (Some(view), Some(texture)) = (view.upgrade(), texture) {
            view.set_paintable(Some(&texture));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_and_our_copies() {
        let dir = tempfile::tempdir().unwrap();
        let (pasted, picked) = (dir.path().join("a.png"), dir.path().join("b.png"));
        for path in [&pasted, &picked] {
            std::fs::write(path, b"x").unwrap();
        }
        let folder = dir.path().join("c.png");
        std::fs::create_dir(&folder).unwrap();
        let photo = Rc::new(Waiting::new(pasted.clone(), true));
        let folder = Rc::new(Waiting::new(folder, false));
        assert!(text_is_caption(&[Rc::clone(&photo)], "hi") && !text_is_caption(&[Rc::clone(&photo)], ""));
        assert!(!text_is_caption(&[Rc::clone(&photo), Rc::clone(&photo)], "hi"));
        assert!(!text_is_caption(&[folder], "hi"));
        drop((photo, Waiting::new(picked.clone(), false)));
        assert!(!pasted.exists() && picked.exists());
    }
}
