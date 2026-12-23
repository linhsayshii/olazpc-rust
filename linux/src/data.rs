//! "Quản lý dữ liệu", "Xuất dữ liệu" and "Nhập dữ liệu" (the Mac's `ZaloEngine+DataManagement`). No widgets here.
//! All of it is local: the server is never asked to delete anything, and no message is deleted or written over.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use olaz_core::conversations::{ConversationPreview, ConversationSummary, message_preview_label};
use olaz_core::reduce::phone_sync::SyncWrite;
use olaz_core::runner::SharedStoreSlot;
use olaz_core::{Command, CoreHandle, SharedMediaKind};
use olaz_media::MediaLink;
use olaz_store::{ReadOnlyStore, SaveOptions, StoreError, StoredMessage};
use olaz_wire::{ChatMessage, Kind, decode_stored_message};
use serde_json::{Value, json};

const FOLDER: &str = "OlazExport";
const FORMAT: &str = "olaz-export";
const MESSAGES: &str = "messages.sqlite3";
/// Received files, named by `olaz_media::cached_file_name`, the same on the Mac.
const FILES: &str = "files";

/// What one chat keeps on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatData {
    pub chat: ConversationSummary,
    pub bytes: u64,
    /// Names in `files/`; cleaning deletes exactly these.
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// Messages, session, settings.
    pub system: u64,
    /// The largest first.
    pub chats: Vec<ChatData>,
    /// Received files of no chat in the list, voice messages among them.
    pub cache: u64,
    pub cache_files: Vec<String>,
    /// Folders of other accounts that signed in here.
    pub others: Vec<String>,
    pub others_bytes: u64,
    pub at_ms: i64,
}

impl Usage {
    pub fn chat_bytes(&self) -> u64 {
        self.chats.iter().map(|c| c.bytes).sum()
    }

    pub fn total(&self) -> u64 {
        self.system + self.chat_bytes() + self.cache + self.others_bytes
    }
}

fn is_plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/')
}

/// Space of a folder with all in it, links not followed.
fn folder_bytes(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else { return 0 };
    let size = |entry: fs::DirEntry| match entry.metadata() {
        Ok(meta) if meta.is_dir() => folder_bytes(&entry.path()),
        Ok(meta) if meta.is_file() => meta.len(),
        _ => 0,
    };
    entries.flatten().map(size).sum()
}

fn plain_files(folder: &Path) -> HashMap<String, u64> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let sized = entries.filter_map(|entry| {
        let (name, meta) = (entry.file_name().into_string().ok()?, entry.metadata().ok()?);
        (meta.is_file() && is_plain(&name)).then_some((name, meta.len()))
    });
    sized.collect()
}

/// The names a message's downloads have in `files/`.
fn file_names(message: &ChatMessage) -> Vec<String> {
    let urls = match &message.kind {
        Kind::Photo { url, .. } | Kind::File { url, .. } => [url.as_deref(), None],
        Kind::Video { thumbnail, url, .. } => [thumbnail.as_deref(), url.as_deref()],
        _ => [None, None],
    };
    urls.into_iter().flatten().filter_map(MediaLink::parse).map(|l| crate::download::cache_name(&l.url)).collect()
}

/// Every photo, video and file of a chat, as "Kho lưu trữ" lists them.
async fn media_of(core: &CoreHandle, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for kind in [SharedMediaKind::Images, SharedMediaKind::Files] {
        let mut after_cursor = None;
        loop {
            let command = Command::SharedMedia { conv_id: id.to_owned(), kind, after_cursor, limit: 200 };
            let Some(page) = core.request_shared_media(command).await else { break };
            out.extend(page.items.iter().flat_map(file_names));
            after_cursor = page.cursor.filter(|_| page.more);
            if after_cursor.is_none() {
                break;
            }
        }
    }
    out
}

/// Measures what Olaz keeps in `dir`. `progress` goes from 0 to 1.
pub async fn scan(
    core: &CoreHandle,
    dir: &Path,
    uid: &str,
    chats: Vec<ConversationSummary>,
    progress: impl Fn(f64),
) -> Usage {
    let mut left = plain_files(&dir.join(FILES));
    let mut used = Vec::new();
    let count = chats.len().max(1) as f64;
    for (n, chat) in chats.into_iter().enumerate() {
        progress(n as f64 / count);
        // A file sent to two chats counts for the first.
        let files = media_of(core, &chat.id).await;
        let found: Vec<(String, u64)> = files.into_iter().filter_map(|name| left.remove_entry(&name)).collect();
        let bytes = found.iter().map(|f| f.1).sum();
        if bytes > 0 {
            used.push(ChatData { chat, bytes, files: found.into_iter().map(|f| f.0).collect() });
        }
    }
    used.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    let accounts = dir.join("accounts");
    let others = other_accounts(&accounts, uid);
    let others_bytes = others.iter().map(|other| folder_bytes(&accounts.join(other))).sum();
    Usage {
        system: folder_bytes(dir).saturating_sub(folder_bytes(&dir.join(FILES)) + others_bytes),
        chats: used,
        cache: left.values().sum(),
        cache_files: left.into_keys().collect(),
        others,
        others_bytes,
        at_ms: crate::now_ms(),
    }
}

/// Nobody signed in: every account is another one, and none is given.
fn other_accounts(accounts: &Path, uid: &str) -> Vec<String> {
    if uid.is_empty() {
        return Vec::new();
    }
    let names = fs::read_dir(accounts).into_iter().flatten().flatten();
    let names = names.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
    let mut names: Vec<String> = names.filter_map(|e| e.file_name().into_string().ok()).collect();
    names.retain(|name| name != uid && is_plain(name));
    names.sort();
    names
}

/// Deletes received files. They come back when somebody opens them, while Zalo still has them.
pub fn delete_files(dir: &Path, names: &[String]) {
    for name in names.iter().filter(|n| is_plain(n)) {
        let _ = fs::remove_file(dir.join(FILES).join(name));
    }
    eprintln!("olaz: data: deleted {} file(s)", names.len());
}

pub fn delete_accounts(dir: &Path, names: &[String], uid: &str) {
    if uid.is_empty() {
        return;
    }
    for name in names.iter().filter(|n| is_plain(n) && *n != uid) {
        let _ = fs::remove_dir_all(dir.join("accounts").join(name));
    }
    eprintln!("olaz: data: deleted {} other account folder(s)", names.len());
}

#[derive(Debug, PartialEq, Eq)]
pub enum TransferError {
    NotSignedIn,
    NotAnExport,
    OtherAccount,
    Unpack,
    TooLarge,
    /// The disk or the store.
    Other,
}

impl TransferError {
    /// `None`: the caller says which of the two did not work.
    pub fn text(&self) -> Option<&'static str> {
        Some(match self {
            Self::NotSignedIn => "Đăng nhập để xuất hoặc nhập dữ liệu.",
            Self::NotAnExport => "File này không phải dữ liệu Olaz đã xuất.",
            Self::OtherAccount => "Dữ liệu này thuộc tài khoản Zalo khác.",
            Self::Unpack => "Lỗi quá trình giải nén, thử lại sau",
            Self::TooLarge => "Dữ liệu lớn hơn 4 GB. Hãy xuất không kèm ảnh, video và file.",
            Self::Other => return None,
        })
    }
}

impl From<io::Error> for TransferError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::FileTooLarge { Self::TooLarge } else { Self::Other }
    }
}

impl From<StoreError> for TransferError {
    fn from(_: StoreError) -> Self {
        Self::Other
    }
}

/// A folder of our own beside the target, gone when dropped.
struct Work(PathBuf);

impl Work {
    fn new(parent: &Path) -> io::Result<Self> {
        let work = Self(parent.join(format!(".olaz-{}", rand::random::<u64>())));
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&work.0)?;
        Ok(work)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes the messages of the account `uid`, and the received files with `with_files`, as a zip that "Nhập dữ liệu"
/// reads, here and on the Mac. No session and no keys. Takes a while: not on the GTK thread.
pub fn export(dir: &Path, uid: &str, to: &Path, with_files: bool) -> Result<i64, TransferError> {
    if uid.is_empty() || !is_plain(uid) {
        return Err(TransferError::NotSignedIn);
    }
    let work = Work::new(dir)?;
    let folder = work.0.join(FOLDER);
    fs::create_dir(&folder)?;
    let messages =
        olaz_store::export_archive(dir.join("accounts").join(uid).join("history.sqlite3"), folder.join(MESSAGES))?;
    let manifest =
        json!({"format": FORMAT, "version": 1, "uid": uid, "messages": messages, "createdAt": crate::now_ms()});
    fs::write(folder.join("manifest.json"), manifest.to_string())?;
    if with_files {
        copy_missing(&dir.join(FILES), &folder.join(FILES))?;
    }
    // Beside its target first, so that a failure leaves an older export as it was.
    let beside = to.with_file_name(format!(".olaz-{}.zip", rand::random::<u64>()));
    let offset = gtk::glib::DateTime::now_local().map_or(0, |now| now.utc_offset().as_seconds());
    let written = olaz_media::zip_folder(&folder, &beside, offset, &|| false).map(drop);
    if let Err(e) = written.and_then(|()| fs::rename(&beside, to)) {
        let _ = fs::remove_file(&beside);
        return Err(e.into());
    }
    eprintln!("olaz: data: exported {messages} message(s) media={with_files}");
    Ok(messages)
}

/// Copies the plain files of `from` that `to` does not have. A link to the same content where the disk can.
fn copy_missing(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for name in plain_files(from).into_keys() {
        let (from, to) = (from.join(&name), to.join(&name));
        if !to.exists() && fs::hard_link(&from, &to).is_err() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Adds what an export of this account has and the history here does not. Returns how many messages came in.
pub async fn import(
    core: &CoreHandle,
    store: &SharedStoreSlot,
    dir: &Path,
    uid: &str,
    archive: &Path,
) -> Result<usize, TransferError> {
    let store = store.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let store = store.filter(|_| !uid.is_empty()).ok_or(TransferError::NotSignedIn)?;
    let work = Work::new(dir)?;
    olaz_media::unzip(archive, &work.0).map_err(|_| TransferError::Unpack)?;
    let folder = work.0.join(FOLDER);
    let manifest = fs::read(folder.join("manifest.json")).ok().and_then(|m| serde_json::from_slice::<Value>(&m).ok());
    let manifest = manifest.filter(|m| m["format"] == FORMAT).ok_or(TransferError::NotAnExport)?;
    if manifest["uid"] != uid {
        return Err(TransferError::OtherAccount);
    }
    let source = ReadOnlyStore::open(folder.join(MESSAGES)).ok_or(TransferError::NotAnExport)?;
    let (mut added, mut cursor) = (0, 0);
    let mut latest: BTreeMap<String, StoredMessage> = BTreeMap::new();
    loop {
        let (page, next) = source.messages_after(cursor, 2000)?;
        if page.is_empty() {
            break;
        }
        cursor = next;
        let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ids: HashMap<&str, Vec<String>> = HashMap::new();
        for row in &page {
            ids.entry(&row.conv_id).or_default().extend([row.id.clone(), row.client_id.clone()]);
        }
        let mut known: HashMap<&str, HashSet<String>> = HashMap::new();
        for (chat, ids) in ids {
            known.insert(chat, store.existing_message_ids(chat, &ids)?);
        }
        let is_new = |row: &&StoredMessage| {
            let known = known.get(row.conv_id.as_str());
            !known.is_some_and(|known| known.contains(&row.id) || known.contains(&row.client_id))
        };
        let new: Vec<StoredMessage> = page.iter().filter(is_new).cloned().collect();
        store.save_messages_with(&new, SaveOptions { preserve_existing_reactions: true, ..SaveOptions::default() })?;
        added += new.len();
        drop(store);
        for row in page {
            if latest.get(&row.conv_id).is_none_or(|l| l.ts_ms <= row.ts_ms) {
                latest.insert(row.conv_id.clone(), row);
            }
        }
    }
    let chats = source.conversations()?.into_iter().map(|c| {
        let last = latest.remove(&c.id).and_then(|row| decode_stored_message(&row.into()));
        let preview = match last {
            Some(m) => Some(ConversationPreview {
                text: message_preview_label(&m),
                date_ms: Some(m.date_ms),
                from_me: m.is_mine,
            }),
            None if c.preview_text.is_empty() => None,
            None => Some(ConversationPreview {
                text: c.preview_text,
                date_ms: Some(c.preview_ts_ms),
                from_me: c.preview_from_me,
            }),
        };
        ConversationSummary {
            id: c.id,
            is_group: c.is_group,
            name: c.name,
            avatar: Some(c.avatar).filter(|a| !a.is_empty()),
            pinned: false,
            members: c.members,
            unread: 0,
            preview,
        }
    });
    core.request_unit(Command::PhoneSync(SyncWrite::Imported(chats.collect()))).await;
    if folder.join(FILES).is_dir() {
        copy_missing(&folder.join(FILES), &dir.join(FILES))?;
    }
    eprintln!("olaz: data: imported {added} message(s)");
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Nothing;

    impl olaz_core::EffectRunner for Nothing {
        fn dispatch(&self, effects: Vec<olaz_core::Effect>, sink: olaz_core::ActorSink) {
            for effect in effects {
                // The real runner answers this once the store has written.
                if let olaz_core::Effect::CompleteOp { op_id, result, .. } = effect {
                    sink.send(olaz_core::Input::OpStoreFlushed { op_id, result });
                }
            }
        }
        fn shutdown(&self) {}
    }

    fn row(id: &str, text: &str) -> StoredMessage {
        let json = json!({"id": id, "conversationId": "7", "isMine": false, "senderId": "7", "text": text,
            "date": 1000 + id.len(), "kind": {"type": "text"}, "status": "sent"});
        StoredMessage {
            id: id.to_owned(),
            conv_id: "7".to_owned(),
            text: text.to_owned(),
            kind_tag: "text".to_owned(),
            ts_ms: 1000,
            raw_json_data: json.to_string().into_bytes(),
            ..StoredMessage::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_export_adds_what_is_missing_and_replaces_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = |name: &str| tmp.path().join(name);
        for (home, rows) in [("a", [row("1", "cũ"), row("2", "hai")]), ("b", [row("1", "của máy này"), row("3", "ba")])]
        {
            fs::create_dir_all(dir(home).join(FILES)).unwrap();
            let mut store = olaz_store::Store::open(dir(home).join("accounts/5/history.sqlite3")).unwrap();
            store.save_messages(&rows).unwrap();
        }
        fs::write(dir("a").join(FILES).join("ab.jpg"), "a").unwrap();
        fs::write(dir("a").join(FILES).join("cd.jpg"), "a").unwrap();
        fs::write(dir("b").join(FILES).join("ab.jpg"), "b").unwrap();
        let zip = dir("x.zip");
        assert_eq!(export(&dir("a"), "5", &zip, true), Ok(2));

        let core = CoreHandle::start(Arc::new(Nothing), tokio::runtime::Handle::current());
        let open = olaz_store::Store::open(dir("b").join("accounts/5/history.sqlite3")).unwrap();
        let slot: SharedStoreSlot = Arc::new(Mutex::new(Some(Arc::new(Mutex::new(open)))));
        let b = dir("b");
        assert_eq!(import(&core, &slot, &b, "6", &zip).await, Err(TransferError::OtherAccount));
        assert_eq!(import(&core, &slot, &b, "5", &b).await, Err(TransferError::Unpack));
        assert_eq!(import(&core, &slot, &b, "5", &zip).await, Ok(1));
        assert_eq!(import(&core, &slot, &b, "5", &zip).await, Ok(0));
        let store = slot.lock().unwrap().clone().unwrap();
        let text = |id: &str| store.lock().unwrap().message("7", id).unwrap().map(|m| m.text);
        assert_eq!((text("1").as_deref(), text("2").as_deref()), (Some("của máy này"), Some("hai")));
        assert_eq!(fs::read_to_string(b.join("files/ab.jpg")).unwrap(), "b");
        assert_eq!(fs::read_to_string(b.join("files/cd.jpg")).unwrap(), "a");
        // Nothing is left of the work.
        assert!(fs::read_dir(&b).unwrap().flatten().all(|e| is_plain(&e.file_name().to_string_lossy())));
    }

    #[test]
    fn deleting_stays_inside_and_away_from_the_own_account() {
        let tmp = tempfile::tempdir().unwrap();
        for path in ["files", "accounts/5", "accounts/6"] {
            fs::create_dir_all(tmp.path().join(path)).unwrap();
        }
        for file in ["settings.json", "files/a.jpg", "accounts/6/history.sqlite3"] {
            fs::write(tmp.path().join(file), "1234").unwrap();
        }
        assert_eq!(folder_bytes(tmp.path()), 12);
        let accounts = tmp.path().join("accounts");
        assert_eq!((other_accounts(&accounts, "5"), other_accounts(&accounts, "")), (vec!["6".to_owned()], vec![]));
        delete_files(tmp.path(), &["../settings.json".to_owned(), "a.jpg".to_owned()]);
        delete_accounts(tmp.path(), &["6".to_owned(), "5".to_owned(), "..".to_owned()], "5");
        assert!(tmp.path().join("settings.json").exists() && accounts.join("5").exists());
        assert_eq!(folder_bytes(tmp.path()), 4);
    }
}
