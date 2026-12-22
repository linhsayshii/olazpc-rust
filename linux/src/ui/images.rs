//! Pictures by URL: downloaded through `olaz-media`, decoded off the main thread, kept in memory while the app runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::{gdk, glib};
use olaz_media::{DataRequest, MediaCore, MediaLink, SecureChoice};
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
                this.slots.borrow_mut().insert(key, Slot::Ready(texture.clone()));
                waiters.into_iter().for_each(|done| done(&texture));
            }
        });
    }
}

/// `None` for a link that cannot be shown, an encrypted one with a damaged key among them.
// shortcut: an encrypted JPEG XL photo has no `/jpg/` copy and stays blank; it needs a decoder (jxl-oxide) here.
fn request(link: String) -> Option<DataRequest> {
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
    use super::request;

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
