//! Moving pictures: a sticker's sheet of frames, or a GIF.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::SystemTime;

use adw::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib, graphene};
use olaz_core::{StickerAnimation, StickerEntry};

use super::super::{Ui, images};

/// Bytes of the largest GIF played.
const MOST: usize = 8 << 20;

enum Film {
    /// Pictures of one width side by side.
    Sheet {
        sheet: gdk::Texture,
        frames: i64,
        frame_ms: i64,
    },
    Gif(gdk_pixbuf::PixbufAnimation),
}

pub(in crate::ui) fn load(ui: &Ui, view: &gtk::Image, url: &str) {
    let weak = view.downgrade();
    ui.images.load(url, (view.pixel_size(), view.pixel_size()), move |texture: &gdk::Texture| {
        if let Some(view) = weak.upgrade() {
            view.set_paintable(Some(texture));
        }
    });
}

/// Which frame `passed` milliseconds after the start.
fn frame_at(passed: i64, frames: i64, frame_ms: i64) -> i64 {
    (passed / frame_ms.max(16)).rem_euclid(frames.max(1))
}

#[expect(clippy::cast_precision_loss, reason = "sizes on the screen")]
fn cut(sheet: &gdk::Texture, frame: i64, frames: i64, size: i32) -> Option<gdk::Paintable> {
    let side = size as f32;
    let snapshot = gtk::Snapshot::new();
    snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, side, side));
    snapshot.append_texture(sheet, &graphene::Rect::new(-side * frame as f32, 0.0, side * frames as f32, side));
    snapshot.pop();
    snapshot.to_paintable(Some(&graphene::Size::new(side, side)))
}

impl Ui {
    /// A sticker that plays while the pointer is on it, as in the Mac's picker.
    pub(in crate::ui) fn sticker_view(self: &Rc<Self>, sticker: &StickerEntry, size: i32) -> gtk::Image {
        let view = gtk::Image::builder().pixel_size(size).build();
        load(self, &view, &sticker.url);
        let Some(animation) = sticker.animation.clone() else { return view };
        let (over, film) = (Rc::new(Cell::new(false)), Rc::<RefCell<Option<Film>>>::default());
        let pointer = gtk::EventControllerMotion::new();
        let (ui, weak, inside) = (Rc::downgrade(self), view.downgrade(), Rc::clone(&over));
        pointer.connect_enter(move |_, _, _| {
            let (Some(ui), Some(view)) = (ui.upgrade(), weak.upgrade()) else { return };
            inside.set(true);
            let (animation, film, inside) = (animation.clone(), Rc::clone(&film), Rc::clone(&inside));
            glib::spawn_future_local(async move {
                if film.borrow().is_none() {
                    let loaded = ui.film(animation).await;
                    film.replace(loaded);
                }
                play(&view, film, inside, size);
            });
        });
        let (ui, weak, url) = (Rc::downgrade(self), view.downgrade(), sticker.url.clone());
        pointer.connect_leave(move |_| {
            over.set(false);
            if let (Some(ui), Some(view)) = (ui.upgrade(), weak.upgrade()) {
                load(&ui, &view, &url);
            }
        });
        view.add_controller(pointer);
        view
    }

    async fn film(&self, animation: StickerAnimation) -> Option<Film> {
        match animation {
            StickerAnimation::Sprite { url, frames, frame_ms } => {
                let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
                self.images.load(&url, images::WHOLE, move |sheet| {
                    let _ = tell.send(sheet.clone());
                });
                let sheet = told.recv().await?;
                Some(Film::Sheet { sheet, frames, frame_ms })
            }
            StickerAnimation::Animated { url } => {
                let engine = self.engine.as_ref()?;
                let media = std::sync::Arc::clone(&engine.media);
                let bytes = engine.ask(async move { media.data(images::request(url)?).await.ok() }).await??;
                if bytes.len() > MOST {
                    return None;
                }
                let loader = gdk_pixbuf::PixbufLoader::new();
                // Both, also after a failure: a loader that was not closed complains.
                let (written, closed) = (loader.write(&bytes), loader.close());
                written.and(closed).ok()?;
                loader.animation().map(Film::Gif)
            }
        }
    }
}

fn play(view: &gtk::Image, film: Rc<RefCell<Option<Film>>>, over: Rc<Cell<bool>>, size: i32) {
    let (start, last) = (Cell::new(None::<i64>), Cell::new(-1));
    let turning = RefCell::new(None::<gdk_pixbuf::PixbufAnimationIter>);
    view.add_tick_callback(move |view, clock| {
        let film = film.borrow();
        let Some(film) = film.as_ref().filter(|_| over.get()) else { return glib::ControlFlow::Break };
        match film {
            Film::Sheet { sheet, frames, frame_ms } => {
                let now = clock.frame_time() / 1000;
                let begun = start.get().unwrap_or(now);
                start.set(Some(begun));
                let frame = frame_at(now - begun, *frames, *frame_ms);
                if last.replace(frame) != frame {
                    view.set_paintable(cut(sheet, frame, *frames, size).as_ref());
                }
            }
            Film::Gif(gif) => {
                let mut turning = turning.borrow_mut();
                let now = SystemTime::now();
                let fresh = turning.is_none();
                let at = turning.get_or_insert_with(|| gif.iter(Some(now)));
                if at.advance(now) || fresh {
                    view.set_paintable(Some(&gdk::Texture::for_pixbuf(&at.pixbuf())));
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::frame_at;

    #[test]
    fn frames_go_round() {
        assert_eq!([0, 99, 100, 399, 400].map(|ms| frame_at(ms, 4, 100)), [0, 0, 1, 3, 0]);
        // What a server might send.
        assert_eq!(frame_at(1000, 0, 0), 0);
        assert_eq!(frame_at(48, 3, -5), 0);
    }
}
