//! Pictures by URL: downloaded through `olaz-media`, decoded off the main thread, kept in memory while the app runs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_media::{DataRequest, MediaCore, MediaLink, SecureChoice};
use tokio::runtime::Handle;

/// Gets the bytes behind a link, `None` when it cannot.
pub type Fetch = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<Arc<Vec<u8>>>> + Send>> + Send + Sync>;

pub fn from_net(media: Arc<MediaCore>) -> Fetch {
    Arc::new(move |link| {
        let media = Arc::clone(&media);
        Box::pin(async move { media.data(request(link)?).await.ok() })
    })
}

/// `None`: the picture could not be fetched.
type Waiter = Box<dyn FnOnce(Option<&gdk::Texture>)>;

/// One picture of a moving sticker or GIF, and how long it stays.
pub type Frame = (gdk::Texture, Duration);

enum Slot {
    Loading(Vec<Waiter>),
    /// With the turn it was last asked for.
    Ready(gdk::Texture, u64),
}

/// How much decoded picture is kept for the next time; what is on the screen stays there in any case.
const KEEP: u64 = 256 << 20;

/// Faces and stickers are smaller than this.
const SMALL: u64 = 1 << 20;

/// A moving picture is cut off here: frames, and pixels of all of them.
const MOVING: (usize, u64) = (300, 24 << 20);

pub struct Images {
    slots: RefCell<HashMap<String, Slot>>,
    /// The moving pictures of the last chats.
    moving: RefCell<Vec<(String, Rc<[Frame]>)>>,
    turn: Cell<u64>,
    live: Option<(Fetch, Handle)>,
}

impl Images {
    /// `live: None` (demo) only knows the `demo:` pictures built into the program.
    pub fn new(live: Option<(Fetch, Handle)>) -> Rc<Self> {
        Rc::new(Self { slots: RefCell::default(), moving: RefCell::default(), turn: Cell::new(0), live })
    }

    /// Calls `done` with the picture: at once when it is known, later when it has to be fetched, never when it fails.
    pub fn load(self: &Rc<Self>, url: &str, done: impl FnOnce(&gdk::Texture) + 'static) {
        self.try_load(url, |texture| {
            if let Some(texture) = texture {
                done(texture);
            }
        });
    }

    /// Like [`Self::load`], and tells of a failure with `None`.
    pub fn try_load(self: &Rc<Self>, url: &str, done: impl FnOnce(Option<&gdk::Texture>) + 'static) {
        // Never for a link a server sent: these name files on this computer.
        if self.live.is_none() {
            return done(url.strip_prefix("demo:").and_then(crate::demo::picture).as_ref());
        }
        self.turn.set(self.turn.get() + 1);
        {
            let mut slots = self.slots.borrow_mut();
            match slots.get_mut(url) {
                Some(Slot::Ready(texture, used)) => {
                    *used = self.turn.get();
                    let texture = texture.clone();
                    drop(slots);
                    return done(Some(&texture));
                }
                Some(Slot::Loading(waiters)) => return waiters.push(Box::new(done)),
                None => {
                    slots.insert(url.to_owned(), Slot::Loading(vec![Box::new(done)]));
                }
            }
        }
        let Some((fetch, runtime)) = self.live.clone() else { return };
        let (this, key) = (Rc::clone(self), url.to_owned());
        glib::spawn_future_local(async move {
            let bytes = fetch(key.clone());
            let texture = runtime
                .spawn(async move {
                    let bytes = bytes.await?;
                    let decode = move || crate::picture::texture(&bytes);
                    tokio::task::spawn_blocking(decode).await.ok()?
                })
                .await
                .ok()
                .flatten();
            let slot = this.slots.borrow_mut().remove(&key);
            // A failed picture is forgotten, so the next row that shows it tries again.
            if let Some(texture) = &texture {
                this.slots.borrow_mut().insert(key, Slot::Ready(texture.clone(), this.turn.get()));
                forget_oldest(&mut this.slots.borrow_mut(), KEEP);
            }
            if let Some(Slot::Loading(waiters)) = slot {
                waiters.into_iter().for_each(|done| done(texture.as_ref()));
            }
        });
    }

    /// The bytes behind a link that is not a picture (the page of a bank card). At most 2 MB.
    pub async fn bytes(&self, url: &str) -> Option<Vec<u8>> {
        let (fetch, runtime) = self.live.clone()?;
        let bytes = runtime.spawn(fetch(url.to_owned())).await.ok()??;
        (bytes.len() <= 2 << 20).then(|| bytes.to_vec())
    }

    /// Calls `done` with the frames of a picture that moves; never for one that stands still.
    pub fn moving(self: &Rc<Self>, url: &str, done: impl FnOnce(Rc<[Frame]>) + 'static) {
        let known = self.moving.borrow().iter().find(|(u, _)| u == url).map(|(_, f)| Rc::clone(f));
        if let Some(frames) = known {
            return done(frames);
        }
        let Some((fetch, runtime)) = self.live.clone() else {
            if let Some(frames) = url.strip_prefix("demo:").and_then(crate::demo::frames) {
                done(frames.into());
            }
            return;
        };
        let (this, key) = (Rc::clone(self), url.to_owned());
        glib::spawn_future_local(async move {
            let bytes = fetch(key.clone());
            let work = async move {
                let bytes = bytes.await?;
                tokio::task::spawn_blocking(move || frames(&bytes)).await.ok()?
            };
            let Some(frames) = runtime.spawn(work).await.ok().flatten() else { return };
            let frames: Rc<[Frame]> = frames.into();
            let mut kept = this.moving.borrow_mut();
            // Two rows may have asked for it at the same time.
            kept.retain(|(url, _)| *url != key);
            // shortcut: the newest 24 stay, whatever their size (at most 96 MB each); count bytes if memory grows.
            if kept.len() >= 24 {
                kept.remove(0);
            }
            kept.push((key, Rc::clone(&frames)));
            drop(kept);
            done(frames);
        });
    }
}

/// `None` for a picture that does not move or cannot be read.
pub fn frames(bytes: &[u8]) -> Option<Vec<Frame>> {
    use gtk::gdk_pixbuf::prelude::*;
    let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from(bytes));
    let film = gtk::gdk_pixbuf::PixbufAnimation::from_stream(&stream, gtk::gio::Cancellable::NONE).ok()?;
    if film.is_static_image() {
        return None;
    }
    let pixels = u64::from(film.width().unsigned_abs()) * u64::from(film.height().unsigned_abs());
    let mut now = std::time::SystemTime::now();
    let (at, mut out) = (film.iter(Some(now)), Vec::<Frame>::new());
    let first = film.static_image()?.read_pixel_bytes();
    while out.len() < MOVING.0 && pixels * (out.len() as u64 + 1) <= MOVING.1 {
        let picture = at.pixbuf();
        // Players show frames without a time for 0.1 s.
        let time = at.delay_time().filter(|t| t.as_millis() > 10).unwrap_or(Duration::from_millis(100));
        // Back at the start.
        if out.len() > 1 && picture.read_pixel_bytes() == first {
            break;
        }
        out.push((gdk::Texture::for_pixbuf(&picture), time));
        now += at.delay_time().unwrap_or(time).max(Duration::from_millis(1));
        at.advance(now);
        if at.delay_time().is_none() {
            break;
        }
    }
    (out.len() > 1).then_some(out)
}

/// The large ones first: a few photos fill all of `keep`, and faces that have to be read again flicker.
fn forget_oldest(slots: &mut HashMap<String, Slot>, keep: u64) {
    let mut ready: Vec<(bool, u64, u64, String)> = slots
        .iter()
        .filter_map(|(url, slot)| match slot {
            Slot::Ready(t, used) => Some((*used, u64::from(t.width().unsigned_abs()), t.height(), url)),
            Slot::Loading(_) => None,
        })
        .map(|(used, width, height, url)| (used, width * u64::from(height.unsigned_abs()) * 4, url.clone()))
        .map(|(used, size, url)| (size < SMALL, used, size, url))
        .collect();
    let mut total: u64 = ready.iter().map(|r| r.2).sum();
    ready.sort_unstable();
    for (_, _, size, url) in ready {
        if total <= keep {
            break;
        }
        slots.remove(&url);
        total -= size;
    }
}

/// `None` for a link that cannot be shown, an encrypted one with a damaged key among them.
pub fn request(link: String) -> Option<DataRequest> {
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
        let texture = |side: i32| {
            let pixels = glib::Bytes::from_owned(vec![0_u8; 4 * side as usize * side as usize]);
            let format = gdk::MemoryFormat::R8g8b8a8;
            gdk::MemoryTexture::new(side, side, format, &pixels, 4 * side as usize).upcast::<gdk::Texture>()
        };
        let mut slots: HashMap<String, Slot> = [("a", 3, 600), ("b", 1, 600), ("c", 2, 600), ("face", 0, 10)]
            .map(|(n, used, side)| (n.to_owned(), Slot::Ready(texture(side), used)))
            .into();
        slots.insert("d".to_owned(), Slot::Loading(Vec::new()));
        forget_oldest(&mut slots, 3 << 20);
        let mut left: Vec<&str> = slots.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["a", "c", "d", "face"]);
        forget_oldest(&mut slots, 0);
        assert_eq!(slots.len(), 1);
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
