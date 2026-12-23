//! Photos and files waiting above the composer (official "input preview area"); they leave with the next Enter.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::parts::clear;
use super::{icon_button, rows};
use crate::picture;

pub struct Waiting {
    pub path: PathBuf,
    pub photo: bool,
    /// Sent as a photo or a video, not as a file.
    pub media: bool,
    /// A pasted picture: the copy on disk is ours and goes away with this value.
    pub ours: Cell<bool>,
    /// The photo's own description.
    caption: RefCell<String>,
    small: RefCell<Option<gdk::Texture>>,
}

impl Waiting {
    /// Dropped, pasted or chosen as a photo or video: its kind decides how it goes.
    pub fn new(path: PathBuf, ours: bool) -> Self {
        // A folder named "x.png" is still a folder.
        let photo = picture::is_photo(&path) && !path.is_dir();
        let media = photo || crate::video::read(&path).is_some();
        let (caption, small) = Default::default();
        Self { photo, media, path, ours: Cell::new(ours), caption, small }
    }

    /// Goes as a file whatever it is.
    pub fn file(path: PathBuf) -> Self {
        let (caption, small) = Default::default();
        Self { photo: false, media: false, path, ours: Cell::new(false), caption, small }
    }

    pub fn caption(&self) -> String {
        self.caption.borrow().clone()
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

/// Official rule: a lone photo without a description of its own takes the text as one; otherwise the text is a message
/// of its own.
pub fn text_is_caption(items: &[Rc<Waiting>], text: &str) -> bool {
    !text.is_empty() && matches!(items, [only] if only.photo && only.caption.borrow().is_empty())
}

type Open = Box<dyn Fn(&Path)>;

pub struct Tray {
    pub root: gtk::Box,
    title: gtk::Label,
    tiles: gtk::Box,
    items: RefCell<Vec<Rc<Waiting>>>,
    changed: RefCell<Option<Box<dyn Fn()>>>,
    open: RefCell<Option<Open>>,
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
        let (items, changed, open) = Default::default();
        let tray = Rc::new(Self { root, title, tiles, items, changed, open });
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

    /// A click on a photo.
    pub fn on_open(&self, f: impl Fn(&Path) + 'static) {
        self.open.replace(Some(Box::new(f)));
    }

    pub fn is_empty(&self) -> bool {
        self.items.borrow().is_empty()
    }

    pub fn add(self: &Rc<Self>, new: impl IntoIterator<Item = Waiting>) {
        self.put(new.into_iter().map(Rc::new));
    }

    pub fn put(self: &Rc<Self>, new: impl IntoIterator<Item = Rc<Waiting>>) {
        self.items.borrow_mut().extend(new);
        self.refresh();
    }

    /// Empties the tray and hands over what was in it.
    pub fn take(self: &Rc<Self>) -> Vec<Rc<Waiting>> {
        let items = self.items.take();
        self.refresh();
        items
    }

    fn refresh(self: &Rc<Self>) {
        clear(&self.tiles);
        let items = self.items.borrow().clone();
        for item in &items {
            self.tiles.append(&self.tile(item));
        }
        let photos = items.iter().filter(|i| i.media).count();
        let counts = [(photos, "ảnh"), (items.len() - photos, "file")];
        let parts: Vec<String> = counts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        self.title.set_label(&parts.join(", "));
        self.root.set_visible(!items.is_empty());
        if let Some(changed) = &*self.changed.borrow() {
            changed();
        }
    }

    fn at(&self, item: &Rc<Waiting>) -> Option<usize> {
        self.items.borrow().iter().position(|i| Rc::ptr_eq(i, item))
    }

    /// Puts the item at `from` in the place `to`.
    fn arrange(self: &Rc<Self>, from: usize, to: usize) {
        {
            let mut items = self.items.borrow_mut();
            if from == to || from.max(to) >= items.len() {
                return;
            }
            let item = items.remove(from);
            items.insert(to, item);
        }
        self.refresh();
    }

    fn tile(self: &Rc<Self>, item: &Rc<Waiting>) -> gtk::Widget {
        let name = item.name();
        let picture = gtk::Overlay::builder().css_classes(["waiting"]).overflow(gtk::Overflow::Hidden).build();
        picture.set_size_request(72, 72);
        if item.media {
            // Laid over a square: a wide picture would make its tile wide.
            picture.set_child(Some(&gtk::Box::builder().width_request(72).height_request(72).build()));
            let view = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
            show(&view, item);
            if item.photo {
                let button = gtk::Button::builder().child(&view).css_classes(["bare"]).build();
                button.update_property(&[gtk::accessible::Property::Label(&format!("Xem trước ảnh {name}"))]);
                let (tray, path) = (Rc::downgrade(self), item.path.clone());
                button.connect_clicked(move |_| {
                    let Some(tray) = tray.upgrade() else { return };
                    if let Some(open) = &*tray.open.borrow() {
                        open(&path);
                    }
                });
                picture.add_overlay(&button);
            } else {
                picture.add_overlay(&view);
                let play = gtk::Image::from_icon_name("media-playback-start-symbolic");
                play.add_css_class("play");
                play.set_halign(gtk::Align::Center);
                play.set_valign(gtk::Align::Center);
                picture.add_overlay(&play);
            }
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
        let text = rows::label("", &["caption-line"]);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.set_valign(gtk::Align::End);
        text.set_can_target(false);
        show_caption(&text, &item.caption.borrow());
        picture.add_overlay(&text);
        let corner = gtk::Box::builder().halign(gtk::Align::End).valign(gtk::Align::Start).build();
        if item.photo {
            corner.append(&caption_button(item, &text));
        }
        let remove = icon_button("window-close-symbolic", if item.photo { "Xoá ảnh" } else { "Xoá file" });
        remove.add_css_class("remove");
        corner.append(&remove);
        picture.add_overlay(&corner);

        let out = gtk::Box::new(gtk::Orientation::Vertical, 3);
        out.set_tooltip_text(Some(&name));
        out.append(&picture);
        if !item.photo {
            let label = rows::label(&name, &["status"]);
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            label.set_max_width_chars(9);
            out.append(&label);
        }
        let (tray, gone) = (Rc::downgrade(self), Rc::downgrade(item));
        remove.connect_clicked(move |_| {
            let (Some(tray), Some(gone)) = (tray.upgrade(), gone.upgrade()) else { return };
            tray.items.borrow_mut().retain(|i| !Rc::ptr_eq(i, &gone));
            tray.refresh();
        });
        self.make_movable(&out, item);
        out.upcast()
    }

    /// Dragged to another place, or moved with Ctrl and the arrows.
    fn make_movable(self: &Rc<Self>, tile: &gtk::Box, item: &Rc<Waiting>) {
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        let (tray, moved) = (Rc::downgrade(self), Rc::downgrade(item));
        drag.connect_prepare(move |_, _, _| {
            let at = tray.upgrade()?.at(&moved.upgrade()?)?;
            Some(gdk::ContentProvider::for_value(&u32::try_from(at).ok()?.to_value()))
        });
        tile.add_controller(drag);
        let drop = gtk::DropTarget::new(glib::Type::U32, gdk::DragAction::MOVE);
        let (tray, here) = (Rc::downgrade(self), Rc::downgrade(item));
        drop.connect_drop(move |_, value, _, _| {
            let (Some(tray), Some(here)) = (tray.upgrade(), here.upgrade()) else { return false };
            let from = value.get::<u32>().ok().and_then(|n| usize::try_from(n).ok());
            let (Some(from), Some(to)) = (from, tray.at(&here)) else { return false };
            // After the drag is over: its tile is drawn anew.
            glib::idle_add_local_once(move || tray.arrange(from, to));
            true
        });
        tile.add_controller(drop);
        let keys = gtk::EventControllerKey::new();
        let (tray, moved) = (Rc::downgrade(self), Rc::downgrade(item));
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let step = match key {
                _ if !modifiers.contains(gdk::ModifierType::CONTROL_MASK) => None,
                gdk::Key::Left => Some(-1),
                gdk::Key::Right => Some(1),
                _ => None,
            };
            let (Some(step), Some(tray), Some(moved)) = (step, tray.upgrade(), moved.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            if let Some((from, to)) = tray.at(&moved).and_then(|at| Some((at, at.checked_add_signed(step)?))) {
                tray.arrange(from, to);
                if let Some(tile) = tray.tiles.observe_children().item(u32::try_from(to).unwrap_or(0)) {
                    tile.downcast::<gtk::Widget>().ok().map(|t| t.child_focus(gtk::DirectionType::TabForward));
                }
            }
            glib::Propagation::Stop
        });
        tile.add_controller(keys);
    }
}

fn show_caption(line: &gtk::Label, caption: &str) {
    line.set_text(&caption.replace('\n', " "));
    line.set_visible(!caption.is_empty());
}

/// Official "Nhập mô tả" editor for one photo.
fn caption_button(item: &Rc<Waiting>, line: &gtk::Label) -> gtk::MenuButton {
    let form = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    form.add_css_class("caption-form");
    form.append(&rows::label("Nhập mô tả", &["name"]));
    let field = gtk::Entry::builder().placeholder_text("Nhập mô tả cho ảnh").width_chars(32).build();
    form.append(&field);
    let (cancel, save) = (gtk::Button::with_label("Huỷ"), gtk::Button::with_label("Lưu"));
    save.add_css_class("suggested-action");
    let foot = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    foot.append(&cancel);
    foot.append(&save);
    form.append(&foot);
    let popover = gtk::Popover::builder().child(&form).css_classes(["olaz"]).position(gtk::PositionType::Top).build();
    let tip = "Chỉnh sửa mô tả ảnh";
    let button = gtk::MenuButton::builder().icon_name("document-edit-symbolic").popover(&popover).tooltip_text(tip);
    let button = button.css_classes(["remove"]).build();
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    let (entry, old) = (field.downgrade(), Rc::downgrade(item));
    popover.connect_show(move |_| {
        if let (Some(entry), Some(old)) = (entry.upgrade(), old.upgrade()) {
            entry.set_text(&old.caption.borrow());
            entry.grab_focus();
        }
    });
    let menu = popover.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(menu) = menu.upgrade() {
            menu.popdown();
        }
    });
    let yes = save.downgrade();
    field.connect_activate(move |_| {
        if let Some(yes) = yes.upgrade() {
            yes.emit_clicked();
        }
    });
    let (line, menu, item) = (line.clone(), popover.downgrade(), Rc::downgrade(item));
    save.connect_clicked(move |_| {
        let (Some(menu), Some(item)) = (menu.upgrade(), item.upgrade()) else { return };
        item.caption.replace(field.text().trim().to_owned());
        // Not a new tray: GTK crashes when a popover's button goes away while it closes.
        show_caption(&line, &item.caption.borrow());
        menu.popdown();
    });
    button
}

/// Reads the photo, or a picture of the video, off the main thread: a camera's takes a tenth of a second.
fn show(view: &gtk::Picture, item: &Rc<Waiting>) {
    if let Some(known) = &*item.small.borrow() {
        return view.set_paintable(Some(known));
    }
    let (view, weak, path, photo) = (view.downgrade(), Rc::downgrade(item), item.path.clone(), item.photo);
    glib::spawn_future_local(async move {
        let read = move || if photo { picture::thumbnail(&path) } else { crate::video::poster(&path) };
        let small = gio::spawn_blocking(read).await.ok().flatten();
        let texture = small.and_then(|jpeg| gdk::Texture::from_bytes(&glib::Bytes::from_owned(jpeg)).ok());
        if let (Some(view), Some(item), Some(texture)) = (view.upgrade(), weak.upgrade(), texture) {
            view.set_paintable(Some(&texture));
            item.small.replace(Some(texture));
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
