//! Pictures by URL: downloaded through `olaz-media`, decoded off the main thread and shrunk to the size they are shown
//! in; the last ones are kept in memory.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use olaz_media::{DataRequest, MediaCore, MediaLink, SecureChoice};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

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

/// Width and height of the place a picture fills, in pixels of the app.
pub type Room = (i32, i32);

/// For a picture that is needed with all its pixels, whatever the size it is shown in.
pub const WHOLE: Room = (i32::MAX, i32::MAX);

enum Slot {
    Loading(Vec<Waiter>),
    /// With the turn it was last asked for.
    Ready(gdk::Texture, u64),
}

/// A picture for a room. One that is not worth shrinking is kept once, for [`WHOLE`], and serves every room.
type Key = (String, Room);
type Slots = HashMap<Key, Slot>;

/// How much decoded picture is kept for the next time; what is on the screen stays there in any case.
const KEEP: u64 = 64 << 20;

/// The same for the frames of moving pictures, and for pictures as they came from the net.
const KEEP_FRAMES: u64 = 16 << 20;
const KEEP_FILES: u64 = 16 << 20;

/// Of the first, while the window is closed.
const KEEP_HIDDEN: u64 = 8 << 20;

/// How long a photo that is not on any page stays in any case.
const UNUSED: Duration = Duration::from_secs(180);

/// A moving picture is cut off here: frames, and pixels of all of them.
const MOVING: (usize, u64) = (300, 24 << 20);

/// Pictures decoded at a time: each takes the memory of all its pixels until it is shrunk.
const DECODERS: usize = 3;

pub struct Images {
    slots: RefCell<Slots>,
    /// The moving pictures of the last chats.
    moving: RefCell<VecDeque<(Key, Rc<[Frame]>)>>,
    /// The last files: the viewer needs a photo of the chat again, in another size.
    files: RefCell<VecDeque<(String, Arc<Vec<u8>>)>>,
    turn: Cell<u64>,
    /// The next look at what nobody uses any more is planned.
    sweeping: Cell<bool>,
    decoders: Semaphore,
    live: Option<(Fetch, Handle)>,
}

impl Images {
    /// `live: None` (demo) only knows the `demo:` pictures built into the program.
    pub fn new(live: Option<(Fetch, Handle)>) -> Rc<Self> {
        Rc::new(Self {
            slots: RefCell::default(),
            moving: RefCell::default(),
            files: RefCell::default(),
            turn: Cell::new(0),
            sweeping: Cell::new(false),
            decoders: Semaphore::new(DECODERS),
            live,
        })
    }

    /// Calls `done` with a picture sharp enough for `room`: at once when it is known, later when it has to be fetched,
    /// never when it fails.
    pub fn load(self: &Rc<Self>, url: &str, room: Room, done: impl FnOnce(&gdk::Texture) + 'static) {
        self.try_load(url, room, |texture| {
            if let Some(texture) = texture {
                done(texture);
            }
        });
    }

    /// Like [`Self::load`], and tells of a failure with `None`.
    pub fn try_load(self: &Rc<Self>, url: &str, room: Room, done: impl FnOnce(Option<&gdk::Texture>) + 'static) {
        // Never for a link a server sent: these name files on this computer.
        let Some(live) = self.live.clone() else {
            return done(url.strip_prefix("demo:").and_then(crate::demo::picture).as_ref());
        };
        self.turn.set(self.turn.get() + 1);
        let room = on_screen(room);
        let key = (url.to_owned(), room);
        {
            let mut slots = self.slots.borrow_mut();
            for key in [&key, &(url.to_owned(), WHOLE)] {
                if let Some(Slot::Ready(texture, used)) = slots.get_mut(key) {
                    *used = self.turn.get();
                    let texture = texture.clone();
                    drop(slots);
                    return done(Some(&texture));
                }
            }
            if let Some(Slot::Loading(waiters)) = slots.get_mut(&key) {
                return waiters.push(Box::new(done));
            }
            slots.insert(key.clone(), Slot::Loading(vec![Box::new(done)]));
        }
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let decode = move |bytes: &[u8]| crate::picture::texture_for(bytes, room);
            let picture = this.decoded(live, key.0.clone(), decode).await;
            let slot = this.slots.borrow_mut().remove(&key);
            // A failed picture is forgotten, so the next row that shows it tries again.
            if let Some((texture, whole)) = &picture {
                let key = if *whole { (key.0, WHOLE) } else { key };
                this.slots.borrow_mut().insert(key, Slot::Ready(texture.clone(), this.turn.get()));
                forget_oldest(&mut this.slots.borrow_mut(), KEEP);
                this.sweep_later();
            }
            if let Some(Slot::Loading(waiters)) = slot {
                waiters.into_iter().for_each(|done| done(picture.as_ref().map(|p| &p.0)));
            }
        });
    }

    /// What `decode` makes of the file behind a link.
    async fn decoded<T: Send + 'static>(
        &self,
        (fetch, runtime): (Fetch, Handle),
        url: String,
        decode: impl FnOnce(&[u8]) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let known = self.files.borrow().iter().find(|(u, _)| *u == url).map(|(_, bytes)| Arc::clone(bytes));
        let bytes = match known {
            Some(bytes) => bytes,
            None => runtime.spawn(fetch(url.clone())).await.ok()??,
        };
        {
            let mut files = self.files.borrow_mut();
            files.retain(|(u, _)| *u != url);
            files.push_back((url, Arc::clone(&bytes)));
            forget_first(&mut files, KEEP_FILES, |bytes| bytes.len() as u64);
        }
        let _turn = self.decoders.acquire().await.ok()?;
        runtime.spawn_blocking(move || decode(&bytes)).await.ok()?
    }

    /// Drops the photos and frames that only this cache still holds and nobody asked for in [`UNUSED`].
    fn sweep_later(self: &Rc<Self>) {
        if self.sweeping.replace(true) {
            return;
        }
        let (weak, seen) = (Rc::downgrade(self), self.turn.get());
        glib::timeout_add_local_once(UNUSED, move || {
            let Some(this) = weak.upgrade() else { return };
            this.sweeping.set(false);
            this.moving.borrow_mut().retain(|(_, frames)| Rc::strong_count(frames) > 1);
            let mut photos = 0;
            this.slots.borrow_mut().retain(|key, slot| {
                let Slot::Ready(texture, used) = slot else { return true };
                let face = is_face(key, bytes_of(texture));
                let stays = face || *used > seen || texture.ref_count() > 1;
                photos += u32::from(stays && !face);
                stays
            });
            if photos > 0 {
                this.sweep_later();
            }
        });
    }

    /// The viewer is closed: nothing else shows photos with all their pixels.
    pub fn forget_large(&self) {
        self.slots.borrow_mut().retain(|key, slot| match slot {
            Slot::Ready(texture, _) => key.1 != WHOLE || is_face(key, bytes_of(texture)),
            Slot::Loading(_) => true,
        });
    }

    /// The window is closed. A few faces stay for the notifications.
    pub fn forget(&self) {
        self.moving.take();
        self.files.take();
        forget_oldest(&mut self.slots.borrow_mut(), KEEP_HIDDEN);
        trim();
    }

    /// The bytes behind a link that is not a picture (the page of a bank card). At most 2 MB.
    pub async fn bytes(&self, url: &str) -> Option<Vec<u8>> {
        let (fetch, runtime) = self.live.clone()?;
        let bytes = runtime.spawn(fetch(url.to_owned())).await.ok()??;
        (bytes.len() <= 2 << 20).then(|| bytes.to_vec())
    }

    /// Calls `done` with the frames of a picture that moves; never for one that stands still.
    pub fn moving(self: &Rc<Self>, url: &str, room: Room, done: impl FnOnce(Rc<[Frame]>) + 'static) {
        let Some(live) = self.live.clone() else {
            if let Some(frames) = url.strip_prefix("demo:").and_then(crate::demo::frames) {
                done(frames.into());
            }
            return;
        };
        let key = (url.to_owned(), on_screen(room));
        let known = self.moving.borrow().iter().find(|(k, _)| *k == key).map(|(_, f)| Rc::clone(f));
        if let Some(frames) = known {
            return done(frames);
        }
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let decode = move |bytes: &[u8]| frames(bytes, key.1);
            let Some(frames) = this.decoded(live, key.0.clone(), decode).await else { return };
            let frames: Rc<[Frame]> = frames.into();
            let mut kept = this.moving.borrow_mut();
            // Two rows may have asked for it at the same time.
            kept.retain(|(k, _)| *k != key);
            kept.push_back((key, Rc::clone(&frames)));
            forget_first(&mut kept, KEEP_FRAMES, |frames| frames.iter().map(|f| bytes_of(&f.0)).sum());
            drop(kept);
            this.sweep_later();
            done(frames);
        });
    }
}

/// A room in pixels of the sharpest screen: the window can move there.
pub fn on_screen(room: Room) -> Room {
    let monitors = gdk::Display::default().map(|d| d.monitors());
    let monitors = monitors.iter().flat_map(|all| all.iter::<gdk::Monitor>().flatten());
    let scale = monitors.map(|m| m.scale_factor()).max().unwrap_or(1);
    (room.0.saturating_mul(scale), room.1.saturating_mul(scale))
}

fn bytes_of(texture: &gdk::Texture) -> u64 {
    u64::from(texture.width().unsigned_abs()) * u64::from(texture.height().unsigned_abs()) * 4
}

/// Or another picture so small that it is not shrunk.
fn is_face(key: &Key, bytes: u64) -> bool {
    key.1 == WHOLE && bytes <= crate::picture::SMALL * 4
}

/// `None` for a picture that does not move or cannot be read.
pub fn frames(bytes: &[u8], room: Room) -> Option<Vec<Frame>> {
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
        let picture = crate::picture::shrunk_for(&picture, room).unwrap_or(picture);
        out.push((gdk::Texture::for_pixbuf(&picture), time));
        now += at.delay_time().unwrap_or(time).max(Duration::from_millis(1));
        at.advance(now);
        if at.delay_time().is_none() {
            break;
        }
    }
    (out.len() > 1).then_some(out)
}

/// Gives the free pages between the blocks in use back to the system. Takes a few ms at most.
pub fn trim() {
    // SAFETY: it only asks the allocator to tidy up.
    unsafe { libc::malloc_trim(0) };
}

/// Drops the first ones until the rest fits into `keep`; the last one stays.
fn forget_first<K, T>(kept: &mut VecDeque<(K, T)>, keep: u64, size: impl Fn(&T) -> u64) {
    let mut total: u64 = kept.iter().map(|(_, one)| size(one)).sum();
    while total > keep
        && kept.len() > 1
        && let Some((_, one)) = kept.pop_front()
    {
        total -= size(&one);
    }
}

/// Photos first: a few of them fill all of `keep`, and faces that have to be read again flicker.
fn forget_oldest(slots: &mut Slots, keep: u64) {
    let size = |slot: &Slot| if let Slot::Ready(texture, _) = slot { bytes_of(texture) } else { 0 };
    let mut total: u64 = slots.values().map(size).sum();
    if total <= keep {
        return;
    }
    let mut ready: Vec<(bool, u64, u64, Key)> = slots
        .iter()
        .filter_map(|(key, slot)| match slot {
            Slot::Ready(_, used) => Some((*used, size(slot), key.clone())),
            Slot::Loading(_) => None,
        })
        .map(|(used, size, key)| (is_face(&key, size), used, size, key))
        .collect();
    ready.sort_unstable();
    for (_, _, size, key) in ready {
        if total <= keep {
            break;
        }
        slots.remove(&key);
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
        let mut slots: Slots = [("a", 3, 600), ("b", 1, 600), ("c", 2, 600), ("face", 0, 10)]
            .map(|(n, used, side)| ((n.to_owned(), WHOLE), Slot::Ready(texture(side), used)))
            .into();
        // Of the size of a face, but it can be made again from the photo.
        slots.insert(("shrunk".to_owned(), (10, 10)), Slot::Ready(texture(10), 0));
        slots.insert(("d".to_owned(), WHOLE), Slot::Loading(Vec::new()));
        forget_oldest(&mut slots, 3 << 20);
        let mut left: Vec<&str> = slots.keys().map(|k| k.0.as_str()).collect();
        left.sort_unstable();
        assert_eq!(left, ["a", "c", "d", "face"]);
        forget_oldest(&mut slots, 0);
        assert_eq!(slots.len(), 1);
    }

    #[test]
    fn the_first_files_go_and_the_last_one_stays() {
        let mut files: VecDeque<(&str, u64)> = [("a", 5), ("b", 3), ("c", 2)].into();
        forget_first(&mut files, 5, |size| *size);
        assert_eq!(files, [("b", 3), ("c", 2)]);
        forget_first(&mut files, 1, |size| *size);
        assert_eq!(files, [("c", 2)]);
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
