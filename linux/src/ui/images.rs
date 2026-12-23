//! Pictures by URL: downloaded through `olaz-media`, decoded off the main thread, kept in memory while the app runs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_media::{DataRequest, MediaCore, MediaLink, SecureChoice};
use tokio::runtime::Handle;

type Waiter = Box<dyn FnOnce(&gdk::Texture)>;

enum Slot {
    Loading(Vec<Waiter>),
    /// With the turn it was last asked for.
    Ready(gdk::Texture, u64),
}

/// How much decoded picture is kept for the next time; what is on the screen stays there in any case.
const KEEP: u64 = 256 << 20;

pub struct Images {
    slots: RefCell<HashMap<String, Slot>>,
    turn: Cell<u64>,
    live: Option<(Arc<MediaCore>, Handle)>,
}

impl Images {
    /// `live: None` (demo) only knows the `demo:` pictures built into the program.
    pub fn new(live: Option<(Arc<MediaCore>, Handle)>) -> Rc<Self> {
        Rc::new(Self { slots: RefCell::default(), turn: Cell::new(0), live })
    }

    /// Calls `done` with the picture: at once when it is known, later when it has to be fetched, never when it fails.
    pub fn load(self: &Rc<Self>, url: &str, done: impl FnOnce(&gdk::Texture) + 'static) {
        // Never for a link a server sent: these name files on this computer.
        if self.live.is_none() {
            if let Some(texture) = url.strip_prefix("demo:").and_then(crate::demo::picture) {
                done(&texture);
            }
            return;
        }
        self.turn.set(self.turn.get() + 1);
        {
            let mut slots = self.slots.borrow_mut();
            match slots.get_mut(url) {
                Some(Slot::Ready(texture, used)) => {
                    *used = self.turn.get();
                    let texture = texture.clone();
                    drop(slots);
                    return done(&texture);
                }
                Some(Slot::Loading(waiters)) => return waiters.push(Box::new(done)),
                None => {
                    slots.insert(url.to_owned(), Slot::Loading(vec![Box::new(done)]));
                }
            }
        }
        let Some((media, runtime)) = self.live.clone() else { return };
        let (this, key) = (Rc::clone(self), url.to_owned());
        glib::spawn_future_local(async move {
            let seed = key.clone();
            let texture = runtime
                .spawn(async move {
                    let bytes = media.data(request(seed)?).await.ok()?;
                    let decode = move || gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice())).ok();
                    tokio::task::spawn_blocking(decode).await.ok()?
                })
                .await
                .ok()
                .flatten();
            let slot = this.slots.borrow_mut().remove(&key);
            // A failed picture is forgotten, so the next row that shows it tries again.
            if let (Some(texture), Some(Slot::Loading(waiters))) = (texture, slot) {
                this.slots.borrow_mut().insert(key, Slot::Ready(texture.clone(), this.turn.get()));
                forget_oldest(&mut this.slots.borrow_mut(), KEEP);
                waiters.into_iter().for_each(|done| done(&texture));
            }
        });
    }
}

fn forget_oldest(slots: &mut HashMap<String, Slot>, keep: u64) {
    let mut ready: Vec<(u64, u64, String)> = slots
        .iter()
        .filter_map(|(url, slot)| match slot {
            Slot::Ready(t, used) => Some((*used, u64::from(t.width().unsigned_abs()), t.height(), url)),
            Slot::Loading(_) => None,
        })
        .map(|(used, width, height, url)| (used, width * u64::from(height.unsigned_abs()) * 4, url.clone()))
        .collect();
    let mut total: u64 = ready.iter().map(|r| r.1).sum();
    ready.sort_unstable();
    for (_, size, url) in ready {
        if total <= keep {
            break;
        }
        slots.remove(&url);
        total -= size;
    }
}

/// `None` for a link that cannot be shown, an encrypted one with a damaged key among them.
// shortcut: an encrypted JPEG XL photo has no `/jpg/` copy and stays blank; it needs a decoder (jxl-oxide) here.
pub(super) fn request(link: String) -> Option<DataRequest> {
    let parsed = MediaLink::parse(&link)?;
    let secure = match parsed.secure {
        SecureChoice::None => None,
        SecureChoice::Stream(cipher) => Some(cipher),
        SecureChoice::Invalid => return None,
    };
    Some(DataRequest {
        url: parsed.url,
        fallback_url: parsed.jpg_twin,
        secure,
        key_seed: link,
        deadline: Duration::from_secs(60),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_unused_for_longest_are_forgotten() {
        let texture = || {
            let pixels = glib::Bytes::from_owned(vec![0_u8; 400]);
            gdk::MemoryTexture::new(10, 10, gdk::MemoryFormat::R8g8b8a8, &pixels, 40).upcast::<gdk::Texture>()
        };
        let mut slots: HashMap<String, Slot> =
            [("a", 3), ("b", 1), ("c", 2)].map(|(n, used)| (n.to_owned(), Slot::Ready(texture(), used))).into();
        slots.insert("d".to_owned(), Slot::Loading(Vec::new()));
        forget_oldest(&mut slots, 900);
        let mut left: Vec<&str> = slots.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["a", "c", "d"]);
    }

    #[test]
    fn an_encrypted_photo_is_opened_and_its_key_stays_here() {
        let key = olaz_media::session_text(&[7; 60]);
        let sealed = request(format!("https://h/a.jpg?e2esession={key}")).unwrap();
        assert!(sealed.secure.is_some());
        assert_eq!(sealed.url, "https://h/a.jpg");
        assert!(request("https://h/a.jpg?e2esession=hong".to_owned()).is_none());
        let plain = request("https://h/jxl/a.jxl?k=1".to_owned()).unwrap();
        assert!(plain.secure.is_none());
        assert_eq!(plain.fallback_url.as_deref(), Some("https://h/jpg/a.jpg?k=1"));
    }
}
