//! Pictures by URL: downloaded through `olaz-media`, decoded off the main thread, kept in memory while the app runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::{gdk, glib};
use olaz_media::{DataRequest, MediaCore};
use tokio::runtime::Handle;

type Waiter = Box<dyn FnOnce(&gdk::Texture)>;

enum Slot {
    Loading(Vec<Waiter>),
    Ready(gdk::Texture),
}

/// shortcut: textures are never evicted; bound this by bytes before daily use with thousands of photos.
pub struct Images {
    slots: RefCell<HashMap<String, Slot>>,
    live: Option<(Arc<MediaCore>, Handle)>,
}

impl Images {
    /// `live: None` (demo) only knows the `demo:` pictures built into the program.
    pub fn new(live: Option<(Arc<MediaCore>, Handle)>) -> Rc<Self> {
        Rc::new(Self { slots: RefCell::default(), live })
    }

    /// Calls `done` with the picture: at once when it is known, later when it has to be fetched, never when it fails.
    pub fn load(self: &Rc<Self>, url: &str, done: impl FnOnce(&gdk::Texture) + 'static) {
        if let Some(name) = url.strip_prefix("demo:") {
            if let Some(texture) = crate::demo::picture(name) {
                done(&texture);
            }
            return;
        }
        {
            let mut slots = self.slots.borrow_mut();
            match slots.get_mut(url) {
                Some(Slot::Ready(texture)) => {
                    let texture = texture.clone();
                    drop(slots);
                    return done(&texture);
                }
                Some(Slot::Loading(waiters)) => return waiters.push(Box::new(done)),
                None => {
                    if self.live.is_none() {
                        return;
                    }
                    slots.insert(url.to_owned(), Slot::Loading(vec![Box::new(done)]));
                }
            }
        }
        let Some((media, runtime)) = self.live.clone() else { return };
        let (this, key) = (Rc::clone(self), url.to_owned());
        glib::spawn_future_local(async move {
            let request = DataRequest {
                url: key.clone(),
                fallback_url: jpg_twin(&key),
                secure: None,
                key_seed: key.clone(),
                deadline: Duration::from_secs(60),
            };
            let texture = runtime
                .spawn(async move {
                    let bytes = media.data(request).await.ok()?;
                    let decode = move || gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice())).ok();
                    tokio::task::spawn_blocking(decode).await.ok()?
                })
                .await
                .ok()
                .flatten();
            let slot = this.slots.borrow_mut().remove(&key);
            // A failed picture is forgotten, so the next row that shows it tries again.
            if let (Some(texture), Some(Slot::Loading(waiters))) = (texture, slot) {
                this.slots.borrow_mut().insert(key, Slot::Ready(texture.clone()));
                waiters.into_iter().for_each(|done| done(&texture));
            }
        });
    }
}

/// The server keeps a `/jpg/` copy of every JPEG XL photo; GTK has no JPEG XL decoder of its own.
pub fn jpg_twin(url: &str) -> Option<String> {
    let (path, query) = url.split_once('?').map_or((url, None), |(p, q)| (p, Some(q)));
    let stem = path.strip_suffix(".jxl")?;
    let jpg = format!("{}.jpg", stem.replace("/jxl/", "/jpg/"));
    Some(query.map_or(jpg.clone(), |q| format!("{jpg}?{q}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn jxl_links_have_a_jpg_twin() {
        let twin = super::jpg_twin;
        assert_eq!(twin("https://h/jxl/a/b.jxl?k=1").as_deref(), Some("https://h/jpg/a/b.jpg?k=1"));
        assert_eq!(twin("https://h/jpg/a.jpg"), None);
    }
}
