//! The Linux side of `olaz_core::runner::Host`: session file, per-account SQLite store and the events the window shows.
//! No GTK here, so it is tested without a display.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use async_trait::async_trait;
use olaz_api::PollState;
use olaz_call::CallEngine;
use olaz_core::StickerSendError;
use olaz_core::composer::ComposerOutcome;
use olaz_core::forward::ComposerSendOutcome;
use olaz_core::input::E2eeQuoteArg;
use olaz_core::media::{
    FileFetchOutcome, FileLoadError, FileResolution, MediaFetchOutcome, MediaKind, MediaResolution, OutgoingFileMode,
    OutgoingFileProbe, UploadFileError, UploadedFileResult, UploadedPhotoResult, UploadedVideoResult, VideoMetadata,
};
use olaz_core::notify::{CardActionOutcomeData, NotifAuthorization, NotifyBannerPayload};
use olaz_core::phone_sync::{PhoneSyncRunner, TransferState};
use olaz_core::polls::PollMessageNotice;
use olaz_core::runner::{BatchHookOutcome, Host, ParsedEventsHookOutcome, SharedStoreSlot};
use olaz_core::stickers::{CardActionOutcome, StickerEntry, StickerSource};
use olaz_core::{
    BatchApplyDelta, Command, CoreHandle, LegacyCookie, MobileSyncEvent, PersistedTransportState, TypedChatEnvelope,
};
use olaz_e2ee::E2ee;
use olaz_media::MediaCore;
use olaz_net::{LoginAccount, ReqwestTransport};
use olaz_store::Store;
use olaz_wire::{ChatMessage, Kind};
use olaz_ws::transport::CursorMap;
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::secret::{Loaded, Vault};
use crate::upload::{self, Uploader};

/// Preference keys shared with the Mac store, so one `history.sqlite3` reads the same on both.
const POLL_STATE: &str = "pollState";
const WS_CURSORS: &str = "wsQueueCursors";

pub const CALL_BUSY: &str = "Hãy kết thúc cuộc gọi hiện tại trước khi gọi tiếp.";

pub enum HostEvent {
    Banner(NotifyBannerPayload),
    /// A one-line message about an action (the Mac's toast).
    Card(String),
    /// Ask whether to bring the messages over from the phone.
    OfferSync,
    Sync(TransferState),
    /// `sender` writes in `chat`.
    Typing {
        chat: String,
        sender: String,
    },
    /// The saved login waits for the keyring's password.
    KeyringLocked(bool),
    /// How far the file with this client id is (0 to 1), once per percent; `None` when its upload ended.
    Upload(String, Option<f64>),
}

pub type PhoneSync = PhoneSyncRunner<ReqwestTransport>;

pub struct LinuxHost {
    dir: PathBuf,
    pub vault: Arc<Vault>,
    sync: OnceLock<Weak<PhoneSync>>,
    events: UnboundedSender<HostEvent>,
    slot: OnceLock<SharedStoreSlot>,
    core: OnceLock<Weak<CoreHandle>>,
    e2ee: OnceLock<E2ee>,
    account: Mutex<LoginAccount>,
    uploader: OnceLock<Uploader<ReqwestTransport>>,
    media: OnceLock<Arc<MediaCore>>,
    calls: OnceLock<CallEngine>,
    /// The files of the sends in progress, by operation.
    outgoing: Mutex<HashMap<u64, PathBuf>>,
    /// The files on their way, by client id, each with its "stop".
    uploads: Mutex<HashMap<String, watch::Sender<bool>>>,
}

type SendResult = Result<olaz_api::SendMessageResult, String>;

impl LinuxHost {
    pub fn new(dir: PathBuf, events: UnboundedSender<HostEvent>) -> io::Result<Self> {
        // Zipped folders and pasted pictures that a crash left behind.
        let _ = std::fs::remove_dir_all(outgoing_dir(&dir));
        make_outgoing_dir(&dir)?;
        Ok(Self {
            vault: Arc::new(Vault::new(&dir)),
            sync: OnceLock::new(),
            dir,
            events,
            slot: OnceLock::new(),
            core: OnceLock::new(),
            e2ee: OnceLock::new(),
            account: Mutex::default(),
            uploader: OnceLock::new(),
            media: OnceLock::new(),
            calls: OnceLock::new(),
            outgoing: Mutex::default(),
            uploads: Mutex::default(),
        })
    }

    pub fn attach_transfers(&self, uploader: Uploader<ReqwestTransport>, media: Arc<MediaCore>) {
        let _ = self.uploader.set(uploader);
        let _ = self.media.set(media);
    }

    pub fn attach_calls(&self, calls: CallEngine) {
        let _ = self.calls.set(calls);
    }

    /// Called once, after the runner and the core exist (they need the host first).
    pub fn attach(&self, slot: SharedStoreSlot, core: Weak<CoreHandle>, server: Arc<dyn olaz_e2ee::Server>) {
        let told = Weak::clone(&core);
        // The core must know the encrypted chats before the first send, or it would send them in the clear.
        let on_threads = move |threads| {
            if let Some(core) = told.upgrade() {
                core.send(Command::SetE2eeThreads(threads));
            }
        };
        let _ = self.e2ee.set(E2ee::new(server, Arc::clone(&slot), |line| eprintln!("olaz: {line}"), on_threads));
        let _ = self.slot.set(slot);
        let _ = self.core.set(core);
    }

    /// The E2EE state with the open account's id and name.
    fn e2ee(&self) -> Option<(&E2ee, String, String)> {
        let account = self.account.lock().unwrap_or_else(PoisonError::into_inner);
        Some((self.e2ee.get()?, account.user_id.clone(), account.display_name.clone()))
    }

    /// The encrypted side of an upload. An encrypted chat without it is an error, never a plain upload.
    fn secret(&self, is_e2ee: bool) -> Result<Option<(&E2ee, String)>, UploadFileError> {
        if !is_e2ee {
            return Ok(None);
        }
        let (e2ee, uid, _) = self.e2ee().ok_or_else(|| UploadFileError::Other("no encryption".to_owned()))?;
        Ok(Some((e2ee, uid)))
    }

    /// The chat's "Tin nhắn tự xóa" time, which an encrypted message must carry itself.
    // shortcut: copies the core's whole state for one number; pass it in the host call when the Mac host changes too.
    pub async fn ttl(&self, conv_id: &str) -> i64 {
        let Some(core) = self.core() else { return 0 };
        core.full_snapshot().await.and_then(|s| s.send_auto_delete.get(conv_id).copied()).unwrap_or(0)
    }

    /// What an upload needs: the uploader and the file. `Err` when the send was dropped meanwhile.
    fn upload_of(&self, op_id: u64) -> Result<(&Uploader<ReqwestTransport>, PathBuf), UploadFileError> {
        let path = self.outgoing.lock().unwrap_or_else(PoisonError::into_inner).get(&op_id).cloned();
        self.uploader.get().zip(path).ok_or_else(|| UploadFileError::Other("no outgoing file".to_owned()))
    }

    /// Stops a file on its way; its row then says so (`Model::cancelled_uploads`).
    pub fn cancel_upload(&self, client_id: &str) {
        if let Some(stop) = self.uploads.lock().unwrap_or_else(PoisonError::into_inner).get(client_id) {
            stop.send_replace(true);
        }
    }

    /// Joins the row of a file to its upload.
    fn follow(&self, client_id: &str) -> upload::Row {
        let (stop, stopped) = watch::channel(false);
        self.uploads.lock().unwrap_or_else(PoisonError::into_inner).insert(client_id.to_owned(), stop);
        let (events, id, last) = (self.events.clone(), client_id.to_owned(), Mutex::new(-1.0));
        let tell = move |part: f64| {
            let percent = (part.clamp(0.0, 1.0) * 100.0).floor();
            if std::mem::replace(&mut *last.lock().unwrap_or_else(PoisonError::into_inner), percent) != percent {
                let _ = events.send(HostEvent::Upload(id.clone(), Some(part)));
            }
        };
        upload::Row { stop: stopped, tell: Box::new(tell) }
    }

    /// A GIF in an encrypted chat, by its link; false in any other chat. An encrypted chat never gets a plain one.
    pub async fn send_secret_gif(&self, conv_id: &str, gif: &olaz_api::GifRow) -> Result<bool, String> {
        // Without a store the encrypted chats are not known.
        self.store().ok_or_else(String::new)?;
        let (e2ee, uid, _) = self.e2ee().ok_or_else(String::new)?;
        if !e2ee.threads().contains(conv_id) {
            return Ok(false);
        }
        let core = self.core().ok_or_else(String::new)?;
        let client_id = self.uploader.get().ok_or_else(String::new)?.api.client().next_client_id().to_string();
        let sent = e2ee.send_gif(&uid, conv_id, &client_id, self.ttl(conv_id).await, gif).await?;
        core.send(Command::RecordSentGif {
            conv_id: conv_id.to_owned(),
            msg_id: if sent.msg_id.is_empty() { client_id.clone() } else { sent.msg_id },
            cli_id: client_id,
            url: gif.url.clone(),
            now_ms: crate::now_ms(),
        });
        Ok(true)
    }

    async fn save_session(&self, json: String) {
        let vault = Arc::clone(&self.vault);
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || vault.save(&json)).await {
            self.card(format!("Không lưu được phiên đăng nhập: {}", e.kind()));
        }
    }

    pub fn attach_sync(&self, sync: Weak<PhoneSync>) {
        let _ = self.sync.set(sync);
    }

    fn sync(&self) -> Option<Arc<PhoneSync>> {
        self.sync.get()?.upgrade()
    }

    /// A sync belongs to the account it started with.
    async fn stop_sync(&self) {
        if let Some(sync) = self.sync().filter(|s| s.is_running()) {
            sync.cancel().await;
        }
    }

    fn core(&self) -> Option<Arc<CoreHandle>> {
        self.core.get()?.upgrade()
    }

    async fn compose(&self, command: Command) -> ComposerSendOutcome {
        let Some(core) = self.core() else { return ComposerSendOutcome::Cancelled };
        match core.request_composer_outcome(command).await {
            ComposerOutcome::Done => ComposerSendOutcome::Done,
            ComposerOutcome::Cancelled => ComposerSendOutcome::Cancelled,
            ComposerOutcome::Pending(text) => ComposerSendOutcome::Pending(text),
            ComposerOutcome::Failed(text) => ComposerSendOutcome::Failed(text),
        }
    }

    fn card(&self, text: String) {
        let _ = self.events.send(HostEvent::Card(text));
    }

    fn store(&self) -> Option<Arc<Mutex<Store>>> {
        self.slot.get()?.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Runs `f` on the blocking pool with the open account's store; `None` when no account is open.
    async fn with_store<R: Send + 'static>(&self, f: impl FnOnce(&mut Store) -> R + Send + 'static) -> Option<R> {
        let store = self.store()?;
        tokio::task::spawn_blocking(move || f(&mut store.lock().unwrap_or_else(PoisonError::into_inner))).await.ok()
    }

    async fn write_pref(&self, key: &'static str, value: Vec<u8>) {
        if let Some(Err(e)) = self.with_store(move |s| s.set_preference_data(key, &value)).await {
            eprintln!("olaz: preference {key} not saved: {e}");
        }
    }
}

/// The zip of a folder, gone when the upload ends either way.
struct Zip(PathBuf);

impl Drop for Zip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Forgets an upload when it ends either way.
struct Following<'a> {
    host: &'a LinuxHost,
    id: String,
}

impl Drop for Following<'_> {
    fn drop(&mut self) {
        self.host.uploads.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        let _ = self.host.events.send(HostEvent::Upload(std::mem::take(&mut self.id), None));
    }
}

/// Gives a file of the cache the name it is sent or shown under, in a folder of its own.
fn stage(from: &Path, dir: &Path, stem: &str, ext: Option<&str>) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = make_outgoing_dir(dir)?.join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
    std::fs::create_dir_all(&dir)?;
    let ext = ext.or_else(|| from.extension()?.to_str());
    let to = dir.join(ext.map_or_else(|| stem.to_owned(), |ext| format!("{stem}.{ext}")));
    match std::fs::hard_link(from, &to) {
        Ok(()) => Ok(to),
        Err(_) => std::fs::copy(from, &to).map(|_| to),
    }
}

/// Private copies of what is being sent.
fn outgoing_dir(dir: &Path) -> PathBuf {
    dir.join("outgoing")
}

pub fn make_outgoing_dir(dir: &Path) -> io::Result<PathBuf> {
    let out = outgoing_dir(dir);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&out)?;
    Ok(out)
}

/// The account's messages. `None` when the id, which names a folder, could leave `accounts/`.
pub fn store_path(dir: &Path, account: &str) -> Option<PathBuf> {
    let safe = !account.is_empty() && account.bytes().all(|b| b.is_ascii_alphanumeric());
    safe.then(|| dir.join("accounts").join(account).join("history.sqlite3"))
}

fn probe(path: &Path, mode: OutgoingFileMode) -> OutgoingFileProbe {
    let mut out = OutgoingFileProbe { exists: false, is_dir: false, readable: false, size: 0, media_type: None };
    let Ok(meta) = std::fs::metadata(path) else { return out };
    out.exists = true;
    out.is_dir = meta.is_dir();
    if mode == OutgoingFileMode::Media {
        let kind = match () {
            () if crate::picture::is_photo(path) => "image",
            () if crate::video::read(path).is_some() => "video",
            () => "file",
        };
        out.media_type = Some(kind.to_owned());
    } else if out.is_dir {
        if let Ok(info) = olaz_media::folder_info(path) {
            (out.readable, out.size) = (true, i64::try_from(info.size).unwrap_or(i64::MAX));
        }
        return out;
    }
    out.readable = meta.is_file() && std::fs::File::open(path).is_ok();
    out.size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    out
}

#[async_trait]
impl Host for LinuxHost {
    async fn load_saved_session(&self) -> Option<String> {
        loop {
            let vault = Arc::clone(&self.vault);
            match tokio::task::spawn_blocking(move || vault.load()).await.ok()? {
                Loaded::Session(json) => return Some(json),
                Loaded::Nothing => return None,
                Loaded::Locked => {}
            }
            let _ = self.events.send(HostEvent::KeyringLocked(true));
            let unlocked = self.vault.wait_for_unlock().await;
            let _ = self.events.send(HostEvent::KeyringLocked(false));
            if !unlocked {
                return None;
            }
        }
    }

    async fn load_legacy_cookie(&self) -> Option<LegacyCookie> {
        None
    }

    async fn load_transport_state(&self) -> PersistedTransportState {
        self.with_store(|s| {
            let read = |key| s.get_preference_data(key).ok().flatten();
            PersistedTransportState {
                poll_state: read(POLL_STATE).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
                ws_cursors: read(WS_CURSORS).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
            }
        })
        .await
        .unwrap_or_default()
    }

    async fn set_pref(&self, key: String, value: String) {
        if let Some(Err(e)) = self.with_store(move |s| s.set_preference_string(&key, &value)).await {
            eprintln!("olaz: preference not saved: {e}");
        }
    }

    async fn prepare_store(&self, user_id: String, account: LoginAccount) {
        let Some(path) = store_path(&self.dir, &user_id) else {
            self.card("Mã tài khoản không hợp lệ, không mở được kho tin nhắn.".to_owned());
            return;
        };
        let store = match tokio::task::spawn_blocking(move || Store::open(path)).await {
            Ok(Ok(store)) => store,
            Ok(Err(e)) => return self.card(format!("Không mở được kho tin nhắn: {e}")),
            Err(_) => return self.card("Không mở được kho tin nhắn.".to_owned()),
        };
        if let Some(slot) = self.slot.get() {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(Mutex::new(store)));
        }
        *self.account.lock().unwrap_or_else(PoisonError::into_inner) =
            LoginAccount { user_id: user_id.clone(), ..account };
        if let Some((e2ee, ..)) = self.e2ee()
            && !e2ee.prepare(&user_id).await
        {
            self.card(
                "Không đọc được khóa mã hóa đầu cuối. Các cuộc trò chuyện mã hóa tạm thời không gửi được.".to_owned(),
            );
        }
    }

    async fn start_bootstrap(&self) {
        if let Some(core) = self.core() {
            core.send(Command::LoadAutoDelete);
            core.send(Command::LoadNotificationPreferences);
        }
    }
    async fn offer_first_login_transfer(&self, force: bool) {
        if let Some(sync) = self.sync()
            && sync.take_offer(force).await
        {
            let _ = self.events.send(HostEvent::OfferSync);
        }
    }
    async fn reset_domains(&self) {
        self.stop_sync().await;
        if let Some(e2ee) = self.e2ee.get() {
            e2ee.reset();
        }
    }

    async fn persist_session(&self, snapshot_json: String) {
        self.save_session(snapshot_json).await;
    }

    async fn clear_session(&self) {
        self.stop_sync().await;
        let vault = Arc::clone(&self.vault);
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || vault.clear()).await {
            self.card(format!("Không xóa được phiên đăng nhập trên máy này: {}", e.kind()));
        }
    }

    async fn mark_expired(&self, snapshot_json: String) {
        self.stop_sync().await;
        self.save_session(snapshot_json).await;
    }

    async fn persist_poll_state(&self, state: PollState) {
        if let Ok(json) = serde_json::to_vec(&state) {
            self.write_pref(POLL_STATE, json).await;
        }
    }

    async fn persist_ws_cursors(&self, cursors: CursorMap) {
        if let Ok(json) = serde_json::to_vec(&cursors) {
            self.write_pref(WS_CURSORS, json).await;
        }
    }

    async fn on_batch_received(
        &self,
        _cmd: Option<u16>,
        _increment_unread: bool,
        _notify_incoming: bool,
        payload: Map<String, Value>,
    ) -> BatchHookOutcome {
        BatchHookOutcome::IngestInCore(self.decrypt_envelope(payload).await)
    }

    async fn decrypt_envelope(&self, payload: Map<String, Value>) -> Map<String, Value> {
        match self.e2ee() {
            Some((e2ee, uid, _)) => e2ee.open_batch(payload, &uid).await,
            None => payload,
        }
    }

    async fn on_parsed_events_received(
        &self,
        _cmd: u16,
        _increment_unread: bool,
        _notify_incoming: bool,
        _envelope: &TypedChatEnvelope,
    ) -> ParsedEventsHookOutcome {
        ParsedEventsHookOutcome::IngestInCore
    }

    // Never called: both hooks above always answer `IngestInCore`.
    async fn apply_batch(&self, _: Option<u16>, _: bool, _: bool, _: Map<String, Value>) -> BatchApplyDelta {
        BatchApplyDelta::default()
    }
    async fn apply_parsed_events(&self, _: u16, _: bool, _: bool, _: TypedChatEnvelope) -> BatchApplyDelta {
        BatchApplyDelta::default()
    }

    async fn mark_e2ee_conversations(&self, conv_ids: Vec<String>) {
        if let Some((e2ee, uid, _)) = self.e2ee() {
            e2ee.mark_threads(&uid, conv_ids).await;
        }
    }

    async fn media_load_persisted_e2ee_threads(&self, _my_uid: String) -> Option<Vec<String>> {
        // `None` while no store is open: the core then refuses to send instead of guessing.
        self.store()?;
        self.e2ee.get().map(|e| e.threads().into_iter().collect())
    }

    async fn e2ee_signal(&self, cmd: u16, payload: Map<String, Value>) {
        if let Some((e2ee, uid, _)) = self.e2ee() {
            e2ee.signal(cmd, payload, &uid).await;
        }
    }

    async fn e2ee_deliver_reports(&self, cmd: u16, payload: Map<String, Value>) {
        if let Some((e2ee, uid, _)) = self.e2ee() {
            e2ee.deliver_reports(cmd, &payload, &uid).await;
        }
    }

    async fn e2ee_connected(&self, _uid: String) {
        if let Some((e2ee, uid, _)) = self.e2ee() {
            e2ee.connected(&uid).await;
        }
    }

    async fn e2ee_disconnected(&self) {
        if let Some(e2ee) = self.e2ee.get() {
            e2ee.disconnected();
        }
    }

    async fn send_e2ee_text(
        &self,
        conv_id: String,
        text: String,
        client_id: String,
        quote: Option<E2eeQuoteArg>,
        link: Option<olaz_api::LinkCard>,
    ) -> SendResult {
        let (e2ee, uid, name) = self.e2ee().ok_or_else(String::new)?;
        let ttl = self.ttl(&conv_id).await;
        e2ee.send_text(&uid, &name, &conv_id, &text, &client_id, ttl, quote, link).await
    }

    async fn send_e2ee_sticker(
        &self,
        conv_id: String,
        cate_id: i64,
        sticker_id: i64,
        client_id: String,
    ) -> Result<olaz_api::SendMessageResult, StickerSendError> {
        let (e2ee, uid, _) = self.e2ee().ok_or(StickerSendError::E2eeFailed)?;
        let ttl = self.ttl(&conv_id).await;
        e2ee.send_sticker(&uid, &conv_id, cate_id, sticker_id, &client_id, ttl).await
    }

    async fn send_e2ee_contact_card(
        &self,
        conv_id: String,
        client_id: String,
        contact_uid: String,
        title: String,
        phone: String,
        avatar: String,
        qr_code_url: String,
    ) -> SendResult {
        let (e2ee, uid, _) = self.e2ee().ok_or_else(String::new)?;
        let ttl = self.ttl(&conv_id).await;
        e2ee.send_contact_card(&uid, &conv_id, &client_id, ttl, &contact_uid, &title, &phone, &avatar, &qr_code_url)
            .await
    }

    async fn media_read_outgoing_file(
        &self,
        op_id: u64,
        path: String,
        _name: String,
        mode: OutgoingFileMode,
    ) -> OutgoingFileProbe {
        let path = PathBuf::from(path);
        self.outgoing.lock().unwrap_or_else(PoisonError::into_inner).insert(op_id, path.clone());
        let missing = OutgoingFileProbe { exists: false, is_dir: false, readable: false, size: 0, media_type: None };
        tokio::task::spawn_blocking(move || probe(&path, mode)).await.unwrap_or(missing)
    }

    async fn media_release_outgoing_file(&self, op_id: u64) {
        self.outgoing.lock().unwrap_or_else(PoisonError::into_inner).remove(&op_id);
    }

    async fn media_image_dimensions(&self, _op_id: u64, path: String, _name: String, _size: i64) -> (i64, i64) {
        let read = move || crate::picture::size(Path::new(&path));
        // The size Zalo PC falls back to.
        tokio::task::spawn_blocking(read).await.ok().flatten().unwrap_or((800, 600))
    }

    async fn media_upload_photo(
        &self,
        op_id: u64,
        conv_id: String,
        file_name: String,
        _size: i64,
        width: i64,
        height: i64,
        is_e2ee: bool,
        desc: String,
    ) -> Result<UploadedPhotoResult, UploadFileError> {
        let (uploader, path) = self.upload_of(op_id)?;
        let read = move || Some((std::fs::read(&path).ok()?, is_e2ee.then(|| crate::picture::thumbnail(&path))));
        let (data, thumb) = tokio::task::spawn_blocking(read)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| UploadFileError::Other("photo not readable".to_owned()))?;
        let ttl = self.ttl(&conv_id).await;
        let photo = upload::Photo { conv_id, file_name, data, thumb: thumb.flatten(), width, height, desc, ttl };
        let account = self.secret(is_e2ee)?;
        uploader.photo(photo, account.as_ref().map(|(e, uid)| (*e, uid.as_str()))).await
    }

    async fn media_video_metadata(&self, _op_id: u64, path: String, _name: String, _size: i64) -> VideoMetadata {
        let read = move || crate::video::read(Path::new(&path));
        let Some(v) = tokio::task::spawn_blocking(read).await.ok().flatten() else { return VideoMetadata::default() };
        // The picture is made by the upload.
        VideoMetadata { duration_ms: v.duration_ms, width: v.width, height: v.height, has_thumb: false }
    }

    async fn media_upload_video(
        &self,
        op_id: u64,
        conv_id: String,
        file_name: String,
        size: i64,
        duration_ms: i64,
        width: i64,
        height: i64,
        _has_thumb: bool,
        is_e2ee: bool,
    ) -> Result<UploadedVideoResult, UploadFileError> {
        let (uploader, path) = self.upload_of(op_id)?;
        let account = self.secret(is_e2ee)?;
        let film = path.clone();
        let poster = tokio::task::spawn_blocking(move || crate::video::poster(&film)).await.ok().flatten();
        let (ttl, size) = (self.ttl(&conv_id).await, u64::try_from(size).unwrap_or(0));
        let video = upload::Video { conv_id, path, file_name, size, poster, duration_ms, width, height, ttl };
        uploader.video(video, account.as_ref().map(|(e, uid)| (*e, uid.as_str()))).await
    }

    async fn media_upload_file(
        &self,
        op_id: u64,
        conv_id: String,
        file_name: String,
        size: i64,
        client_id: Option<String>,
        is_e2ee: bool,
        chunk_size: i64,
    ) -> Result<UploadedFileResult, UploadFileError> {
        let (uploader, path) = self.upload_of(op_id)?;
        let account = self.secret(is_e2ee)?;
        let row = client_id.as_deref().map(|id| (self.follow(id), Following { host: self, id: id.to_owned() }));
        let (row, _following) = row.unzip();
        let mut file = upload::File {
            ttl: self.ttl(&conv_id).await,
            conv_id,
            path,
            file_name,
            size: u64::try_from(size).unwrap_or(0),
            folder: None,
            client_id: client_id.and_then(|id| id.parse().ok()),
            chunk_size: u64::try_from(chunk_size).unwrap_or(0),
            row,
        };
        let zip = Zip(outgoing_dir(&self.dir).join(format!("{op_id}.zip")));
        if file.path.is_dir() {
            let (from, to) = (std::mem::replace(&mut file.path, zip.0.clone()), zip.0.clone());
            let stop = file.row.as_ref().map(|r| r.stop.clone());
            let stopped = move || stop.as_ref().is_some_and(|s| *s.borrow());
            let asked = stopped.clone();
            let made = tokio::task::spawn_blocking(move || {
                let offset = gtk::glib::DateTime::now_local().map_or(0, |t| t.utc_offset().as_seconds());
                olaz_media::zip_folder(&from, &to, offset, &asked)
            })
            .await;
            if stopped() {
                return Err(UploadFileError::Cancelled);
            }
            let Ok(Ok((info, size))) = made else {
                let message = "Không nén được thư mục.".to_owned();
                return Err(UploadFileError::Session { code: -1, message });
            };
            (file.size, file.folder) = (size, Some((info.fdata(), info.files)));
        }
        uploader.file(file, account.as_ref().map(|(e, uid)| (*e, uid.as_str()))).await
    }

    async fn media_loader_fetch_file(&self, url: String, force: bool, _request_token: u64) -> FileFetchOutcome {
        match self.media.get() {
            Some(media) => crate::download::fetch(media, &url, force).await,
            None => FileFetchOutcome::Error(FileLoadError::Other),
        }
    }

    async fn media_stage_file(&self, source_path: String, stem: String, ext: Option<String>) -> Option<String> {
        let dir = self.dir.clone();
        let staged = move || stage(Path::new(&source_path), &dir, &stem, ext.as_deref()).ok();
        let path = tokio::task::spawn_blocking(staged).await.ok().flatten()?;
        Some(path.to_string_lossy().into_owned())
    }

    /// A photo to forward, under a name that says it is one.
    async fn fetch_media_data(&self, url: String) -> Option<String> {
        match self.media_loader_fetch_media(url, MediaKind::Photo, String::new(), false).await {
            MediaFetchOutcome::Cached { path, .. } => {
                self.media_stage_file(path, "photo".to_owned(), Some("jpg".to_owned())).await
            }
            _ => None,
        }
    }

    async fn send_media(
        &self,
        conv_id: String,
        paths: Vec<String>,
        cleanup_after: bool,
        caption: String,
    ) -> ComposerSendOutcome {
        let copies = if cleanup_after { paths.clone() } else { Vec::new() };
        let sent = self.compose(Command::SendMedia { conv_id, paths, caption, now_ms: crate::now_ms() }).await;
        for path in copies {
            let _ = std::fs::remove_file(path);
        }
        sent
    }

    async fn send_files(&self, conv_id: String, paths: Vec<String>) -> ComposerSendOutcome {
        self.compose(Command::SendFiles { conv_id, paths, now_ms: crate::now_ms() }).await
    }

    async fn send_category_sticker(&self, conv_id: String, cate_id: i32, sticker_id: i32) -> CardActionOutcomeData {
        let Some((core, uploader)) = self.core().zip(self.uploader.get()) else {
            return CardActionOutcomeData::Failed("Không gửi được sticker. Hãy thử lại.".to_owned());
        };
        let (cate_id, sticker_id) = (i64::from(cate_id), i64::from(sticker_id));
        let url = olaz_wire::sticker_cdn_url(cate_id, &sticker_id.to_string());
        let command = Command::SendSticker {
            conv_id,
            sticker: StickerEntry { cate_id, sticker_id, url, animation: None },
            source: StickerSource::Category,
            client_id: uploader.api.client().next_client_id(),
            now_ms: crate::now_ms(),
            is_e2ee: None,
        };
        match core.request_card_action(command).await {
            CardActionOutcome::Unsupported(text) => CardActionOutcomeData::Unsupported(text),
            CardActionOutcome::Locked(text) => CardActionOutcomeData::Locked(text),
            CardActionOutcome::Failed(text) => CardActionOutcomeData::Failed(text),
            CardActionOutcome::Pending(text) => CardActionOutcomeData::Pending(text),
            _ => CardActionOutcomeData::Done,
        }
    }

    async fn start_call(&self, uid: String, video: bool) {
        if self.calls.get().is_some_and(|calls| calls.start(&olaz_wire::strip_user_prefix(&uid), video).is_err()) {
            self.card(CALL_BUSY.to_owned());
        }
    }

    async fn refresh_contacts(&self) {
        if let Some(core) = self.core() {
            core.request_unit(Command::PerformContactsSync).await;
        }
    }

    async fn ensure_message_loaded(&self, conv_id: String, message: ChatMessage) -> bool {
        match self.core() {
            Some(core) => core.ensure_message_loaded(conv_id, message).await.0,
            None => false,
        }
    }

    async fn show_batch_typing(&self, chat: String, sender: String) {
        let _ = self.events.send(HostEvent::Typing { chat, sender });
    }

    async fn media_loader_fetch_media(
        &self,
        url: String,
        kind: MediaKind,
        _: String,
        force: bool,
    ) -> MediaFetchOutcome {
        let Some(media) = self.media.get() else { return MediaFetchOutcome::Transient };
        // The server's JPEG copy of a JPEG XL photo: nothing here can decode the original.
        let jpeg = (kind == MediaKind::Photo).then(|| olaz_media::MediaLink::parse(&url)?.jpg_twin).flatten();
        match crate::download::fetch(media, jpeg.as_deref().unwrap_or(&url), force).await {
            FileFetchOutcome::Fetched { cached_path: path, .. } => {
                MediaFetchOutcome::Cached { path, is_video: kind == MediaKind::Video }
            }
            FileFetchOutcome::Error(e) if e.is_permanent_gone() => MediaFetchOutcome::PermanentGone,
            FileFetchOutcome::Error(_) => MediaFetchOutcome::Transient,
        }
    }

    // What zCloud keeps are messages: their photos and files come the way a chat gets them.
    async fn resolve_media(&self, conv_id: String, msg_id: String, kind: String) -> MediaResolution {
        let Some((core, kind)) = self.core().zip(MediaKind::from_str_tag(&kind)) else {
            return MediaResolution::Unavailable;
        };
        let (now_ms, request_token) = (crate::now_ms(), 0);
        core.request_resolve_media(Command::ResolveMedia { conv_id, msg_id, kind, force: false, now_ms, request_token })
            .await
    }

    async fn resolve_file(&self, conv_id: String, msg_id: String, name: String, url: Option<String>) -> FileResolution {
        let Some(core) = self.core() else {
            return FileResolution::Failed(FileLoadError::Other.user_message());
        };
        let (force, request_token) = (false, 0);
        core.request_resolve_file(Command::ResolveFile { conv_id, msg_id, name, url, force, request_token }).await
    }

    async fn refresh_cloud(&self) {
        if let Some(core) = self.core() {
            core.send(Command::RefreshCloud);
            core.send(Command::StartCloudBackfill);
        }
    }

    async fn mark_read_boundary(&self, conv_id: String, seen_target: Option<olaz_core::SeenTarget>) {
        if let Some(core) = self.core() {
            core.send(Command::MarkConversationRead { id: conv_id, seen_target });
        }
    }

    async fn show_card(&self, _conv_id: Option<String>, text: String) {
        self.card(text);
    }

    /// A vote or a change of a poll: the core reads that poll again.
    async fn note_poll_messages(&self, messages: Vec<ChatMessage>) {
        let Some(core) = self.core() else { return };
        let notice = |m: ChatMessage| match m.kind {
            Kind::Poll(poll) if !poll.poll_id.is_empty() => Some(PollMessageNotice {
                msg_id: m.id,
                poll_id: poll.poll_id,
                conv_id: m.conversation_id,
                date_ms: m.date_ms,
            }),
            _ => None,
        };
        let notices: Vec<_> = messages.into_iter().filter_map(notice).collect();
        if !notices.is_empty() {
            core.send(Command::NotePollMessages { notices, now_ms: crate::now_ms(), host_already_armed: false });
        }
    }

    /// New messages of chats that are not open: the core leaves out the muted ones and words the rest.
    async fn notify_incoming_messages(&self, messages: Vec<ChatMessage>) {
        if let Some(core) = self.core() {
            core.send(Command::NotifyIncomingBatch { messages, now_ms: crate::now_ms() });
        }
    }

    async fn notify_banner(&self, banner: NotifyBannerPayload) {
        let _ = self.events.send(HostEvent::Banner(banner));
    }

    async fn request_notif_auth(&self) -> NotifAuthorization {
        // The desktop's notification settings decide; there is no permission to ask for.
        NotifAuthorization::Authorized
    }

    async fn mobile_sync(&self, events: Vec<MobileSyncEvent>) {
        let Some(sync) = self.sync() else { return };
        let fresh = events.iter().any(|e| matches!(e, MobileSyncEvent::TransferAfterLogin { .. }));
        sync.on_events(events);
        if fresh {
            self.offer_first_login_transfer(false).await;
        }
    }
    async fn voip_control(&self, act: String, raw_data: Value, data: Map<String, Value>) {
        if let Some(calls) = self.calls.get() {
            calls.handle_event(&act, &raw_data, crate::call::age(&data, crate::now_ms()));
        }
    }

    // The core owns these states and sends them as changes.
    async fn show_typing(&self, _conv_id: String, _uid: String, _on_pc: bool) {}
    async fn pin_topic(&self, _conv_id: String) -> bool {
        true
    }
    async fn group_notice(&self, _act: String, _data: Map<String, Value>, _ts: i64) {}
    async fn mute(&self, _conv_id: String, _set: bool, _start: i64, _start_explicit: bool, _duration: i64) {}
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn host(dir: &Path) -> (LinuxHost, tokio::sync::mpsc::UnboundedReceiver<HostEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut host = LinuxHost::new(dir.join("olaz"), tx).unwrap();
        host.vault = Arc::new(crate::secret::tests::plain(&host.dir));
        host.attach(Arc::default(), Weak::new(), Arc::new(Offline));
        (host, rx)
    }

    /// Nothing answers.
    struct Offline;

    #[async_trait]
    impl olaz_e2ee::Server for Offline {
        async fn is_authed(&self) -> bool {
            false
        }
        async fn request(&self, _: u16, _: Map<String, Value>, _: u64) -> Option<Map<String, Value>> {
            None
        }
        async fn send(
            &self,
            _: &str,
            _: &str,
            _: i64,
            _: Vec<Map<String, Value>>,
            _: i64,
            _: Option<i64>,
        ) -> SendResult {
            panic!("sent without a session");
        }
        async fn global_id(&self, _: &str) -> Option<String> {
            None
        }
        async fn uid_of_global(&self, _: &str) -> Option<String> {
            None
        }
        fn imei(&self) -> String {
            String::new()
        }
        fn next_client_id(&self) -> i64 {
            1
        }
        fn now_ms(&self) -> i64 {
            1
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn what_can_be_sent() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        let at = |name: &str| tmp.path().join(name).to_string_lossy().into_owned();
        std::fs::write(at("a.png"), [1; 30]).unwrap();
        std::fs::create_dir(at("d.png")).unwrap();
        std::fs::write(at("d.png/x"), [1; 7]).unwrap();
        let read = async |name: &str, mode| {
            let p = host.media_read_outgoing_file(1, at(name), name.to_owned(), mode).await;
            (p.exists, p.is_dir, p.readable, p.size)
        };
        assert_eq!(read("a.png", OutgoingFileMode::Media).await, (true, false, true, 30));
        assert_eq!(read("d.png", OutgoingFileMode::File).await, (true, true, true, 7));
        // A folder never goes out as a photo, whatever its name.
        assert!(!read("d.png", OutgoingFileMode::Media).await.2);
        assert_eq!(read("none", OutgoingFileMode::File).await, (false, false, false, 0));
        assert_eq!(host.outgoing.lock().unwrap().len(), 1);
        host.media_release_outgoing_file(1).await;
        assert!(host.upload_of(1).is_err());
        assert_eq!(mode(&outgoing_dir(&host.dir)), 0o700);
    }

    #[tokio::test]
    async fn session_is_private_and_goes_away_on_logout() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        assert_eq!(host.load_saved_session().await, None);
        host.persist_session("one".into()).await;
        host.mark_expired("two".into()).await;
        assert_eq!(host.load_saved_session().await.as_deref(), Some("two"));
        assert_eq!((mode(&host.dir.join("session.json")), mode(&host.dir)), (0o600, 0o700));
        host.clear_session().await;
        assert_eq!(host.load_saved_session().await, None);
    }

    #[tokio::test]
    async fn cursors_and_encrypted_chats_survive_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let state = PollState { last_action_id: "9007199254740993".into(), ..PollState::default() };
        {
            let (host, _rx) = host(tmp.path());
            host.prepare_store("123".into(), LoginAccount::default()).await;
            host.persist_poll_state(state.clone()).await;
            host.mark_e2ee_conversations(vec!["7".into()]).await;
            host.mark_e2ee_conversations(vec!["8".into(), "7".into()]).await;
        }
        let (host, _rx) = host(tmp.path());
        host.prepare_store("123".into(), LoginAccount::default()).await;
        assert_eq!(host.load_transport_state().await.poll_state, state);
        assert_eq!(host.media_load_persisted_e2ee_threads("123".into()).await, Some(vec!["7".into(), "8".into()]));

        // Another account sees none of it.
        host.prepare_store("456".into(), LoginAccount::default()).await;
        assert_eq!(host.load_transport_state().await.poll_state, PollState::default());
        assert_eq!(host.media_load_persisted_e2ee_threads("456".into()).await, Some(vec![]));
    }

    #[tokio::test]
    async fn an_account_id_cannot_leave_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        for id in ["", "../../evil", "/tmp/evil", "a b"] {
            let (host, mut rx) = host(tmp.path());
            host.prepare_store(id.into(), LoginAccount::default()).await;
            assert!(host.store().is_none(), "{id:?}");
            assert!(matches!(rx.try_recv(), Ok(HostEvent::Card(_))));
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_file_to_forward_keeps_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        let cached = tmp.path().join("ab12.pdf");
        std::fs::write(&cached, "x").unwrap();
        let staged = async |stem: &str, ext: Option<&str>| {
            let from = cached.to_string_lossy().into_owned();
            PathBuf::from(host.media_stage_file(from, stem.into(), ext.map(Into::into)).await.unwrap())
        };
        let (one, two) = (staged("Hóa đơn", Some("xlsx")).await, staged("Hóa đơn", None).await);
        assert_eq!(one.file_name().unwrap(), "Hóa đơn.xlsx");
        assert_eq!(two.file_name().unwrap(), "Hóa đơn.pdf");
        assert_eq!(std::fs::read(&two).unwrap(), b"x");
    }

    #[tokio::test]
    async fn an_encrypted_chat_is_never_sent_in_the_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        assert_eq!(host.media_load_persisted_e2ee_threads("1".into()).await, None);
        host.prepare_store("1".into(), LoginAccount::default()).await;
        assert!(host.send_e2ee_text("7".into(), "xin chào".into(), "1".into(), None, None).await.is_err());
    }

    #[tokio::test]
    async fn a_new_message_is_announced() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let host = Arc::new(LinuxHost::new(tmp.path().join("olaz"), tx).unwrap());
        let transport = ReqwestTransport::with_preferred_languages(Vec::new()).unwrap();
        let client = Arc::new(olaz_net::SessionClient::new(transport, String::new(), String::new()));
        let runtime = tokio::runtime::Handle::current();
        let runner = olaz_core::SessionEffectRunner::new(client, Arc::clone(&host) as _, runtime.clone());
        let slot = runner.shared_store_slot();
        let core = Arc::new(CoreHandle::start(Arc::new(runner), runtime));
        host.attach(slot, Arc::downgrade(&core), Arc::new(Offline));

        let mut message = crate::demo::message("7", "m1", ("7", "Lan"), crate::now_ms(), "Chào!");
        // With a picture at hand the core does not ask the server for one.
        message.sender_avatar = Some("https://example.org/lan.jpg".to_owned());
        host.notify_incoming_messages(vec![message]).await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
        let Ok(Some(HostEvent::Banner(banner))) = event else { panic!("no notification") };
        assert_eq!((banner.conv_id.as_str(), banner.title.as_str(), banner.body.as_str()), ("7", "Lan", "Chào!"));
    }

    #[tokio::test]
    async fn a_call_request_from_the_server_rings_and_can_be_refused() {
        use crate::call::{CallNews, Screen};
        use crate::engine::Event;
        use olaz_call::testing::{ACCOUNT, FakeServer};
        use olaz_call::{CallPhase, EndReason};
        use olaz_call_devices::{CallDevices, V4lCamera};
        use serde_json::json;

        let tmp = tempfile::tempdir().unwrap();
        let (host, _events) = host(tmp.path());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let devices = Arc::new(CallDevices::new(Arc::new(Screen::new(tx).0), V4lCamera));
        let server = FakeServer::new("127.0.0.1:9".parse().unwrap(), None);
        let calls = CallEngine::new(server.signals(1), devices, tokio::runtime::Handle::current());
        host.attach_calls(calls.clone());
        let ask = async |call_id: u32, age_ms: i64| {
            let params = json!({"sessId": "s", "rtpIP": "127.0.0.1:9"}).to_string();
            let data = json!({
                "callId": call_id, "uidFrom": "100000001", "uidN": ACCOUNT[0], "Dname": "Lan", "params": params,
                "ts": crate::now_ms() - age_ms
            });
            let map = data.as_object().unwrap().clone();
            host.voip_control("request".to_owned(), Value::from(data.to_string()), map).await;
        };
        let mut next = async || match rx.recv().await {
            Some(Event::Call(CallNews::Changed(update))) => update,
            _ => panic!("no call"),
        };
        // Left over from before the app was connected.
        ask(6, 90_000).await;
        ask(7, 0).await;
        let update = next().await;
        assert_eq!((update.call_id, update.peer_id.as_str()), (7, ACCOUNT[0]));
        assert!(matches!(update.phase, CallPhase::Incoming { video: false, name, .. } if name == "Lan"));
        calls.hang_up(7);
        let ended = next().await.phase;
        assert!(matches!(ended, CallPhase::Ended(EndReason::HungUp | EndReason::Declined)), "{ended:?}");
    }
}
