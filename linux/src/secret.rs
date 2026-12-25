//! The saved login. It is sealed with a key that lives in the desktop's keyring (`org.freedesktop.secrets`: GNOME
//! Keyring, KWallet, KeePassXC) when one runs and is unlocked; otherwise it is a file only this user can read (0600).
//! The old copy goes away only after the new one was read back, so a login is never lost on the way.

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use gtk::gio;
use gtk::glib::variant::{ToVariant, Variant};
use gtk::glib::{VariantDict, VariantTy};
use rand::RngCore;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SECRETS: &str = "org.freedesktop.Secret.Service";
const MAGIC: &[u8] = b"olaz1";
type Key = [u8; 32];

pub enum Loaded {
    Session(String),
    Nothing,
    /// A login is there, but the keyring that holds its key is locked: see [`Vault::wait_for_unlock`].
    Locked,
}

pub struct Vault {
    plain: PathBuf,
    sealed: PathBuf,
    keyring: Keyring,
    /// Kept after the first use. The lock also keeps two saves apart.
    key: Mutex<Option<Key>>,
    given_up: AtomicBool,
}

impl Vault {
    pub fn new(dir: &Path) -> Self {
        Self::with(dir, Keyring { address: None })
    }

    fn with(dir: &Path, keyring: Keyring) -> Self {
        Self {
            plain: dir.join("session.json"),
            sealed: dir.join("session.sealed"),
            keyring,
            key: Mutex::default(),
            given_up: AtomicBool::new(false),
        }
    }

    /// Blocks for up to a few seconds on D-Bus; never asks the user anything.
    pub fn load(&self) -> Loaded {
        let plain = std::fs::read_to_string(&self.plain).ok().filter(|s| !s.trim().is_empty());
        let sealed = std::fs::read(&self.sealed).ok();
        let written = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
        // Both are there only after a crash between two steps of `save`; the newer one counts.
        let sealed_first = plain.is_none() || written(&self.sealed) >= written(&self.plain);
        let mut locked = false;
        if let Some(sealed) = sealed.filter(|_| sealed_first) {
            let key = match self.keyring.find() {
                Ok(Found::Key(key)) => Some(key),
                Ok(Found::Locked) => {
                    locked = true;
                    None
                }
                Ok(Found::Nothing) => None,
                Err(e) => {
                    eprintln!("olaz: keyring: {e}");
                    None
                }
            };
            if let Some(text) = key.and_then(|key| open(&key, &sealed)) {
                *self.lock() = key;
                return Loaded::Session(text);
            }
        }
        match plain {
            Some(text) => {
                // Takes a file of an older version, or of a day without a keyring, over into the keyring.
                let _ = self.save(&text);
                Loaded::Session(text)
            }
            None if locked => Loaded::Locked,
            None => Loaded::Nothing,
        }
    }

    pub fn save(&self, text: &str) -> io::Result<()> {
        let mut key = self.lock();
        if key.is_none() {
            *key = self.keyring.find_or_create().unwrap_or_else(|e| {
                eprintln!("olaz: keyring: {e}");
                None
            });
        }
        if let Some(key) = &*key
            && let Some(sealed) = seal(key, text)
            && write_private(&self.sealed, &sealed).is_ok()
            && std::fs::read(&self.sealed).ok().and_then(|b| open(key, &b)).as_deref() == Some(text)
        {
            return gone(&self.plain);
        }
        write_private(&self.plain, text.as_bytes())?;
        gone(&self.sealed)
    }

    pub fn clear(&self) -> io::Result<()> {
        let _key = self.lock();
        gone(&self.sealed).and(gone(&self.plain))
    }

    /// Has the desktop ask for the keyring's password and waits until it is open. False when the user chose to
    /// sign in again instead ([`Self::give_up`]). The window works meanwhile.
    pub async fn wait_for_unlock(&self) -> bool {
        let keyring = self.keyring.clone();
        let _ = tokio::task::spawn_blocking(move || keyring.ask_to_unlock()).await;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.given_up.load(Ordering::Relaxed) {
                return false;
            }
            let keyring = self.keyring.clone();
            if matches!(tokio::task::spawn_blocking(move || keyring.is_locked()).await, Ok(Ok(false))) {
                return true;
            }
        }
    }

    pub fn give_up(&self) {
        self.given_up.store(true, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Key>> {
        self.key.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn gone(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes through a temporary file so a crash never leaves half a file. Only this user can read it.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn cipher(key: &Key) -> Option<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key).ok().map(LessSafeKey::new)
}

fn seal(key: &Key, text: &str) -> Option<Vec<u8>> {
    let mut nonce = [0; NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce);
    let mut data = text.as_bytes().to_vec();
    cipher(key)?.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(MAGIC), &mut data).ok()?;
    Some([MAGIC, &nonce, &data].concat())
}

fn open(key: &Key, sealed: &[u8]) -> Option<String> {
    let (nonce, data) = sealed.strip_prefix(MAGIC)?.split_at_checked(NONCE_LEN)?;
    let mut data = data.to_vec();
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let text = cipher(key)?.open_in_place(nonce, Aad::from(MAGIC), &mut data).ok()?;
    String::from_utf8(text.to_vec()).ok()
}

enum Found {
    Key(Key),
    Nothing,
    Locked,
}

type Reply<T> = Result<T, gtk::glib::Error>;

/// The Secret Service, over the session bus. Every call blocks, 3 s at most.
#[derive(Clone)]
struct Keyring {
    /// `None` is the user's own session bus; the tests start one of their own.
    address: Option<String>,
}

impl Keyring {
    fn bus(&self) -> Reply<gio::DBusConnection> {
        let Some(address) = &self.address else {
            return gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE);
        };
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE)
    }

    fn call(&self, path: &str, interface: &str, method: &str, args: Variant, reply: &str) -> Reply<Variant> {
        let reply = VariantTy::new(reply).ok();
        let flags = gio::DBusCallFlags::NONE;
        self.bus()?.call_sync(
            Some(SERVICE),
            path,
            interface,
            method,
            Some(&args),
            reply,
            flags,
            3000,
            gio::Cancellable::NONE,
        )
    }

    /// The path of the default collection.
    fn collection(&self) -> Reply<Variant> {
        self.call(ROOT, SECRETS, "ReadAlias", ("default",).to_variant(), "(o)").map(|r| r.child_value(0))
    }

    fn locked(&self, collection: &str) -> Reply<bool> {
        let args = (COLLECTION, "Locked").to_variant();
        let answer = self.call(collection, "org.freedesktop.DBus.Properties", "Get", args, "(v)")?;
        // Not a clear "open" counts as locked.
        Ok(answer.child_value(0).as_variant().and_then(|v| v.get::<bool>()).unwrap_or(true))
    }

    fn is_locked(&self) -> Reply<bool> {
        self.locked(text(&self.collection()?))
    }

    fn ask_to_unlock(&self) -> Reply<()> {
        let all = Variant::array_from_iter_with_type(VariantTy::OBJECT_PATH, [self.collection()?]);
        let answer = self.call(ROOT, SECRETS, "Unlock", Variant::tuple_from_iter([all]), "(aoo)")?;
        let prompt = answer.child_value(1);
        if text(&prompt) != "/" {
            self.call(text(&prompt), "org.freedesktop.Secret.Prompt", "Prompt", ("",).to_variant(), "()")?;
        }
        Ok(())
    }

    fn attributes() -> std::collections::HashMap<&'static str, &'static str> {
        [("xdg:schema", "app.olaz.linux"), ("use", "session")].into()
    }

    /// Runs `f` with a session of the service. The key crosses the user's own bus, as with every "plain" client.
    fn with_session<T>(&self, f: impl FnOnce(&Variant) -> Reply<T>) -> Reply<T> {
        let args = ("plain", "".to_variant()).to_variant();
        let session = self.call(ROOT, SECRETS, "OpenSession", args, "(vo)")?.child_value(1);
        let out = f(&session);
        let _ = self.call(text(&session), "org.freedesktop.Secret.Session", "Close", ().to_variant(), "()");
        out
    }

    fn find(&self) -> Reply<Found> {
        let found = self.call(ROOT, SECRETS, "SearchItems", (Self::attributes(),).to_variant(), "(aoao)")?;
        let (open, locked) = (found.child_value(0), found.child_value(1));
        if open.n_children() == 0 {
            return Ok(if locked.n_children() == 0 { Found::Nothing } else { Found::Locked });
        }
        let item = open.child_value(0);
        self.with_session(|session| {
            let secret =
                self.call(text(&item), ITEM, "GetSecret", Variant::tuple_from_iter([session]), "((oayays))")?;
            let key = secret.child_value(0).child_value(2).get::<Vec<u8>>().and_then(|k| Key::try_from(k).ok());
            Ok(key.map_or(Found::Nothing, Found::Key))
        })
    }

    /// `None` while the keyring is locked or missing.
    fn find_or_create(&self) -> Reply<Option<Key>> {
        match self.find()? {
            Found::Key(key) => return Ok(Some(key)),
            Found::Locked => return Ok(None),
            Found::Nothing => {}
        }
        let collection = self.collection()?;
        if text(&collection) == "/" || self.locked(text(&collection))? {
            return Ok(None);
        }
        let mut key = Key::default();
        rand::rng().fill_bytes(&mut key);
        let created = self.with_session(|session| {
            let properties = VariantDict::new(None);
            properties
                .insert_value("org.freedesktop.Secret.Item.Label", &"Olaz: khóa của phiên đăng nhập".to_variant());
            properties.insert_value("org.freedesktop.Secret.Item.Attributes", &Self::attributes().to_variant());
            let kind = "application/octet-stream".to_variant();
            let secret = [session.clone(), Vec::<u8>::new().to_variant(), key.to_vec().to_variant(), kind];
            let args = [properties.end(), Variant::tuple_from_iter(secret), true.to_variant()];
            let args = Variant::tuple_from_iter(args);
            self.call(text(&collection), COLLECTION, "CreateItem", args, "(oo)")
        })?;
        if text(&created.child_value(0)) == "/" {
            return Ok(None);
        }
        // Only a key that the keyring really gives back may seal the login.
        Ok(matches!(self.find()?, Found::Key(kept) if kept == key).then_some(key))
    }
}

/// An object path out of an answer: "/" stands for none.
fn text(path: &Variant) -> &str {
    path.str().unwrap_or("/")
}

#[cfg(test)]
pub mod tests {
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, atomic::AtomicBool, atomic::Ordering};

    use gtk::gio::prelude::*;
    use gtk::{gio, glib};

    use super::*;

    /// The part of the interface that this file uses.
    const XML: &str = r#"<node>
      <interface name="org.freedesktop.Secret.Service">
        <method name="ReadAlias"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
        <method name="OpenSession"><arg type="s" direction="in"/><arg type="v" direction="in"/>
          <arg type="v" direction="out"/><arg type="o" direction="out"/></method>
        <method name="SearchItems"><arg type="a{ss}" direction="in"/>
          <arg type="ao" direction="out"/><arg type="ao" direction="out"/></method>
        <method name="Unlock"><arg type="ao" direction="in"/>
          <arg type="ao" direction="out"/><arg type="o" direction="out"/></method>
      </interface>
      <interface name="org.freedesktop.Secret.Prompt"><method name="Prompt"><arg type="s" direction="in"/></method></interface>
      <interface name="org.freedesktop.Secret.Session"><method name="Close"/></interface>
      <interface name="org.freedesktop.Secret.Collection">
        <method name="CreateItem"><arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/>
          <arg type="b" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
        <property name="Locked" type="b" access="read"/>
      </interface>
      <interface name="org.freedesktop.Secret.Item">
        <method name="GetSecret"><arg type="o" direction="in"/><arg type="(oayays)" direction="out"/></method>
      </interface>
    </node>"#;

    pub struct Fake {
        bus: Child,
        address: String,
        locked: Arc<AtomicBool>,
    }

    impl Fake {
        pub fn connect(&self) -> gio::DBusConnection {
            Keyring { address: Some(self.address.clone()) }.bus().expect("a bus")
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.bus.kill();
            let _ = self.bus.wait();
        }
    }

    /// A bus of our own with a keyring on it. The prompt opens the keyring, as a user who types the password does.
    pub fn fake(service: bool) -> Fake {
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(bus.stdout.take().expect("piped")).read_line(&mut address).expect("an address");
        let out = Fake { bus, address: address.trim().to_owned(), locked: Arc::default() };
        if !service {
            return out;
        }
        let (address, locked) = (out.address.clone(), Arc::clone(&out.locked));
        let (ready, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let context = glib::MainContext::new();
            let run = || {
                let bus = Keyring { address: Some(address) }.bus().expect("a bus");
                let node = gio::DBusNodeInfo::for_xml(XML).expect("valid XML");
                let kept: std::rc::Rc<std::cell::RefCell<Option<Variant>>> = std::rc::Rc::default();
                for (at, name) in [
                    (ROOT, SECRETS),
                    ("/prompt", "org.freedesktop.Secret.Prompt"),
                    ("/session", "org.freedesktop.Secret.Session"),
                    ("/default", COLLECTION),
                    ("/default/1", ITEM),
                ] {
                    let (locked, kept, seen) = (Arc::clone(&locked), std::rc::Rc::clone(&kept), Arc::clone(&locked));
                    let object = |p: &str| glib::variant::ObjectPath::try_from(p).expect("a path");
                    bus.register_object(at, &node.lookup_interface(name).expect("in the XML"))
                        .method_call(move |_, _, _, _, method, args, call| {
                            let is_locked = locked.load(Ordering::Relaxed);
                            let answer = match method {
                                "ReadAlias" => (object("/default"),).to_variant(),
                                "OpenSession" => ("".to_variant(), object("/session")).to_variant(),
                                "SearchItems" => {
                                    let items =
                                        if kept.borrow().is_some() { vec![object("/default/1")] } else { vec![] };
                                    let none = Vec::new();
                                    if is_locked { (none, items) } else { (items, none) }.to_variant()
                                }
                                "Unlock" => (Vec::<glib::variant::ObjectPath>::new(), object("/prompt")).to_variant(),
                                "Prompt" => {
                                    locked.store(false, Ordering::Relaxed);
                                    ().to_variant()
                                }
                                "CreateItem" => {
                                    assert!(!is_locked);
                                    kept.replace(Some(args.child_value(1)));
                                    (object("/default/1"), object("/")).to_variant()
                                }
                                "GetSecret" => Variant::tuple_from_iter(kept.borrow().clone()),
                                _ => ().to_variant(),
                            };
                            call.return_value(Some(&answer));
                        })
                        .property(move |_, _, _, _, _| seen.load(Ordering::Relaxed).to_variant())
                        .build()
                        .expect("registered");
                }
                let args = (SERVICE, 0u32).to_variant();
                let (name, flags) = ("org.freedesktop.DBus", gio::DBusCallFlags::NONE);
                bus.call_sync(
                    Some(name),
                    "/",
                    name,
                    "RequestName",
                    Some(&args),
                    None,
                    flags,
                    -1,
                    gio::Cancellable::NONE,
                )
                .expect("the name");
                bus.set_exit_on_close(false);
                ready.send(()).expect("the test waits");
                glib::MainLoop::new(Some(&context), false).run();
            };
            context.with_thread_default(run).expect("a context of our own");
        });
        wait.recv().expect("the keyring runs");
        out
    }

    /// A vault without a keyring, for the tests of the host.
    pub fn plain(dir: &Path) -> Vault {
        Vault::with(dir, Keyring { address: Some("unix:path=/nonexistent".to_owned()) })
    }

    fn session(loaded: Loaded) -> Option<String> {
        match loaded {
            Loaded::Session(text) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn a_login_moves_into_the_keyring_and_back() {
        let fake = fake(true);
        let dir = tempfile::tempdir().expect("a folder");
        let start = || Vault::with(dir.path(), Keyring { address: Some(fake.address.clone()) });
        let (plain, sealed) = (dir.path().join("session.json"), dir.path().join("session.sealed"));

        // A file of an older version is taken over; the plain copy goes away.
        write_private(&plain, b"{\"cookie\":1}").expect("written");
        assert_eq!(session(start().load()).as_deref(), Some("{\"cookie\":1}"));
        assert!(!plain.exists());
        assert!(!String::from_utf8_lossy(&std::fs::read(&sealed).expect("sealed")).contains("cookie"));

        // The next start reads it, and a newer login replaces it.
        let vault = start();
        assert!(session(vault.load()).is_some());
        vault.save("{\"cookie\":2}").expect("saved");
        assert_eq!(session(start().load()).as_deref(), Some("{\"cookie\":2}"));

        // A locked keyring is said, not taken for "no login", and nothing is deleted.
        fake.locked.store(true, Ordering::Relaxed);
        let vault = start();
        assert!(matches!(vault.load(), Loaded::Locked) && sealed.exists());
        let wait = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        assert!(wait.block_on(vault.wait_for_unlock()));
        assert_eq!(session(vault.load()).as_deref(), Some("{\"cookie\":2}"));

        // A new login while it is locked is kept in the private file, and wins.
        fake.locked.store(true, Ordering::Relaxed);
        start().save("{\"cookie\":3}").expect("saved");
        assert!(plain.exists() && !sealed.exists());
        assert_eq!(session(start().load()).as_deref(), Some("{\"cookie\":3}"));
        fake.locked.store(false, Ordering::Relaxed);

        start().clear().expect("cleared");
        assert!(!plain.exists() && !sealed.exists() && matches!(start().load(), Loaded::Nothing));
    }

    #[test]
    fn without_a_keyring_the_login_is_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let fake = fake(false);
        let dir = tempfile::tempdir().expect("a folder");
        let vault = Vault::with(dir.path(), Keyring { address: Some(fake.address.clone()) });
        vault.save("{}").expect("saved");
        let mode = std::fs::metadata(dir.path().join("session.json")).expect("a file").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(session(vault.load()).as_deref(), Some("{}"));
        // Sealed by a keyring that is gone: kept, and not taken for a login.
        std::fs::remove_file(dir.path().join("session.json")).expect("there");
        std::fs::write(dir.path().join("session.sealed"), "olaz1xxxxxxxxxxxxxxxx").expect("written");
        assert!(matches!(vault.load(), Loaded::Nothing) && dir.path().join("session.sealed").exists());
    }

    #[test]
    fn a_changed_file_does_not_open() {
        let mut sealed = seal(&[7; 32], "phiên").expect("sealed");
        assert_eq!(open(&[7; 32], &sealed).as_deref(), Some("phiên"));
        assert_eq!(open(&[8; 32], &sealed), None);
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(open(&[7; 32], &sealed), None);
    }
}
