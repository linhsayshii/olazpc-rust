//! The Linux side of `olaz_core::runner::Host`: session file, per-account SQLite store and the events the window shows.
//! No GTK here, so it is tested without a display.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use async_trait::async_trait;
use olaz_api::PollState;
use olaz_core::notify::{NotifAuthorization, NotifyBannerPayload};
use olaz_core::runner::{BatchHookOutcome, Host, ParsedEventsHookOutcome, SharedStoreSlot};
use olaz_core::{
    BatchApplyDelta, Command, CoreHandle, LegacyCookie, MobileSyncEvent, PersistedTransportState,
    TypedChatEnvelope,
};
use olaz_net::LoginAccount;
use olaz_store::Store;
use olaz_ws::transport::CursorMap;
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;

/// Preference keys shared with the Mac store, so one `history.sqlite3` reads the same on both.
const POLL_STATE: &str = "pollState";
const WS_CURSORS: &str = "wsQueueCursors";
const E2EE_THREADS: &str = "e2eeThreadsV1";

pub enum HostEvent {
    Banner(NotifyBannerPayload),
    /// A one-line message about an action (the Mac's toast).
    Card(String),
}

pub struct LinuxHost {
    dir: PathBuf,
    events: UnboundedSender<HostEvent>,
    slot: OnceLock<SharedStoreSlot>,
    core: OnceLock<Weak<CoreHandle>>,
    e2ee_threads: Mutex<BTreeSet<String>>,
}

impl LinuxHost {
    pub fn new(dir: PathBuf, events: UnboundedSender<HostEvent>) -> io::Result<Self> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        Ok(Self { dir, events, slot: OnceLock::new(), core: OnceLock::new(), e2ee_threads: Mutex::default() })
    }

    /// Called once, after the runner and the core exist (they need the host first).
    pub fn attach(&self, slot: SharedStoreSlot, core: &Arc<CoreHandle>) {
        let _ = self.slot.set(slot);
        let _ = self.core.set(Arc::downgrade(core));
    }

    fn session_file(&self) -> PathBuf {
        self.dir.join("session.json")
    }

    fn save_session(&self, json: &str) {
        // shortcut: the session is a 0600 file, not sealed as on the Mac; move the key to the Secret Service before a release.
        if let Err(e) = write_private(&self.session_file(), json.as_bytes()) {
            self.card(format!("Không lưu được phiên đăng nhập: {}", e.kind()));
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

/// Writes through a temporary file so a crash never leaves half a session.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[async_trait]
impl Host for LinuxHost {
    async fn load_saved_session(&self) -> Option<String> {
        std::fs::read_to_string(self.session_file()).ok()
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

    async fn prepare_store(&self, user_id: String, _account: LoginAccount) {
        // The id names a folder: refuse anything that could leave `accounts/`.
        if user_id.is_empty() || !user_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            self.card("Mã tài khoản không hợp lệ, không mở được kho tin nhắn.".to_owned());
            return;
        }
        let path = self.dir.join("accounts").join(&user_id).join("history.sqlite3");
        let opened = tokio::task::spawn_blocking(move || {
            let store = Store::open(path)?;
            let threads = store.get_preference_strings(E2EE_THREADS)?;
            Ok::<_, olaz_store::StoreError>((store, threads))
        })
        .await;
        let (store, threads) = match opened {
            Ok(Ok(opened)) => opened,
            Ok(Err(e)) => return self.card(format!("Không mở được kho tin nhắn: {e}")),
            Err(_) => return self.card("Không mở được kho tin nhắn.".to_owned()),
        };
        if let Some(slot) = self.slot.get() {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(Mutex::new(store)));
        }
        let threads: BTreeSet<String> = threads.into_iter().collect();
        self.e2ee_threads.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&threads);
        // The core must know the encrypted chats before the first send, or it would send them in the clear.
        if let Some(core) = self.core.get().and_then(Weak::upgrade).filter(|_| !threads.is_empty()) {
            core.send(Command::SetE2eeThreads(threads));
        }
    }

    async fn start_bootstrap(&self) {}
    async fn offer_first_login_transfer(&self, _force: bool) {}
    async fn reset_domains(&self) {
        self.e2ee_threads.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    async fn persist_session(&self, snapshot_json: String) {
        self.save_session(&snapshot_json);
    }

    async fn clear_session(&self) {
        let _ = std::fs::remove_file(self.session_file());
    }

    async fn mark_expired(&self, snapshot_json: String) {
        self.save_session(&snapshot_json);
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
        // shortcut: 1-1 E2EE messages stay ciphertext and the core shows them locked, until the E2EE manager is in Rust.
        BatchHookOutcome::IngestInCore(payload)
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
        let all = {
            let mut known = self.e2ee_threads.lock().unwrap_or_else(PoisonError::into_inner);
            let before = known.len();
            known.extend(conv_ids);
            if known.len() == before {
                return;
            }
            known.clone()
        };
        if let Some(core) = self.core.get().and_then(Weak::upgrade) {
            core.send(Command::SetE2eeThreads(all.clone()));
        }
        let list: Vec<String> = all.into_iter().collect();
        if let Some(Err(e)) = self.with_store(move |s| s.set_preference_strings(E2EE_THREADS, &list)).await {
            eprintln!("olaz: encrypted chat list not saved: {e}");
        }
    }

    async fn media_load_persisted_e2ee_threads(&self, _my_uid: String) -> Option<Vec<String>> {
        self.with_store(|s| s.get_preference_strings(E2EE_THREADS).ok()).await.flatten()
    }

    async fn mark_read_boundary(&self, conv_id: String, seen_target: Option<olaz_core::SeenTarget>) {
        if let Some(core) = self.core.get().and_then(Weak::upgrade) {
            core.send(Command::MarkConversationRead { id: conv_id, seen_target });
        }
    }

    async fn show_card(&self, _conv_id: Option<String>, text: String) {
        self.card(text);
    }

    async fn notify_banner(&self, banner: NotifyBannerPayload) {
        let _ = self.events.send(HostEvent::Banner(banner));
    }

    async fn request_notif_auth(&self) -> NotifAuthorization {
        // The desktop's notification settings decide; there is no permission to ask for.
        NotifAuthorization::Authorized
    }

    // Phone sync, E2EE signalling and calls are being moved into the core; nothing to do here until then.
    async fn mobile_sync(&self, _events: Vec<MobileSyncEvent>) {}
    async fn e2ee_signal(&self, _cmd: u16, _payload: Map<String, Value>) {}
    async fn e2ee_deliver_reports(&self, _cmd: u16, _payload: Map<String, Value>) {}
    async fn e2ee_connected(&self, _uid: String) {}
    async fn e2ee_disconnected(&self) {}
    async fn voip_control(&self, _act: String, _raw_data: Value, _data: Map<String, Value>) {}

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
        let host = LinuxHost::new(dir.join("olaz"), tx).unwrap();
        host.slot.set(Arc::default()).ok().unwrap();
        (host, rx)
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn session_is_private_and_goes_away_on_logout() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        assert_eq!(host.load_saved_session().await, None);
        host.persist_session("one".into()).await;
        host.mark_expired("two".into()).await;
        assert_eq!(host.load_saved_session().await.as_deref(), Some("two"));
        assert_eq!((mode(&host.session_file()), mode(&host.dir)), (0o600, 0o700));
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
        assert_eq!(host.e2ee_threads.lock().unwrap().len(), 2);

        // Another account sees none of it.
        host.prepare_store("456".into(), LoginAccount::default()).await;
        assert_eq!(host.load_transport_state().await.poll_state, PollState::default());
        assert!(host.e2ee_threads.lock().unwrap().is_empty());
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
    async fn an_encrypted_chat_is_never_sent_in_the_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _rx) = host(tmp.path());
        assert!(host.send_e2ee_text("7".into(), "xin chào".into(), "1".into(), None, None).await.is_err());
    }
}
