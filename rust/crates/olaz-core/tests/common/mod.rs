//! Case format v1 replay engine shared by `tests/cases.rs`, `tests/session_scenarios.rs`, and
//! `tests/transport_scenarios.rs`.
//!
//! Runs the real `olaz_core::CoreHandle` + `SessionEffectRunner<ScriptedTransport>` over the real
//! `olaz_net::SessionClient`, `olaz_api::ZaloApi`, `olaz_ws::WsCore`, and `olaz_crypto`.

#![expect(
    dead_code,
    reason = "shared test helper used selectively by each test binary"
)]

mod media;

use olaz_core::media::{
    FileFetchOutcome, MediaCacheHit, MediaFetchOutcome, MediaKind, OutgoingFileMode,
    OutgoingFileProbe, SharedMediaKind, UploadFileError, UploadedFileResult, UploadedPhotoResult,
    UploadedVideoResult, VideoMetadata, file_download_key,
};
use olaz_core::runner::{BatchHookOutcome, ParsedEventsHookOutcome};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use olaz_api::{PollState, SendMessageResult, ZaloApi};
use olaz_core::actor::{ActorSink, CoreHandle};
use olaz_core::cloud::{
    CloudActionResult, CloudBreakdown, CloudConversation, CloudFetch, CloudItem, CloudItemKind,
    CloudPage, CloudPlan, CloudSettings, CloudSnapshotState,
};
use olaz_core::composer::{ComposerConfirm, ComposerOutcome, MyCardInfo, ReminderComposeInfo};
use olaz_core::conversations::{
    BatchApplyDelta, CachedGroup, CachedProfile, ConvMessageDelta, ConvPreviewOverride,
    ConversationPreview, FriendIdentity, GroupIdentity, IdentityTable, MessagePreviewInput,
    conversation_preview_text_for_input, message_preview_label, to_wire_stored,
};
use olaz_core::effect::{Effect, OpResult};
use olaz_core::forward::{
    ComposerSendOutcome, FileResolutionOutcome, ForwardOutcome, MediaResolutionOutcome,
};
use olaz_core::groups::{GroupAvatarUpload, GroupCreateOutcome, MentionCandidate};
use olaz_core::input::{Command, E2eeQuoteArg, Input, LegacyCookie, SeenTarget, StickerSendError};
use olaz_core::messages::{
    ContactsState, FriendEntry, FriendRequestEntry, GroupEntry, HistoryFreshness, MuteEntry,
    decode_db_stored, to_db_stored,
};
use olaz_core::notify::{
    CardActionOutcomeData, FriendRequestOriginKind, MuteInfo, NotifAuthorization,
    NotifyBannerPayload, PinReminderRef, policy as notification_policy,
};
use olaz_core::pins::{BoardRawTopics, PinnedList, can_pin_message, is_pinned};
use olaz_core::reduce::classify::{MobileSyncEvent, pin_topic_event_conversations};
use olaz_core::runner::{
    EffectRunner, Host, SessionEffectRunner, SharedStoreSlot, WsDriver, WsStartParams,
};
use olaz_core::state::{
    CoreFailKind, CoreState, LoginStep, PersistedTransportState, Phase, SessionSnapshot,
};
use olaz_core::stickers::{
    CardActionOutcome, StickerAnimation, StickerEntry, StickerSource, StickerSuggestSetting,
    StickerTab,
};
use olaz_core::typed_chat::{
    PlainChatParse, TypedChatEnvelope, new_shared_parse, try_parse_plain_chat,
};
use olaz_crypto::{
    decode_aes, decode_foundation_base64, encode_aes, md5_hex, parse_any, parse_secret_key,
};
use olaz_net::http::{DEFAULT_REQUEST_TIMEOUT, RawResponse, RequestSpec, Transport};
use olaz_net::{
    LoginAccount, NetError, NetworkErrorKind, SessionClient, ZaloDomains, ZaloSessionError,
};
use olaz_store::{Store, StoredConversation, StoredMessage};
use olaz_wire::{
    Availability, ChatMessage, DeleteMode, Kind, Mention, MessageMenu, NameLookup, ParsedWireEvent,
    StarMode, Status, TextStyle, WireParseOptions, decode_stored_message, encode_chat_message,
    extract_batch_events, sticker_cdn_url,
};
use olaz_ws::consts::{CMD_AUTHEN, CMD_PING, CMD_PING_ACTIVE, DEFAULT_WS_ENDPOINTS, FRAME_VERSION};
use olaz_ws::frame::encode_frame_json;
use olaz_ws::{
    CloseRequest, CryptoDecryptor, CursorMap, ReconnectPolicy, WsCore, build_socket_url,
    decode_frame,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::AbortHandle;

/// Sentinel wall-clock timestamp used by `ScriptedWsDriver` so `RecordingHost::mute` can mark
/// fallback timestamps (`startTime` and `systemTime` both absent) as `"<volatile>"`.
const FIXED_TEST_NOW_SECS: i64 = 1_700_000_000;

/// Keys replaced with `"<volatile>"` inside outgoing `ws_send` payloads (Case format v1).
const WS_SEND_VOLATILE_KEYS: &[&str] = &["ts", "client_time", "timestamp"];

/// Keys replaced with `"<volatile>"` before canonical request comparison (Case format v1).
pub const VOLATILE_KEYS: &[&str] = &[
    "imei",
    "client_time",
    "ts",
    "t",
    "signkey",
    "zcid",
    "zcid_ext",
    "params",
    "cookie",
    "zpw_sek",
    "computer_name",
];

/// Test-only canonicalization for `FailReason::Core` so `tests/cases.rs` can compare against
/// recordings captured on an English macOS locale without hard-coding Foundation text in
/// production Rust code (see Q1 in approved design).
pub fn render_core_fail_en(kind: &CoreFailKind) -> String {
    match kind {
        CoreFailKind::Network(NetworkErrorKind::Timeout) => {
            "The operation couldn\u{2019}t be completed. (NSURLErrorDomain error -1001.)".to_owned()
        }
        CoreFailKind::Network(NetworkErrorKind::ConnectionLost) => {
            "The operation couldn\u{2019}t be completed. (NSURLErrorDomain error -1005.)".to_owned()
        }
        CoreFailKind::Network(NetworkErrorKind::Connect | NetworkErrorKind::Other) => {
            "The operation couldn\u{2019}t be completed. (NSURLErrorDomain error -1004.)".to_owned()
        }
        CoreFailKind::Session { code, message, url } => ZaloSessionError {
            code: *code,
            message: message.clone(),
            url: url.clone(),
        }
        .to_string(),
        CoreFailKind::Http { status } => format!("Lỗi máy chủ HTTP {status}."),
        CoreFailKind::InvalidJson => "Phản hồi máy chủ không đúng định dạng.".to_owned(),
        CoreFailKind::NotAuthenticated => "Chưa đăng nhập Zalo.".to_owned(),
        CoreFailKind::Crypto(msg) => format!("SQLite step failed: {msg}"),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Case {
    pub format: u32,
    pub domain: String,
    pub name: String,
    #[serde(default)]
    pub slow: bool,
    #[serde(default)]
    pub seed: Seed,
    #[serde(default)]
    pub server: Vec<ServerEntry>,
    #[serde(default)]
    pub steps: Vec<Step>,
    pub expect: Expect,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Seed {
    #[serde(default)]
    pub saved_session: Option<Value>,
    #[serde(default)]
    pub domains: Option<Value>,
    #[serde(default)]
    pub legacy_cookie: Option<Value>,
    #[serde(default)]
    pub prefs: BTreeMap<String, String>,
    #[serde(default)]
    pub poll_state: Option<Value>,
    #[serde(default)]
    pub ws_cursors: Option<Value>,
    #[serde(default)]
    pub suppress: Vec<String>,
    #[serde(default)]
    pub ws_auth: Option<String>,
    #[serde(default)]
    pub contacts: Option<Value>,
    #[serde(default)]
    pub pinned_ids: Option<Vec<String>>,
    #[serde(default)]
    pub archived_ids: Option<Vec<String>>,
    #[serde(default)]
    pub unread_marks: Option<Vec<String>>,
    #[serde(default)]
    pub hidden_ids: Option<Vec<String>>,
    #[serde(default)]
    pub hidden_pin_md5: Option<String>,
    #[serde(default)]
    pub hidden_pin_hash: Option<String>,
    #[serde(default)]
    pub labels_pref: Option<Value>,
    #[serde(default)]
    pub activity_ranks: Option<Value>,
    #[serde(default)]
    pub local_conversations: Option<Vec<Value>>,
    #[serde(default)]
    pub local_messages: Option<Vec<Value>>,
    #[serde(default)]
    pub open_conversation_id: Option<String>,
    // U4-bootstrap
    #[serde(default)]
    pub history_full_refresh_at: Option<String>,
    #[serde(default)]
    pub history_freshness: BTreeMap<String, String>,
    // U5
    #[serde(default)]
    pub next_client_id: Option<i64>,
    #[serde(default)]
    pub e2ee_threads: Vec<String>,
    #[serde(default)]
    pub auto_delete: Option<BTreeMap<String, i64>>,
    #[serde(default)]
    pub host_results: Option<Value>,
    // U9
    #[serde(default)]
    pub blocked_users: Option<Vec<Value>>,
    // U6
    #[serde(default)]
    pub starred_ids: Option<Vec<String>>,
    #[serde(default)]
    pub seen_reaction_event_ids: Option<Vec<String>>,
    // U16
    #[serde(default)]
    pub now_ms: Option<i64>,
    #[serde(default)]
    pub notif_prefs: Option<Value>,
    // U7 + U12 (+ U16 pins)
    #[serde(default)]
    pub cached_group_details: Option<Value>,
    #[serde(default)]
    pub group_member_cache: Option<Value>,
    #[serde(default)]
    pub polls: Option<Value>,
    #[serde(default)]
    pub pins: Option<Value>,
    #[serde(default)]
    pub board_raw_topics: Option<Value>,
    #[serde(default)]
    pub poll_clock: Option<Value>,
    #[serde(default)]
    pub watched_check_ids: Option<Vec<String>>,
    // U13
    #[serde(default)]
    pub recent_stickers: Option<Value>,
    #[serde(default)]
    pub sticker_suggest: Option<bool>,
    #[serde(default)]
    pub composer_confirm: Option<Value>,
    #[serde(default)]
    pub queued_composer_confirms: Option<Vec<Value>>,
    // U15
    #[serde(default)]
    pub cloud_plan: Option<Value>,
    #[serde(default)]
    pub memory_messages: Option<Map<String, Value>>,
    #[serde(default)]
    pub existing_download_files: Vec<String>,
    #[serde(default)]
    pub downloaded_file_paths: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub preseeded_media_cache: Vec<Value>,
    #[serde(default)]
    pub allowed_local_files: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerEntry {
    pub kind: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub repeat: bool,
    #[serde(default)]
    pub hold: bool,
    #[serde(default)]
    pub response: Option<HttpResponseSpec>,
    #[serde(default)]
    pub accept: Option<bool>,
    #[serde(default)]
    pub cmd: Option<u16>,
    #[serde(default)]
    pub sub_cmd: Option<u8>,
    #[serde(default)]
    pub version: Option<u8>,
    #[serde(default)]
    pub encrypt: Option<u8>,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub code: Option<u16>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HttpResponseSpec {
    #[serde(default = "default_status")]
    pub status: u16,
    #[serde(default)]
    pub json: Option<Value>,
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

fn default_status() -> u16 {
    200
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Step {
    Cmd {
        cmd: String,
        #[serde(default)]
        args: Value,
        #[serde(default)]
        now_ms: Option<i64>,
        #[serde(default)]
        rand4: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Await {
        #[serde(rename = "await")]
        predicate: AwaitPredicate,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    AwaitHost {
        await_host: String,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    WsPush {
        ws_push: usize,
    },
    HttpRelease {
        http_release: usize,
    },
    UploadRelease {
        upload_release: usize,
    },
    Snapshot {
        snapshot: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct AwaitPredicate {
    pub phase: String,
    #[serde(default)]
    pub step: Option<String>,
}

impl AwaitPredicate {
    pub fn matches(&self, snap: &SessionSnapshot) -> bool {
        if snap.phase.kind_name() != self.phase {
            return false;
        }
        match (&self.step, &snap.phase) {
            (None, _) => true,
            (Some(expected_step), Phase::Login(login)) => login.step.kind_name() == expected_step,
            (Some(_), _) => false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Expect {
    #[serde(default)]
    pub snapshots: BTreeMap<String, Value>,
    #[serde(rename = "final")]
    pub final_state: Value,
    #[serde(default)]
    pub requests: Vec<Value>,
    #[serde(default)]
    pub host: Vec<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KnownDiff {
    pub domain: String,
    pub name: String,
    pub path: String,
    pub actual: Value,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct CaseRunResult {
    pub snapshots: BTreeMap<String, Value>,
    pub final_state: Value,
    pub requests: Vec<Value>,
    pub host: Vec<Value>,
}

struct ScriptedEntryState {
    spec: ServerEntry,
    consumed: bool,
}

struct ScriptState {
    entries: Vec<ScriptedEntryState>,
    /// True once every remaining unconsumed HTTP entry is a non-repeat `"error": "refused"`.
    /// Matches U1a's fake server stopping its listener: subsequent requests fail with ECONNREFUSED
    /// and are never recorded in `expect.requests`.
    server_down: bool,
}

fn should_stop_server(entries: &[ScriptedEntryState]) -> bool {
    let mut has_remaining = false;
    for entry in entries {
        if entry.spec.kind != "http" || entry.consumed {
            continue;
        }
        has_remaining = true;
        let is_non_repeat_refused = !entry.spec.repeat
            && entry
                .spec
                .response
                .as_ref()
                .and_then(|r| r.error.as_deref())
                == Some("refused");
        if !is_non_repeat_refused {
            return false;
        }
    }
    has_remaining
}

enum ScriptDispatch {
    Refused,
    Matched(Box<ServerEntry>),
    Unscripted,
}

/// Scripted [`Transport`] that plugs directly into `olaz_net::SessionClient`, decrypts incoming
/// `ParamCipher` or session-AES `params`, records canonical Case format v1 requests, and encrypts
/// scripted JSON responses the way Zalo does.
struct HoldGate {
    waiters: VecDeque<oneshot::Sender<()>>,
    credits: usize,
    arrived: usize,
}

pub struct ScriptedTransport {
    state: Mutex<ScriptState>,
    recorded: Arc<Mutex<Vec<Value>>>,
    /// Session AES secret key (kept in sync from seed + `getLoginInfo` responses).
    secret_key: Mutex<Option<Vec<u8>>>,
    hold_gate: Arc<Mutex<HoldGate>>,
    hold_notify: Arc<Notify>,
}

impl ScriptedTransport {
    pub fn new(entries: Vec<ServerEntry>, initial_secret_key: Option<Vec<u8>>) -> Self {
        Self::with_recorded(
            entries,
            initial_secret_key,
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    pub fn with_recorded(
        entries: Vec<ServerEntry>,
        initial_secret_key: Option<Vec<u8>>,
        recorded: Arc<Mutex<Vec<Value>>>,
    ) -> Self {
        let states: Vec<ScriptedEntryState> = entries
            .into_iter()
            .map(|spec| ScriptedEntryState {
                spec,
                consumed: false,
            })
            .collect();
        let server_down = should_stop_server(&states);
        Self {
            state: Mutex::new(ScriptState {
                entries: states,
                server_down,
            }),
            recorded,
            secret_key: Mutex::new(initial_secret_key),
            hold_gate: Arc::new(Mutex::new(HoldGate {
                waiters: VecDeque::new(),
                credits: 0,
                arrived: 0,
            })),
            hold_notify: Arc::new(Notify::new()),
        }
    }

    pub fn release_http(&self, count: usize) {
        let mut gate = self
            .hold_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for _ in 0..count {
            if let Some(tx) = gate.waiters.pop_front() {
                let _ = tx.send(());
            } else {
                gate.credits += 1;
            }
        }
    }

    pub fn held_arrived_count(&self) -> usize {
        self.hold_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arrived
    }

    pub async fn wait_for_held_arrival(&self, target: usize) {
        loop {
            let notified = self.hold_notify.notified();
            if self.held_arrived_count() >= target {
                return;
            }
            notified.await;
        }
    }

    pub fn has_repeat_entries(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .entries
            .iter()
            .any(|e| e.spec.kind == "http" && e.spec.repeat)
    }

    pub fn recorded_count(&self) -> usize {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn recorded_requests_sorted(&self) -> Vec<Value> {
        let mut reqs = self
            .recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        reqs.sort_by(|a, b| {
            let ka = a.get("kind").and_then(Value::as_str).unwrap_or("");
            let kb = b.get("kind").and_then(Value::as_str).unwrap_or("");
            let pa = a.get("path").and_then(Value::as_str).unwrap_or("");
            let pb = b.get("path").and_then(Value::as_str).unwrap_or("");
            let ja = canonical_json_string(a);
            let jb = canonical_json_string(b);
            (ka, pa, ja).cmp(&(kb, pb, jb))
        });
        reqs
    }

    fn update_secret_key_from_response(&self, json: &Value) {
        if let Some(enk) = json
            .get("data")
            .and_then(|d| d.get("zpw_enk"))
            .and_then(Value::as_str)
            && !enk.is_empty()
        {
            let key = parse_secret_key(enk);
            if key.len() == 16 || key.len() == 32 {
                *self
                    .secret_key
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(key);
            }
        }
    }

    fn dispatch_entry(&self, path: &str, method: &str) -> ScriptDispatch {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.server_down {
            return ScriptDispatch::Refused;
        }
        let mut matched_spec: Option<ServerEntry> = None;
        for entry in &mut state.entries {
            if entry.spec.kind != "http" || entry.consumed {
                continue;
            }
            if entry.spec.path != path {
                continue;
            }
            if let Some(expected_method) = entry.spec.method.as_deref()
                && !expected_method.eq_ignore_ascii_case(method)
            {
                continue;
            }
            if !entry.spec.repeat {
                entry.consumed = true;
            }
            matched_spec = Some(entry.spec.clone());
            break;
        }
        if should_stop_server(&state.entries) {
            state.server_down = true;
        }
        match matched_spec {
            Some(spec)
                if spec.response.as_ref().and_then(|r| r.error.as_deref()) == Some("refused") =>
            {
                ScriptDispatch::Refused
            }
            Some(spec) => ScriptDispatch::Matched(Box::new(spec)),
            None => ScriptDispatch::Unscripted,
        }
    }
}

fn derive_param_cipher_key(zcid: &str, zcid_ext: &str) -> Vec<u8> {
    let md5_upper = md5_hex(zcid_ext).to_uppercase();
    let n_even: Vec<char> = md5_upper.chars().step_by(2).collect();
    let a_even: Vec<char> = zcid.chars().step_by(2).collect();
    let a_odd: Vec<char> = zcid.chars().skip(1).step_by(2).collect();
    let key: String = n_even
        .iter()
        .take(8)
        .chain(a_even.iter().take(12))
        .chain(a_odd.iter().rev().take(12))
        .collect();
    key.into_bytes()
}

const VOLATILE_PARAM_KEYS: &[&str] = &["imei", "computer_name", "client_time", "ts"];

fn is_volatile_key(key: &str) -> bool {
    VOLATILE_KEYS.contains(&key)
}

fn scrub_nested_ts(json: &str) -> String {
    let mut parts = json.split("\"ts\":");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str("\"ts\":\"<volatile>\"");
        out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    out
}

fn scrub_volatile_params(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if VOLATILE_PARAM_KEYS.contains(&k.as_str()) {
                    out.insert(k, Value::String("<volatile>".to_owned()));
                } else if let ("param", Value::String(nested)) = (k.as_str(), &v) {
                    // `param` is JSON in a string (`add/removeUnreadMark`).
                    out.insert(k, Value::String(scrub_nested_ts(nested)));
                } else {
                    out.insert(k, v);
                }
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn decrypt_request_params(
    req: &RequestSpec,
    session_key: Option<&[u8]>,
) -> (Value, Option<Vec<u8>>) {
    let param_cipher_key = match (req.query_value("zcid"), req.query_value("zcid_ext")) {
        (Some(zcid), Some(zcid_ext)) => Some(derive_param_cipher_key(zcid, zcid_ext)),
        _ => None,
    };

    let raw_params = req.query_value("params").map(str::to_owned).or_else(|| {
        let body = req.body.as_deref()?;
        let body_str = std::str::from_utf8(body).ok()?;
        url::form_urlencoded::parse(body_str.as_bytes())
            .find(|(k, _)| k == "params")
            .map(|(_, v)| v.into_owned())
    });

    let Some(enc_params) = raw_params else {
        return (Value::Null, param_cipher_key);
    };

    let decrypt_key = param_cipher_key.as_deref().or(session_key);
    let decrypted = decrypt_key
        .and_then(|k| decode_aes(k, &enc_params).ok())
        .and_then(|plain| parse_any(plain.as_bytes()))
        .map(scrub_volatile_params)
        .unwrap_or_else(|| Value::String("<undecryptable>".to_owned()));

    (decrypted, param_cipher_key)
}

fn scrub_ws_send_value(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if WS_SEND_VOLATILE_KEYS.contains(&k.as_str()) {
                    out.insert(k, Value::String("<volatile>".to_owned()));
                } else {
                    out.insert(k, scrub_ws_send_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(scrub_ws_send_value).collect()),
        other => other,
    }
}

fn canonical_http_request(
    req: &RequestSpec,
    session_key: Option<&[u8]>,
    unscripted: bool,
) -> (Value, Option<Vec<u8>>) {
    let is_long_poll_query = req.path() == "/"
        && (req.query_value("zcid").is_none() || req.query_value("zcid_ext").is_none())
        && req.query_value("params").is_some();
    let (params, param_cipher_key) = if is_long_poll_query {
        (Value::Null, None)
    } else {
        decrypt_request_params(req, session_key)
    };

    let mut query_map = BTreeMap::new();
    for (k, v) in &req.query {
        let scrubbed = if k == "params" && is_long_poll_query {
            v.clone()
        } else if is_volatile_key(k) {
            "<volatile>".to_owned()
        } else {
            v.clone()
        };
        query_map.insert(k.clone(), Value::String(scrubbed));
    }
    let query_obj: Map<String, Value> = query_map.into_iter().collect();

    let mut obj = Map::new();
    obj.insert("kind".to_owned(), Value::String("http".to_owned()));
    obj.insert("path".to_owned(), Value::String(req.path()));
    obj.insert(
        "method".to_owned(),
        Value::String(req.method.as_str().to_owned()),
    );
    obj.insert("params".to_owned(), params);
    obj.insert("query".to_owned(), Value::Object(query_obj));
    if unscripted {
        obj.insert("unscripted".to_owned(), Value::Bool(true));
    }
    (Value::Object(obj), param_cipher_key)
}

fn encrypt_response_if_needed(plain: &Value, encrypt_key: Option<&[u8]>) -> Vec<u8> {
    let Some(key) = encrypt_key.filter(|k| k.len() == 16 || k.len() == 32) else {
        return serde_json::to_vec(plain).unwrap_or_default();
    };
    let Some(obj) = plain.as_object() else {
        return serde_json::to_vec(plain).unwrap_or_default();
    };
    if let Some(data_val) = obj.get("data")
        && (data_val.is_object() || data_val.is_array())
        && let Ok(data_json) = serde_json::to_string(data_val)
        && let Ok(enc) = encode_aes(key, &data_json)
    {
        let mut wrapped = obj.clone();
        wrapped.insert("data".to_owned(), Value::String(enc));
        return serde_json::to_vec(&Value::Object(wrapped)).unwrap_or_default();
    }
    serde_json::to_vec(plain).unwrap_or_default()
}

impl Transport for ScriptedTransport {
    fn send(
        &self,
        request: RequestSpec,
    ) -> impl Future<Output = Result<RawResponse, NetError>> + Send {
        let session_key = self
            .secret_key
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let dispatch = self.dispatch_entry(&request.path(), request.method.as_str());

        let mut virtual_rtt = Duration::from_millis(10);
        let mut hold_rx: Option<oneshot::Receiver<()>> = None;
        let result = match dispatch {
            ScriptDispatch::Refused => Err(NetError::network(
                NetworkErrorKind::Other,
                "scripted refused",
            )),
            ScriptDispatch::Unscripted => {
                // The background `WatchServerInfo` refresh is not part of the recorded cases; one that
                // matters is scripted.
                if request.path() != "/api/login/getServerInfo" {
                    let (canonical, _) =
                        canonical_http_request(&request, session_key.as_deref(), true);
                    self.recorded
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(canonical);
                }
                Ok(RawResponse::new(
                    200,
                    br#"{"error_code":0,"data":{}}"#.to_vec(),
                ))
            }
            ScriptDispatch::Matched(entry) => {
                if entry.hold {
                    let mut gate = self
                        .hold_gate
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    gate.arrived += 1;
                    if gate.credits > 0 {
                        gate.credits -= 1;
                    } else {
                        let (tx, rx) = oneshot::channel();
                        gate.waiters.push_back(tx);
                        hold_rx = Some(rx);
                    }
                    drop(gate);
                    self.hold_notify.notify_waiters();
                }
                let (canonical, param_cipher_key) =
                    canonical_http_request(&request, session_key.as_deref(), false);
                let has_params = !canonical.get("params").is_none_or(Value::is_null);
                self.recorded
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(canonical);
                match entry.response {
                    None => Ok(RawResponse::new(
                        200,
                        br#"{"error_code":0,"data":{}}"#.to_vec(),
                    )),
                    Some(resp) => {
                        if let Some(err) = resp.error.as_deref() {
                            match err {
                                "timeout" => {
                                    virtual_rtt =
                                        request.timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT);
                                    Err(NetError::network(
                                        NetworkErrorKind::Timeout,
                                        "scripted timeout",
                                    ))
                                }
                                "reset" => Err(NetError::network(
                                    NetworkErrorKind::ConnectionLost,
                                    "scripted reset",
                                )),
                                _ => Err(NetError::network(
                                    NetworkErrorKind::Other,
                                    "scripted error",
                                )),
                            }
                        } else {
                            let body = if let Some(raw) = resp.raw {
                                raw.into_bytes()
                            } else if let Some(json_val) = resp.json {
                                self.update_secret_key_from_response(&json_val);
                                let resp_key = if param_cipher_key.is_some() {
                                    param_cipher_key.as_deref()
                                } else if has_params {
                                    session_key.as_deref()
                                } else {
                                    None
                                };
                                encrypt_response_if_needed(&json_val, resp_key)
                            } else {
                                Vec::new()
                            };
                            let mut raw_resp = RawResponse::new(resp.status, body);
                            for (k, v) in resp.headers {
                                raw_resp = raw_resp.with_header(&k, &v);
                            }
                            Ok(raw_resp)
                        }
                    }
                }
            }
        };

        async move {
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            tokio::time::sleep(virtual_rtt).await;
            result
        }
    }
}

/// Scripted [`WsDriver`] built directly on `olaz_ws::WsCore`.
///
/// Supports:
/// - `suppress`: if true, `start` is a no-op (no `ws_connect`, no auth, no `e2ee_connected`);
/// - auto-delivery of `cmd == 1` auth reply on connect;
/// - gated delivery of subsequent `ws_frame` / `ws_close` entries via [`Self::push`];
/// - recording of `ws_connect` and outgoing `ws_send` frames (excluding pings cmd 2/4);
/// - strict event-before-cursors ordering per frame.
pub struct ScriptedWsDriver {
    suppress: bool,
    ws_auth_manual: bool,
    recorded: Arc<Mutex<Vec<Value>>>,
    ws_connects: Arc<Mutex<VecDeque<ServerEntry>>>,
    ws_events: Arc<Mutex<VecDeque<ServerEntry>>>,
    state: Arc<Mutex<ScriptedWsState>>,
}

struct ScriptedWsState {
    push_tx: Option<mpsc::UnboundedSender<usize>>,
    task_abort: Option<AbortHandle>,
    core: Arc<Mutex<WsCore>>,
    fixed_now_secs: i64,
}

impl ScriptedWsDriver {
    pub fn new(entries: &[ServerEntry], recorded: Arc<Mutex<Vec<Value>>>, suppress: bool) -> Self {
        Self::with_auth_mode(entries, recorded, suppress, false)
    }

    pub fn with_auth_mode(
        entries: &[ServerEntry],
        recorded: Arc<Mutex<Vec<Value>>>,
        suppress: bool,
        ws_auth_manual: bool,
    ) -> Self {
        let mut ws_connects = VecDeque::new();
        let mut ws_events = VecDeque::new();
        for e in entries {
            match e.kind.as_str() {
                "ws" => ws_connects.push_back(e.clone()),
                "ws_frame" | "ws_close" => ws_events.push_back(e.clone()),
                _ => {}
            }
        }
        Self {
            suppress,
            ws_auth_manual,
            recorded,
            ws_connects: Arc::new(Mutex::new(ws_connects)),
            ws_events: Arc::new(Mutex::new(ws_events)),
            state: Arc::new(Mutex::new(ScriptedWsState {
                push_tx: None,
                task_abort: None,
                core: Arc::new(Mutex::new(WsCore::new())),
                fixed_now_secs: FIXED_TEST_NOW_SECS,
            })),
        }
    }

    /// Releases the next `count` scripted `ws_frame` / `ws_close` entries to the active session.
    pub fn push(&self, count: usize) {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = &st.push_tx {
            let _ = tx.send(count);
        }
    }

    /// Injects an ad-hoc `ws_frame` / `ws_close` directly into the queue and pushes it.
    pub fn enqueue_and_push(&self, entry: ServerEntry) {
        self.ws_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(entry);
        self.push(1);
    }
}

fn encode_scripted_ws_frame(entry: &ServerEntry) -> Vec<u8> {
    let cmd = entry.cmd.unwrap_or(0);
    let sub_cmd = entry.sub_cmd.unwrap_or(1);
    let version = entry.version.unwrap_or(FRAME_VERSION);
    let encrypt = entry.encrypt.unwrap_or(0);
    let payload_val = entry.payload.clone().unwrap_or_else(|| json!({}));

    if encrypt > 0 {
        let mut map = payload_val.as_object().cloned().unwrap_or_default();
        map.entry("encrypt".to_owned())
            .or_insert_with(|| Value::from(encrypt));
        if let Some(key) = &entry.key {
            map.insert("key".to_owned(), Value::String(key.clone()));
        }
        return encode_frame_json(cmd, sub_cmd, version, Some(&map));
    }

    // Wrap plain payload in `{"encrypt": 0, "data": "<json>"}` so `WsCore::handle_binary_frame`
    // and `WsCore::handle_auth` both recover the exact payload map losslessly.
    let mut envelope = Map::new();
    envelope.insert("encrypt".to_owned(), Value::from(0u8));
    if let Some(key) = &entry.key {
        envelope.insert("key".to_owned(), Value::String(key.clone()));
    }
    let data_str = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_owned());
    envelope.insert("data".to_owned(), Value::String(data_str));
    encode_frame_json(cmd, sub_cmd, version, Some(&envelope))
}

fn record_ws_connect(recorded: &Arc<Mutex<Vec<Value>>>, endpoint: &str) {
    let full = build_socket_url(endpoint, 0);
    let parsed = url::Url::parse(&full).ok();
    let path = parsed
        .as_ref()
        .map_or_else(|| "/".to_owned(), |u| u.path().to_owned());
    let mut query_map = BTreeMap::new();
    if let Some(u) = &parsed {
        for (k, v) in u.query_pairs() {
            let scrubbed = if is_volatile_key(&k) {
                "<volatile>".to_owned()
            } else {
                v.into_owned()
            };
            query_map.insert(k.into_owned(), Value::String(scrubbed));
        }
    }
    let query_obj: Map<String, Value> = query_map.into_iter().collect();
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(json!({
            "kind": "ws_connect",
            "path": path,
            "query": Value::Object(query_obj),
        }));
}

fn record_ws_send_bytes(recorded: &Arc<Mutex<Vec<Value>>>, raw: &[u8]) {
    let Ok(frame) = decode_frame(raw) else {
        return;
    };
    if frame.cmd == CMD_PING || frame.cmd == CMD_PING_ACTIVE {
        return;
    }
    let payload = scrub_ws_send_value(Value::Object(frame.envelope));
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(json!({
            "kind": "ws_send",
            "cmd": frame.cmd,
            "sub_cmd": frame.sub_cmd,
            "payload": payload,
        }));
}

fn deliver_frame_to_core(
    core: &Arc<Mutex<WsCore>>,
    recorded: &Arc<Mutex<Vec<Value>>>,
    parse_state: &olaz_core::typed_chat::SharedParse,
    sink: &ActorSink,
    ws_gen: u64,
    now_unix_secs: i64,
    entry: &ServerEntry,
) -> Option<CloseRequest> {
    let bytes = encode_scripted_ws_frame(entry);
    let (prev_authed, now_authed, out) = {
        let mut guard = core.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = guard.is_authed();
        let outcome = guard.handle_binary_frame(&bytes, &CryptoDecryptor);
        let now = guard.is_authed();
        (prev, now, outcome)
    };
    for send in &out.sends {
        record_ws_send_bytes(recorded, send);
    }
    if prev_authed != now_authed {
        sink.send(Input::WsAuthChanged {
            ws_gen,
            authed: now_authed,
        });
    }
    // Deliver event strictly before cursors_changed (Claude's U2 ordering rule).
    if let Some(ev) = out.event {
        match try_parse_plain_chat(ev.cmd, &ev.payload, parse_state) {
            PlainChatParse::Empty => {}
            PlainChatParse::Typed(envelope) => {
                sink.send(Input::WsTypedChat {
                    ws_gen,
                    cmd: ev.cmd,
                    envelope,
                });
            }
            PlainChatParse::NotPlain => {
                sink.send(Input::WsEvent {
                    ws_gen,
                    cmd: ev.cmd,
                    payload: ev.payload,
                    now_unix_secs,
                });
            }
        }
    }
    if let Some(cursors) = out.cursors_changed {
        sink.send(Input::WsCursorsChanged { ws_gen, cursors });
    }
    out.close
}

#[async_trait]
impl WsDriver for ScriptedWsDriver {
    fn start(&self, params: WsStartParams, sink: ActorSink, runtime: &Handle) {
        if self.suppress {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = st.task_abort.take() {
            old.abort();
        }
        let core = Arc::new(Mutex::new(WsCore::new()));
        core.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cursors
            .seed(&params.seed_cursors);
        st.core = Arc::clone(&core);

        let (push_tx, mut push_rx) = mpsc::unbounded_channel::<usize>();
        st.push_tx = Some(push_tx);
        let now_unix_secs = st.fixed_now_secs;

        let endpoints: Vec<String> = if params.endpoints.is_empty() {
            DEFAULT_WS_ENDPOINTS
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        } else {
            params.endpoints
        };
        let ws_gen = params.ws_gen;
        let recorded = Arc::clone(&self.recorded);
        let ws_connects = Arc::clone(&self.ws_connects);
        let ws_events = Arc::clone(&self.ws_events);
        let ws_auth_manual = self.ws_auth_manual;
        let parse_state = new_shared_parse(params.my_uid, params.self_conv_id);

        let handle = runtime
            .spawn(async move {
                let mut policy = ReconnectPolicy::new(endpoints.len());
                while let Some(idx) = policy.current_endpoint() {
                    let endpoint = &endpoints[idx];
                    let accept = {
                        let mut connects =
                            ws_connects.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(front) = connects.front() {
                            let acc = front.accept.unwrap_or(true);
                            if !front.repeat {
                                connects.pop_front();
                            }
                            acc
                        } else {
                            true
                        }
                    };
                    record_ws_connect(&recorded, endpoint);
                    if !accept {
                        let delay = policy.on_session_ended(Duration::from_secs(0));
                        tokio::time::sleep(delay).await;
                        continue;
                    }

                    core.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .on_connect();

                    // Auto-deliver an immediate `cmd == 1` auth reply on connect unless ws_auth is manual.
                    let auth_entry = if ws_auth_manual {
                        None
                    } else {
                        let mut evs = ws_events.lock().unwrap_or_else(PoisonError::into_inner);
                        if evs
                            .front()
                            .is_some_and(|e| e.kind == "ws_frame" && e.cmd == Some(CMD_AUTHEN))
                        {
                            evs.pop_front()
                        } else {
                            None
                        }
                    };
                    if let Some(entry) = auth_entry
                        && deliver_frame_to_core(
                            &core,
                            &recorded,
                            &parse_state,
                            &sink,
                            ws_gen,
                            now_unix_secs,
                            &entry,
                        )
                        .is_some()
                    {
                        let was_authed = {
                            let mut c = core.lock().unwrap_or_else(PoisonError::into_inner);
                            let was = c.is_authed();
                            let _ = c.on_disconnect();
                            was
                        };
                        if was_authed {
                            sink.send(Input::WsAuthChanged {
                                ws_gen,
                                authed: false,
                            });
                        }
                        let delay = policy.on_session_ended(Duration::from_secs(0));
                        tokio::time::sleep(delay).await;
                        continue;
                    }

                    // Wait for explicit `ws_push` steps for all subsequent frames/closes.
                    let mut reconnect = false;
                    while let Some(count) = push_rx.recv().await {
                        for _ in 0..count {
                            let next = ws_events
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .pop_front();
                            let Some(entry) = next else {
                                break;
                            };
                            if entry.kind == "ws_close" {
                                let was_authed = {
                                    let mut c = core.lock().unwrap_or_else(PoisonError::into_inner);
                                    let was = c.is_authed();
                                    let _ = c.on_disconnect();
                                    was
                                };
                                if was_authed {
                                    sink.send(Input::WsAuthChanged {
                                        ws_gen,
                                        authed: false,
                                    });
                                }
                                reconnect = true;
                                break;
                            }
                            if deliver_frame_to_core(
                                &core,
                                &recorded,
                                &parse_state,
                                &sink,
                                ws_gen,
                                now_unix_secs,
                                &entry,
                            )
                            .is_some()
                            {
                                let was_authed = {
                                    let mut c = core.lock().unwrap_or_else(PoisonError::into_inner);
                                    let was = c.is_authed();
                                    let _ = c.on_disconnect();
                                    was
                                };
                                if was_authed {
                                    sink.send(Input::WsAuthChanged {
                                        ws_gen,
                                        authed: false,
                                    });
                                }
                                reconnect = true;
                                break;
                            }
                        }
                        if reconnect {
                            break;
                        }
                    }

                    if !reconnect {
                        break;
                    }
                    let delay = policy.on_session_ended(Duration::from_secs(0));
                    tokio::time::sleep(delay).await;
                }
            })
            .abort_handle();

        st.task_abort = Some(handle);
    }

    fn stop(&self, reset_cursors: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = st.task_abort.take() {
            old.abort();
        }
        st.push_tx = None;
        let _ = st
            .core
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop(reset_cursors);
    }

    fn reconnect(&self) {}

    fn record_file_done(&self, file_id: String, url: String) {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = st
            .core
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .record(&file_id, &url);
    }

    async fn send_frame(&self, cmd: u16, sub_cmd: u8, payload_json: Option<Vec<u8>>) -> bool {
        self.send_frame_versioned(cmd, sub_cmd, FRAME_VERSION, payload_json)
            .await
    }

    async fn send_frame_versioned(
        &self,
        cmd: u16,
        sub_cmd: u8,
        version: u8,
        payload_json: Option<Vec<u8>>,
    ) -> bool {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let core = st.core.lock().unwrap_or_else(PoisonError::into_inner);
        if !core.is_authed() {
            return false;
        }
        let raw = olaz_ws::encode_frame(cmd, sub_cmd, version, payload_json.as_deref());
        record_ws_send_bytes(&self.recorded, &raw);
        true
    }

    async fn send_request(
        &self,
        cmd: u16,
        sub_cmd: u8,
        version: u8,
        req_id: Option<String>,
        inner_data: Map<String, Value>,
        _timeout: Duration,
    ) -> Option<Map<String, Value>> {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut core = st.core.lock().unwrap_or_else(PoisonError::into_inner);
        let prep = core.prepare_request(cmd, sub_cmd, version, req_id.as_deref(), &inner_data)?;
        record_ws_send_bytes(&self.recorded, &prep.frame);
        None
    }

    async fn wait_for_file_done(&self, file_id: String, _timeout: Duration) -> Option<String> {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut core = st.core.lock().unwrap_or_else(PoisonError::into_inner);
        match core.wait_for_file_done(&file_id) {
            olaz_ws::FileWait::Ready(url) => Some(url),
            olaz_ws::FileWait::Pending(_) | olaz_ws::FileWait::Invalid => None,
        }
    }

    async fn is_authed(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let core = Arc::clone(&st.core);
        drop(st);
        let guard = core.lock().unwrap_or_else(PoisonError::into_inner);
        guard.is_authed()
    }

    async fn current_cursors(&self) -> CursorMap {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let core = Arc::clone(&st.core);
        drop(st);
        let guard = core.lock().unwrap_or_else(PoisonError::into_inner);
        guard.cursors.current()
    }

    async fn seed_cursors(&self, cursors: CursorMap) {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.core
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cursors
            .seed(&cursors);
    }
}

/// Fake [`Host`] that answers `load_saved_session` / `load_legacy_cookie` / `load_transport_state`
/// from the case `seed` and records every traced domain activity in Case format v1 `host` order.
#[derive(Debug, Clone, Default)]
struct HostSelfProfile {
    user_id: String,
    display_name: String,
    avatar: String,
    self_conv_id: Option<String>,
}

#[derive(Default)]
struct VirtualConfirmClockInner {
    now_ms: u64,
    waiters: Vec<(u64, oneshot::Sender<()>)>,
}

#[derive(Default)]
struct VirtualConfirmClock {
    inner: Mutex<VirtualConfirmClockInner>,
}

impl VirtualConfirmClock {
    async fn sleep(&self, delay: Duration) {
        let delta = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
        if delta == 0 {
            return;
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let deadline = inner.now_ms.saturating_add(delta);
            inner.waiters.push((deadline, tx));
        }
        let _ = rx.await;
    }

    fn advance(&self, delta_ms: u64) {
        let mut to_wake = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.now_ms = inner.now_ms.saturating_add(delta_ms);
            let now = inner.now_ms;
            let mut remaining = Vec::new();
            for (deadline, tx) in inner.waiters.drain(..) {
                if deadline <= now {
                    to_wake.push(tx);
                } else {
                    remaining.push((deadline, tx));
                }
            }
            inner.waiters = remaining;
        }
        for tx in to_wake {
            let _ = tx.send(());
        }
    }
}

pub struct RecordingHost {
    saved_session: Option<String>,
    legacy_cookie: Option<LegacyCookie>,
    transport_state: PersistedTransportState,
    self_profile: Mutex<Option<HostSelfProfile>>,
    calls: Mutex<Vec<Value>>,
    notify: Notify,
    is_u3: bool,
    is_u4: bool,
    is_u6: bool,
    is_u16: bool,
    is_u7: bool,
    is_u12: bool,
    is_u13: bool,
    is_u15: bool,
    data_dir: Option<PathBuf>,
    core_handle: Mutex<Option<Arc<CoreHandle>>>,
    session_client: Mutex<Option<Arc<SessionClient<ArcTransport>>>>,
    virtual_now_ms: Mutex<i64>,
    /// U15: the step clock for per-file media timestamps (Swift `nowMs()` is fixed per step).
    media_now_ms: Mutex<i64>,
    virtual_poll_timers: Mutex<Vec<(String, u64, i64)>>,
    shared_store_slot: Mutex<Option<SharedStoreSlot>>,
    store: Mutex<Option<Arc<Mutex<Store>>>>,
    e2ee_send_results: Mutex<VecDeque<Result<SendMessageResult, String>>>,
    notif_auth_results: Mutex<VecDeque<NotifAuthorization>>,
    banners: Mutex<Vec<NotifyBannerPayload>>,
    current_now_ms: Mutex<i64>,
    client_slot: Mutex<Option<Arc<SessionClient<ArcTransport>>>>,
    core_slot: Mutex<Option<Arc<CoreHandle>>>,
    resolve_media_results: Mutex<VecDeque<MediaResolutionOutcome>>,
    resolve_file_results: Mutex<VecDeque<FileResolutionOutcome>>,
    has_fetch_media_data_hook: bool,
    fetch_media_data_results: Mutex<VecDeque<bool>>,
    send_media_results: Mutex<VecDeque<ComposerSendOutcome>>,
    send_files_results: Mutex<VecDeque<ComposerSendOutcome>>,
    fwd_photo_counter: Mutex<usize>,
    e2ee_sticker_results: Mutex<VecDeque<Result<SendMessageResult, StickerSendError>>>,
    e2ee_contact_card_results: Mutex<VecDeque<Result<SendMessageResult, String>>>,
    confirm_clock: VirtualConfirmClock,
    messages: Mutex<HashMap<String, Vec<ChatMessage>>>,
    open_conversation_id: Mutex<Option<String>>,
    identities: Mutex<IdentityTable>,
    media: Mutex<media::MediaTestState>,
}

impl RecordingHost {
    pub fn from_seed(seed: &Seed) -> Self {
        Self::from_seed_with_u3(seed, false, None)
    }

    pub fn from_seed_with_u3(seed: &Seed, is_u3: bool, data_dir: Option<PathBuf>) -> Self {
        Self::from_seed_with_modes(seed, is_u3, false, data_dir)
    }

    pub fn from_seed_with_modes(
        seed: &Seed,
        is_u3: bool,
        is_u4: bool,
        data_dir: Option<PathBuf>,
    ) -> Self {
        Self::from_seed_with_all_modes(seed, is_u3, is_u4, false, false, false, data_dir)
    }

    pub fn from_seed_with_all_modes(
        seed: &Seed,
        is_u3: bool,
        is_u4: bool,
        is_u6: bool,
        is_u7: bool,
        is_u16: bool,
        data_dir: Option<PathBuf>,
    ) -> Self {
        Self::from_seed_with_u13_modes(seed, is_u3, is_u4, is_u6, is_u7, false, is_u16, data_dir)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_seed_with_u13_modes(
        seed: &Seed,
        is_u3: bool,
        is_u4: bool,
        is_u6: bool,
        is_u7: bool,
        is_u13: bool,
        is_u16: bool,
        data_dir: Option<PathBuf>,
    ) -> Self {
        let saved_session = seed
            .saved_session
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let legacy_cookie = parse_legacy_cookie_seed(seed.legacy_cookie.as_ref());
        let poll_state = seed
            .poll_state
            .as_ref()
            .and_then(|v| serde_json::from_value::<PollState>(v.clone()).ok())
            .unwrap_or_default();
        let ws_cursors = seed
            .ws_cursors
            .as_ref()
            .and_then(|v| serde_json::from_value::<CursorMap>(v.clone()).ok())
            .unwrap_or_default();
        let self_profile = seed.saved_session.as_ref().and_then(|saved| {
            let acc = saved.get("plainAccount")?;
            let user_id = acc.get("userId").and_then(Value::as_str)?.to_owned();
            if user_id.is_empty() {
                return None;
            }
            let display_name = acc
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let avatar = acc
                .get("avatar")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let send2me = acc
                .get("send2MeId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| Some(user_id.clone()));
            Some(HostSelfProfile {
                user_id,
                display_name,
                avatar,
                self_conv_id: send2me,
            })
        });
        let mut identities = IdentityTable::default();
        if let Some(contacts) = &seed.contacts {
            apply_contacts_json(contacts, &mut identities);
        }
        let open_conv = seed
            .open_conversation_id
            .clone()
            .filter(|id| !id.is_empty());
        let mut e2ee_send_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("send_e2ee_text"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(err_obj) = item.get("error").and_then(Value::as_object) {
                    let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(500);
                    let msg = err_obj
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("E2EE error");
                    let url = err_obj.get("url").and_then(Value::as_str).unwrap_or("");
                    let formatted = if url.is_empty() {
                        format!("Zalo error {code}: {msg}")
                    } else {
                        format!("Zalo error {code}: {msg} ({url})")
                    };
                    e2ee_send_results.push_back(Err(formatted));
                } else {
                    let msg_id = item
                        .get("msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let cli_msg_id = item
                        .get("cli_msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let ts_ms = item.get("ts_ms").and_then(Value::as_i64).unwrap_or(0);
                    e2ee_send_results.push_back(Ok(SendMessageResult {
                        msg_id,
                        cli_msg_id,
                        ts_ms,
                    }));
                }
            }
        }
        let mut notif_auth_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("request_notif_auth"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let raw = item.as_str().unwrap_or("authorized");
                notif_auth_results.push_back(
                    NotifAuthorization::from_raw(raw).unwrap_or(NotifAuthorization::Authorized),
                );
            }
        }
        let mut e2ee_sticker_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("send_e2ee_sticker"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if item.as_str() == Some("e2ee_failed")
                    || item.get("status").and_then(Value::as_str) == Some("e2ee_failed")
                {
                    e2ee_sticker_results.push_back(Err(StickerSendError::E2eeFailed));
                } else if let Some(err_obj) = item.get("error").and_then(Value::as_object) {
                    let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(500);
                    let msg = err_obj
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("E2EE error");
                    let url = err_obj
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("/api/e2ee/pc/message/sticker");
                    let formatted = if url.is_empty() {
                        format!("Zalo error {code}: {msg}")
                    } else {
                        format!("Zalo error {code}: {msg} ({url})")
                    };
                    e2ee_sticker_results.push_back(Err(StickerSendError::Api(formatted)));
                } else if let Some(err_str) = item.get("error").and_then(Value::as_str) {
                    e2ee_sticker_results.push_back(Err(StickerSendError::Api(format!(
                        "Zalo error 500: {err_str} (/api/e2ee/pc/message/sticker)"
                    ))));
                } else {
                    let msg_id = item
                        .get("msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let cli_msg_id = item
                        .get("cli_msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let ts_ms = item.get("ts_ms").and_then(Value::as_i64).unwrap_or(0);
                    e2ee_sticker_results.push_back(Ok(SendMessageResult {
                        msg_id,
                        cli_msg_id,
                        ts_ms,
                    }));
                }
            }
        }
        let mut e2ee_contact_card_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("send_e2ee_contact_card"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if item.as_str() == Some("e2ee_failed")
                    || item.get("status").and_then(Value::as_str) == Some("e2ee_failed")
                {
                    e2ee_contact_card_results.push_back(Err("e2ee_failed".to_owned()));
                } else if let Some(err_obj) = item.get("error").and_then(Value::as_object) {
                    let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(500);
                    let msg = err_obj
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("E2EE error");
                    let url = err_obj
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("/api/e2ee/pc/message/forward");
                    let formatted = if url.is_empty() {
                        format!("Zalo error {code}: {msg}")
                    } else {
                        format!("Zalo error {code}: {msg} ({url})")
                    };
                    e2ee_contact_card_results.push_back(Err(formatted));
                } else if let Some(err_str) = item.get("error").and_then(Value::as_str) {
                    e2ee_contact_card_results.push_back(Err(err_str.to_owned()));
                } else {
                    let msg_id = item
                        .get("msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let cli_msg_id = item
                        .get("cli_msg_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let ts_ms = item.get("ts_ms").and_then(Value::as_i64).unwrap_or(0);
                    e2ee_contact_card_results.push_back(Ok(SendMessageResult {
                        msg_id,
                        cli_msg_id,
                        ts_ms,
                    }));
                }
            }
        }
        let mut resolve_media_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("resolve_media"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let outcome = match item
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("unavailable")
                {
                    "file" | "ok" => match item.get("path").and_then(Value::as_str) {
                        Some(path) if path.starts_with('/') => {
                            MediaResolutionOutcome::File(path.to_owned())
                        }
                        _ => MediaResolutionOutcome::Unavailable,
                    },
                    "expired" => MediaResolutionOutcome::Expired,
                    "unsupported" => MediaResolutionOutcome::Unsupported,
                    _ => MediaResolutionOutcome::Unavailable,
                };
                resolve_media_results.push_back(outcome);
            }
        }
        let mut resolve_file_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("resolve_file"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let outcome = match item
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                {
                    "ready" => match item.get("path").and_then(Value::as_str) {
                        Some(path) if !path.is_empty() => {
                            FileResolutionOutcome::Ready(path.to_owned())
                        }
                        _ => FileResolutionOutcome::Failed("Missing staged path".to_owned()),
                    },
                    "expired" => FileResolutionOutcome::Expired,
                    _ => FileResolutionOutcome::Failed(
                        item.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Không tải được tệp.")
                            .to_owned(),
                    ),
                };
                resolve_file_results.push_back(outcome);
            }
        }
        let has_fetch_media_data_hook = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("fetch_media_data"))
            .is_some();
        let mut fetch_media_data_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("fetch_media_data"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let has_data = item.get("data_utf8").and_then(Value::as_str).is_some()
                    || item.get("ok").and_then(Value::as_bool) == Some(true);
                fetch_media_data_results.push_back(has_data);
            }
        }
        let parse_composer = |item: &Value| -> ComposerSendOutcome {
            match item
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("failed")
            {
                "done" => ComposerSendOutcome::Done,
                "cancelled" => ComposerSendOutcome::Cancelled,
                "pending" => ComposerSendOutcome::Pending(
                    item.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("Đang chờ...")
                        .to_owned(),
                ),
                _ => ComposerSendOutcome::Failed(
                    item.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("Có lỗi khi gửi tệp")
                        .to_owned(),
                ),
            }
        };
        let mut send_media_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("send_media"))
            .and_then(Value::as_array)
        {
            for item in arr {
                send_media_results.push_back(parse_composer(item));
            }
        }
        let mut send_files_results = VecDeque::new();
        if let Some(arr) = seed
            .host_results
            .as_ref()
            .and_then(|hr| hr.get("send_files"))
            .and_then(Value::as_array)
        {
            for item in arr {
                send_files_results.push_back(parse_composer(item));
            }
        }
        Self {
            saved_session,
            legacy_cookie,
            transport_state: PersistedTransportState {
                poll_state,
                ws_cursors,
            },
            self_profile: Mutex::new(self_profile),
            calls: Mutex::new(Vec::new()),
            notify: Notify::new(),
            is_u3,
            is_u4,
            is_u6,
            is_u16,
            is_u7,
            is_u12: false,
            is_u13,
            is_u15: false,
            data_dir,
            core_handle: Mutex::new(None),
            session_client: Mutex::new(None),
            virtual_now_ms: Mutex::new(1_700_000_000_000),
            media_now_ms: Mutex::new(1_700_000_000_000),
            virtual_poll_timers: Mutex::new(Vec::new()),
            shared_store_slot: Mutex::new(None),
            store: Mutex::new(None),
            e2ee_send_results: Mutex::new(e2ee_send_results),
            notif_auth_results: Mutex::new(notif_auth_results),
            banners: Mutex::new(Vec::new()),
            current_now_ms: Mutex::new(seed.now_ms.unwrap_or(1_700_000_000_000)),
            client_slot: Mutex::new(None),
            core_slot: Mutex::new(None),
            resolve_media_results: Mutex::new(resolve_media_results),
            resolve_file_results: Mutex::new(resolve_file_results),
            has_fetch_media_data_hook,
            fetch_media_data_results: Mutex::new(fetch_media_data_results),
            send_media_results: Mutex::new(send_media_results),
            send_files_results: Mutex::new(send_files_results),
            fwd_photo_counter: Mutex::new(0),
            e2ee_sticker_results: Mutex::new(e2ee_sticker_results),
            e2ee_contact_card_results: Mutex::new(e2ee_contact_card_results),
            confirm_clock: VirtualConfirmClock::default(),
            messages: Mutex::new(HashMap::new()),
            open_conversation_id: Mutex::new(open_conv),
            identities: Mutex::new(identities),
            media: Mutex::new(media::MediaTestState::from_seed(
                seed.host_results.as_ref(),
                &seed.existing_download_files,
                &seed.preseeded_media_cache,
                &seed.allowed_local_files,
            )),
        }
    }

    pub fn register_media_step_files(&self, files: &[Value]) -> Vec<String> {
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .register_step_files(files)
    }

    pub fn release_media_uploads(&self, count: usize) {
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release_uploads(count);
    }

    fn bind_u16_handles(&self, client: Arc<SessionClient<ArcTransport>>, core: Arc<CoreHandle>) {
        *self
            .client_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(client);
        *self
            .core_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(core);
    }

    pub fn set_current_now_ms(&self, ms: i64) {
        *self
            .current_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = ms;
    }

    pub fn current_now_ms(&self) -> i64 {
        *self
            .current_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn banners(&self) -> Vec<NotifyBannerPayload> {
        self.banners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn advance_confirm_ms(&self, delta_ms: u64) {
        self.confirm_clock.advance(delta_ms);
    }

    pub fn bind_store_slot(&self, slot: SharedStoreSlot) {
        *self
            .shared_store_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(slot);
    }

    pub fn attach_core_handle(&self, core: Arc<CoreHandle>) {
        *self
            .core_handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(core);
    }

    pub fn attached_store(&self) -> Option<Arc<Mutex<Store>>> {
        self.store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn enable_u12_virtual_clock(mut self) -> Self {
        self.is_u12 = true;
        self
    }

    pub fn enable_u15(mut self) -> Self {
        self.is_u15 = true;
        self
    }

    pub fn bind_core(&self, core: Arc<CoreHandle>) {
        *self
            .core_handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(core);
    }

    fn bind_client(&self, client: Arc<SessionClient<ArcTransport>>) {
        *self
            .session_client
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(client);
    }

    pub fn virtual_now_ms(&self) -> i64 {
        *self
            .virtual_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_media_now_ms(&self, now_ms: i64) {
        *self
            .media_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = now_ms;
    }

    pub fn set_virtual_now_ms(&self, now_ms: i64) {
        *self
            .virtual_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = now_ms;
    }

    pub fn advance_virtual_clock(&self, ms: i64) -> (i64, Vec<(String, u64)>) {
        let now_after = {
            let mut now = self
                .virtual_now_ms
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *now += ms;
            *now
        };
        let mut timers = self
            .virtual_poll_timers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut ready = Vec::new();
        let mut kept = Vec::new();
        for (poll_id, seq, fire_at_ms) in timers.drain(..) {
            if fire_at_ms <= now_after {
                ready.push((poll_id, seq));
            } else {
                kept.push((poll_id, seq, fire_at_ms));
            }
        }
        *timers = kept;
        (now_after, ready)
    }

    pub fn clear_virtual_poll_timers(&self) {
        self.virtual_poll_timers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn set_open_conversation(&self, id: Option<String>) {
        *self
            .open_conversation_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = id;
    }

    pub fn update_contacts(&self, contacts: &Value) -> IdentityTable {
        let mut guard = self
            .identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        apply_contacts_json(contacts, &mut guard);
        guard.clone()
    }

    pub fn current_identities(&self) -> IdentityTable {
        self.identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn remove_messages(&self, conv_id: &str) {
        self.messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(conv_id);
    }

    pub fn last_message_id(&self, conv_id: &str) -> String {
        self.messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(conv_id)
            .and_then(|list| list.last())
            .map(|m| m.id.clone())
            .unwrap_or_default()
    }

    pub fn seen_target_for(&self, conv_id: &str) -> Option<SeenTarget> {
        let msgs = self.messages.lock().unwrap_or_else(PoisonError::into_inner);
        let list = msgs.get(conv_id)?;
        let last = list.iter().rev().find(|m| !m.is_mine)?;
        Some(SeenTarget {
            conv_id: conv_id.to_owned(),
            msg_id: last.id.clone(),
            cli_msg_id: last.client_id.clone(),
            sender_id: last.sender_id.clone(),
            ..SeenTarget::default()
        })
    }

    fn lookup_person(&self, uid: &str) -> Option<NameLookup> {
        let ids = self
            .identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = ids.friends.iter().find(|f| f.id == uid) {
            return Some(NameLookup {
                name: f.name.clone(),
                avatar: f.avatar.clone().unwrap_or_default(),
            });
        }
        if let Some(alias) = ids.aliases.get(uid)
            && !alias.is_empty()
        {
            let avt = ids
                .cached_profiles
                .get(uid)
                .map(|p| p.avatar.clone())
                .unwrap_or_default();
            return Some(NameLookup {
                name: alias.clone(),
                avatar: avt,
            });
        }
        if let Some(prof) = ids.cached_profiles.get(uid)
            && (!prof.name.is_empty() || !prof.avatar.is_empty())
        {
            return Some(NameLookup {
                name: prof.name.clone(),
                avatar: prof.avatar.clone(),
            });
        }
        drop(ids);
        let profile = self
            .self_profile
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = profile.as_ref()
            && p.user_id == uid
        {
            return Some(NameLookup {
                name: "Bạn".to_owned(),
                avatar: p.avatar.clone(),
            });
        }
        drop(profile);
        if let Some(store_arc) = self.attached_store() {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if let Ok(convs) = store.load_conversations()
                && let Some(conv) = convs.into_iter().find(|c| c.id == uid)
            {
                let trimmed = conv.name.trim();
                let valid_name = if !trimmed.is_empty()
                    && trimmed != conv.id
                    && trimmed != olaz_wire::UNKNOWN_NAME
                {
                    trimmed.to_owned()
                } else {
                    String::new()
                };
                if !valid_name.is_empty() || !conv.avatar.is_empty() {
                    return Some(NameLookup {
                        name: valid_name,
                        avatar: conv.avatar,
                    });
                }
            }
        }
        None
    }

    fn merge_message_into_memory(
        messages: &mut HashMap<String, Vec<ChatMessage>>,
        msg: ChatMessage,
        replacing_client_id: &str,
    ) {
        let list = messages.entry(msg.conversation_id.clone()).or_default();
        if let Some(pos) = list.iter().position(|m| {
            m.id == msg.id
                || (!replacing_client_id.is_empty()
                    && (m.id == replacing_client_id || m.client_id == replacing_client_id))
        }) {
            list[pos] = msg;
        } else {
            list.push(msg);
        }
        list.sort_by_key(|m| m.date_ms);
    }

    pub fn apply_events_pass1(
        &self,
        events: &[ParsedWireEvent],
        increment_unread: bool,
        persist_conversations: bool,
    ) -> BatchApplyDelta {
        if events.is_empty() {
            return BatchApplyDelta::default();
        }
        let open_conv = self
            .open_conversation_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut messages = self.messages.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored_batch: Vec<StoredMessage> = Vec::new();
        let mut latest_by_conv: BTreeMap<String, ChatMessage> = BTreeMap::new();
        let mut unread_delta_by_conv: HashMap<String, i64> = HashMap::new();

        for ev in events {
            if let ParsedWireEvent::Message(msg, stored) = ev {
                let already_known = messages
                    .get(&msg.conversation_id)
                    .is_some_and(|list| list.iter().any(|m| m.id == msg.id));
                stored_batch.push(StoredMessage {
                    id: stored.id.clone(),
                    conv_id: stored.conv_id.clone(),
                    client_id: stored.client_id.clone(),
                    sender_id: stored.sender_id.clone(),
                    sender_name: stored.sender_name.clone(),
                    sender_avatar: stored.sender_avatar.clone(),
                    is_mine: stored.is_mine,
                    text: stored.text.clone(),
                    kind_tag: stored.kind_tag.clone(),
                    ts_ms: stored.ts_ms,
                    status: stored.status.clone(),
                    raw_json_data: stored.raw_json_data.clone(),
                });
                Self::merge_message_into_memory(&mut messages, (**msg).clone(), &stored.client_id);
                let replace = latest_by_conv
                    .get(&msg.conversation_id)
                    .is_none_or(|cur| msg.date_ms >= cur.date_ms);
                if replace {
                    latest_by_conv.insert(msg.conversation_id.clone(), (**msg).clone());
                }
                if increment_unread
                    && !already_known
                    && !msg.is_mine
                    && open_conv.as_deref() != Some(msg.conversation_id.as_str())
                {
                    *unread_delta_by_conv
                        .entry(msg.conversation_id.clone())
                        .or_insert(0) += 1;
                }
            }
        }
        drop(messages);

        if !stored_batch.is_empty()
            && let Some(store_arc) = self.attached_store()
        {
            let mut store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = store.save_messages(&stored_batch);
        }

        let mut preview_overrides: Vec<ConvPreviewOverride> = Vec::new();
        for ev in events {
            match ev {
                ParsedWireEvent::Undo {
                    conv_id,
                    msg_id,
                    cli_msg_id,
                } => {
                    let target_id = if !msg_id.is_empty() {
                        msg_id.as_str()
                    } else {
                        cli_msg_id.as_str()
                    };
                    if conv_id.is_empty() || target_id.is_empty() {
                        continue;
                    }
                    let mut found_in_memory = false;
                    let mut recalled_last: Option<(i64, bool)> = None;
                    {
                        let mut messages =
                            self.messages.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(list) = messages.get_mut(conv_id)
                            && let Some(idx) = list.iter().position(|m| {
                                m.id == target_id
                                    || m.client_id == target_id
                                    || (!cli_msg_id.is_empty()
                                        && (m.id == *cli_msg_id || m.client_id == *cli_msg_id))
                            })
                        {
                            found_in_memory = true;
                            let was_last = idx + 1 == list.len();
                            let msg = &mut list[idx];
                            msg.kind = Kind::Recalled;
                            msg.text.clear();
                            msg.reactions.clear();
                            msg.quote = None;
                            msg.card_buttons.clear();
                            if was_last {
                                recalled_last = Some((msg.date_ms, msg.is_mine));
                            }
                        }
                    }
                    if let Some(store_arc) = self.attached_store() {
                        let mut store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
                        let _ = store.mark_recalled(conv_id, target_id, cli_msg_id);
                        if !found_in_memory
                            && let Ok(rows) = store.messages(conv_id, None, 1)
                            && let Some(latest) = rows.last()
                            && latest.kind_tag == "recalled"
                            && (latest.id == target_id
                                || latest.client_id == target_id
                                || (!cli_msg_id.is_empty()
                                    && (latest.id == *cli_msg_id
                                        || latest.client_id == *cli_msg_id)))
                        {
                            recalled_last = Some((latest.ts_ms, latest.is_mine));
                        }
                    }
                    if let Some((target_date_ms, from_me)) = recalled_last {
                        preview_overrides.push(ConvPreviewOverride {
                            conv_id: conv_id.clone(),
                            target_date_ms,
                            preview: Some(ConversationPreview {
                                text: "Tin nhắn đã được thu hồi".to_owned(),
                                date_ms: Some(target_date_ms),
                                from_me,
                            }),
                        });
                    }
                }
                ParsedWireEvent::Delete {
                    conv_id,
                    msg_id,
                    cli_msg_id,
                } => {
                    let target_id = if !msg_id.is_empty() {
                        msg_id.as_str()
                    } else {
                        cli_msg_id.as_str()
                    };
                    if conv_id.is_empty() || target_id.is_empty() {
                        continue;
                    }
                    let mut deleted_ts_ms: Option<i64> = None;
                    let mem_latest: Option<ConversationPreview> = {
                        let mut messages =
                            self.messages.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(list) = messages.get_mut(conv_id) {
                            for m in list.iter() {
                                if m.id == target_id
                                    || m.client_id == target_id
                                    || (!cli_msg_id.is_empty()
                                        && (m.id == *cli_msg_id || m.client_id == *cli_msg_id))
                                {
                                    deleted_ts_ms = Some(
                                        deleted_ts_ms.map_or(m.date_ms, |prev| prev.max(m.date_ms)),
                                    );
                                }
                            }
                            list.retain(|m| {
                                !(m.id == target_id
                                    || m.client_id == target_id
                                    || (!cli_msg_id.is_empty()
                                        && (m.id == *cli_msg_id || m.client_id == *cli_msg_id)))
                            });
                            list.last().map(|m| ConversationPreview {
                                text: message_preview_label(m),
                                date_ms: Some(m.date_ms),
                                from_me: m.is_mine,
                            })
                        } else {
                            None
                        }
                    };
                    let mut store_latest: Option<ConversationPreview> = None;
                    if let Some(store_arc) = self.attached_store() {
                        let mut store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
                        if deleted_ts_ms.is_none() {
                            if let Ok(Some(row)) = store.message(conv_id, target_id) {
                                deleted_ts_ms = Some(row.ts_ms);
                            } else if !cli_msg_id.is_empty()
                                && let Ok(Some(row)) = store.message(conv_id, cli_msg_id)
                            {
                                deleted_ts_ms = Some(row.ts_ms);
                            }
                        }
                        let _ = store.delete_message(conv_id, target_id);
                        if !cli_msg_id.is_empty() && cli_msg_id != target_id {
                            let _ = store.delete_message(conv_id, cli_msg_id);
                        }
                        if let Ok(rows) = store.messages(conv_id, None, 1)
                            && let Some(row) = rows.last()
                        {
                            store_latest = Some(Self::preview_from_stored_message(row));
                        }
                    }
                    if let Some(target_date_ms) = deleted_ts_ms {
                        let best_remaining = match (mem_latest, store_latest) {
                            (Some(a), Some(b)) => {
                                if a.date_ms.unwrap_or(0) >= b.date_ms.unwrap_or(0) {
                                    Some(a)
                                } else {
                                    Some(b)
                                }
                            }
                            (Some(a), None) => Some(a),
                            (None, Some(b)) => Some(b),
                            (None, None) => None,
                        };
                        let still_newer = best_remaining
                            .as_ref()
                            .and_then(|p| p.date_ms)
                            .is_some_and(|d| d > target_date_ms);
                        if !still_newer {
                            preview_overrides.push(ConvPreviewOverride {
                                conv_id: conv_id.clone(),
                                target_date_ms,
                                preview: best_remaining,
                            });
                        }
                    }
                }
                _ => {}
            }
        }

        let updates: Vec<ConvMessageDelta> = latest_by_conv
            .into_iter()
            .map(|(conv_id, latest)| {
                let delta = unread_delta_by_conv.get(&conv_id).copied().unwrap_or(0);
                ConvMessageDelta {
                    conv_id,
                    preview_text: self.mention_preview_text(&latest),
                    preview_date_ms: latest.date_ms,
                    preview_from_me: latest.is_mine,
                    is_mine: latest.is_mine,
                    sender_name: latest.sender_name,
                    sender_avatar: latest.sender_avatar.filter(|s| !s.is_empty()),
                    unread_delta: delta,
                }
            })
            .collect();

        BatchApplyDelta {
            applied_count: u32::try_from(events.len()).unwrap_or(u32::MAX),
            updates,
            preview_overrides,
            persist_conversations,
        }
    }

    /// Batch preview with @mentions renamed like the core does (alias first, never me).
    fn mention_preview_text(&self, msg: &ChatMessage) -> String {
        let my_uid = self
            .self_profile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|p| p.user_id.clone())
            .unwrap_or_default();
        conversation_preview_text_for_input(&MessagePreviewInput::from_chat_message(msg), |uid| {
            if uid == my_uid {
                return None;
            }
            let alias = self
                .identities
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .aliases
                .get(uid)
                .filter(|a| !a.is_empty())
                .cloned();
            alias
                .or_else(|| self.lookup_person(uid).map(|hit| hit.name))
                .filter(|n| !n.trim().is_empty())
        })
    }

    fn preview_from_stored_message(row: &StoredMessage) -> ConversationPreview {
        if let Some(decoded) = decode_stored_message(&to_wire_stored(row)) {
            ConversationPreview {
                text: message_preview_label(&decoded),
                date_ms: Some(decoded.date_ms),
                from_me: decoded.is_mine,
            }
        } else {
            let text = if row.kind_tag == "recalled" {
                "Tin nhắn đã được thu hồi".to_owned()
            } else {
                row.text.clone()
            };
            ConversationPreview {
                text,
                date_ms: Some(row.ts_ms),
                from_me: row.is_mine,
            }
        }
    }

    pub fn process_direct_batch(
        &self,
        payload: &Value,
        default_cmd: u16,
        fallback_conv_id: Option<&str>,
        is_group_hint: Option<bool>,
        increment_unread: bool,
        persist_conversations: bool,
    ) -> BatchApplyDelta {
        let profile = self
            .self_profile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let my_uid = profile
            .as_ref()
            .map(|p| p.user_id.as_str())
            .unwrap_or_default();
        let self_conv = profile.as_ref().and_then(|p| p.self_conv_id.as_deref());
        let lookup = |uid: &str| self.lookup_person(uid);
        let opts = WireParseOptions {
            cmd: default_cmd,
            fallback_conv_id,
            is_group_hint,
            self_conv_id: self_conv,
            name_lookup: Some(&lookup),
        };
        let events = extract_batch_events(payload, my_uid, &opts);
        self.apply_events_pass1(&events, increment_unread, persist_conversations)
    }

    pub fn load_local_messages_for_open(&self, conv_id: &str) -> Option<ChatMessage> {
        if let Some(store_arc) = self.attached_store() {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if let Ok(rows) = store.messages(conv_id, None, 50) {
                let mut messages = self.messages.lock().unwrap_or_else(PoisonError::into_inner);
                for row in &rows {
                    if let Some(msg) = decode_stored_message(&to_wire_stored(row)) {
                        Self::merge_message_into_memory(&mut messages, msg, "");
                    }
                }
            }
        }
        self.messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(conv_id)
            .and_then(|list| list.last().cloned())
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits until a host call named `call_name` appears at index `>= *cursor`, then advances
    /// `*cursor` past that entry.
    pub async fn await_call(&self, call_name: &str, cursor: &mut usize) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(rel) = calls[*cursor..]
                    .iter()
                    .position(|c| c.get("call").and_then(Value::as_str) == Some(call_name))
                {
                    *cursor += rel + 1;
                    return;
                }
            }
            notified.await;
        }
    }

    fn record(&self, call: &str, args: Value) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(json!({ "call": call, "args": args }));
        self.notify.notify_waiters();
    }
}

fn parse_legacy_cookie_seed(val: Option<&Value>) -> Option<LegacyCookie> {
    let val = val?;
    match val {
        Value::Null => None,
        Value::String(sek) if !sek.is_empty() => Some(LegacyCookie {
            zpw_sek: sek.clone(),
            imei: None,
        }),
        Value::Object(map) => {
            let sek = map
                .get("zpw_sek")
                .or_else(|| map.get("zpwSek"))
                .and_then(Value::as_str)?
                .to_owned();
            if sek.is_empty() {
                return None;
            }
            let imei = map
                .get("imei")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Some(LegacyCookie { zpw_sek: sek, imei })
        }
        _ => None,
    }
}

#[async_trait]
impl Host for RecordingHost {
    async fn load_saved_session(&self) -> Option<String> {
        self.saved_session.clone()
    }

    async fn load_legacy_cookie(&self) -> Option<LegacyCookie> {
        self.legacy_cookie.clone()
    }

    async fn load_transport_state(&self) -> PersistedTransportState {
        self.transport_state.clone()
    }

    async fn set_pref(&self, _key: String, _value: String) {}

    async fn prepare_store(&self, user_id: String, account: LoginAccount) {
        let self_conv_id = if account.send2me_id.is_empty() {
            (!user_id.is_empty()).then(|| user_id.clone())
        } else {
            Some(account.send2me_id.clone())
        };
        *self
            .self_profile
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(HostSelfProfile {
            user_id: user_id.clone(),
            display_name: account.display_name,
            avatar: account.avatar,
            self_conv_id,
        });
        if self.is_u3
            && let Some(dir) = &self.data_dir
            && !user_id.is_empty()
        {
            let acc_dir = dir.join("accounts").join(&user_id);
            let _ = std::fs::create_dir_all(&acc_dir);
            let db_path = acc_dir.join("history.sqlite3");
            if let Ok(store) = Store::open(&db_path) {
                let persisted_e2ee: BTreeSet<String> = if self.is_u15 {
                    store
                        .get_preference_strings("e2eeThreadsV1")
                        .unwrap_or_default()
                        .into_iter()
                        .collect()
                } else {
                    BTreeSet::new()
                };
                let shared = Arc::new(Mutex::new(store));
                *self.store.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(Arc::clone(&shared));
                if let Some(slot) = self
                    .shared_store_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                {
                    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(shared);
                }
                if self.is_u15 && !persisted_e2ee.is_empty() {
                    let core = self
                        .core_handle
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    if let Some(core) = core {
                        let _ = core
                            .send_and_ack(Command::SetE2eeThreads(persisted_e2ee))
                            .await;
                    }
                }
            }
        }
        self.record("prepare_store", json!({ "user_id": user_id }));
    }

    async fn on_ws_started(&self, endpoints: Vec<String>) -> bool {
        self.record("start_ws", json!({ "endpoints": endpoints }));
        true
    }

    async fn on_long_poll_started(&self) -> bool {
        self.record("start_long_poll", json!({}));
        true
    }

    async fn start_bootstrap(&self) {
        self.record("start_bootstrap", json!({}));
    }

    async fn on_bootstrap_started(&self) -> bool {
        self.start_bootstrap().await;
        false
    }

    async fn apply_mutes(&self, mutes: Vec<MuteEntry>) {
        let items: Vec<Value> = mutes
            .iter()
            .map(|m| {
                json!({
                    "conv_id": m.conv_id,
                    "start": m.start,
                    "duration": m.duration,
                })
            })
            .collect();
        self.record("apply_mutes", json!({ "mutes": items }));
    }

    async fn refresh_cloud(&self) {
        self.record("refresh_cloud", json!({}));
    }

    async fn offer_first_login_transfer(&self, force: bool) {
        self.record("offer_first_login_transfer", json!({ "force": force }));
    }

    async fn reset_domains(&self) {
        self.record("reset_domains", json!({}));
    }

    async fn persist_session(&self, _snapshot_json: String) {
        self.record("persist_session", json!({}));
    }

    async fn clear_session(&self) {
        *self.store.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.record("clear_session", json!({}));
    }

    async fn mark_expired(&self, _snapshot_json: String) {
        *self.store.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.record("mark_expired", json!({}));
    }

    async fn persist_poll_state(&self, state: PollState) {
        self.record("persist_poll_state", json!({ "state": state }));
    }

    async fn persist_ws_cursors(&self, cursors: CursorMap) {
        self.record("persist_ws_cursors", json!({ "cursors": cursors }));
    }

    async fn on_batch_received(
        &self,
        cmd: Option<u16>,
        increment_unread: bool,
        notify_incoming: bool,
        payload: Map<String, Value>,
    ) -> BatchHookOutcome {
        if self.is_u4 {
            self.record(
                "apply_batch",
                json!({
                    "cmd": cmd,
                    "increment_unread": increment_unread,
                    "notify_incoming": notify_incoming,
                    "payload": Value::Object(payload.clone()),
                }),
            );
            BatchHookOutcome::IngestInCore(payload)
        } else {
            BatchHookOutcome::DelegateToLegacy
        }
    }

    async fn on_parsed_events_received(
        &self,
        cmd: u16,
        increment_unread: bool,
        notify_incoming: bool,
        envelope: &TypedChatEnvelope,
    ) -> ParsedEventsHookOutcome {
        if self.is_u4 {
            let profile = self
                .self_profile
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let events = if let Some(p) = profile {
                let mut names = Vec::new();
                for uid in &envelope.uids {
                    if let Some(info) = self.lookup_person(uid) {
                        names.push((uid.clone(), info));
                    }
                }
                envelope
                    .payload
                    .resolve(&p.user_id, p.self_conv_id.as_deref(), &names)
                    .unwrap_or_else(|| envelope.events.clone())
            } else {
                envelope.events.clone()
            };
            let serialized: Vec<Value> = events
                .iter()
                .filter(|ev| !matches!(ev, ParsedWireEvent::Ignore))
                .map(serialize_parsed_wire_event)
                .collect();
            self.record(
                "apply_parsed_events",
                json!({
                    "cmd": cmd,
                    "increment_unread": increment_unread,
                    "notify_incoming": notify_incoming,
                    "events": serialized,
                }),
            );
            ParsedEventsHookOutcome::IngestInCore
        } else {
            ParsedEventsHookOutcome::DelegateToLegacy
        }
    }

    async fn refresh_board_pins(&self, conv_id: String) -> bool {
        if self.is_u4 {
            self.record("refresh_board_pins", json!({ "conv_id": conv_id }));
        }
        self.is_u7
    }

    async fn mark_read_boundary(&self, conv_id: String, _seen_target: Option<SeenTarget>) {
        if self.is_u4 {
            self.record("mark_read", json!({ "conv_id": conv_id }));
        }
    }

    async fn send_e2ee_text(
        &self,
        conv_id: String,
        text: String,
        client_id: String,
        quote: Option<E2eeQuoteArg>,
        _link: Option<olaz_api::LinkCard>,
    ) -> Result<SendMessageResult, String> {
        let quote_val = match quote {
            Some(q) => json!({
                "msg_id": q.msg_id,
                "cli_msg_id": q.cli_msg_id,
                "sender_id": q.sender_id,
                "sender_name": q.sender_name,
                "text": q.text,
                "ts_ms": q.ts_ms,
            }),
            None => Value::Null,
        };
        self.record(
            "send_e2ee_text",
            json!({
                "conv_id": conv_id,
                "text": text,
                "client_id": client_id,
                "quote": quote_val,
            }),
        );
        self.e2ee_send_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                Err(
                    "Zalo error 500: No scripted send_e2ee_text result (/api/e2ee/pc/message/sms)"
                        .to_owned(),
                )
            })
    }

    async fn show_card(&self, conv_id: Option<String>, text: String) {
        if self.is_u6 {
            self.record(
                "show_card",
                json!({
                    "conv_id": conv_id,
                    "text": text,
                }),
            );
        }
    }

    async fn resolve_media(
        &self,
        conv_id: String,
        msg_id: String,
        kind: String,
    ) -> MediaResolutionOutcome {
        let u15_core = if self.is_u15 {
            self.core_handle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        } else {
            None
        };
        if let Some(core) = u15_core {
            let media_kind = MediaKind::from_str_tag(&kind).unwrap_or(MediaKind::Photo);
            let now_ms = *self
                .virtual_now_ms
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let res = core
                .request_media_resolution(Command::ResolveMedia {
                    conv_id,
                    msg_id,
                    kind: media_kind,
                    force: false,
                    now_ms,
                    request_token: 0,
                })
                .await;
            return match res {
                olaz_core::MediaResolution::File(path) => MediaResolutionOutcome::File(path),
                olaz_core::MediaResolution::Expired => MediaResolutionOutcome::Expired,
                olaz_core::MediaResolution::Unsupported => MediaResolutionOutcome::Unsupported,
                olaz_core::MediaResolution::Unavailable => MediaResolutionOutcome::Unavailable,
            };
        }
        self.record(
            "resolve_media",
            json!({
                "conv_id": conv_id,
                "msg_id": msg_id,
                "kind": kind,
            }),
        );
        self.resolve_media_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(MediaResolutionOutcome::Unavailable)
    }

    async fn resolve_file(
        &self,
        conv_id: String,
        msg_id: String,
        name: String,
        url: Option<String>,
    ) -> FileResolutionOutcome {
        self.record(
            "resolve_file",
            json!({
                "conv_id": conv_id,
                "msg_id": msg_id,
                "name": name,
                "url": url,
            }),
        );
        self.resolve_file_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                FileResolutionOutcome::Failed("No scripted resolve_file result".to_owned())
            })
    }

    async fn fetch_media_data(&self, url: String) -> Option<String> {
        if self.has_fetch_media_data_hook {
            self.record("fetch_media_data", json!({ "url": url }));
        }
        let ok = self
            .fetch_media_data_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(false);
        if !ok {
            return None;
        }
        let mut counter = self
            .fwd_photo_counter
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *counter += 1;
        Some(format!("<tmp>/fwd-{}.jpg", *counter))
    }

    async fn send_media(
        &self,
        conv_id: String,
        paths: Vec<String>,
        _cleanup_after: bool,
        caption: String,
    ) -> ComposerSendOutcome {
        let u15_core = if self.is_u15 {
            self.core_handle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        } else {
            None
        };
        if let Some(core) = u15_core {
            let now_ms = *self
                .virtual_now_ms
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.set_media_now_ms(now_ms);
            let outcome = core
                .request_composer_outcome(Command::SendMedia {
                    conv_id,
                    paths,
                    caption,
                    now_ms,
                })
                .await;
            return match outcome {
                ComposerOutcome::Done => ComposerSendOutcome::Done,
                ComposerOutcome::Cancelled => ComposerSendOutcome::Cancelled,
                ComposerOutcome::Pending(t) => ComposerSendOutcome::Pending(t),
                ComposerOutcome::Failed(t) => ComposerSendOutcome::Failed(t),
            };
        }
        let mut args = json!({
            "conv_id": conv_id,
            "paths": paths,
        });
        if !caption.is_empty() {
            args["caption"] = json!(caption);
        }
        self.record("send_media", args);
        self.send_media_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| ComposerSendOutcome::Failed("Có lỗi khi gửi tệp".to_owned()))
    }

    async fn send_files(&self, conv_id: String, paths: Vec<String>) -> ComposerSendOutcome {
        self.record(
            "send_files",
            json!({
                "conv_id": conv_id,
                "paths": paths,
            }),
        );
        self.send_files_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| ComposerSendOutcome::Failed("Có lỗi khi gửi tệp".to_owned()))
    }

    async fn send_e2ee_sticker(
        &self,
        conv_id: String,
        cate_id: i64,
        sticker_id: i64,
        client_id: String,
    ) -> Result<SendMessageResult, StickerSendError> {
        self.record(
            "send_e2ee_sticker",
            json!({
                "conv_id": conv_id,
                "cate_id": cate_id,
                "sticker_id": sticker_id,
                "client_id": client_id,
            }),
        );
        self.e2ee_sticker_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                Err(StickerSendError::Api(
                    "Zalo error 500: No scripted send_e2ee_sticker result (/api/e2ee/pc/message/sticker)"
                        .to_owned(),
                ))
            })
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
    ) -> Result<SendMessageResult, String> {
        self.record(
            "send_e2ee_contact_card",
            json!({
                "conv_id": conv_id,
                "client_id": client_id,
                "contact_uid": contact_uid,
                "title": title,
                "phone": phone,
                "avatar": avatar,
                "qr_code_url": qr_code_url,
            }),
        );
        if let Some(scripted) = self
            .e2ee_contact_card_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
        {
            return scripted;
        }
        // Deterministic fallback ONLY for unscripted send_e2ee_contact_card (approved for U13).
        Ok(SendMessageResult {
            msg_id: client_id.clone(),
            cli_msg_id: client_id,
            ts_ms: 0,
        })
    }

    async fn sleep_confirm_promote(&self, delay: Duration) {
        if self.is_u13 {
            self.confirm_clock.sleep(delay).await;
        } else {
            tokio::time::sleep(delay).await;
        }
    }

    // U15 media host methods
    async fn media_load_persisted_e2ee_threads(&self, my_uid: String) -> Option<Vec<String>> {
        if let Some(store_arc) = self
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            return store.get_preference_strings("e2eeThreadsV1").ok();
        }
        let dir = self.data_dir.as_ref()?;
        // Mirrors the Swift host: the core session uid first, then the session's own account.
        let uid = if my_uid.is_empty() {
            let raw = if let Some(saved) = &self.saved_session {
                saved.clone()
            } else {
                std::fs::read_to_string(dir.join("native-session.json")).ok()?
            };
            let val = serde_json::from_str::<Value>(&raw).ok()?;
            val.get("plainAccount")
                .and_then(|p| p.get("userId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        } else {
            my_uid
        };
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let db_path = dir.join("accounts").join(&uid).join("history.sqlite3");
        if !db_path.exists() {
            // No history database for this account: nothing can be persisted.
            return Some(Vec::new());
        }
        let store = Store::open(&db_path).ok()?;
        store.get_preference_strings("e2eeThreadsV1").ok()
    }

    async fn media_now_ms(&self) -> i64 {
        *self
            .media_now_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn media_read_outgoing_file(
        &self,
        _op_id: u64,
        path: String,
        name: String,
        mode: OutgoingFileMode,
    ) -> OutgoingFileProbe {
        self.record(
            "read_file",
            media::normalize_media_paths(&json!({
                "mode": mode.as_str(),
                "name": name,
                "path": path,
            })),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .probe_outgoing(&path, mode.as_str())
    }

    async fn media_image_dimensions(
        &self,
        _op_id: u64,
        path: String,
        name: String,
        size: i64,
    ) -> (i64, i64) {
        self.record(
            "image_dimensions",
            media::normalize_media_paths(&json!({
                "name": name,
                "path": path,
                "size": size,
            })),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_image_dims()
    }

    async fn media_video_metadata(
        &self,
        _op_id: u64,
        path: String,
        name: String,
        size: i64,
    ) -> VideoMetadata {
        self.record(
            "video_metadata",
            media::normalize_media_paths(&json!({
                "name": name,
                "path": path,
                "size": size,
            })),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_video_meta()
    }

    async fn media_upload_photo(
        &self,
        _op_id: u64,
        conv_id: String,
        file_name: String,
        size: i64,
        width: i64,
        height: i64,
        is_e2ee: bool,
        desc: String,
    ) -> Result<UploadedPhotoResult, UploadFileError> {
        let has_hook = self
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_upload_photo_hook;
        if has_hook {
            let mut args = json!({
                "conv_id": conv_id,
                "file_name": file_name,
                "size": size,
                "width": width,
                "height": height,
            });
            if is_e2ee && let Some(obj) = args.as_object_mut() {
                obj.insert("is_e2ee".to_owned(), Value::Bool(true));
            }
            if !desc.is_empty()
                && let Some(obj) = args.as_object_mut()
            {
                obj.insert("desc".to_owned(), Value::String(desc));
            }
            self.record("upload_photo", args);
            return self
                .media
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_upload_photo();
        }
        if is_e2ee {
            // Fail closed when no E2EE Signal session is available (never silently upload plaintext).
            return Err(UploadFileError::Session {
                code: -1,
                message: "Chưa có phiên mã hóa đầu cuối với người nhận.".to_owned(),
            });
        }
        let Some(client) = self
            .session_client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return Err(UploadFileError::Other(
                "Missing SessionClient for HTTP photo upload".to_owned(),
            ));
        };
        let is_group = conv_id.starts_with('g');
        let target_id = conv_id.strip_prefix('g').unwrap_or(&conv_id).to_owned();
        let cli_int = client.next_client_id();
        let imei = client.imei();
        let upload_path = if is_group {
            "/api/group/photo_original/upload"
        } else {
            "/api/message/photo_original/upload"
        };
        let mut upload_payload = json!({
            "totalChunk": 1,
            "fileName": file_name,
            "clientId": cli_int,
            "totalSize": size,
            "imei": imei,
            "isE2EE": 0,
            "jxl": 0,
            "chunkId": 1,
        });
        if let Value::Object(m) = &mut upload_payload {
            if is_group {
                m.insert("grid".to_owned(), Value::String(target_id.clone()));
            } else {
                m.insert("toid".to_owned(), Value::String(target_id.clone()));
            }
        }
        let upload_req = olaz_net::ApiRequest::new("file", upload_path)
            .query("type", if is_group { "11" } else { "2" })
            .payload(upload_payload);
        let part = olaz_net::MultipartPart {
            field_name: "chunkContent".to_owned(),
            file_name: file_name.clone(),
            mime_type: "image/jpeg".to_owned(),
            data: vec![0u8; usize::try_from(size.max(0)).unwrap_or(0)],
        };
        let upload_resp = client
            .post_multipart(&upload_req, &part)
            .await
            .map_err(|e| UploadFileError::Other(e.to_string()))?;
        let d = upload_resp
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| UploadFileError::Other("Photo upload returned no data".to_owned()))?;
        let str_field = |k: &str| {
            d.get(k)
                .and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let normal_url = str_field("normalUrl");
        let hd_url = {
            let s = str_field("hdUrl");
            if s.is_empty() { normal_url.clone() } else { s }
        };
        let thumb_url = {
            let s = str_field("thumbUrl");
            if s.is_empty() { normal_url.clone() } else { s }
        };
        let raw_url = {
            let s = str_field("rawUrl");
            if s.is_empty() { normal_url.clone() } else { s }
        };
        let ori_url = {
            let s = str_field("oriUrl");
            if s.is_empty() { normal_url.clone() } else { s }
        };
        let photo_id: i64 = str_field("photoId").parse().unwrap_or(0);

        let send_path = if is_group {
            "/api/group/photo_original/send"
        } else {
            "/api/message/photo_original/send"
        };
        let mut send_payload = json!({
            "photoId": photo_id,
            "clientId": cli_int,
            "desc": "",
            "width": width,
            "height": height,
            "rawUrl": raw_url,
            "normalUrl": normal_url,
            "hdUrl": hd_url,
            "thumbUrl": thumb_url,
            "oriUrl": ori_url,
            "hdSize": size,
            "zsource": -1,
            "jcp": "{\"convertible\":true}",
            "ttl": 0,
            "imei": imei,
        });
        if let Value::Object(m) = &mut send_payload {
            if is_group {
                m.insert("grid".to_owned(), Value::String(target_id));
            } else {
                m.insert("toid".to_owned(), Value::String(target_id));
            }
        }
        let send_req = olaz_net::ApiRequest::new("file", send_path).payload(send_payload);
        let send_resp = client
            .post(&send_req)
            .await
            .map_err(|e| UploadFileError::Other(e.to_string()))?;
        let msg_id = send_resp
            .get("data")
            .and_then(|v| v.get("msgId"))
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        Ok(UploadedPhotoResult {
            url: if hd_url.is_empty() {
                normal_url
            } else {
                hd_url
            },
            msg_id,
            cli_msg_id: cli_int.to_string(),
            width,
            height,
        })
    }

    async fn media_upload_video(
        &self,
        _op_id: u64,
        conv_id: String,
        file_name: String,
        size: i64,
        duration_ms: i64,
        width: i64,
        height: i64,
        has_thumb: bool,
        is_e2ee: bool,
    ) -> Result<UploadedVideoResult, UploadFileError> {
        let has_hook = self
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_upload_video_hook;
        if has_hook {
            let mut args = json!({
                "conv_id": conv_id,
                "file_name": file_name,
                "size": size,
                "duration_ms": duration_ms,
                "width": width,
                "height": height,
                "has_thumb": has_thumb,
            });
            if is_e2ee && let Some(obj) = args.as_object_mut() {
                obj.insert("is_e2ee".to_owned(), Value::Bool(true));
            }
            self.record("upload_video", args);
            return self
                .media
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_upload_video();
        }
        if is_e2ee {
            // Fail closed when no E2EE Signal session is available (never silently upload plaintext).
            return Err(UploadFileError::Session {
                code: -1,
                message: "Chưa có phiên mã hóa đầu cuối với người nhận.".to_owned(),
            });
        }
        let Some(client) = self
            .session_client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return Err(UploadFileError::Other(
                "Missing SessionClient for HTTP video upload".to_owned(),
            ));
        };
        let is_group = conv_id.starts_with('g');
        let target_id = conv_id.strip_prefix('g').unwrap_or(&conv_id).to_owned();
        let cli_int = client.next_client_id();
        let imei = client.imei();
        let file_upload_path = if is_group {
            "/api/group/video/file/upload"
        } else {
            "/api/message/video/file/upload"
        };
        let mut video_payload = json!({
            "totalChunk": 1,
            "fileName": file_name,
            "clientId": cli_int,
            "totalSize": size,
            "imei": imei,
            "isE2EE": 0,
            "chunkId": 1,
        });
        if let Value::Object(m) = &mut video_payload {
            if is_group {
                m.insert("grid".to_owned(), Value::String(target_id.clone()));
            } else {
                m.insert("toid".to_owned(), Value::String(target_id.clone()));
            }
        }
        let video_req = olaz_net::ApiRequest::new("file", file_upload_path)
            .query("type", if is_group { "11" } else { "2" })
            .payload(video_payload);
        let video_part = olaz_net::MultipartPart {
            field_name: "chunkContent".to_owned(),
            file_name: file_name.clone(),
            mime_type: "video/mp4".to_owned(),
            data: vec![0u8; usize::try_from(size.max(0)).unwrap_or(0)],
        };
        let video_resp = client
            .post_multipart(&video_req, &video_part)
            .await
            .map_err(|e| UploadFileError::Other(e.to_string()))?;
        let vd = video_resp
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| UploadFileError::Other("Video upload returned no data".to_owned()))?;
        let file_url = vd
            .get("fileUrl")
            .or_else(|| vd.get("videoUrl"))
            .or_else(|| vd.get("url"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let mut thumb_url = String::new();
        if has_thumb && !file_url.is_empty() {
            let thumb_cli_int = client.next_client_id();
            let thumb_path = if is_group {
                "/api/group/video/thumb/upload"
            } else {
                "/api/message/video/thumb/upload"
            };
            let mut thumb_payload = json!({
                "totalChunk": 1,
                "fileName": "thumb.jpg",
                "clientId": thumb_cli_int,
                "totalSize": 5,
                "imei": imei,
                "isE2EE": 0,
                "chunkId": 1,
            });
            if let Value::Object(m) = &mut thumb_payload {
                if is_group {
                    m.insert("grid".to_owned(), Value::String(target_id.clone()));
                } else {
                    m.insert("toid".to_owned(), Value::String(target_id.clone()));
                }
            }
            let thumb_req = olaz_net::ApiRequest::new("file", thumb_path)
                .query("type", if is_group { "11" } else { "2" })
                .payload(thumb_payload);
            let thumb_part = olaz_net::MultipartPart {
                field_name: "chunkContent".to_owned(),
                file_name: "thumb.jpg".to_owned(),
                mime_type: "image/jpeg".to_owned(),
                data: b"thumb".to_vec(),
            };
            let thumb_resp = client
                .post_multipart(&thumb_req, &thumb_part)
                .await
                .map_err(|e| UploadFileError::Other(e.to_string()))?;
            if let Some(td) = thumb_resp.get("data").and_then(Value::as_object) {
                thumb_url = td
                    .get("thumbUrl")
                    .or_else(|| td.get("url"))
                    .or_else(|| td.get("normalUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
        }

        let msg_info = canonical_json_string(&json!({
            "videoUrl": file_url,
            "thumbUrl": thumb_url,
            "duration": duration_ms,
            "width": width,
            "height": height,
            "fileSize": size,
            "title": "",
        }));
        let send_path = if is_group {
            "/api/group/forward"
        } else {
            "/api/message/forward"
        };
        let mut send_payload = json!({
            "msgType": 5,
            "msgInfo": msg_info,
            "clientId": cli_int,
            "ttl": 0,
            "imei": imei,
        });
        if let Value::Object(m) = &mut send_payload {
            if is_group {
                m.insert("grid".to_owned(), Value::String(target_id));
            } else {
                m.insert("toId".to_owned(), Value::String(target_id));
            }
        }
        let send_req = olaz_net::ApiRequest::new("chat", send_path).payload(send_payload);
        let send_resp = client
            .post(&send_req)
            .await
            .map_err(|e| UploadFileError::Other(e.to_string()))?;
        let msg_id = send_resp
            .get("data")
            .and_then(|v| v.get("msgId"))
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        Ok(UploadedVideoResult {
            url: file_url,
            thumb_url,
            msg_id,
            cli_msg_id: cli_int.to_string(),
            width,
            height,
            duration_ms,
        })
    }

    async fn media_upload_file(
        &self,
        _op_id: u64,
        conv_id: String,
        file_name: String,
        size: i64,
        client_id: Option<String>,
        is_e2ee: bool,
        _chunk_size: i64,
    ) -> Result<UploadedFileResult, UploadFileError> {
        let (spec, hold_rx) = self
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_upload_file_spec();
        self.record(
            "upload_file",
            json!({
                "conv_id": conv_id,
                "file_name": file_name,
                "size": size,
                "client_id": client_id,
                "is_e2ee": is_e2ee,
            }),
        );
        if let Some(rx) = hold_rx {
            let _ = rx.await;
        }
        media::MediaTestState::resolve_upload_file_spec(spec, client_id.as_deref())
    }

    async fn media_remove_own_local_file(&self, path: String) {
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .virtual_files
            .remove(&path);
    }

    async fn media_file_exists(&self, path: String) -> bool {
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .virtual_files
            .contains_key(&path)
    }

    async fn media_cache_lookup(
        &self,
        key: String,
        hash_prefix: String,
        conv_id: String,
        msg_id: String,
        kind: MediaKind,
    ) -> Option<MediaCacheHit> {
        self.record(
            "media_cache_lookup",
            json!({
                "key": key,
                "hash_prefix": hash_prefix,
                "conv_id": conv_id,
                "msg_id": msg_id,
                "kind": kind.as_str(),
            }),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cache_lookup(&hash_prefix, kind)
    }

    async fn media_check_local_file(&self, url: String) -> (bool, String, bool) {
        self.record(
            "check_local_file",
            media::normalize_media_paths(&json!({ "url": url })),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check_local_file(&url)
    }

    async fn media_loader_fetch_media(
        &self,
        url: String,
        kind: MediaKind,
        hash_prefix: String,
        force: bool,
    ) -> MediaFetchOutcome {
        let mode = if kind == MediaKind::Video {
            "file"
        } else {
            "data"
        };
        self.record(
            "loader_fetch",
            json!({
                "url": url,
                "mode": mode,
                "force": force,
            }),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .loader_fetch_media(&url, kind, &hash_prefix)
    }

    async fn media_video_poster(&self, path: String) -> Option<String> {
        self.record(
            "video_poster",
            media::normalize_media_paths(&json!({ "path": path })),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_video_poster()
    }

    async fn media_loader_fetch_file(
        &self,
        url: String,
        force: bool,
        _request_token: u64,
    ) -> FileFetchOutcome {
        self.record(
            "loader_fetch",
            json!({
                "url": url,
                "mode": "file",
                "force": force,
            }),
        );
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .loader_fetch_file(&url)
    }

    async fn media_stage_file(
        &self,
        source_path: String,
        stem: String,
        ext: Option<String>,
    ) -> Option<String> {
        self.media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stage_file(&source_path, &stem, ext.as_deref())
    }

    async fn apply_remote_reaction(
        &self,
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        sender_id: String,
        r_type: String,
        r_icon: String,
        event_id: String,
        react_client_id: String,
        sender_name: String,
    ) -> bool {
        if self.is_u4 {
            self.record(
                "apply_remote_reaction",
                json!({
                    "conv_id": conv_id,
                    "msg_id": msg_id,
                    "cli_msg_id": cli_msg_id,
                    "sender_id": sender_id,
                    "r_type": r_type,
                    "r_icon": r_icon,
                    "event_id": event_id,
                    "react_client_id": react_client_id,
                    "sender_name": sender_name,
                }),
            );
        }
        self.is_u6
    }

    async fn apply_remote_recall(
        &self,
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        _update_conversation_preview: bool,
        _persist_conversations: bool,
    ) -> bool {
        if self.is_u4 {
            self.record(
                "apply_remote_recall",
                json!({
                    "conv_id": conv_id,
                    "msg_id": msg_id,
                    "cli_msg_id": cli_msg_id,
                }),
            );
        }
        self.is_u6
    }

    async fn apply_remote_delete(
        &self,
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        _update_conversation_preview: bool,
        _persist_conversations: bool,
    ) -> bool {
        if self.is_u4 {
            self.record(
                "apply_remote_delete",
                json!({
                    "conv_id": conv_id,
                    "msg_id": msg_id,
                    "cli_msg_id": cli_msg_id,
                }),
            );
        }
        self.is_u6
    }

    async fn notify_banner(&self, banner: NotifyBannerPayload) {
        if self.is_u16 {
            let mut norm = banner;
            if let Some(ref av) = norm.avatar_url
                && av.starts_with("http://127.0.0.1")
                && let Some(pos) = av[7..].find('/')
            {
                norm.avatar_url = Some(format!("http://fake{}", &av[7 + pos..]));
            }
            self.record(
                "notify_banner",
                json!({
                    "conv_id": norm.conv_id,
                    "sender_id": norm.sender_id,
                    "is_group": norm.is_group,
                    "silent": norm.silent,
                    "has_avatar": norm.avatar_url.is_some(),
                    "title_len": norm.title.chars().count(),
                    "body_len": norm.body.chars().count(),
                    "sender_name_len": norm.sender_name.chars().count(),
                }),
            );
            self.banners
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(norm);
        }
    }

    async fn request_notif_auth(&self) -> NotifAuthorization {
        if self.is_u16 {
            self.record("request_notif_auth", json!({}));
            self.notif_auth_results
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(NotifAuthorization::Authorized)
        } else {
            NotifAuthorization::Unavailable
        }
    }

    async fn start_call(&self, uid: String, video: bool) {
        if self.is_u16 {
            self.record("start_call", json!({ "uid": uid, "video": video }));
        }
    }

    async fn send_category_sticker(
        &self,
        conv_id: String,
        cate_id: i32,
        sticker_id: i32,
    ) -> CardActionOutcomeData {
        let Some(client) = self
            .client_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return CardActionOutcomeData::Failed(
                "Không gửi được sticker. Hãy thử lại.".to_owned(),
            );
        };
        let Some(core) = self
            .core_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return CardActionOutcomeData::Failed(
                "Không gửi được sticker. Hãy thử lại.".to_owned(),
            );
        };
        let api = ZaloApi::from_shared(client);
        let Ok(res) = api
            .send_sticker(&olaz_api::SendStickerParams {
                conv_id: conv_id.clone(),
                cate_id: i64::from(cate_id),
                sticker_id: i64::from(sticker_id),
                sticker_type: 7,
                client_id: None,
                ttl_ms: 0,
            })
            .await
        else {
            return CardActionOutcomeData::Failed(
                "Không gửi được sticker. Hãy thử lại.".to_owned(),
            );
        };
        let full = core.full_snapshot().await;
        let (my_uid, my_name, my_avt, self_conv) = match full.as_ref() {
            Some(s) => (
                s.session
                    .profile
                    .as_ref()
                    .map(|p| p.user_id.clone())
                    .unwrap_or_default(),
                s.session
                    .profile
                    .as_ref()
                    .map(|p| p.display_name.clone())
                    .unwrap_or_else(|| "Bạn".to_owned()),
                s.session.profile.as_ref().and_then(|p| p.avatar.clone()),
                s.session.self_conversation_id.clone(),
            ),
            None => (String::new(), "Bạn".to_owned(), None, None),
        };
        let now_ms = self.current_now_ms();
        let url = sticker_cdn_url(i64::from(cate_id), &sticker_id.to_string());
        let is_self_conv = self_conv.as_deref() == Some(conv_id.as_str());
        let msg = ChatMessage {
            id: res.msg_id.clone(),
            conversation_id: conv_id.clone(),
            sender_id: my_uid,
            sender_name: my_name,
            sender_avatar: my_avt,
            is_mine: true,
            kind: Kind::Sticker {
                url: Some(url.clone()),
            },
            fallback_urls: Vec::new(),
            text: "[Sticker]".to_owned(),
            date_ms: now_ms,
            status: Status::Sent,
            quote: None,
            reactions: Vec::new(),
            is_e2ee: false,
            mentions: Vec::new(),
            text_styles: Vec::new(),
            ttl_ms: 0,
            urgency: 0,
            card_buttons: Vec::new(),
            suggests_stickers: false,
            menu: MessageMenu {
                forward: Availability::Available,
                recall: !is_self_conv,
                delete: Some(if is_self_conv {
                    DeleteMode::Plain
                } else {
                    DeleteMode::ForMe
                }),
                pin: false,
                star: Some(StarMode::Star),
                starred: false,
                pinned: false,
                is_protected: false,
            },
            client_id: res.cli_msg_id.clone(),
        };
        core.request_unit(Command::WriteThroughUpsertMessage {
            msg: Box::new(msg.clone()),
            replacing_client_id: Some(res.cli_msg_id.clone()),
        })
        .await;
        if let Some(store_arc) = self.attached_store()
            && let Some(wire_stored) = encode_chat_message(&msg, &res.cli_msg_id)
        {
            let mut store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = store.save_messages(&[to_db_stored(&wire_stored)]);
            // Also persist recentStickers preference like Swift `saveRecentSticker`.
            let mut rows: Vec<Value> = store
                .get_preference_data("recentStickers")
                .ok()
                .flatten()
                .and_then(|d| parse_any(&d))
                .and_then(|v| match v {
                    Value::Array(a) => Some(a),
                    _ => None,
                })
                .unwrap_or_default();
            rows.retain(|r| r.get("id").and_then(Value::as_i64) != Some(i64::from(sticker_id)));
            rows.insert(
                0,
                json!({
                    "id": sticker_id,
                    "cateId": cate_id,
                    "type": 7,
                    "url": url,
                }),
            );
            if rows.len() > 30 {
                rows.truncate(30);
            }
            if let Ok(bytes) = serde_json::to_vec(&rows) {
                let _ = store.set_preference_data("recentStickers", &bytes);
            }
        }
        core.request_unit(Command::UpdateConversationOnMessage {
            msg: MessagePreviewInput::from_chat_message(&msg),
            increment_unread: false,
        })
        .await;
        CardActionOutcomeData::Done
    }

    async fn refresh_contacts(&self) {
        let Some(client) = self
            .client_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        let Some(core) = self
            .core_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        let api = ZaloApi::from_shared(client);
        let (f_res, g_res, s_res, r_res) = tokio::join!(
            api.fetch_friends(1, 20_000),
            api.fetch_groups_list(),
            api.fetch_sent_friend_requests(),
            api.fetch_received_friend_requests(),
        );
        if let Some(mut full) = core.full_snapshot().await {
            olaz_core::messages::apply_fetched_contacts(
                &mut full.contacts,
                &mut full.groups,
                f_res.ok(),
                g_res.ok(),
                s_res.ok(),
                r_res.ok(),
            );
            core.request_unit(Command::SeedContacts(Box::new(full.contacts)))
                .await;
            core.request_unit(Command::SeedGroups(Box::new(full.groups)))
                .await;
            core.request_unit(Command::EnsureKnownContacts).await;
            core.request_unit(Command::RebuildConversationExtras).await;
            core.request_unit(Command::RefreshReactionNames { conv_id: None })
                .await;
        }
    }
    async fn apply_batch(
        &self,
        cmd: Option<u16>,
        increment_unread: bool,
        notify_incoming: bool,
        payload: Map<String, Value>,
    ) -> BatchApplyDelta {
        let root = Value::Object(payload.clone());
        let delta = if self.is_u3 {
            self.process_direct_batch(&root, cmd.unwrap_or(0), None, None, increment_unread, true)
        } else {
            let opts = WireParseOptions {
                cmd: cmd.unwrap_or(0),
                fallback_conv_id: None,
                is_group_hint: None,
                self_conv_id: None,
                name_lookup: None,
            };
            let events = extract_batch_events(&root, "", &opts);
            let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
            BatchApplyDelta {
                applied_count: count,
                updates: Vec::new(),
                preview_overrides: Vec::new(),
                persist_conversations: false,
            }
        };
        self.record(
            "apply_batch",
            json!({
                "cmd": cmd,
                "increment_unread": increment_unread,
                "notify_incoming": notify_incoming,
                "payload": Value::Object(payload),
            }),
        );
        delta
    }

    async fn apply_parsed_events(
        &self,
        cmd: u16,
        increment_unread: bool,
        notify_incoming: bool,
        envelope: TypedChatEnvelope,
    ) -> BatchApplyDelta {
        let profile = self
            .self_profile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let events = if let Some(p) = profile {
            let mut names = Vec::new();
            for uid in &envelope.uids {
                if self.is_u3 {
                    if let Some(info) = self.lookup_person(uid) {
                        names.push((uid.clone(), info));
                    }
                } else if uid == &p.user_id {
                    names.push((
                        uid.clone(),
                        NameLookup {
                            name: p.display_name.clone(),
                            avatar: p.avatar.clone(),
                        },
                    ));
                }
            }
            envelope
                .payload
                .resolve(&p.user_id, p.self_conv_id.as_deref(), &names)
                .unwrap_or(envelope.events)
        } else {
            envelope.events
        };
        let serialized: Vec<Value> = events
            .iter()
            .filter(|ev| !matches!(ev, ParsedWireEvent::Ignore))
            .map(serialize_parsed_wire_event)
            .collect();
        let delta = if self.is_u3 {
            self.apply_events_pass1(&events, increment_unread, true)
        } else {
            BatchApplyDelta::default()
        };
        self.record(
            "apply_parsed_events",
            json!({
                "cmd": cmd,
                "increment_unread": increment_unread,
                "notify_incoming": notify_incoming,
                "events": serialized,
            }),
        );
        delta
    }

    async fn mobile_sync(&self, events: Vec<MobileSyncEvent>) {
        let serialized: Vec<Value> = events.iter().map(serialize_mobile_sync_event).collect();
        self.record("mobile_sync", json!({ "events": serialized }));
    }

    async fn e2ee_signal(&self, cmd: u16, payload: Map<String, Value>) {
        self.record(
            "e2ee_signal",
            json!({ "cmd": cmd, "payload": Value::Object(payload) }),
        );
    }

    async fn e2ee_deliver_reports(&self, cmd: u16, payload: Map<String, Value>) {
        self.record(
            "e2ee_deliver_reports",
            json!({ "cmd": cmd, "payload": Value::Object(payload) }),
        );
    }

    async fn e2ee_connected(&self, uid: String) {
        self.record("e2ee_connected", json!({ "uid": uid }));
    }

    async fn e2ee_disconnected(&self) {
        self.record("e2ee_disconnected", json!({}));
    }

    async fn voip_control(&self, act: String, raw_data: Value, data: Map<String, Value>) {
        self.record(
            "voip_control",
            json!({ "act": act, "raw_data": raw_data, "data": Value::Object(data) }),
        );
    }

    async fn show_typing(&self, conv_id: String, uid: String, on_pc: bool) {
        self.record(
            "show_typing",
            json!({ "conv_id": conv_id, "uid": uid, "on_pc": on_pc }),
        );
    }

    async fn pin_topic(&self, conv_id: String) -> bool {
        self.record("pin_topic", json!({ "conv_id": conv_id }));
        self.is_u7
    }

    // U14: test-only host shim matching Swift `ZaloEngine.ensureMessageLoaded` until U14 lands on main.
    async fn ensure_message_loaded(&self, conv_id: String, message: ChatMessage) -> bool {
        if conv_id.is_empty() {
            return false;
        }
        let core = self
            .core_handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(core) = core else {
            return false;
        };
        let current = core
            .full_snapshot()
            .await
            .and_then(|snap| snap.messages.windows.get(&conv_id).cloned())
            .unwrap_or_default();
        if current.iter().any(|m| m.id == message.id) {
            return true;
        }
        let oldest_ts_ms = current.first().map(|m| m.date_ms);
        let mut loaded_rows: Vec<ChatMessage> = Vec::new();
        let mut has_more_older = false;
        if let Some(store_arc) = self.attached_store() {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if let Ok(window) =
                store.messages_around(&conv_id, message.date_ms, oldest_ts_ms, 20, 200)
            {
                has_more_older = window.has_more_older;
                for row in &window.messages {
                    if let Some(decoded) = decode_db_stored(row) {
                        loaded_rows.push(decoded);
                    }
                }
            }
        }
        let mut found_target = false;
        for row_msg in loaded_rows {
            if row_msg.id == message.id {
                found_target = true;
            }
            core.send(Command::WriteThroughUpsertMessage {
                msg: Box::new(row_msg),
                replacing_client_id: None,
            });
        }
        if has_more_older {
            core.send(Command::WriteThroughSetHasMore {
                conv_id: conv_id.clone(),
                has_more: true,
            });
        }
        if !found_target
            && (message.conversation_id == conv_id || message.conversation_id.is_empty())
        {
            core.send(Command::WriteThroughUpsertMessage {
                msg: Box::new(message.clone()),
                replacing_client_id: None,
            });
        }
        let _ = core.settle().await;
        core.full_snapshot()
            .await
            .and_then(|snap| snap.messages.windows.get(&conv_id).cloned())
            .is_some_and(|list| list.iter().any(|m| m.id == message.id))
    }

    async fn group_notice(&self, act: String, data: Map<String, Value>, ts: i64) {
        self.record(
            "group_notice",
            json!({ "act": act, "data": Value::Object(data), "ts": ts }),
        );
    }

    async fn mute(
        &self,
        conv_id: String,
        set: bool,
        start: i64,
        start_explicit: bool,
        duration: i64,
    ) {
        let start_val = if start_explicit {
            Value::from(start)
        } else {
            Value::String("<volatile>".to_owned())
        };
        self.record(
            "mute",
            json!({ "conv_id": conv_id, "set": set, "start": start_val, "duration": duration }),
        );
    }

    async fn arm_poll_debounce(&self, poll_id: String, seq: u64, delay_ms: u64) -> bool {
        if !self.is_u12 {
            return false;
        }
        let now = self.virtual_now_ms();
        let fire_at_ms = now + i64::try_from(delay_ms).unwrap_or(i64::MAX);
        let mut timers = self
            .virtual_poll_timers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        timers.retain(|(pid, _, _)| pid != &poll_id);
        timers.push((poll_id, seq, fire_at_ms));
        true
    }

    async fn cancel_all_poll_debounces(&self) {
        if self.is_u12 {
            self.clear_virtual_poll_timers();
        }
    }
}

fn serialize_mobile_sync_event(ev: &MobileSyncEvent) -> Value {
    match ev {
        MobileSyncEvent::TransferAfterLogin { temp_key } => {
            json!({ "kind": "transfer_after_login", "temp_key": temp_key })
        }
        MobileSyncEvent::WaitingConfirmOnPhone { sync_id } => {
            json!({ "kind": "waiting_confirm_on_phone", "sync_id": sync_id })
        }
        MobileSyncEvent::UserConfirmed => json!({ "kind": "user_confirmed" }),
        MobileSyncEvent::UserRejected => json!({ "kind": "user_rejected" }),
        MobileSyncEvent::MobileBusy => json!({ "kind": "mobile_busy" }),
        MobileSyncEvent::UploadBatch {
            sync_id,
            url,
            batch_type,
            idx,
            is_last,
        } => json!({
            "kind": "upload_batch",
            "sync_id": sync_id,
            "url": url,
            "batch_type": batch_type,
            "idx": idx,
            "is_last": is_last,
        }),
    }
}

fn serialize_parsed_wire_event(ev: &ParsedWireEvent) -> Value {
    match ev {
        ParsedWireEvent::Message(msg, stored) => json!({
            "kind": "message",
            "conv_id": msg.conversation_id,
            "msg_id": msg.id,
            "client_id": stored.client_id,
            "sender_id": msg.sender_id,
            "sender_name": msg.sender_name,
            "sender_avatar": msg.sender_avatar,
            "is_mine": msg.is_mine,
            "kind_tag": stored.kind_tag,
            "text": msg.text,
            "ts_ms": stored.ts_ms,
            "status": stored.status,
            "is_e2ee": msg.is_e2ee,
        }),
        ParsedWireEvent::Reaction {
            conv_id,
            msg_id,
            cli_msg_id,
            sender_id,
            r_type,
            r_icon,
            event_id,
            react_client_id,
            ts_ms,
            seq_id,
            sender_name,
        } => json!({
            "kind": "reaction",
            "conv_id": conv_id,
            "msg_id": msg_id,
            "cli_msg_id": cli_msg_id,
            "sender_id": sender_id,
            "sender_name": sender_name,
            "r_type": r_type,
            "r_icon": r_icon,
            "event_id": event_id,
            "react_client_id": react_client_id,
            "ts_ms": ts_ms,
            "seq_id": seq_id,
        }),
        ParsedWireEvent::Undo {
            conv_id,
            msg_id,
            cli_msg_id,
        } => json!({
            "kind": "undo",
            "conv_id": conv_id,
            "msg_id": msg_id,
            "cli_msg_id": cli_msg_id,
        }),
        ParsedWireEvent::Delete {
            conv_id,
            msg_id,
            cli_msg_id,
        } => json!({
            "kind": "delete",
            "conv_id": conv_id,
            "msg_id": msg_id,
            "cli_msg_id": cli_msg_id,
        }),
        ParsedWireEvent::Typing {
            conv_id,
            sender_id,
            is_group,
        } => json!({
            "kind": "typing",
            "conv_id": conv_id,
            "sender_id": sender_id,
            "is_group": is_group,
        }),
        ParsedWireEvent::Ignore => json!({ "kind": "ignore" }),
    }
}

fn extract_seed_domains(seed: &Seed) -> Option<ZaloDomains> {
    if let Some(d) = seed.domains.as_ref()
        && d.as_object().is_some_and(|m| !m.is_empty())
        && let Ok(parsed) = serde_json::from_value::<ZaloDomains>(d.clone())
    {
        return Some(parsed);
    }
    if let Some(saved) = seed.saved_session.as_ref()
        && let Some(d) = saved.get("domains")
        && let Ok(parsed) = serde_json::from_value::<ZaloDomains>(d.clone())
    {
        return Some(parsed);
    }
    None
}

fn extract_seed_secret_key(seed: &Seed) -> Option<Vec<u8>> {
    let saved = seed.saved_session.as_ref()?;
    let enk = saved
        .get("plainAccount")
        .and_then(|a| a.get("zpwEnk"))
        .and_then(Value::as_str)?;
    let key = parse_secret_key(enk);
    (key.len() == 16 || key.len() == 32).then_some(key)
}

fn parse_command(cmd: &str, args: &Value) -> Result<Command, String> {
    match cmd {
        "start" => Ok(Command::Start),
        "refresh_qr" => Ok(Command::RefreshQr),
        "log_out" => Ok(Command::LogOut),
        "session_expired" => {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Ok(Command::SessionExpired { reason })
        }
        "apply_account_profile" => {
            let account: LoginAccount = serde_json::from_value(args.clone())
                .map_err(|e| format!("invalid apply_account_profile args: {e}"))?;
            Ok(Command::ApplyAccountProfile(account))
        }
        "drain_chat_polling" => {
            let max_batches = args
                .get("max_batches")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(3);
            let notify_incoming = args
                .get("notify_incoming")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(Command::DrainChatPolling {
                max_batches,
                notify_incoming,
            })
        }
        other => Err(format!("unknown step cmd: {other}")),
    }
}

fn apply_contacts_json(contacts: &Value, table: &mut IdentityTable) {
    if let Some(b) = contacts.get("friends_loaded").and_then(Value::as_bool) {
        table.friends_loaded = b;
    }
    if let Some(b) = contacts.get("groups_loaded").and_then(Value::as_bool) {
        table.groups_loaded = b;
    }
    if let Some(arr) = contacts.get("friends").and_then(Value::as_array) {
        table.friends.clear();
        for row in arr {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let avatar = row
                .get("avatar")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            table.friends.push(FriendIdentity {
                id: id.to_owned(),
                name,
                avatar,
            });
        }
    }
    if let Some(arr) = contacts.get("groups").and_then(Value::as_array) {
        table.groups.clear();
        for row in arr {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let avatar = row
                .get("avatar")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let members = row.get("members").and_then(Value::as_i64).unwrap_or(0);
            table.groups.push(GroupIdentity {
                id: id.to_owned(),
                name,
                avatar,
                members,
            });
        }
    }
    if let Some(obj) = contacts.get("aliases").and_then(Value::as_object) {
        table.aliases.clear();
        for (k, v) in obj {
            if let Some(val) = v.as_str() {
                table.aliases.insert(k.clone(), val.to_owned());
            }
        }
    }
    if let Some(obj) = contacts.get("cached_profiles").and_then(Value::as_object) {
        table.cached_profiles.clear();
        for (k, v) in obj {
            let name = v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let avatar = v
                .get("avatar")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            table
                .cached_profiles
                .insert(k.clone(), CachedProfile { name, avatar });
        }
    }
    if let Some(obj) = contacts.get("cached_groups").and_then(Value::as_object) {
        table.cached_groups.clear();
        for (k, v) in obj {
            let name = v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let avatar = v
                .get("avatar")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let members = v.get("members").and_then(Value::as_i64).unwrap_or(0);
            table.cached_groups.insert(
                k.clone(),
                CachedGroup {
                    name,
                    avatar,
                    members,
                },
            );
        }
    }
    if let Some(obj) = contacts.get("friend_global_ids").and_then(Value::as_object) {
        for (uid, v) in obj {
            if let Some(gid) = v.as_str()
                && !uid.is_empty()
                && !gid.is_empty()
            {
                table.friend_global_ids.insert(uid.clone(), gid.to_owned());
            }
        }
    }
}

fn seed_sqlite_store(user_id: &str, data_dir: &std::path::Path, seed: &Seed) -> Result<(), String> {
    let acc_dir = data_dir.join("accounts").join(user_id);
    std::fs::create_dir_all(&acc_dir).map_err(|e| format!("create accounts dir: {e}"))?;
    let db_path = acc_dir.join("history.sqlite3");
    let mut store = Store::open(&db_path).map_err(|e| format!("open sqlite store: {e}"))?;

    if let Some(ids) = &seed.pinned_ids {
        store
            .set_preference_strings("pinnedIds", ids)
            .map_err(|e| format!("seed pinnedIds: {e}"))?;
    }
    if let Some(ids) = &seed.archived_ids {
        store
            .set_preference_strings("archivedIds", ids)
            .map_err(|e| format!("seed archivedIds: {e}"))?;
    }
    if let Some(ids) = &seed.unread_marks {
        store
            .set_preference_strings("unreadMarks", ids)
            .map_err(|e| format!("seed unreadMarks: {e}"))?;
    }
    if let Some(ids) = &seed.hidden_ids {
        store
            .set_preference_strings("hiddenIds", ids)
            .map_err(|e| format!("seed hiddenIds: {e}"))?;
    }
    if let Some(np) = &seed.notif_prefs
        && !np.is_null()
    {
        if let Some(enabled) = np.get("enabled").and_then(Value::as_bool) {
            store
                .set_preference_bool("notifEnabled", enabled)
                .map_err(|e| format!("seed notifEnabled: {e}"))?;
        }
        if let Some(sound) = np.get("sound").and_then(Value::as_bool) {
            store
                .set_preference_bool("notifSound", sound)
                .map_err(|e| format!("seed notifSound: {e}"))?;
        }
        if let Some(arr) = np.get("muted_threads").and_then(Value::as_array) {
            let rows: Vec<Value> = arr
                .iter()
                .filter_map(|row| {
                    let id = row.get("id").and_then(Value::as_str)?;
                    if id.is_empty() {
                        return None;
                    }
                    let st = row.get("start_time").and_then(Value::as_f64).unwrap_or(0.0);
                    let dur = row.get("duration").and_then(Value::as_f64).unwrap_or(-1.0);
                    Some(json!({
                        "id": id,
                        "startTime": st,
                        "duration": dur,
                    }))
                })
                .collect();
            if let Ok(bytes) = serde_json::to_vec(&rows) {
                store
                    .set_preference_data("mutedThreads", &bytes)
                    .map_err(|e| format!("seed mutedThreads: {e}"))?;
            }
        }
    }
    if let Some(ids) = &seed.starred_ids {
        store
            .set_preference_strings("starredIds", ids)
            .map_err(|e| format!("seed starredIds: {e}"))?;
    }
    if let Some(ids) = &seed.seen_reaction_event_ids {
        store
            .set_preference_strings("seenReactionEventIds", ids)
            .map_err(|e| format!("seed seenReactionEventIds: {e}"))?;
    }
    if !seed.e2ee_threads.is_empty() {
        store
            .set_preference_strings("e2eeThreadsV1", &seed.e2ee_threads)
            .map_err(|e| format!("seed e2eeThreadsV1: {e}"))?;
    }
    if let Some(md5) = &seed.hidden_pin_md5
        && !md5.is_empty()
    {
        store
            .set_preference_string("hiddenPinMD5", md5)
            .map_err(|e| format!("seed hiddenPinMD5: {e}"))?;
    }
    if let Some(sha) = &seed.hidden_pin_hash
        && !sha.is_empty()
    {
        store
            .set_preference_string("hiddenPinHash", sha)
            .map_err(|e| format!("seed hiddenPinHash: {e}"))?;
    }
    if let Some(labels) = &seed.labels_pref
        && !labels.is_null()
    {
        let bytes = canonical_json_string(labels).into_bytes();
        store
            .set_preference_data("labels", &bytes)
            .map_err(|e| format!("seed labels: {e}"))?;
    }
    if let Some(ranks) = &seed.activity_ranks
        && !ranks.is_null()
    {
        let bytes = canonical_json_string(ranks).into_bytes();
        store
            .set_preference_data("activityRanks", &bytes)
            .map_err(|e| format!("seed activityRanks: {e}"))?;
    }
    // U13
    if let Some(recents) = &seed.recent_stickers
        && !recents.is_null()
    {
        let bytes = canonical_json_string(recents).into_bytes();
        store
            .set_preference_data("recentStickers", &bytes)
            .map_err(|e| format!("seed recentStickers: {e}"))?;
    }
    if let Some(suggest) = seed.sticker_suggest {
        store
            .set_preference_bool("stickerSuggest", suggest)
            .map_err(|e| format!("seed stickerSuggest: {e}"))?;
    }
    // U4-bootstrap
    if let Some(ts) = &seed.history_full_refresh_at
        && !ts.is_empty()
    {
        store
            .set_preference_string("historyFullRefreshAt", ts)
            .map_err(|e| format!("seed historyFullRefreshAt: {e}"))?;
    }
    if let Some(contacts) = &seed.contacts {
        if let Some(v) = contacts.get("aliases")
            && !v.is_null()
        {
            let _ = store.set_preference_data("aliases", canonical_json_string(v).as_bytes());
        }
        if let Some(v) = contacts.get("cached_profiles")
            && !v.is_null()
        {
            let _ =
                store.set_preference_data("cachedProfiles", canonical_json_string(v).as_bytes());
        }
        if let Some(v) = contacts.get("cached_groups")
            && !v.is_null()
        {
            let _ = store.set_preference_data("cachedGroups", canonical_json_string(v).as_bytes());
        }
        if let Some(v) = contacts.get("friend_global_ids")
            && !v.is_null()
        {
            let _ = store.set_preference_data("gidToUidMap", canonical_json_string(v).as_bytes());
        }
    }
    if let Some(conv_rows) = &seed.local_conversations
        && !conv_rows.is_empty()
    {
        let stored: Vec<StoredConversation> = conv_rows
            .iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?.to_owned();
                Some(StoredConversation {
                    id,
                    is_group: row
                        .get("is_group")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    name: row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    avatar: row
                        .get("avatar")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    pinned: row.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                    members: row.get("members").and_then(Value::as_i64).unwrap_or(0),
                    unread: row.get("unread").and_then(Value::as_i64).unwrap_or(0),
                    preview_text: row
                        .get("preview_text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    preview_ts_ms: row
                        .get("preview_ts_ms")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    preview_from_me: row
                        .get("preview_from_me")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    updated_at_ms: row
                        .get("updated_at_ms")
                        .and_then(Value::as_i64)
                        .unwrap_or(1_700_000_000_000),
                })
            })
            .collect();
        store
            .save_conversations(&stored)
            .map_err(|e| format!("seed local_conversations: {e}"))?;
    }
    if let Some(msg_rows) = &seed.local_messages
        && !msg_rows.is_empty()
    {
        let stored: Vec<StoredMessage> = msg_rows
            .iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?.to_owned();
                let conv_id = row.get("conv_id").and_then(Value::as_str)?.to_owned();
                let client_id = row
                    .get("client_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned();
                let sender_id = row
                    .get("sender_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let sender_name = row
                    .get("sender_name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let sender_avatar = row
                    .get("sender_avatar")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let is_mine = row.get("is_mine").and_then(Value::as_bool).unwrap_or(false);
                let text = row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let kind_tag = row
                    .get("kind_tag")
                    .and_then(Value::as_str)
                    .unwrap_or("text")
                    .to_owned();
                let ts_ms = row.get("ts_ms").and_then(Value::as_i64).unwrap_or(0);
                let status = row
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("sent")
                    .to_owned();
                let raw_json_data = if let Some(raw_obj) = row.get("raw_json")
                    && !raw_obj.is_null()
                {
                    canonical_json_string(raw_obj).into_bytes()
                } else {
                    let is_e2ee = row.get("is_e2ee").and_then(Value::as_bool).unwrap_or(false);
                    let mut fallback = json!({
                        "id": id,
                        "conversationId": conv_id,
                        "clientId": client_id,
                        "senderId": sender_id,
                        "senderName": sender_name,
                        "senderAvatar": sender_avatar,
                        "isMine": is_mine,
                        "text": text,
                        "date": ts_ms,
                        "status": status,
                        "isE2EE": is_e2ee,
                        "kind": row.get("kind").cloned().unwrap_or_else(|| json!({ "type": kind_tag })),
                    });
                    if let Some(reactions) = row.get("reactions")
                        && !reactions.is_null()
                        && let Some(obj) = fallback.as_object_mut()
                    {
                        obj.insert("reactions".to_owned(), reactions.clone());
                    }
                    canonical_json_string(&fallback).into_bytes()
                };
                Some(StoredMessage {
                    id,
                    conv_id,
                    client_id,
                    sender_id,
                    sender_name,
                    sender_avatar,
                    is_mine,
                    text,
                    kind_tag,
                    ts_ms,
                    status,
                    raw_json_data,
                })
            })
            .collect();
        store
            .save_messages(&stored)
            .map_err(|e| format!("seed local_messages: {e}"))?;
    }
    Ok(())
}

struct LogCapturingRunner<R> {
    inner: Arc<R>,
    send_logs: Arc<Mutex<Vec<String>>>,
    action_logs: Arc<Mutex<Vec<String>>>,
    group_logs: Arc<Mutex<Vec<String>>>,
    pin_logs: Arc<Mutex<Vec<String>>>,
}

impl<R: EffectRunner> EffectRunner for LogCapturingRunner<R> {
    fn dispatch(&self, effects: Vec<Effect>, sink: ActorSink) {
        {
            let mut s_logs = self
                .send_logs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut a_logs = self
                .action_logs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut g_logs = self
                .group_logs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut p_logs = self.pin_logs.lock().unwrap_or_else(PoisonError::into_inner);
            for eff in &effects {
                if let Effect::EngineLog(line) = eff {
                    if line.starts_with("sendText ") {
                        s_logs.push(line.clone());
                    }
                    if line.starts_with("react failed")
                        || line.starts_with("recall failed")
                        || line.starts_with("autodelete: ")
                    {
                        a_logs.push(line.clone());
                    }
                    if line.starts_with("group create failed: ")
                        || line.starts_with("group avatar upload failed: ")
                        || line.starts_with("rename group failed: ")
                        || line.starts_with("invite group members failed: ")
                        || line.starts_with("kick group member failed: ")
                        || line.starts_with("leave group failed: ")
                        || line.starts_with("group admin: failed code=")
                    {
                        g_logs.push(line.clone());
                    }
                    if line.starts_with("pins: ") {
                        p_logs.push(line.clone());
                    }
                }
            }
        }
        self.inner.dispatch(effects, sink);
    }

    fn shutdown(&self) {
        self.inner.shutdown();
    }
}

fn enrich_send_message_json(m: &ChatMessage, base: &mut Map<String, Value>) {
    base.insert(
        "status".to_owned(),
        Value::String(m.status.raw_value().to_owned()),
    );
    let quote_val = match &m.quote {
        Some(q) => json!({
            "sender_name": q.sender_name,
            "text": q.text,
            "msg_id": q.msg_id,
            "cli_msg_id": q.cli_msg_id,
        }),
        None => Value::Null,
    };
    base.insert("quote".to_owned(), quote_val);
    let mentions: Vec<Value> = m
        .mentions
        .iter()
        .map(|mn| {
            json!({
                "uid": mn.uid,
                "pos": mn.pos,
                "len": mn.len,
                "is_all": mn.is_all,
            })
        })
        .collect();
    base.insert("mentions".to_owned(), Value::Array(mentions));
    let styles: Vec<Value> = m
        .text_styles
        .iter()
        .map(|st| {
            json!({
                "start": st.start,
                "len": st.len,
                "st": st.st,
            })
        })
        .collect();
    base.insert("text_styles".to_owned(), Value::Array(styles));
    base.insert("ttl_ms".to_owned(), json!(m.ttl_ms));
    base.insert("urgency".to_owned(), json!(m.urgency));
    let forward = match m.menu.forward {
        Availability::Hidden => "hidden",
        Availability::Available => "available",
        Availability::Blocked => "blocked",
    };
    let delete_val = match m.menu.delete {
        None => Value::Null,
        Some(DeleteMode::Plain) => Value::String("plain".to_owned()),
        Some(DeleteMode::ForMe) => Value::String("for_me".to_owned()),
    };
    let star_val = match m.menu.star {
        None => Value::Null,
        Some(StarMode::Star) => Value::String("star".to_owned()),
        Some(StarMode::Unstar) => Value::String("unstar".to_owned()),
        Some(StarMode::Blocked) => Value::String("blocked".to_owned()),
    };
    base.insert(
        "menu".to_owned(),
        json!({
            "forward": forward,
            "recall": m.menu.recall,
            "delete": delete_val,
            "pin": m.menu.pin,
            "star": star_val,
            "starred": m.menu.starred,
            "pinned": m.menu.pinned,
            "protected": m.menu.is_protected,
        }),
    );
}

fn encode_cloud_breakdown(b: &CloudBreakdown) -> Value {
    json!({
        "photo": b.photo,
        "video": b.video,
        "file": b.file,
        "voice": b.voice,
        "total": b.total(),
    })
}

fn encode_cloud_plan(p: &CloudPlan) -> Value {
    json!({
        "kind": p.kind.as_str(),
        "name": p.name,
        "quota": p.quota,
        "usage": p.usage,
        "family": p.family,
        "cloud_media": p.cloud_media,
        "message_backup": p.message_backup,
        "my_cloud": p.my_cloud,
        "expire_at_ms": p.expire_at_ms,
        "auto_renew": p.auto_renew,
        "months": p.months,
        "has_key": p.has_key,
        "backup_media": p.backup_media,
        "backup_my_cloud": p.backup_my_cloud,
        "backup_messages": p.backup_messages,
        "file_limit": p.file_limit,
    })
}

fn encode_cloud_conversation(c: &CloudConversation) -> Value {
    json!({
        "id": c.id,
        "name": c.name,
        "avatar": c.avatar,
        "is_group": c.is_group,
        "total": c.total,
        "last_activity_ms": c.last_activity_ms,
    })
}

fn encode_cloud_settings(s: &CloudSettings) -> Value {
    json!({
        "offload_enabled": s.offload_enabled,
        "offload_available": s.offload_available,
        "last_offload_at_ms": s.last_offload_at_ms,
        "last_offload_size": s.last_offload_size,
        "ttl_days": s.ttl_days,
    })
}

fn encode_cloud_state(s: &CloudSnapshotState) -> Value {
    json!({
        "plan": s.plan.as_ref().map(encode_cloud_plan),
        "media": encode_cloud_breakdown(&s.media),
        "my_cloud_types": encode_cloud_breakdown(&s.my_cloud_types),
        "conversations": s.conversations.iter().map(encode_cloud_conversation).collect::<Vec<_>>(),
        "settings": encode_cloud_settings(&s.settings),
        "changed": s.changed,
        "loaded": s.loaded,
        "hidden_lookup": s.hidden_lookup,
        "self_id": s.self_id,
    })
}

fn encode_cloud_item(item: &CloudItem) -> Value {
    json!({
        "id": item.id,
        "kind": item.kind.as_str(),
        "conv_id": item.conversation_id,
        "conv_name": item.conversation_name,
        "size": item.size,
        "date_ms": item.date_ms,
        "title": item.title,
        "ext": item.ext,
        "duration": item.duration.round() as i64,
        "width": item.width,
        "height": item.height,
    })
}

fn encode_cloud_page(page: &CloudPage) -> Value {
    json!({
        "items": page.items.iter().map(encode_cloud_item).collect::<Vec<_>>(),
        "has_more": page.has_more,
        "error": page.error,
    })
}

fn encode_cloud_fetch(fetch: &CloudFetch) -> Value {
    match fetch {
        CloudFetch::Ready(file) => {
            let url = if file.path.starts_with('/') {
                format!("file://{}", file.path)
            } else {
                format!("file:///{}", file.path)
            };
            json!({
                "status": "ready",
                "file": {
                    "url": url,
                    "kind": file.kind.as_str(),
                    "title": file.title,
                    "ext": file.ext,
                    "size": file.size,
                    "date_ms": file.date_ms,
                },
            })
        }
        CloudFetch::Expired => json!({ "status": "expired" }),
        CloudFetch::Failed(err) => json!({ "status": "failed", "error": err }),
    }
}

fn encode_media_resolution(res: &MediaResolutionOutcome) -> Value {
    match res {
        MediaResolutionOutcome::File(path) => json!({ "state": "file", "path": path }),
        MediaResolutionOutcome::Expired => json!({ "state": "expired" }),
        MediaResolutionOutcome::Unavailable => json!({ "state": "unavailable" }),
        MediaResolutionOutcome::Unsupported => json!({ "state": "unsupported" }),
    }
}

fn encode_cloud_action_result(res: &CloudActionResult) -> Value {
    json!({
        "ok": res.ok,
        "deleted": res.deleted,
        "failed": res.failed,
        "error": res.error,
    })
}

fn decode_step_message(msg_json: &Value, fallback_conv_id: &str) -> Option<ChatMessage> {
    let mut obj = msg_json.as_object()?.clone();
    let pairs = [
        ("conversationId", "conv_id"),
        ("clientId", "client_id"),
        ("senderId", "sender_id"),
        ("senderName", "sender_name"),
        ("senderAvatar", "sender_avatar"),
        ("isMine", "is_mine"),
        ("isE2EE", "is_e2ee"),
        ("date", "date_ms"),
    ];
    for (camel, snake) in pairs {
        if !obj.contains_key(camel)
            && let Some(v) = obj.get(snake).cloned()
        {
            obj.insert(camel.to_owned(), v);
        }
    }
    if let Some(kind_str) = obj.get("kind").and_then(Value::as_str).map(str::to_owned) {
        obj.insert("kind".to_owned(), json!({ "type": kind_str }));
    }
    ChatMessage::from_json(&obj, fallback_conv_id)
}

#[derive(Clone, Default)]
struct TestSelection {
    conv_id: String,
    ids: Vec<String>,
    anchor: Option<String>,
}

fn is_selectable_msg(m: &ChatMessage) -> bool {
    !matches!(
        m.kind,
        Kind::System | Kind::Notice { .. } | Kind::Ecard(_) | Kind::Poll(_)
    ) && m.status != Status::Sending
}

fn encode_forward_outcome_json(outcome: &ForwardOutcome) -> Value {
    match outcome {
        ForwardOutcome::Done(text) => json!({
            "status": "done",
            "text": text,
        }),
        ForwardOutcome::Pending(text) => json!({
            "status": "pending",
            "text": text,
        }),
        ForwardOutcome::Failed(text) => json!({
            "status": "failed",
            "text": text,
        }),
    }
}

fn encode_u12_poll_detail(d: &olaz_core::PollDetail) -> Value {
    let opts: Vec<Value> = d
        .options
        .iter()
        .map(|opt| {
            let w = d.weight(opt);
            json!({
                "id": opt.id,
                "content": opt.content,
                "votes": opt.votes,
                "voted": opt.voted,
                "weight": w,
            })
        })
        .collect();
    json!({
        "id": d.id,
        "group_id": d.group_id,
        "question": d.question,
        "creator": d.creator,
        "creator_name": d.creator_name,
        "created_ms": d.created_ms,
        "expires_ms": d.expires_ms,
        "closed": d.closed,
        "joined": d.joined,
        "multi": d.multi,
        "allow_add": d.allow_add,
        "anonymous": d.anonymous,
        "hide_preview": d.hide_preview,
        "voter_count": d.voter_count,
        "can_close": d.can_close,
        "total_votes": d.total_votes(),
        "results_hidden": d.results_hidden(),
        "voters_visible": d.voters_visible(),
        "options": opts,
    })
}

fn encode_u12_poll_pin_state(p: &olaz_core::PollPinState) -> Value {
    json!({
        "ready": p.ready,
        "can_pin": p.can_pin,
        "pinned": p.pinned,
        "limit": p.limit,
        "offers_pin": p.offers_pin(),
    })
}

fn encode_u12_board_pin_list(list: &olaz_core::BoardPinList) -> Value {
    let items: Vec<Value> = list
        .items
        .iter()
        .map(|item| {
            json!({
                "ref": item.ref_id,
                "kind": item.kind,
                "title": item.title,
                "sender": item.sender,
                "thumbnail": item.thumbnail,
                "msg_id": item.msg_id,
                "cli_msg_id": item.cli_msg_id,
            })
        })
        .collect();
    json!({
        "ready": list.ready,
        "can_pin": list.can_pin,
        "limit": list.limit,
        "items": items,
    })
}

fn compute_u12_group_roles(info: &Map<String, Value>) -> Value {
    let owner = olaz_wire::strip_user_prefix(&olaz_json::string(
        info.get("creatorId")
            .or_else(|| info.get("creator_id"))
            .or_else(|| info.get("ownerId")),
    ));
    let mut admins = std::collections::BTreeSet::new();
    for key in ["adminIds", "admin_ids", "admins"] {
        if let Some(arr) = info.get(key).and_then(Value::as_array) {
            for raw in arr {
                let uid = olaz_wire::strip_user_prefix(&olaz_json::string(Some(raw)));
                if !uid.is_empty() && uid != "0" && uid != owner {
                    admins.insert(uid);
                }
            }
        }
    }
    let join_approval = info
        .get("setting")
        .and_then(Value::as_object)
        .is_some_and(|s| olaz_json::int64(s.get("joinAppr")) == Some(1));
    let admins_vec: Vec<Value> = admins.into_iter().map(Value::String).collect();
    json!({
        "owner": owner,
        "admins": admins_vec,
        "join_approval": join_approval,
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "layers MessageActionSnapshot + ContactSnapshot + GroupSnapshot + PollSnapshot 1:1"
)]
fn enrich_u12_snapshot(
    obj: &mut Map<String, Value>,
    full: &olaz_core::state::CoreSnapshot,
    host: &RecordingHost,
    results: &BTreeMap<String, Value>,
    watched_check_ids: Option<&[String]>,
    seeded_member_cache: Option<&Value>,
) {
    // MessageActionSnapshot + ContactSnapshot message enrichments
    if let Some(Value::Object(msgs_obj)) = obj.get_mut("messages") {
        for (conv_id, list) in &full.messages.windows {
            if let Some(Value::Array(arr)) = msgs_obj.get_mut(conv_id)
                && arr.len() == list.len()
            {
                for (m, item) in list.iter().zip(arr.iter_mut()) {
                    if let Value::Object(map) = item {
                        let buttons: Vec<Value> = m
                            .card_buttons
                            .iter()
                            .map(|b| {
                                json!({
                                    "ref": b.r#ref,
                                    "label": b.label,
                                    "enabled": b.enabled,
                                    "help": b.help,
                                })
                            })
                            .collect();
                        map.insert("buttons".to_owned(), Value::Array(buttons));
                        if let Some(Value::Array(r_arr)) = map.get_mut("reactions")
                            && r_arr.len() == m.reactions.len()
                        {
                            for (r, r_item) in m.reactions.iter().zip(r_arr.iter_mut()) {
                                if let Value::Object(r_map) = r_item {
                                    let names: Vec<Value> =
                                        r.names.iter().cloned().map(Value::String).collect();
                                    r_map.insert("names".to_owned(), Value::Array(names));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    obj.insert("delete_undo".to_owned(), Value::Null);
    obj.insert("message_confirm".to_owned(), Value::Null);
    obj.insert("auto_delete".to_owned(), Value::Null);
    obj.insert("starred_ids".to_owned(), json!([]));
    obj.insert("prune_next_expiry_ms".to_owned(), Value::Null);

    let mut cached_profiles = Map::new();
    for (k, p) in &full.contacts.cached_profiles {
        cached_profiles.insert(
            k.clone(),
            json!({
                "name": p.name,
                "avatar": p.avatar,
            }),
        );
    }
    obj.insert("cached_profiles".to_owned(), Value::Object(cached_profiles));
    obj.insert("action_logs".to_owned(), json!([]));

    // Store enrichments (MessageActionSnapshot + ContactSnapshot + GroupSnapshot)
    if let Some(store_arc) = host.attached_store()
        && let Some(Value::Object(store_obj)) = obj.get_mut("store")
    {
        let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored_msgs = store.load_all_messages().unwrap_or_default();
        stored_msgs.sort_by(|a, b| {
            a.conv_id
                .cmp(&b.conv_id)
                .then_with(|| a.ts_ms.cmp(&b.ts_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
        if let Some(Value::Array(existing)) = store_obj.get_mut("messages")
            && existing.len() == stored_msgs.len()
        {
            for (row, item) in stored_msgs.iter().zip(existing.iter_mut()) {
                if let Value::Object(map) = item {
                    let decoded = decode_stored_message(&to_wire_stored(row));
                    let reactions_json: Vec<Value> = decoded
                        .as_ref()
                        .map(|d| {
                            d.reactions
                                .iter()
                                .map(|r| {
                                    let icon = if !r.icon.emoji.is_empty() {
                                        &r.icon.emoji
                                    } else if !r.icon.key.is_empty() {
                                        &r.icon.key
                                    } else {
                                        &r.icon.r#type
                                    };
                                    json!({
                                        "icon": icon,
                                        "count": r.count,
                                        "includes_me": r.includes_me,
                                        "names": r.names,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    map.insert("reactions".to_owned(), Value::Array(reactions_json));
                    map.insert(
                        "starred".to_owned(),
                        Value::Bool(decoded.as_ref().is_some_and(|d| d.menu.starred)),
                    );
                }
            }
        }
        if let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs") {
            let mut starred_ids = store
                .get_preference_strings("starredIds")
                .unwrap_or_default();
            starred_ids.sort();
            prefs_obj.insert("starred_ids".to_owned(), json!(starred_ids));
            let seen_ids = store
                .get_preference_strings("seenReactionEventIds")
                .unwrap_or_default();
            prefs_obj.insert("seen_reaction_event_ids".to_owned(), json!(seen_ids));

            let mut cg_pref = Map::new();
            if let Ok(Some(bytes)) = store.get_preference_data("cachedGroups")
                && let Ok(parsed) = serde_json::from_slice::<BTreeMap<String, CachedGroup>>(&bytes)
            {
                for (k, cg) in parsed {
                    cg_pref.insert(
                        k,
                        json!({
                            "name": cg.name,
                            "avatar": cg.avatar,
                            "members": cg.members,
                        }),
                    );
                }
            }
            prefs_obj.insert("cached_groups".to_owned(), Value::Object(cg_pref));
        }
    }

    // ContactSnapshot fields
    let friends_json: Vec<Value> = full
        .contacts
        .friends
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "name": f.name,
                "zalo_name": f.zalo_name,
                "avatar": f.avatar,
                "last_active_ms": f.last_active_ms,
                "online": f.online,
                "section": f.section,
                "sort_key": f.sort_key,
            })
        })
        .collect();
    let groups_json: Vec<Value> = full
        .contacts
        .groups
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "name": g.name,
                "avatar": g.avatar,
                "members": g.members,
                "sort_key": g.sort_key,
            })
        })
        .collect();
    let req_json = |r: &olaz_core::messages::FriendRequestEntry| -> Value {
        json!({
            "id": r.id,
            "name": r.name,
            "avatar": r.avatar,
            "message": r.message,
            "date_ms": r.time_ms,
        })
    };
    obj.insert(
        "contacts".to_owned(),
        json!({
            "friends": friends_json,
            "groups": groups_json,
            "received": full.contacts.received.iter().map(req_json).collect::<Vec<_>>(),
            "sent": full.contacts.sent.iter().map(req_json).collect::<Vec<_>>(),
            "pending_request_count": full.contacts.pending_request_count,
            "loading_requests": full.contacts.loading_requests,
            "search": {
                "status": "idle",
                "error": Value::Null,
                "user": Value::Null,
            },
            "notice": Value::Null,
            "friends_loaded": full.contacts.friends_loaded,
            "groups_loaded": full.contacts.groups_loaded,
        }),
    );
    obj.insert("blocked_users".to_owned(), Value::Null);
    let mut aliases_obj = Map::new();
    for (k, v) in &full.contacts.aliases {
        aliases_obj.insert(k.clone(), Value::String(v.clone()));
    }
    obj.insert("aliases".to_owned(), Value::Object(aliases_obj));

    let mut fg_obj = Map::new();
    for (uid, gid) in &full.contacts.friend_global_ids {
        fg_obj.insert(gid.clone(), Value::String(uid.clone()));
    }
    obj.insert("friend_global_ids".to_owned(), Value::Object(fg_obj));
    obj.insert("lookups".to_owned(), json!({}));
    obj.insert("last_alias_result".to_owned(), Value::Null);

    // GroupSnapshot fields
    let mut details_map: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut cached_group_details_obj = Map::new();
    for (clean_grid, raw_json) in &full.groups.details_json {
        if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(raw_json) {
            details_map.insert(clean_grid.clone(), parsed.clone());
            cached_group_details_obj.insert(clean_grid.clone(), Value::Object(parsed));
        }
    }
    obj.insert(
        "cached_group_details".to_owned(),
        Value::Object(cached_group_details_obj),
    );
    let member_cache_val = seeded_member_cache
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    obj.insert("group_member_cache".to_owned(), member_cache_val.clone());

    let mut cached_groups_obj = Map::new();
    for (gid, cg) in &full.groups.cached_groups {
        cached_groups_obj.insert(
            gid.clone(),
            json!({
                "name": cg.name,
                "avatar": cg.avatar,
                "members": cg.members,
            }),
        );
    }
    obj.insert("cached_groups".to_owned(), Value::Object(cached_groups_obj));

    let mut group_ids = std::collections::BTreeSet::new();
    for clean_grid in details_map.keys() {
        let gid = olaz_wire::group_conv_id(clean_grid);
        if !gid.is_empty() {
            group_ids.insert(gid);
        }
    }
    for g in &full.contacts.groups {
        if !g.id.is_empty() {
            group_ids.insert(g.id.clone());
        }
    }
    for gid in full.groups.cached_groups.keys() {
        if !gid.is_empty() {
            group_ids.insert(gid.clone());
        }
    }
    if let Some(mc_obj) = member_cache_val.as_object() {
        for gid in mc_obj.keys() {
            if !gid.is_empty() {
                group_ids.insert(gid.clone());
            }
        }
    }
    for conv in &full.conversations.conversations {
        if conv.is_group && !conv.id.is_empty() {
            group_ids.insert(conv.id.clone());
        }
    }
    let mut roles_obj = Map::new();
    let empty_map = Map::new();
    for gid in group_ids {
        let clean = olaz_wire::clean_group_id(&gid);
        let info = details_map.get(&clean).unwrap_or(&empty_map);
        roles_obj.insert(gid, compute_u12_group_roles(info));
    }
    obj.insert("group_roles".to_owned(), Value::Object(roles_obj));
    obj.insert("navigation_request".to_owned(), Value::Null);
    let mut results_obj = Map::new();
    for (k, v) in results {
        results_obj.insert(k.clone(), v.clone());
    }
    obj.insert("results".to_owned(), Value::Object(results_obj));
    obj.insert("group_logs".to_owned(), json!([]));

    // PollSnapshot fields
    let mut poll_details_obj = Map::new();
    for (pid, d) in &full.polls.details {
        poll_details_obj.insert(pid.clone(), encode_u12_poll_detail(d));
    }
    let failed_arr: Vec<Value> = full
        .polls
        .failed
        .iter()
        .cloned()
        .map(Value::String)
        .collect();
    let mut poll_pins_obj = Map::new();
    for (pid, p) in &full.polls.pins {
        poll_pins_obj.insert(pid.clone(), encode_u12_poll_pin_state(p));
    }
    obj.insert(
        "polls".to_owned(),
        json!({
            "details": poll_details_obj,
            "failed": failed_arr,
            "pins": poll_pins_obj,
        }),
    );

    let mut pins_obj = Map::new();
    for (conv_id, list) in &full.pins.lists {
        pins_obj.insert(conv_id.clone(), encode_u12_board_pin_list(list));
    }
    obj.insert("pins".to_owned(), Value::Object(pins_obj));

    let mask_watched = full.polls.clock.did_evict_watched;
    let watched_val = if mask_watched {
        Value::Null
    } else {
        let keys: Vec<Value> = full
            .polls
            .clock
            .watched
            .keys()
            .cloned()
            .map(Value::String)
            .collect();
        Value::Array(keys)
    };
    let watched_contains_val = if let (true, Some(check_ids)) = (mask_watched, watched_check_ids) {
        let mut m = Map::new();
        for id in check_ids {
            m.insert(
                id.clone(),
                Value::Bool(full.polls.clock.watched.contains_key(id)),
            );
        }
        Value::Object(m)
    } else {
        Value::Null
    };
    let check_set: std::collections::HashSet<&str> = watched_check_ids
        .map(|ids| ids.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut last_attempt_obj = Map::new();
    for (id, ms) in &full.polls.clock.last_attempt_ms {
        if mask_watched && !check_set.contains(id.as_str()) {
            continue;
        }
        last_attempt_obj.insert(id.clone(), json!(ms));
    }
    let pending_refresh_arr: Vec<Value> = full
        .polls
        .clock
        .pending_refresh_ids()
        .into_iter()
        .map(Value::String)
        .collect();
    obj.insert(
        "poll_clock".to_owned(),
        json!({
            "watched": watched_val,
            "watched_count": full.polls.clock.watched.len(),
            "watched_contains": watched_contains_val,
            "last_attempt_ms": last_attempt_obj,
            "seen_messages_count": full.polls.clock.seen_messages_count(),
            "pending_refresh_ids": pending_refresh_arr,
        }),
    );
}

#[expect(
    clippy::too_many_lines,
    reason = "mirrors PollRecorderTests.swift poll_model_checks switch 1:1"
)]
fn enrich_u9_snapshot(
    obj: &mut Map<String, Value>,
    full: &olaz_core::state::CoreSnapshot,
    host: &RecordingHost,
    u9_lookups: &BTreeMap<String, Value>,
    last_alias_result: Option<&olaz_core::SaveAliasOutcome>,
) {
    // Message buttons + reaction names enrichment
    if let Some(Value::Object(msgs_obj)) = obj.get_mut("messages") {
        for (conv_id, list) in &full.messages.windows {
            if let Some(Value::Array(arr)) = msgs_obj.get_mut(conv_id)
                && arr.len() == list.len()
            {
                for (m, item) in list.iter().zip(arr.iter_mut()) {
                    if let Value::Object(map) = item {
                        let buttons: Vec<Value> = m
                            .card_buttons
                            .iter()
                            .map(|b| {
                                json!({
                                    "ref": b.r#ref,
                                    "label": b.label,
                                    "enabled": b.enabled,
                                    "help": b.help,
                                })
                            })
                            .collect();
                        map.insert("buttons".to_owned(), Value::Array(buttons));
                        if let Some(Value::Array(r_arr)) = map.get_mut("reactions")
                            && r_arr.len() == m.reactions.len()
                        {
                            for (r, r_item) in m.reactions.iter().zip(r_arr.iter_mut()) {
                                if let Value::Object(r_map) = r_item {
                                    let names: Vec<Value> =
                                        r.names.iter().cloned().map(Value::String).collect();
                                    r_map.insert("names".to_owned(), Value::Array(names));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Store messages reaction names enrichment (overrides U6 reactions without `names`)
    if let Some(store_arc) = host.attached_store()
        && let Some(Value::Object(store_obj)) = obj.get_mut("store")
    {
        let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored_msgs = store.load_all_messages().unwrap_or_default();
        stored_msgs.sort_by(|a, b| {
            a.conv_id
                .as_bytes()
                .cmp(b.conv_id.as_bytes())
                .then_with(|| a.ts_ms.cmp(&b.ts_ms))
                .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
        });
        if let Some(Value::Array(existing)) = store_obj.get_mut("messages")
            && existing.len() == stored_msgs.len()
        {
            for (row, item) in stored_msgs.iter().zip(existing.iter_mut()) {
                if let Value::Object(map) = item {
                    let decoded = decode_stored_message(&to_wire_stored(row));
                    let reactions_json: Vec<Value> = decoded
                        .as_ref()
                        .map(|d| {
                            d.reactions
                                .iter()
                                .map(|r| {
                                    let icon = if !r.icon.emoji.is_empty() {
                                        &r.icon.emoji
                                    } else if !r.icon.key.is_empty() {
                                        &r.icon.key
                                    } else {
                                        &r.icon.r#type
                                    };
                                    json!({
                                        "icon": icon,
                                        "count": r.count,
                                        "includes_me": r.includes_me,
                                        "names": r.names,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    map.insert("reactions".to_owned(), Value::Array(reactions_json));
                    map.insert(
                        "starred".to_owned(),
                        Value::Bool(decoded.as_ref().is_some_and(|d| d.menu.starred)),
                    );
                }
            }
        }
    }

    let friends_json: Vec<Value> = full
        .contacts
        .friends
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "name": f.name,
                "zalo_name": f.zalo_name,
                "avatar": f.avatar,
                "last_active_ms": f.last_active_ms,
                "online": f.online,
                "section": f.section,
                "sort_key": f.sort_key,
            })
        })
        .collect();
    let groups_json: Vec<Value> = full
        .contacts
        .groups
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "name": g.name,
                "avatar": g.avatar,
                "members": g.members,
                "sort_key": g.sort_key,
            })
        })
        .collect();
    let req_json = |r: &olaz_core::messages::FriendRequestEntry| -> Value {
        json!({
            "id": r.id,
            "name": r.name,
            "avatar": r.avatar,
            "message": r.message,
            "date_ms": r.time_ms,
        })
    };
    let search_user_json = full.contacts.search.user.as_ref().map(|u| {
        json!({
            "id": u.id,
            "name": u.name,
            "zalo_name": u.zalo_name,
            "avatar": u.avatar,
            "bio": u.bio,
            "is_friend": u.is_friend,
            "is_self": u.is_self,
            "requested": u.requested,
            "requesting": u.requesting,
            "default_message": u.default_message,
            "max_message": u.max_message,
        })
    });
    let notice_json = full.contacts.notice.as_ref().map(|n| {
        json!({
            "seq": n.seq,
            "ok": n.ok,
            "text": n.text,
        })
    });
    obj.insert(
        "contacts".to_owned(),
        json!({
            "friends": friends_json,
            "groups": groups_json,
            "received": full.contacts.received.iter().map(req_json).collect::<Vec<_>>(),
            "sent": full.contacts.sent.iter().map(req_json).collect::<Vec<_>>(),
            "pending_request_count": full.contacts.pending_request_count,
            "loading_requests": full.contacts.loading_requests,
            "search": {
                "status": full.contacts.search.status.as_str(),
                "error": full.contacts.search.error,
                "user": search_user_json,
            },
            "notice": notice_json,
            "friends_loaded": full.contacts.friends_loaded,
            "groups_loaded": full.contacts.groups_loaded,
        }),
    );

    let blocked_val = match &full.contacts.blocked_users {
        Some(list) => Value::Array(
            list.iter()
                .map(|b| {
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "avatar": b.avatar,
                    })
                })
                .collect(),
        ),
        None => Value::Null,
    };
    obj.insert("blocked_users".to_owned(), blocked_val);

    let mut aliases_obj = Map::new();
    for (k, v) in &full.contacts.aliases {
        aliases_obj.insert(k.clone(), Value::String(v.clone()));
    }
    obj.insert("aliases".to_owned(), Value::Object(aliases_obj));

    let group_detail_keys: Vec<Value> = full
        .groups
        .details_json
        .keys()
        .cloned()
        .map(Value::String)
        .collect();
    obj.insert(
        "cached_group_details".to_owned(),
        Value::Array(group_detail_keys),
    );

    let mut fg_obj = Map::new();
    for (uid, gid) in &full.contacts.friend_global_ids {
        fg_obj.insert(uid.clone(), Value::String(gid.clone()));
    }
    obj.insert("friend_global_ids".to_owned(), Value::Object(fg_obj));

    let mut lookups_obj = Map::new();
    for (k, v) in u9_lookups {
        lookups_obj.insert(k.clone(), v.clone());
    }
    obj.insert("lookups".to_owned(), Value::Object(lookups_obj));

    let alias_res_val = match last_alias_result {
        Some(r) => json!({ "ok": r.ok, "text": r.text }),
        None => Value::Null,
    };
    obj.insert("last_alias_result".to_owned(), alias_res_val);
}

fn enrich_u10_snapshot(
    obj: &mut Map<String, Value>,
    full: &olaz_core::CoreSnapshot,
    host: &RecordingHost,
    results: &Map<String, Value>,
    group_logs: &Mutex<Vec<String>>,
) {
    let mut details_obj = Map::new();
    for (clean_grid, raw_json) in &full.groups.details_json {
        if let Ok(parsed) = serde_json::from_str::<Value>(raw_json) {
            details_obj.insert(clean_grid.clone(), parsed);
        }
    }
    obj.insert(
        "cached_group_details".to_owned(),
        Value::Object(details_obj),
    );

    let mut member_cache_obj = Map::new();
    for (gid, list) in &full.groups.member_cache {
        let arr: Vec<Value> = list
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "avatar": c.avatar,
                    "is_all": c.is_all,
                })
            })
            .collect();
        member_cache_obj.insert(gid.clone(), Value::Array(arr));
    }
    obj.insert(
        "group_member_cache".to_owned(),
        Value::Object(member_cache_obj),
    );

    let mut cached_groups_obj = Map::new();
    for (gid, cg) in &full.groups.cached_groups {
        cached_groups_obj.insert(
            gid.clone(),
            json!({
                "name": cg.name,
                "avatar": cg.avatar,
                "members": cg.members,
            }),
        );
    }
    obj.insert("cached_groups".to_owned(), Value::Object(cached_groups_obj));

    let mut group_ids = std::collections::BTreeSet::new();
    for clean_grid in full.groups.details_json.keys() {
        let gid = olaz_wire::group_conv_id(clean_grid);
        if !gid.is_empty() {
            group_ids.insert(gid);
        }
    }
    for g in &full.contacts.groups {
        if !g.id.is_empty() {
            group_ids.insert(g.id.clone());
        }
    }
    for gid in full.groups.cached_groups.keys() {
        if !gid.is_empty() {
            group_ids.insert(gid.clone());
        }
    }
    for gid in full.groups.member_cache.keys() {
        if !gid.is_empty() {
            group_ids.insert(gid.clone());
        }
    }
    for conv in &full.conversations.conversations {
        if conv.is_group && !conv.id.is_empty() {
            group_ids.insert(conv.id.clone());
        }
    }
    let mut roles_obj = Map::new();
    for gid in group_ids {
        let r = full.groups.roles(&gid);
        roles_obj.insert(
            gid,
            json!({
                "owner": r.owner,
                "admins": r.admins,
                "join_approval": r.join_approval,
            }),
        );
    }
    obj.insert("group_roles".to_owned(), Value::Object(roles_obj));

    obj.insert(
        "navigation_request".to_owned(),
        full.groups
            .navigation_request
            .clone()
            .map_or(Value::Null, Value::String),
    );
    obj.insert("results".to_owned(), Value::Object(results.clone()));

    let g_logs: Vec<Value> = group_logs
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .map(Value::String)
        .collect();
    obj.insert("group_logs".to_owned(), Value::Array(g_logs));

    if let Some(store_arc) = host.attached_store()
        && let Some(Value::Object(store_obj)) = obj.get_mut("store")
        && let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs")
    {
        let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
        let mut cg_pref = Map::new();
        if let Ok(Some(bytes)) = store.get_preference_data("cachedGroups")
            && let Ok(parsed) = serde_json::from_slice::<BTreeMap<String, CachedGroup>>(&bytes)
        {
            for (gid, cg) in parsed {
                cg_pref.insert(
                    gid,
                    json!({
                        "name": cg.name,
                        "avatar": cg.avatar,
                        "members": cg.members,
                    }),
                );
            }
        }
        prefs_obj.insert("cached_groups".to_owned(), Value::Object(cg_pref));
    }
}

async fn run_u12_poll_model_checks(checks: &[Value], core: &CoreHandle) -> Value {
    let snap = core.full_snapshot().await.unwrap_or_default();
    let mut check_results = Vec::with_capacity(checks.len());
    for check in checks {
        let kind = check
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "resolve_group_explicit" => {
                let poll_id = str_arg(check, "poll_id");
                let explicit = check.get("explicit").and_then(Value::as_str);
                let mut payload = Map::new();
                if let Some(pg) = check.get("payload_group").and_then(Value::as_str) {
                    payload.insert("group_id".to_owned(), Value::String(pg.to_owned()));
                }
                let resolved = olaz_core::resolve_poll_group_id(
                    &poll_id,
                    &payload,
                    explicit,
                    &snap.polls,
                    &snap.messages,
                );
                check_results.push(json!({
                    "kind": kind,
                    "resolved": resolved,
                }));
            }
            "is_group_admin" => {
                let uid = str_arg(check, "uid");
                let group_id = str_arg(check, "group_id");
                let ok = olaz_core::is_group_admin_or_creator(&uid, &group_id, &snap.groups);
                check_results.push(json!({
                    "kind": kind,
                    "uid": uid,
                    "group_id": group_id,
                    "ok": ok,
                }));
            }
            "poll_capabilities" => {
                let conv_id = str_arg(check, "conv_id");
                let caps = core.request_poll_capabilities(conv_id.clone()).await;
                check_results.push(json!({
                    "kind": kind,
                    "conv_id": conv_id,
                    "ready": caps.ready,
                    "can_create": caps.can_create,
                    "can_pin": caps.can_pin,
                }));
            }
            "map_pin_error" => {
                let res = if check.get("other").and_then(Value::as_bool) == Some(true) {
                    olaz_core::PollActionResult::err(None)
                } else {
                    let code = check.get("code").and_then(Value::as_i64).unwrap_or(999);
                    let msg = str_arg(check, "message");
                    olaz_core::map_poll_pin_session_error(code, &msg, false)
                };
                check_results.push(json!({
                    "kind": kind,
                    "ok": res.ok,
                    "error": res.error,
                }));
            }
            "pin_confirm_message" => {
                let ref_id = str_arg(check, "ref");
                let limit = check.get("limit").and_then(Value::as_i64).unwrap_or(0);
                let pin_kind = str_arg(check, "pin_kind");
                let title = str_arg(check, "title");
                let confirm = olaz_core::PollPinConfirm {
                    ref_id,
                    limit,
                    kind: pin_kind,
                    title,
                };
                check_results.push(json!({
                    "kind": kind,
                    "message": confirm.message(),
                }));
            }
            "vote_draft_branches" => {
                let zero_json = json!({
                    "id": "vd1",
                    "groupId": "g1",
                    "question": "Single",
                    "multi": false,
                    "options": [
                        { "id": "1", "content": "One", "votes": 0, "voted": false },
                        { "id": "2", "content": "Two", "votes": 1, "voted": true },
                    ],
                });
                let Some(zero_detail) = zero_json
                    .as_object()
                    .and_then(olaz_core::PollDetail::from_json)
                else {
                    continue;
                };
                let mut vd = olaz_core::PollVoteDraft::new(&zero_detail);
                let no_change = vd.has_changes();
                let initial_votes_nothing = vd.votes_nothing();
                let r0 = vd.add_row();
                vd.added[0].text = "  One  ".to_owned();
                vd.set_added_voted(&r0, true);
                let (_, after_add_voted_ids) = vd.request(&zero_detail);
                let dup_row = vd.is_duplicate(&r0, &zero_detail);
                let has_dups = vd.has_duplicates(&zero_detail);
                vd.toggle("1");
                let (after_toggle_new_opts, _) = vd.request(&zero_detail);
                let after_toggle_json: Vec<Value> = after_toggle_new_opts
                    .into_iter()
                    .map(|o| json!({ "content": o.content, "voted": o.voted }))
                    .collect();
                vd.remove_added(&r0);
                let after_remove = vd.votes_nothing();
                vd.toggle("1");
                let final_votes_nothing = vd.votes_nothing();
                check_results.push(json!({
                    "kind": kind,
                    "initial_no_change": !no_change,
                    "initial_votes_nothing": initial_votes_nothing,
                    "after_add_voted_ids": after_add_voted_ids,
                    "dup_row": dup_row,
                    "has_dups": has_dups,
                    "after_toggle_added_voted": after_toggle_json,
                    "after_remove_votes_nothing": after_remove,
                    "final_votes_nothing": final_votes_nothing,
                }));
            }
            "detail_branches" => {
                let zv_json = json!({
                    "id": "db1",
                    "groupId": "g1",
                    "question": "Empty",
                    "expired": 1_700_010_000_000_i64,
                    "closed": false,
                    "hidePreview": true,
                    "joined": true,
                    "options": [{ "id": "1", "content": "A", "votes": 0, "voted": false }],
                });
                let Some(zv) = zv_json
                    .as_object()
                    .and_then(olaz_core::PollDetail::from_json)
                else {
                    continue;
                };
                let before_exp = 1_700_009_999_000_i64;
                let after_exp = 1_700_010_001_000_i64;
                let w0 = zv.weight(&zv.options[0]);
                check_results.push(json!({
                    "kind": kind,
                    "weight_zero": w0,
                    "expired_before": zv.is_expired_at(before_exp),
                    "expired_after": zv.is_expired_at(after_exp),
                    "locked_before": zv.is_voting_locked_at(before_exp),
                }));
            }
            "create_draft_branches" => {
                let issue_tag = |issue: Option<olaz_core::PollCreateIssue>| -> String {
                    match issue {
                        None => "none".to_owned(),
                        Some(olaz_core::PollCreateIssue::EmptyQuestion) => {
                            "empty_question".to_owned()
                        }
                        Some(olaz_core::PollCreateIssue::Duplicate) => "duplicate".to_owned(),
                        Some(olaz_core::PollCreateIssue::TooFewOptions(n)) => {
                            format!("too_few_options({n})")
                        }
                        Some(olaz_core::PollCreateIssue::PastDeadline) => {
                            "past_deadline".to_owned()
                        }
                    }
                };
                let cfg_json = json!({ "minOptions": 2 });
                let cfg = olaz_core::PollConfig::from_json(cfg_json.as_object());
                let ref_now = 1_700_010_000_000_i64;
                let mut d = olaz_core::PollCreateDraft::new(&cfg, ref_now);
                let empty_issue = issue_tag(d.issue(&cfg, ref_now));
                d.question = "Q?".to_owned();
                d.options = vec!["A".to_owned(), "A".to_owned()];
                let dup0 = d.is_duplicate(0);
                let dup_oob = d.is_duplicate(99);
                let dup_issue = issue_tag(d.issue(&cfg, ref_now));
                d.options = vec!["A".to_owned(), String::new()];
                let few_issue = issue_tag(d.issue(&cfg, ref_now));
                d.options = vec!["A".to_owned(), "B".to_owned()];
                d.has_deadline = true;
                d.deadline_ms = ref_now;
                let past_issue = issue_tag(d.issue(&cfg, ref_now));
                d.deadline_ms = ref_now + 60_000;
                let ok_issue = d.issue(&cfg, ref_now).is_none();
                check_results.push(json!({
                    "kind": kind,
                    "empty": empty_issue,
                    "dup0": dup0,
                    "dup_oob": dup_oob,
                    "dup": dup_issue,
                    "too_few": few_issue,
                    "past": past_issue,
                    "valid": ok_issue,
                }));
            }
            "poll_config_branches" => {
                let cfg_json = json!({
                    "minOptions": 4,
                    "maxOptions": 2,
                    "maxQuestion": 0,
                    "maxOption": -5,
                    "displayOptions": 0,
                    "enableAnonymous": false,
                    "enableHidePreview": false,
                });
                let cfg = olaz_core::PollConfig::from_json(cfg_json.as_object());
                let caps_json = json!({
                    "ready": true,
                    "canCreate": true,
                    "canPin": false,
                    "config": { "minOptions": 3 },
                });
                let caps = olaz_core::PollCapabilities::from_json(caps_json.as_object());
                check_results.push(json!({
                    "kind": kind,
                    "min_options": cfg.min_options,
                    "max_options": cfg.max_options,
                    "max_question": cfg.max_question,
                    "max_option": cfg.max_option,
                    "display_options": cfg.display_options,
                    "caps_min": caps.config.min_options,
                }));
            }
            "action_result_messages" => {
                use olaz_core::PollAction;
                let cases: [(Option<&str>, PollAction); 17] = [
                    (Some("closed"), PollAction::Vote),
                    (Some("expired"), PollAction::Vote),
                    (Some("network"), PollAction::Vote),
                    (Some("duplicate"), PollAction::Vote),
                    (Some("forbidden"), PollAction::Create),
                    (Some("forbidden"), PollAction::Pin),
                    (Some("forbidden"), PollAction::Unpin),
                    (Some("forbidden"), PollAction::Lock),
                    (Some("limit"), PollAction::Pin),
                    (Some("partial"), PollAction::Pin),
                    (Some("unknown"), PollAction::Vote),
                    (None, PollAction::Vote),
                    (None, PollAction::Lock),
                    (None, PollAction::Share),
                    (None, PollAction::Create),
                    (None, PollAction::Pin),
                    (None, PollAction::Unpin),
                ];
                let msgs: Vec<Value> = cases
                    .iter()
                    .map(|(err, act)| {
                        Value::String(
                            olaz_core::PollActionResult::err(*err)
                                .message(*act)
                                .to_owned(),
                        )
                    })
                    .collect();
                check_results.push(json!({
                    "kind": kind,
                    "messages": msgs,
                }));
            }
            _ => {
                check_results.push(json!({ "kind": kind }));
            }
        }
    }
    Value::Array(check_results)
}

struct SnapshotOpts<'a> {
    is_u3: bool,
    is_u4: bool,
    is_u5: bool,
    is_u6: bool,
    is_u16: bool,
    current_now_ms: i64,
    is_u7: bool,
    is_u9: bool,
    is_u10: bool,
    is_u8: bool,
    is_u12: bool,
    is_u11: bool,
    is_u13: bool,
    is_u14: bool,
    is_u15: bool,
    last_send_result: Option<bool>,
    send_logs: &'a Mutex<Vec<String>>,
    prune_next_expiry_ms: Option<i64>,
    action_logs: &'a Mutex<Vec<String>>,
    group_logs: &'a Mutex<Vec<String>>,
    u16_results: &'a Map<String, Value>,
    pin_logs: &'a Mutex<Vec<String>>,
    u9_lookups: &'a BTreeMap<String, Value>,
    last_alias_result: Option<&'a olaz_core::SaveAliasOutcome>,
    selection: Option<&'a TestSelection>,
    forward_results: &'a Map<String, Value>,
    u12_results: &'a BTreeMap<String, Value>,
    watched_check_ids: Option<&'a [String]>,
    seeded_member_cache: Option<&'a Value>,
    search_results: &'a Map<String, Value>,
    results: &'a Map<String, Value>,
}

fn encode_sticker_tabs(tabs: Option<Vec<StickerTab>>) -> Value {
    match tabs {
        None => Value::Null,
        Some(list) => Value::Array(
            list.into_iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "name": t.name,
                        "icon": t.icon,
                        "count": t.count,
                    })
                })
                .collect(),
        ),
    }
}

fn encode_stickers(stickers: Option<Vec<StickerEntry>>) -> Value {
    match stickers {
        None => Value::Null,
        Some(list) => Value::Array(
            list.into_iter()
                .map(|s| {
                    let anim = match s.animation {
                        None => Value::Null,
                        Some(StickerAnimation::Sprite {
                            url,
                            frames,
                            frame_ms,
                        }) => json!({
                            "kind": "sprite",
                            "url": url,
                            "frames": frames,
                            "ms": frame_ms,
                        }),
                        Some(StickerAnimation::Animated { url }) => json!({
                            "kind": "animated",
                            "url": url,
                        }),
                    };
                    json!({
                        "cate_id": s.cate_id,
                        "id": s.sticker_id,
                        "url": s.url,
                        "anim": anim,
                    })
                })
                .collect(),
        ),
    }
}

fn encode_suggest_setting(s: Option<StickerSuggestSetting>) -> Value {
    match s {
        None => Value::Null,
        Some(v) => json!({
            "enabled": v.enabled,
            "debounce": v.debounce,
        }),
    }
}

fn encode_card_action_outcome(outcome: &CardActionOutcome) -> Value {
    match outcome {
        CardActionOutcome::Done => json!({"status": "done", "text": Value::Null}),
        CardActionOutcome::OpenChat(s) => json!({"status": "open_chat", "text": s}),
        CardActionOutcome::OpenProfile(s) => json!({"status": "open_profile", "text": s}),
        CardActionOutcome::OpenUrl(s) => json!({"status": "open_url", "text": s}),
        CardActionOutcome::Copy(s) => json!({"status": "copy", "text": s}),
        CardActionOutcome::Present => json!({"status": "present", "text": Value::Null}),
        CardActionOutcome::Unsupported(s) => json!({"status": "unsupported", "text": s}),
        CardActionOutcome::Locked(s) => json!({"status": "locked", "text": s}),
        CardActionOutcome::Failed(s) => json!({"status": "failed", "text": s}),
        CardActionOutcome::Pending(s) => json!({"status": "pending", "text": s}),
    }
}

fn encode_composer_outcome(outcome: &ComposerOutcome) -> Value {
    match outcome {
        ComposerOutcome::Done => json!({"status": "done", "text": Value::Null}),
        ComposerOutcome::Cancelled => json!({"status": "cancelled", "text": Value::Null}),
        ComposerOutcome::Failed(s) => json!({"status": "failed", "text": s}),
        ComposerOutcome::Pending(s) => json!({"status": "pending", "text": s}),
    }
}

fn decode_composer_outcome(v: &Value) -> ComposerOutcome {
    let status = v.get("status").and_then(Value::as_str).unwrap_or("done");
    let text = v
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match status {
        "cancelled" => ComposerOutcome::Cancelled,
        "failed" => ComposerOutcome::Failed(text),
        "pending" => ComposerOutcome::Pending(text),
        _ => ComposerOutcome::Done,
    }
}

fn encode_my_card(info: Option<MyCardInfo>) -> Value {
    match info {
        None => Value::Null,
        Some(c) => json!({
            "uid": c.uid,
            "name": c.name,
            "avatar": c.avatar,
            "phone": c.phone,
            "with_phone": c.with_phone,
        }),
    }
}

fn encode_reminder_info(info: Option<ReminderComposeInfo>) -> Value {
    match info {
        None => Value::Null,
        Some(r) => json!({
            "allowed": r.allowed,
            "hidden": r.hidden,
            "text": r.text,
            "is_group": r.is_group,
            "can_pin": r.can_pin,
            "pin_toggle": r.pin_toggle,
            "title_max_chars": r.title_max_chars,
            "title_max_bytes": r.title_max_bytes,
        }),
    }
}

fn encode_composer_confirm(c: &ComposerConfirm) -> Value {
    json!({
        "id": c.id,
        "conv_id": c.conv_id,
        "title": c.title,
        "message": c.message,
        "ok": c.ok,
        "cancel": c.cancel,
    })
}

fn decode_composer_confirm(v: &Value) -> Option<ComposerConfirm> {
    let id = v.get("id").and_then(Value::as_str)?.to_owned();
    Some(ComposerConfirm {
        id,
        conv_id: v
            .get("conv_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        title: v
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        message: v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        ok: v
            .get("ok")
            .and_then(Value::as_str)
            .unwrap_or("OK")
            .to_owned(),
        cancel: v
            .get("cancel")
            .and_then(Value::as_str)
            .unwrap_or("Cancel")
            .to_owned(),
    })
}

async fn capture_case_snapshot(
    core: &CoreHandle,
    host: &RecordingHost,
    opts: &SnapshotOpts<'_>,
) -> Option<Value> {
    let SnapshotOpts {
        is_u3,
        is_u4,
        is_u5,
        is_u6,
        is_u16,
        current_now_ms,
        is_u7,
        is_u9,
        is_u10,
        is_u8,
        is_u12,
        is_u11,
        is_u13,
        is_u14,
        is_u15,
        last_send_result,
        send_logs,
        prune_next_expiry_ms,
        action_logs,
        group_logs,
        u16_results,
        pin_logs,
        u9_lookups,
        last_alias_result,
        selection,
        forward_results,
        u12_results,
        watched_check_ids,
        seeded_member_cache,
        results,
        search_results,
    } = *opts;
    if !is_u3 {
        return core
            .snapshot()
            .await
            .map(|s| s.to_case_json(&render_core_fail_en));
    }
    let full = core.full_snapshot().await?;
    let mut obj = match full.session.to_case_json(&render_core_fail_en) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let (conv_fields, msg_fields) = if let Some(store_arc) = host.attached_store() {
        let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
        let cf = full.conversations.to_case_json_fields(Some(&store));
        let mf = if is_u4 {
            Some(full.messages.to_case_json_fields(Some(&store)))
        } else {
            None
        };
        (cf, mf)
    } else {
        let cf = full.conversations.to_case_json_fields(None);
        let mf = if is_u4 {
            Some(full.messages.to_case_json_fields(None))
        } else {
            None
        };
        (cf, mf)
    };
    for (k, v) in conv_fields {
        obj.insert(k, v);
    }
    if let Some(mut mf) = msg_fields {
        obj.insert(
            "open_conversation_id".to_owned(),
            full.conversations
                .open_conversation_id
                .clone()
                .map_or(Value::Null, Value::String),
        );
        let store_msgs = mf.remove("__store_messages");
        let store_u4_prefs = mf.remove("__store_u4_prefs");
        for (k, v) in mf {
            obj.insert(k, v);
        }
        if let Some(Value::Object(store_obj)) = obj.get_mut("store") {
            if let Some(msgs_val) = store_msgs {
                store_obj.insert("messages".to_owned(), msgs_val);
            }
            if let Some(Value::Object(u4_prefs)) = store_u4_prefs
                && let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs")
            {
                for (pk, pv) in u4_prefs {
                    prefs_obj.insert(pk, pv);
                }
            }
        }
    }
    if is_u5 {
        if let Some(Value::Object(msgs_obj)) = obj.get_mut("messages") {
            for (conv_id, list) in &full.messages.windows {
                if let Some(Value::Array(arr)) = msgs_obj.get_mut(conv_id)
                    && arr.len() == list.len()
                {
                    for (m, item) in list.iter().zip(arr.iter_mut()) {
                        if let Value::Object(map) = item {
                            enrich_send_message_json(m, map);
                        }
                    }
                }
            }
        }
        let mut typing_obj = Map::new();
        for (conv_id, t) in &full.typing {
            typing_obj.insert(
                conv_id.clone(),
                json!({
                    "name": t.name,
                    "on_pc": t.on_pc,
                }),
            );
        }
        obj.insert("typing".to_owned(), Value::Object(typing_obj));
        obj.insert(
            "last_send_result".to_owned(),
            last_send_result.map_or(Value::Null, Value::Bool),
        );
        let logs: Vec<Value> = send_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .map(Value::String)
            .collect();
        obj.insert("send_logs".to_owned(), Value::Array(logs));
    }
    if is_u12 {
        enrich_u12_snapshot(
            &mut obj,
            &full,
            host,
            u12_results,
            watched_check_ids,
            seeded_member_cache,
        );
    }
    if is_u6 {
        if let Some(Value::Object(msgs_obj)) = obj.get_mut("messages") {
            for (conv_id, list) in &full.messages.windows {
                if let Some(Value::Array(arr)) = msgs_obj.get_mut(conv_id)
                    && arr.len() == list.len()
                {
                    for (m, item) in list.iter().zip(arr.iter_mut()) {
                        if let Value::Object(map) = item {
                            let buttons: Vec<Value> = m
                                .card_buttons
                                .iter()
                                .map(|b| {
                                    json!({
                                        "ref": b.r#ref,
                                        "label": b.label,
                                        "enabled": b.enabled,
                                        "help": b.help,
                                    })
                                })
                                .collect();
                            map.insert("buttons".to_owned(), Value::Array(buttons));
                        }
                    }
                }
            }
        }
        let undo_val = match &full.delete_undo {
            Some(u) => json!({
                "conv_id": u.conv_id,
                "count": u.count,
                "deadline_ms": u.deadline_ms,
            }),
            None => Value::Null,
        };
        obj.insert("delete_undo".to_owned(), undo_val);

        let confirm_val = match &full.message_confirm {
            Some(c) => json!({
                "conv_id": c.conv_id,
                "action": c.action.kind_name(),
                "title": c.title,
                "message": c.message,
                "ok": c.ok,
                "destructive": c.destructive,
            }),
            None => Value::Null,
        };
        obj.insert("message_confirm".to_owned(), confirm_val);

        let auto_del_val = match &full.auto_delete {
            Some(map) => {
                let m: Map<String, Value> = map
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::from(*v)))
                    .collect();
                Value::Object(m)
            }
            None => Value::Null,
        };
        obj.insert("auto_delete".to_owned(), auto_del_val);

        let mut starred_sorted: Vec<String> = full.starred_ids.iter().cloned().collect();
        starred_sorted.sort();
        obj.insert(
            "starred_ids".to_owned(),
            Value::Array(starred_sorted.into_iter().map(Value::String).collect()),
        );
        obj.insert(
            "prune_next_expiry_ms".to_owned(),
            prune_next_expiry_ms.map_or(Value::Null, Value::from),
        );
        let mut profiles_obj = Map::new();
        for (uid, prof) in &full.cached_profiles {
            profiles_obj.insert(
                uid.clone(),
                json!({
                    "name": prof.name,
                    "avatar": prof.avatar,
                }),
            );
        }
        obj.insert("cached_profiles".to_owned(), Value::Object(profiles_obj));

        let a_logs: Vec<Value> = action_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .map(Value::String)
            .collect();
        obj.insert("action_logs".to_owned(), Value::Array(a_logs));

        if let Some(store_arc) = host.attached_store()
            && let Some(Value::Object(store_obj)) = obj.get_mut("store")
        {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if let Ok(mut stored_msgs) = store.load_all_messages() {
                stored_msgs.sort_by(|a, b| {
                    a.conv_id
                        .as_bytes()
                        .cmp(b.conv_id.as_bytes())
                        .then_with(|| a.ts_ms.cmp(&b.ts_ms))
                        .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
                });
                if let Some(Value::Array(existing_arr)) = store_obj.get_mut("messages")
                    && existing_arr.len() == stored_msgs.len()
                {
                    for (row, base) in stored_msgs.iter().zip(existing_arr.iter_mut()) {
                        if let Value::Object(dict) = base {
                            let decoded = decode_stored_message(&to_wire_stored(row));
                            let reactions_json: Vec<Value> = decoded
                                .as_ref()
                                .map(|m| {
                                    m.reactions
                                        .iter()
                                        .map(|r| {
                                            let icon = if !r.icon.emoji.is_empty() {
                                                r.icon.emoji.clone()
                                            } else if !r.icon.key.is_empty() {
                                                r.icon.key.clone()
                                            } else {
                                                r.icon.r#type.clone()
                                            };
                                            json!({
                                                "icon": icon,
                                                "count": r.count,
                                                "includes_me": r.includes_me,
                                            })
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            dict.insert("reactions".to_owned(), Value::Array(reactions_json));
                            dict.insert(
                                "starred".to_owned(),
                                Value::Bool(decoded.as_ref().is_some_and(|m| m.menu.starred)),
                            );
                        }
                    }
                }
            }
            if let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs") {
                let mut starred_pref = store
                    .get_preference_strings("starredIds")
                    .unwrap_or_default();
                starred_pref.sort();
                prefs_obj.insert(
                    "starred_ids".to_owned(),
                    Value::Array(starred_pref.into_iter().map(Value::String).collect()),
                );
                let seen_pref = store
                    .get_preference_strings("seenReactionEventIds")
                    .unwrap_or_default();
                prefs_obj.insert(
                    "seen_reaction_event_ids".to_owned(),
                    Value::Array(seen_pref.into_iter().map(Value::String).collect()),
                );
                if is_u7 {
                    let aliases_val = store
                        .get_preference_data("aliases")
                        .ok()
                        .flatten()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .unwrap_or_else(|| json!({}));
                    prefs_obj.insert("aliases".to_owned(), aliases_val);
                    let cached_groups_val = store
                        .get_preference_data("cachedGroups")
                        .ok()
                        .flatten()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .unwrap_or_else(|| json!({}));
                    prefs_obj.insert("cached_groups".to_owned(), cached_groups_val);
                    let cached_profiles_val = store
                        .get_preference_data("cachedProfiles")
                        .ok()
                        .flatten()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .unwrap_or_else(|| json!({}));
                    prefs_obj.insert("cached_profiles".to_owned(), cached_profiles_val);
                }
            }
        }
        if is_u8 {
            obj.insert(
                "forward_request".to_owned(),
                match &full.forward_request {
                    Some(req) => json!({
                        "conv_id": req.conversation_id,
                        "msg_id": req.message.id,
                        "more": req.more.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                    }),
                    None => Value::Null,
                },
            );
            obj.insert(
                "selection".to_owned(),
                match selection {
                    Some(sel) => json!({
                        "conv_id": sel.conv_id,
                        "ids": sel.ids,
                        "anchor": sel.anchor,
                    }),
                    None => Value::Null,
                },
            );
            obj.insert("results".to_owned(), Value::Object(forward_results.clone()));
        }
    }
    if is_u16 {
        if let Some(store_arc) = host.attached_store()
            && let Some(Value::Object(store_obj)) = obj.get_mut("store")
            && let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs")
        {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            let notif_enabled_val = store
                .get_preference_data("notifEnabled")
                .ok()
                .flatten()
                .and_then(|d| serde_json::from_slice::<bool>(&d).ok())
                .map_or(Value::Null, Value::Bool);
            prefs_obj.insert("notif_enabled".to_owned(), notif_enabled_val);

            let notif_sound_val = store
                .get_preference_data("notifSound")
                .ok()
                .flatten()
                .and_then(|d| serde_json::from_slice::<bool>(&d).ok())
                .map_or(Value::Null, Value::Bool);
            prefs_obj.insert("notif_sound".to_owned(), notif_sound_val);

            let mut muted_rows: Vec<Value> = store
                .get_preference_data("mutedThreads")
                .ok()
                .flatten()
                .and_then(|d| parse_any(&d))
                .and_then(|v| match v {
                    Value::Array(arr) => Some(arr),
                    _ => None,
                })
                .unwrap_or_default();
            muted_rows.sort_by(|a, b| {
                let sa = a.get("id").and_then(Value::as_str).unwrap_or("");
                let sb = b.get("id").and_then(Value::as_str).unwrap_or("");
                sa.as_bytes().cmp(sb.as_bytes())
            });
            prefs_obj.insert("muted_threads".to_owned(), Value::Array(muted_rows));

            let aliases_val = store
                .get_preference_data("aliases")
                .ok()
                .flatten()
                .and_then(|d| parse_any(&d))
                .unwrap_or_else(|| Value::Object(Map::new()));
            prefs_obj.insert("aliases".to_owned(), aliases_val);
        }

        let ns = &full.notification_settings;
        let mut mutes_obj = Map::new();
        for (id, info) in &ns.mutes {
            mutes_obj.insert(
                id.clone(),
                json!({
                    "start_time": encode_seconds_json(info.start_time),
                    "duration": encode_seconds_json(info.duration),
                }),
            );
        }
        obj.insert(
            "notification_settings".to_owned(),
            json!({
                "is_loaded": ns.is_loaded,
                "enabled": ns.enabled,
                "sound": ns.sound,
                "has_sound_setting": ns.has_sound_setting,
                "shows_preview": ns.shows_preview,
                "authorization": ns.authorization.as_str(),
                "mutes": Value::Object(mutes_obj),
            }),
        );

        let active_mutes: Vec<Value> = ns
            .active_mutes(current_now_ms)
            .into_iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "start_time": encode_seconds_json(entry.info.start_time),
                    "duration": encode_seconds_json(entry.info.duration),
                    "until_ms": entry.info.until_ms(),
                    "status_text": mute_status_text_utc(entry.info, current_now_ms),
                })
            })
            .collect();
        obj.insert("active_mutes".to_owned(), Value::Array(active_mutes));

        let banners_arr: Vec<Value> = host
            .banners()
            .into_iter()
            .map(|b| {
                json!({
                    "title": b.title,
                    "body": b.body,
                    "conv_id": b.conv_id,
                    "sender_id": b.sender_id,
                    "sender_name": b.sender_name,
                    "is_group": b.is_group,
                    "avatar_url": b.avatar_url,
                    "silent": b.silent,
                })
            })
            .collect();
        obj.insert("banners".to_owned(), Value::Array(banners_arr));

        let aliases_map: Map<String, Value> = full
            .aliases
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        obj.insert("cached_aliases".to_owned(), Value::Object(aliases_map));
        obj.insert("results".to_owned(), Value::Object(u16_results.clone()));
    }
    if is_u7 {
        obj.insert("pins".to_owned(), full.pins.lists_to_case_json());
        obj.insert(
            "cached_board_raw_topics".to_owned(),
            full.pins.raw_topics_to_case_json(),
        );
        let p_logs: Vec<Value> = pin_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .map(Value::String)
            .collect();
        obj.insert("pin_logs".to_owned(), Value::Array(p_logs));
        let mut results_obj = Map::new();
        for (k, v) in results {
            results_obj.insert(k.clone(), v.clone());
        }
        obj.insert("results".to_owned(), Value::Object(results_obj));
        let mut aliases_obj = Map::new();
        for (k, v) in &full.contacts.aliases {
            aliases_obj.insert(k.clone(), Value::String(v.clone()));
        }
        obj.insert("aliases".to_owned(), Value::Object(aliases_obj));
        let mut cached_groups_obj = Map::new();
        for (k, g) in &full.groups.cached_groups {
            cached_groups_obj.insert(
                k.clone(),
                json!({
                    "name": g.name,
                    "avatar": g.avatar,
                    "members": g.members,
                }),
            );
        }
        obj.insert("cached_groups".to_owned(), Value::Object(cached_groups_obj));
        let mut fgids_obj = Map::new();
        for (k, v) in &full.contacts.friend_global_ids {
            fgids_obj.insert(k.clone(), Value::String(v.clone()));
        }
        obj.insert("friend_global_ids".to_owned(), Value::Object(fgids_obj));
        let friends_arr: Vec<Value> = full
            .contacts
            .friends
            .iter()
            .map(|f| {
                json!({
                    "id": f.id,
                    "name": f.name,
                    "zalo_name": f.zalo_name,
                    "avatar": f.avatar,
                    "online": f.online,
                    "last_active_ms": f.last_active_ms,
                    "sort_key": f.sort_key,
                    "section": f.section,
                })
            })
            .collect();
        let groups_arr: Vec<Value> = full
            .contacts
            .groups
            .iter()
            .map(|g| {
                json!({
                    "id": g.id,
                    "name": g.name,
                    "avatar": g.avatar,
                    "members": g.members,
                    "sort_key": g.sort_key,
                })
            })
            .collect();
        obj.insert(
            "contacts".to_owned(),
            json!({
                "friends": friends_arr,
                "friends_loaded": false,
                "groups": groups_arr,
                "groups_loaded": false,
                "loading_requests": false,
                "notice": Value::Null,
                "pending_request_count": 0,
                "received": [],
                "search": {"error": Value::Null, "status": "idle", "user": Value::Null},
                "sent": [],
            }),
        );
        obj.insert("blocked_users".to_owned(), Value::Null);
        obj.insert("cached_group_details".to_owned(), json!({}));
        obj.insert("group_logs".to_owned(), json!([]));
        obj.insert("group_member_cache".to_owned(), json!({}));
        let mut gr_obj = Map::new();
        for c in &full.conversations.conversations {
            if c.is_group {
                gr_obj.insert(
                    c.id.clone(),
                    json!({"admins": [], "join_approval": false, "owner": ""}),
                );
            }
        }
        obj.insert("group_roles".to_owned(), Value::Object(gr_obj));
        obj.insert("last_alias_result".to_owned(), Value::Null);
        obj.insert("lookups".to_owned(), json!({}));
        obj.insert("navigation_request".to_owned(), Value::Null);
    }
    if is_u11 {
        obj.insert("cloud".to_owned(), encode_cloud_state(&full.cloud));
        obj.insert("results".to_owned(), Value::Object(results.clone()));
    }
    if is_u14 {
        obj.insert("results".to_owned(), Value::Object(search_results.clone()));
    }
    if is_u15 {
        media::enrich_media_snapshot(
            &mut obj,
            &full.messages.windows,
            host.attached_store(),
            full.media_cloud_file_limit,
            &full.downloaded_file_paths,
            results,
        );
        return Some(media::normalize_media_paths(&Value::Object(obj)));
    }
    if is_u13 {
        if let Some(Value::Object(msgs_obj)) = obj.get_mut("messages") {
            for (conv_id, list) in &full.messages.windows {
                if let Some(Value::Array(arr)) = msgs_obj.get_mut(conv_id)
                    && arr.len() == list.len()
                {
                    for (m, item) in list.iter().zip(arr.iter_mut()) {
                        if let Value::Object(map) = item {
                            match &m.kind {
                                Kind::Sticker { url } => {
                                    map.insert(
                                        "sticker_url".to_owned(),
                                        url.clone().map_or(Value::Null, Value::String),
                                    );
                                    map.insert("contact_card".to_owned(), Value::Null);
                                }
                                Kind::ContactCard(card) => {
                                    map.insert("sticker_url".to_owned(), Value::Null);
                                    map.insert(
                                        "contact_card".to_owned(),
                                        json!({
                                            "name": card.name,
                                            "uid": card.uid,
                                            "avatar": card.avatar,
                                            "phone": card.phone,
                                        }),
                                    );
                                }
                                _ => {
                                    map.insert("sticker_url".to_owned(), Value::Null);
                                    map.insert("contact_card".to_owned(), Value::Null);
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(store_arc) = host.attached_store()
            && let Some(Value::Object(store_obj)) = obj.get_mut("store")
            && let Some(Value::Object(prefs_obj)) = store_obj.get_mut("prefs")
        {
            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
            let recent_val = store
                .get_preference_data("recentStickers")
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_else(|| Value::Array(Vec::new()));
            prefs_obj.insert("recent_stickers".to_owned(), recent_val);
            let suggest_val = store
                .get_preference_data("stickerSuggest")
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<bool>(&bytes).ok())
                .map_or(Value::Null, Value::Bool);
            prefs_obj.insert("sticker_suggest".to_owned(), suggest_val);
        }
        obj.insert(
            "sticker_suggest_state".to_owned(),
            encode_suggest_setting(full.sticker_suggest_setting),
        );
        obj.insert(
            "composer_confirm".to_owned(),
            full.composer_confirm
                .as_ref()
                .map_or(Value::Null, encode_composer_confirm),
        );
        obj.insert(
            "queued_composer_confirms".to_owned(),
            Value::Array(
                full.queued_composer_confirms
                    .iter()
                    .map(encode_composer_confirm)
                    .collect(),
            ),
        );
        obj.insert("results".to_owned(), Value::Object(results.clone()));
    }
    if is_u9 {
        enrich_u9_snapshot(&mut obj, &full, host, u9_lookups, last_alias_result);
    }
    if is_u10 {
        enrich_u10_snapshot(&mut obj, &full, host, results, group_logs);
    }
    Some(Value::Object(obj))
}

fn encode_seconds_json(val: f64) -> Value {
    if val.is_finite() && val.round() == val && (-9e15..=9e15).contains(&val) {
        Value::from(val as i64)
    } else {
        Value::from(val)
    }
}

fn normalize_fake_url(url: &str) -> String {
    if url.starts_with("http://127.0.0.1")
        && let Some(pos) = url[7..].find('/')
    {
        return format!("http://fake{}", &url[7 + pos..]);
    }
    url.to_owned()
}

fn op_result_to_u16_json(res: OpResult) -> Value {
    match res {
        OpResult::Bool(b) => Value::Bool(b),
        OpResult::CardAction(o) => {
            let (status, text) = o.as_status_and_text();
            json!({
                "status": status,
                "text": text.map(normalize_fake_url),
            })
        }
        OpResult::SuggestedStickers(list) => Value::Array(
            list.into_iter()
                .map(|item| {
                    json!({
                        "ref": item.sticker_ref,
                        "url": normalize_fake_url(&item.url),
                    })
                })
                .collect(),
        ),
        OpResult::ContactCardState(st) => json!({
            "is_self": st.is_self,
            "is_friend": st.is_friend,
        }),
        OpResult::ContactProfile(None) => Value::Null,
        OpResult::ContactProfile(Some(p)) => json!({
            "uid": p.uid,
            "name": p.name,
            "zalo_name": p.zalo_name,
            "avatar": p.avatar.map(|u| normalize_fake_url(&u)),
            "bio": p.bio,
            "is_self": p.is_self,
            "is_friend": p.is_friend,
            "is_oa": p.is_oa,
        }),
        OpResult::FriendRequestPrep(prep) => json!({
            "state": prep.state,
            "default_message": prep.default_message,
            "max_message": prep.max_message,
        }),
        OpResult::SubmitFriend(r) => json!({
            "ok": r.ok,
            "text": r.text,
            "pending": r.pending,
        }),
        OpResult::SaveAlias(r) => json!({
            "ok": r.ok,
            "text": r.text,
        }),
        OpResult::GroupInvitePreview(p) => json!({
            "state": p.state,
            "group_id": p.group_id,
            "name": p.name,
            "avatar": p.avatar.map(|u| normalize_fake_url(&u)),
            "total_member": p.total_member,
            "desc": p.desc,
            "community": p.community,
            "creator_name": p.creator_name,
            "members": p.members.into_iter().map(|m| json!({
                "id": m.id,
                "name": m.name,
                "avatar": m.avatar.map(|u| normalize_fake_url(&u)),
                "admin": m.admin,
            })).collect::<Vec<_>>(),
            "text": p.text,
        }),
        OpResult::JoinGroup(r) => json!({
            "state": r.state,
            "group_id": r.group_id,
            "text": r.text,
        }),
        OpResult::ReminderSnapshot(None) => Value::Null,
        OpResult::ReminderSnapshot(Some(s)) => json!({
            "variant": s.variant,
            "id": s.id,
            "title": s.title,
            "start_ms": s.start_ms,
            "repeat_label": s.repeat_label,
            "creator_name": s.creator_name,
            "only_me": s.only_me,
            "is_group": s.is_group,
            "mine": s.mine,
            "accepted_count": s.accepted_count,
            "rejected_count": s.rejected_count,
            "can_rsvp": s.can_rsvp,
            "can_view": s.can_view,
            "deleted": s.deleted,
            "sig": s.sig,
        }),
        OpResult::RespondReminder(r) => json!({
            "ok": r.ok,
            "text": r.text,
            "snapshot": op_result_to_u16_json(OpResult::ReminderSnapshot(r.snapshot)),
        }),
        OpResult::ReminderResponders(None) => Value::Null,
        OpResult::ReminderResponders(Some(resp)) => {
            let enc_people = |list: Vec<olaz_core::ReminderResponderPerson>| -> Vec<Value> {
                list.into_iter()
                    .map(|p| {
                        json!({
                            "uid": p.uid,
                            "name": p.name,
                            "avatar": p.avatar.map(|u| normalize_fake_url(&u)),
                            "is_me": p.is_me,
                        })
                    })
                    .collect()
            };
            json!({
                "accept": enc_people(resp.accept),
                "reject": enc_people(resp.reject),
                "accept_total": resp.accept_total,
                "reject_total": resp.reject_total,
                "accept_more": resp.accept_more,
                "reject_more": resp.reject_more,
            })
        }
        _ => Value::Null,
    }
}

fn parse_incoming_message(raw: &Value) -> Option<ChatMessage> {
    let obj = raw.as_object()?;
    let conv_id = obj
        .get("conversationId")
        .or_else(|| obj.get("conv_id"))
        .and_then(Value::as_str)?
        .to_owned();
    if conv_id.is_empty() {
        return None;
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let sender_id = obj
        .get("senderId")
        .or_else(|| obj.get("sender_id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let sender_name = obj
        .get("senderName")
        .or_else(|| obj.get("sender_name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let sender_avatar = obj
        .get("senderAvatar")
        .or_else(|| obj.get("sender_avatar"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_mine = obj
        .get("isMine")
        .or_else(|| obj.get("is_mine"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_e2ee = obj
        .get("isE2EE")
        .or_else(|| obj.get("is_e2ee"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let date_ms = obj
        .get("date")
        .or_else(|| obj.get("ts_ms"))
        .or_else(|| obj.get("date_ms"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let kind_obj = match obj.get("kind") {
        Some(Value::String(s)) => json!({ "type": s }),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => json!({ "type": "text" }),
    };
    let wire_json = json!({
        "id": id,
        "conversationId": conv_id,
        "clientId": id,
        "senderId": sender_id,
        "senderName": sender_name,
        "senderAvatar": sender_avatar.clone().unwrap_or_default(),
        "isMine": is_mine,
        "isE2EE": is_e2ee,
        "text": text,
        "date": date_ms,
        "status": "sent",
        "kind": kind_obj,
    });
    let raw_bytes = serde_json::to_vec(&wire_json).ok()?;
    let stored = olaz_wire::StoredMessage {
        id,
        conv_id,
        client_id: String::new(),
        sender_id,
        sender_name,
        sender_avatar: sender_avatar.unwrap_or_default(),
        is_mine,
        text,
        kind_tag: "text".to_owned(),
        ts_ms: date_ms,
        status: "sent".to_owned(),
        raw_json_data: raw_bytes,
    };
    decode_stored_message(&stored)
}

fn apply_u16_contacts_seed(contacts: &Value, state: &mut ContactsState) {
    if let Some(b) = contacts.get("friends_loaded").and_then(Value::as_bool) {
        state.friends_loaded = b;
    }
    if let Some(b) = contacts.get("groups_loaded").and_then(Value::as_bool) {
        state.groups_loaded = b;
    }
    if let Some(arr) = contacts.get("friends").and_then(Value::as_array) {
        state.friends = arr
            .iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?.to_owned();
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned();
                let zalo_name = row
                    .get("zalo_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&name)
                    .to_owned();
                let avatar = row
                    .get("avatar")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let last_active_ms = row.get("last_active_ms").and_then(Value::as_i64);
                let online = row.get("online").and_then(Value::as_bool).unwrap_or(false);
                let section = row
                    .get("section")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        name.chars()
                            .next()
                            .map(|c| c.to_uppercase().collect::<String>())
                            .unwrap_or_else(|| "#".to_owned())
                    });
                let sort_key = row
                    .get("sort_key")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| name.to_lowercase());
                Some(FriendEntry {
                    id,
                    name,
                    zalo_name,
                    avatar,
                    last_active_ms,
                    online,
                    section: if section.is_empty() {
                        "#".to_owned()
                    } else {
                        section
                    },
                    sort_key,
                })
            })
            .collect();
    }
    if let Some(arr) = contacts.get("groups").and_then(Value::as_array) {
        state.groups = arr
            .iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?.to_owned();
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned();
                let avatar = row
                    .get("avatar")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let members = row.get("members").and_then(Value::as_i64).unwrap_or(0);
                let sort_key = row
                    .get("sort_key")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| name.to_lowercase());
                Some(GroupEntry {
                    id,
                    name,
                    avatar,
                    members,
                    sort_key,
                })
            })
            .collect();
    }
    let decode_reqs = |arr: &[Value]| -> Vec<FriendRequestEntry> {
        arr.iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?.to_owned();
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned();
                let avatar = row
                    .get("avatar")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let message = row
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let time_ms = row.get("date_ms").and_then(Value::as_i64);
                Some(FriendRequestEntry {
                    id,
                    name,
                    avatar,
                    message,
                    time_ms,
                })
            })
            .collect()
    };
    if let Some(arr) = contacts.get("received").and_then(Value::as_array) {
        state.received = decode_reqs(arr);
        state.pending_request_count = state.received.len();
    }
    if let Some(arr) = contacts.get("sent").and_then(Value::as_array) {
        state.sent = decode_reqs(arr);
    }
}

fn str_arg(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn str_vec_arg(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Runs a single Case format v1 [`Case`] under paused tokio time and returns the observed
/// snapshots, final state, sorted canonical requests, and ordered host calls.
pub async fn run_case(case: &Case) -> Result<CaseRunResult, String> {
    let is_u16 = case.domain == "notify";
    let is_u7 = case.domain == "pins";
    let is_u8 = case.domain == "forward";
    let is_u12 = case.domain == "polls";
    let is_u10 = case.domain == "groups";
    let is_u9 = case.domain == "contacts" || is_u10;
    let is_u11 = case.domain == "cloud";
    let is_u13 = case.domain == "stickers";
    let is_u14 = case.domain == "search";
    let is_u15 = case.domain == "media";
    let is_u6 = case.domain == "message_actions"
        || is_u7
        || is_u8
        || is_u9
        || is_u11
        || is_u13
        || is_u14
        || is_u15
        || is_u16;
    let is_u5 = case.domain == "send" || is_u6 || is_u12;
    let is_u4 = case.domain == "bootstrap" || case.domain == "messages" || is_u5;
    let is_u3 = case.domain == "conversations" || case.domain == "conversation_actions" || is_u4;
    let temp_dir = if is_u3 {
        Some(tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?)
    } else {
        None
    };

    if is_u3
        && let Some(dir) = temp_dir.as_ref()
        && let Some(uid) = case
            .seed
            .saved_session
            .as_ref()
            .and_then(|s| s.get("plainAccount"))
            .and_then(|a| a.get("userId"))
            .and_then(Value::as_str)
        && !uid.is_empty()
    {
        let mut seeded_copy = case.seed.clone();
        if is_u15 && let Some(msgs) = seeded_copy.local_messages.as_mut() {
            for m in msgs.iter_mut() {
                *m = media::substitute_media_paths(m);
            }
        }
        seed_sqlite_store(uid, dir.path(), &seeded_copy)?;
    }

    let seed_domains = extract_seed_domains(&case.seed);
    let initial_key = extract_seed_secret_key(&case.seed);
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let transport = Arc::new(ScriptedTransport::with_recorded(
        case.server.clone(),
        initial_key,
        Arc::clone(&recorded),
    ));

    // Session-domain cases recorded under U1a trace `start_ws` / `start_long_poll` without running
    // the real loops; suppress both loops automatically for `domain == "session"`.
    let suppress_ws = case.domain == "session" || case.seed.suppress.iter().any(|s| s == "ws");
    let suppress_lp =
        case.domain == "session" || case.seed.suppress.iter().any(|s| s == "long_poll");
    let ws_auth_manual = case.seed.ws_auth.as_deref() == Some("manual");

    let ws_driver = Arc::new(ScriptedWsDriver::with_auth_mode(
        &case.server,
        Arc::clone(&recorded),
        suppress_ws,
        ws_auth_manual,
    ));

    let client = Arc::new(SessionClient::new(
        ArcTransport(Arc::clone(&transport)),
        "00000000-0000-4000-8000-000000000000-00000000000000000000000000000000".to_owned(),
        "TestMac".to_owned(),
    ));
    if let Some(d) = &seed_domains {
        client.with_session(|s| s.domains = d.clone());
    }
    if let Some(next_cid) = case.seed.next_client_id {
        client.seed_next_client_id(next_cid);
    }

    let base_host = RecordingHost::from_seed_with_u13_modes(
        &case.seed,
        is_u3,
        is_u4,
        is_u6,
        is_u7,
        is_u13,
        is_u16,
        temp_dir.as_ref().map(|d| d.path().to_path_buf()),
    );
    let base_host = if is_u12 {
        base_host.enable_u12_virtual_clock()
    } else {
        base_host
    };
    let base_host = if is_u15 {
        base_host.enable_u15()
    } else {
        base_host
    };
    let host = Arc::new(base_host);
    if is_u15 {
        host.bind_client(Arc::clone(&client));
    }
    let inner_runner = Arc::new(SessionEffectRunner::with_options(
        Arc::clone(&client),
        Arc::clone(&host) as Arc<dyn Host>,
        Arc::clone(&ws_driver) as Arc<dyn WsDriver>,
        Handle::current(),
        seed_domains,
        suppress_lp,
    ));
    host.bind_store_slot(inner_runner.shared_store_slot());
    let send_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let action_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let group_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let pin_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let runner: Arc<dyn EffectRunner> = Arc::new(LogCapturingRunner {
        inner: Arc::clone(&inner_runner),
        send_logs: Arc::clone(&send_logs),
        action_logs: Arc::clone(&action_logs),
        group_logs: Arc::clone(&group_logs),
        pin_logs: Arc::clone(&pin_logs),
    });

    let mut initial_state = CoreState::default();
    initial_state.session.prefs = case.seed.prefs.clone();
    if is_u3 {
        initial_state
            .contacts
            .apply_identity_table(host.current_identities(), &mut initial_state.groups);
        initial_state.conversations.open_conversation_id = case
            .seed
            .open_conversation_id
            .clone()
            .filter(|id| !id.is_empty());
    }
    if is_u4 && !case.seed.history_freshness.is_empty() {
        for (cid, raw_f) in &case.seed.history_freshness {
            let f = match raw_f.as_str() {
                "up_to_date" => HistoryFreshness::UpToDate,
                _ => HistoryFreshness::Stale,
            };
            initial_state
                .messages
                .history_freshness
                .insert(cid.clone(), f);
        }
    }
    if !is_u15 {
        for tid in &case.seed.e2ee_threads {
            initial_state.send.e2ee_threads.insert(tid.clone());
        }
    }
    if is_u15 {
        if let Some(plan) = case.seed.cloud_plan.as_ref().and_then(Value::as_object) {
            let limit = plan
                .get("file_limit")
                .and_then(Value::as_i64)
                .unwrap_or(100 * 1_048_576);
            initial_state.media.seeded_cloud_file_limit = Some(limit);
        }
        if let Some(mem_map) = &case.seed.memory_messages {
            for (conv_id, arr_val) in mem_map {
                let Some(arr) = arr_val.as_array() else {
                    continue;
                };
                let mut msgs = Vec::new();
                for item in arr {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
                    let sender_id = obj
                        .get("sender_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let text = obj.get("text").and_then(Value::as_str).unwrap_or_default();
                    let ts_ms = obj.get("ts_ms").and_then(Value::as_i64).unwrap_or(0);
                    let kind = obj
                        .get("kind")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "text" }));
                    let mut raw = json!({
                        "id": id,
                        "conversationId": conv_id,
                        "clientId": format!("cli_{id}"),
                        "senderId": sender_id,
                        "senderName": "Peer",
                        "isMine": false,
                        "text": text,
                        "date": ts_ms,
                        "status": "sent",
                        "isE2EE": false,
                        "kind": kind,
                    });
                    if let Some(fbs) = obj.get("fallback_urls")
                        && let Value::Object(m) = &mut raw
                    {
                        m.insert("fallbacks".to_owned(), fbs.clone());
                    }
                    let raw_sub = media::substitute_media_paths(&raw);
                    if let Value::Object(dict) = raw_sub
                        && let Some(msg) = ChatMessage::from_json(&dict, conv_id)
                    {
                        msgs.push(msg);
                    }
                }
                initial_state.messages.windows.insert(conv_id.clone(), msgs);
            }
        }
        if let Some(dl_map) = &case.seed.downloaded_file_paths {
            for (k, v) in dl_map {
                let sub = media::substitute_media_paths(&Value::String(v.clone()));
                if let Value::String(path) = sub {
                    initial_state
                        .media
                        .downloaded_file_paths
                        .insert(k.clone(), path);
                }
            }
        }
    }

    if let Some(auto_del) = &case.seed.auto_delete {
        let mut map = BTreeMap::new();
        for (conv_id, ttl) in auto_del {
            if *ttl > 0 {
                initial_state
                    .send
                    .auto_delete_ttl_ms
                    .insert(conv_id.clone(), *ttl);
                map.insert(conv_id.clone(), *ttl);
            }
        }
        initial_state.actions.auto_delete = Some(map);
    }
    if is_u16 {
        if let Some(contacts) = &case.seed.contacts
            && !contacts.is_null()
        {
            apply_u16_contacts_seed(contacts, &mut initial_state.contacts);
        }
        if let Some(pins_obj) = case.seed.pins.as_ref().and_then(Value::as_object) {
            for (conv_id, list_val) in pins_obj {
                if let Some(items) = list_val.get("items").and_then(Value::as_array) {
                    let refs: Vec<PinReminderRef> = items
                        .iter()
                        .filter_map(|item| {
                            let is_reminder = match item.get("kind") {
                                Some(Value::String(s)) => s == "reminder",
                                _ => false,
                            };
                            if !is_reminder {
                                return None;
                            }
                            let msg_id = item
                                .get("msgId")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let cli_msg_id = item
                                .get("cliMsgId")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let reminder_ref = item
                                .get("ref")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            if reminder_ref.is_empty() {
                                return None;
                            }
                            Some(PinReminderRef {
                                msg_id,
                                cli_msg_id,
                                reminder_ref,
                            })
                        })
                        .collect();
                    if !refs.is_empty() {
                        initial_state
                            .notify
                            .pin_reminder_refs
                            .insert(conv_id.clone(), refs);
                    }
                }
            }
        }
    }
    if is_u7 {
        if let Some(contacts_val) = &case.seed.contacts
            && let Some(friends_arr) = contacts_val.get("friends").and_then(Value::as_array)
        {
            initial_state.contacts.friends.clear();
            for item in friends_arr {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let zalo_name = obj
                    .get("zalo_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&name)
                    .to_owned();
                let avatar = obj
                    .get("avatar")
                    .and_then(Value::as_str)
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned);
                let online = obj.get("online").and_then(Value::as_bool).unwrap_or(false);
                let last_active_ms = obj.get("last_active_ms").and_then(Value::as_i64);
                let sort_key = obj
                    .get("sort_key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let section = obj
                    .get("section")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                initial_state.contacts.friends.push(olaz_core::FriendEntry {
                    id,
                    name,
                    zalo_name,
                    avatar,
                    online,
                    last_active_ms,
                    sort_key,
                    section,
                });
            }
        }
        if let Some(pins_obj) = case.seed.pins.as_ref().and_then(Value::as_object) {
            for (conv_id, val) in pins_obj {
                if let Some(obj) = val.as_object() {
                    initial_state
                        .pins
                        .lists
                        .insert(conv_id.clone(), PinnedList::from_json(obj));
                }
            }
        }
        if let Some(raw_obj) = case
            .seed
            .board_raw_topics
            .as_ref()
            .and_then(Value::as_object)
        {
            for (conv_id, val) in raw_obj {
                if let Some(obj) = val.as_object() {
                    let version = obj.get("version").and_then(Value::as_i64).unwrap_or(0);
                    let mut topics = BTreeMap::new();
                    if let Some(tmap) = obj.get("topics").and_then(Value::as_object) {
                        for (tid, trow) in tmap {
                            if let Some(row_obj) = trow.as_object() {
                                topics.insert(tid.clone(), row_obj.clone());
                            }
                        }
                    }
                    initial_state
                        .pins
                        .raw_topics
                        .insert(conv_id.clone(), BoardRawTopics { version, topics });
                }
            }
        }
    }
    if is_u13 {
        if let Some(active_val) = &case.seed.composer_confirm
            && !active_val.is_null()
        {
            initial_state.composer.active_confirm = decode_composer_confirm(active_val);
        }
        if let Some(queued_arr) = &case.seed.queued_composer_confirms {
            initial_state.composer.queued_confirms = queued_arr
                .iter()
                .filter_map(decode_composer_confirm)
                .collect();
        }
    }
    if is_u9 || is_u12 {
        if let Some(contacts) = &case.seed.contacts {
            if let Some(count) = contacts
                .get("pending_request_count")
                .and_then(Value::as_i64)
            {
                initial_state.contacts.pending_request_count =
                    usize::try_from(count.max(0)).unwrap_or(0);
            }
            if let Some(loading) = contacts.get("loading_requests").and_then(Value::as_bool) {
                initial_state.contacts.loading_requests = loading;
            }
            if let Some(arr) = contacts.get("friends").and_then(Value::as_array) {
                initial_state.contacts.friends.clear();
                for row in arr {
                    let Some(id) = row.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned();
                    let zalo_name = row
                        .get("zalo_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&name)
                        .to_owned();
                    let avatar = row
                        .get("avatar")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let last_active_ms = row.get("last_active_ms").and_then(Value::as_i64);
                    let online = row.get("online").and_then(Value::as_bool).unwrap_or(false);
                    let section = row
                        .get("section")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            let s: String = name.chars().take(1).collect::<String>().to_uppercase();
                            if s.is_empty() { "#".to_owned() } else { s }
                        });
                    let sort_key = row
                        .get("sort_key")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| name.to_lowercase());
                    initial_state
                        .contacts
                        .friends
                        .push(olaz_core::messages::FriendEntry {
                            id: id.to_owned(),
                            name,
                            zalo_name,
                            avatar,
                            last_active_ms,
                            online,
                            section,
                            sort_key,
                        });
                }
            }
            if let Some(arr) = contacts.get("groups").and_then(Value::as_array) {
                initial_state.contacts.groups.clear();
                for row in arr {
                    let Some(id) = row.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned();
                    let avatar = row
                        .get("avatar")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let members = row.get("members").and_then(Value::as_i64).unwrap_or(0);
                    let sort_key = row
                        .get("sort_key")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| name.to_lowercase());
                    initial_state
                        .contacts
                        .groups
                        .push(olaz_core::messages::GroupEntry {
                            id: id.to_owned(),
                            name,
                            avatar,
                            members,
                            sort_key,
                        });
                }
            }
            if let Some(arr) = contacts.get("received").and_then(Value::as_array) {
                for row in arr {
                    if let Some(id) = row.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        initial_state.contacts.received.push(
                            olaz_core::messages::FriendRequestEntry {
                                id: id.to_owned(),
                                name: row
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                avatar: row
                                    .get("avatar")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned),
                                message: row
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                time_ms: row
                                    .get("date_ms")
                                    .or_else(|| row.get("time"))
                                    .and_then(Value::as_i64)
                                    .filter(|&v| v > 0),
                            },
                        );
                    }
                }
            }
            if let Some(arr) = contacts.get("sent").and_then(Value::as_array) {
                for row in arr {
                    if let Some(id) = row.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        initial_state
                            .contacts
                            .sent
                            .push(olaz_core::messages::FriendRequestEntry {
                                id: id.to_owned(),
                                name: row
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                avatar: row
                                    .get("avatar")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned),
                                message: row
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                time_ms: row
                                    .get("date_ms")
                                    .or_else(|| row.get("time"))
                                    .and_then(Value::as_i64)
                                    .filter(|&v| v > 0),
                            });
                    }
                }
            }
        }
        if let Some(blocked) = &case.seed.blocked_users {
            let mut list = Vec::new();
            for row in blocked {
                if let Some(id) = row.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    list.push(olaz_core::BlockedUserState {
                        id: id.to_owned(),
                        name: row
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        avatar: row
                            .get("avatar")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    });
                }
            }
            initial_state.contacts.blocked_users = Some(list);
        }
    }
    if is_u10 {
        if let Some(contacts) = &case.seed.contacts {
            if let Some(b) = contacts.get("friends_loaded").and_then(Value::as_bool) {
                initial_state.contacts.friends_loaded = b;
            }
            if let Some(b) = contacts.get("groups_loaded").and_then(Value::as_bool) {
                initial_state.contacts.groups_loaded = b;
            }
        }
        if let Some(details_obj) = case
            .seed
            .cached_group_details
            .as_ref()
            .and_then(Value::as_object)
        {
            for (k, v) in details_obj {
                initial_state
                    .groups
                    .details_json
                    .insert(k.clone(), canonical_json_string(v));
            }
        }
        if let Some(mc_obj) = case
            .seed
            .group_member_cache
            .as_ref()
            .and_then(Value::as_object)
        {
            for (gid, arr_val) in mc_obj {
                let mut list = Vec::new();
                if let Some(arr) = arr_val.as_array() {
                    for row in arr {
                        let Some(id) = row.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        let name = row
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let avatar = row
                            .get("avatar")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let is_all = row.get("is_all").and_then(Value::as_bool).unwrap_or(false);
                        list.push(MentionCandidate {
                            id: id.to_owned(),
                            name,
                            avatar,
                            is_all,
                        });
                    }
                }
                initial_state.groups.member_cache.insert(gid.clone(), list);
            }
        }
    }
    if is_u12 {
        if let Some(contacts) = &case.seed.contacts {
            if let Some(b) = contacts.get("friends_loaded").and_then(Value::as_bool) {
                initial_state.contacts.friends_loaded = b;
            }
            if let Some(b) = contacts.get("groups_loaded").and_then(Value::as_bool) {
                initial_state.contacts.groups_loaded = b;
            }
            if let Some(arr) = contacts.get("friends").and_then(Value::as_array) {
                initial_state.contacts.friends.clear();
                for row in arr {
                    let Some(id) = row.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned();
                    let zalo_name = row
                        .get("zalo_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&name)
                        .to_owned();
                    let avatar = row
                        .get("avatar")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let last_active_ms = row.get("last_active_ms").and_then(Value::as_i64);
                    let online = row.get("online").and_then(Value::as_bool).unwrap_or(false);
                    let section = row
                        .get("section")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            let s: String = name.chars().take(1).collect::<String>().to_uppercase();
                            if s.is_empty() { "#".to_owned() } else { s }
                        });
                    let sort_key = row
                        .get("sort_key")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| name.to_lowercase());
                    initial_state
                        .contacts
                        .friends
                        .push(olaz_core::messages::FriendEntry {
                            id: id.to_owned(),
                            name,
                            zalo_name,
                            avatar,
                            last_active_ms,
                            online,
                            section,
                            sort_key,
                        });
                }
            }
            if let Some(arr) = contacts.get("groups").and_then(Value::as_array) {
                initial_state.contacts.groups.clear();
                for row in arr {
                    let Some(id) = row.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned();
                    let avatar = row
                        .get("avatar")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let members = row.get("members").and_then(Value::as_i64).unwrap_or(0);
                    let sort_key = row
                        .get("sort_key")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| name.to_lowercase());
                    initial_state
                        .contacts
                        .groups
                        .push(olaz_core::messages::GroupEntry {
                            id: id.to_owned(),
                            name,
                            avatar,
                            members,
                            sort_key,
                        });
                }
            }
        }
        if let Some(details_obj) = case
            .seed
            .cached_group_details
            .as_ref()
            .and_then(Value::as_object)
        {
            for (k, v) in details_obj {
                initial_state
                    .groups
                    .details_json
                    .insert(k.clone(), canonical_json_string(v));
            }
        }
        if let Some(polls_seed) = case.seed.polls.as_ref().and_then(Value::as_object) {
            if let Some(details_obj) = polls_seed.get("details").and_then(Value::as_object) {
                for (pid, d_val) in details_obj {
                    if let Some(d_obj) = d_val.as_object()
                        && let Some(d) = olaz_core::PollDetail::from_json(d_obj)
                    {
                        initial_state.polls.details.insert(pid.clone(), d);
                    }
                }
            }
            if let Some(failed_arr) = polls_seed.get("failed").and_then(Value::as_array) {
                for item in failed_arr {
                    if let Some(s) = item.as_str() {
                        initial_state.polls.failed.insert(s.to_owned());
                    }
                }
            }
            if let Some(pins_obj) = polls_seed.get("pins").and_then(Value::as_object) {
                for (pid, p_val) in pins_obj {
                    if let Some(mut p_map) = p_val.as_object().cloned() {
                        if !p_map.contains_key("canPin")
                            && let Some(snake) = p_map.get("can_pin").cloned()
                        {
                            p_map.insert("canPin".to_owned(), snake);
                        }
                        initial_state.polls.pins.insert(
                            pid.clone(),
                            olaz_core::PollPinState::from_json(Some(&p_map)),
                        );
                    }
                }
            }
        }
        if let Some(pins_obj) = case.seed.pins.as_ref().and_then(Value::as_object) {
            for (conv_id, list_val) in pins_obj {
                if let Some(list_map) = list_val.as_object() {
                    initial_state
                        .pins
                        .lists
                        .insert(conv_id.clone(), PinnedList::from_json(list_map));
                }
            }
        }
        if let Some(raw_obj) = case
            .seed
            .board_raw_topics
            .as_ref()
            .and_then(Value::as_object)
        {
            for (conv_id, entry) in raw_obj {
                let version = entry.get("version").and_then(Value::as_i64).unwrap_or(0);
                let mut topics = BTreeMap::new();
                if let Some(t_obj) = entry.get("topics").and_then(Value::as_object) {
                    for (tid, t_val) in t_obj {
                        if let Some(t_map) = t_val.as_object() {
                            topics.insert(tid.clone(), t_map.clone());
                        }
                    }
                }
                initial_state
                    .pins
                    .raw_topics
                    .insert(conv_id.clone(), BoardRawTopics { version, topics });
            }
        }
        if let Some(clock_obj) = case.seed.poll_clock.as_ref().and_then(Value::as_object) {
            if let Some(w_obj) = clock_obj.get("watched").and_then(Value::as_object) {
                for (pid, conv_val) in w_obj {
                    if let Some(conv_id) = conv_val.as_str() {
                        initial_state
                            .polls
                            .clock
                            .watched
                            .insert(pid.clone(), conv_id.to_owned());
                    }
                }
            }
            if let Some(a_obj) = clock_obj.get("last_attempt_ms").and_then(Value::as_object) {
                for (pid, ms_val) in a_obj {
                    if let Some(ms) = ms_val.as_i64() {
                        initial_state
                            .polls
                            .clock
                            .last_attempt_ms
                            .insert(pid.clone(), ms);
                    }
                }
            }
            if let Some(s_arr) = clock_obj.get("seen_messages").and_then(Value::as_array) {
                initial_state
                    .polls
                    .clock
                    .seed_seen_messages(s_arr.iter().filter_map(Value::as_str).map(str::to_owned));
            }
        }
    }
    let core = Arc::new(CoreHandle::start_with_state(
        initial_state,
        runner,
        Handle::current(),
    ));
    if is_u15 {
        host.bind_core(Arc::clone(&core));
    }
    host.bind_u16_handles(Arc::clone(&client), Arc::clone(&core));
    host.attach_core_handle(Arc::clone(&core));

    let mut snapshots = BTreeMap::new();
    let mut results = Map::<String, Value>::new();
    let mut host_cursor = 0usize;
    let mut last_send_result: Option<bool> = None;
    let mut prune_next_expiry_ms: Option<i64> = None;
    let mut pending_send_task: Option<tokio::task::JoinHandle<bool>> = None;
    let mut pending_action_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut pending_media_send_task: Option<(usize, tokio::task::JoinHandle<ComposerOutcome>)> =
        None;
    let mut last_shared_media_cursor: Option<String> = None;
    let mut baseline_now_ms: i64 = case.seed.now_ms.unwrap_or(1_700_000_000_000);
    let mut u16_results: Map<String, Value> = Map::new();
    let mut pending_watch_task: Option<(usize, tokio::task::JoinHandle<Value>)> = None;
    let mut pending_extra_action_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut pending_contacts_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut u9_lookups: BTreeMap<String, Value> = BTreeMap::new();
    let mut last_alias_result: Option<olaz_core::SaveAliasOutcome> = None;
    let mut u12_results: BTreeMap<String, Value> = BTreeMap::new();

    let mut search_results: Map<String, Value> = Map::new();
    let mut selection: Option<TestSelection> = None;
    let mut forward_results: Map<String, Value> = Map::new();

    for (step_index, step) in case.steps.iter().enumerate() {
        let step_idx = step_index;
        if is_u12
            && let Step::Cmd {
                now_ms: Some(step_now),
                ..
            } = step
        {
            host.set_virtual_now_ms(*step_now);
        }
        match step {
            Step::Cmd {
                cmd,
                args,
                now_ms,
                rand4,
                timeout_ms,
            } => match cmd.as_str() {
                "start"
                | "refresh_qr"
                | "log_out"
                | "session_expired"
                | "apply_account_profile"
                | "drain_chat_polling" => {
                    let parsed = parse_command(cmd, args)?;
                    match parsed {
                        Command::LogOut | Command::SessionExpired { .. } => {
                            let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                .await;
                            core.send(parsed);
                        }
                        Command::RefreshQr => {
                            let _ =
                                tokio::time::timeout(Duration::from_millis(500), core.wait_idle())
                                    .await;
                            core.send(parsed);
                        }
                        Command::ApplyAccountProfile(_) => {
                            let _ = core.send_and_ack(parsed).await;
                        }
                        Command::DrainChatPolling {
                            max_batches,
                            notify_incoming,
                        } => {
                            let _ = core.drain_chat_polling(max_batches, notify_incoming).await;
                        }
                        Command::Start => {
                            core.send(parsed);
                        }
                        _ => {}
                    }
                }
                // U4-messages
                "open" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    host.set_open_conversation(Some(id.clone()));
                    core.request_unit(Command::OpenConversation {
                        id,
                        preloaded: Vec::new(),
                        skip_local_read: false,
                    })
                    .await;
                }
                "close" => {
                    host.set_open_conversation(None);
                    core.request_unit(Command::CloseConversation).await;
                }
                "load_older" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    core.request_unit(Command::LoadOlderMessages { id }).await;
                }
                // U4-bootstrap
                "bootstrap" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::Bootstrap { now_ms: ts_ms })
                        .await;
                }
                "apply_batch" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let payload = args.get("payload").cloned().unwrap_or_else(|| json!({}));
                    let default_cmd = args
                        .get("default_cmd")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok())
                        .unwrap_or(0);
                    let fallback_conv_id = args.get("fallback_conv_id").and_then(Value::as_str);
                    let is_group_hint = args.get("is_group_hint").and_then(Value::as_bool);
                    let increment_unread = args
                        .get("increment_unread")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let persist_conversations = args
                        .get("persist_conversations")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if is_u6 {
                        let notify_incoming = args
                            .get("notify_incoming")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let probe_freshness = args
                            .get("probe_freshness")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let payload_map = payload.as_object().cloned().unwrap_or_default();
                        let _ = core
                            .request(Command::ApplyBatchDirect {
                                payload: payload_map,
                                default_cmd,
                                fallback_conv_id: fallback_conv_id.map(str::to_owned),
                                is_group_hint,
                                increment_unread,
                                notify_incoming,
                                persist_conversations,
                                probe_freshness,
                                now_ms: *now_ms,
                            })
                            .await;
                        if pending_send_task.is_none() && pending_action_task.is_none() {
                            let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                .await;
                        }
                    } else {
                        let delta = host.process_direct_batch(
                            &payload,
                            default_cmd,
                            fallback_conv_id,
                            is_group_hint,
                            increment_unread,
                            persist_conversations,
                        );
                        core.request_unit(Command::ApplyBatchDelta(delta)).await;
                    }
                }
                "ensure_known_contacts" => {
                    core.request_unit(Command::EnsureKnownContacts).await;
                }
                "resolve_missing_names" => {
                    core.request_unit(Command::ResolveMissingNames).await;
                }
                "refresh_mention_previews" => {
                    core.request_unit(Command::RefreshMentionPreviews).await;
                }
                "update_contacts" => {
                    let table = host.update_contacts(args);
                    core.request_unit(Command::UpdateIdentities(table)).await;
                }
                "open_conversation" => {
                    let id_opt = args
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let load = args.get("load").and_then(Value::as_bool).unwrap_or(false);
                    host.set_open_conversation(id_opt.clone());
                    core.request_unit(Command::SetOpenConversation { id: id_opt.clone() })
                        .await;
                    if load && let Some(conv_id) = id_opt {
                        let local_latest = host.load_local_messages_for_open(&conv_id);
                        let api = ZaloApi::from_shared(Arc::clone(&client));
                        let mut fetched = 0usize;
                        if let Ok(page) = api.fetch_history(&conv_id, None, 50, Some(false)).await {
                            let delta = host.process_direct_batch(
                                &Value::Object(page),
                                0,
                                Some(&conv_id),
                                None,
                                false,
                                false,
                            );
                            fetched = delta.applied_count as usize;
                        }
                        let latest = host.load_local_messages_for_open(&conv_id).or(local_latest);
                        let missing_preview = core.full_snapshot().await.is_some_and(|s| {
                            s.conversations
                                .conversations
                                .iter()
                                .find(|c| c.id == conv_id)
                                .is_none_or(|c| c.preview.is_none())
                        });
                        if (fetched > 0 || missing_preview)
                            && let Some(msg) = latest
                        {
                            core.request_unit(Command::UpdateConversationOnMessage {
                                msg: MessagePreviewInput::from_chat_message(&msg),
                                increment_unread: false,
                            })
                            .await;
                        }
                        let seen_target = host.seen_target_for(&conv_id);
                        core.request_unit(Command::MarkConversationRead {
                            id: conv_id,
                            seen_target,
                        })
                        .await;
                    }
                }
                "pin" => {
                    if is_u7 {
                        let conv_id = str_arg(args, "conv_id");
                        let msg_id = str_arg(args, "msg_id");
                        let replacing = args
                            .get("replacing")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                        let pin_cmd = Command::Pin {
                            conv_id,
                            msg_id,
                            replacing,
                        };
                        if is_async {
                            let core_c = Arc::clone(&core);
                            let task = tokio::spawn(async move {
                                core_c.request_unit(pin_cmd).await;
                            });
                            if pending_action_task.is_none() {
                                pending_action_task = Some(task);
                            } else {
                                pending_extra_action_tasks.push(task);
                            }
                            tokio::task::yield_now().await;
                            let _ = core.settle().await;
                        } else {
                            core.request_unit(pin_cmd).await;
                            if pending_send_task.is_none() && pending_action_task.is_none() {
                                let _ =
                                    tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                        .await;
                            }
                        }
                    } else {
                        let id = str_arg(args, "id");
                        core.request_unit(Command::PinConversation { id }).await;
                    }
                }
                "unpin" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::UnpinConversation { id }).await;
                }
                "pin_board" => {
                    let id = str_arg(args, "id");
                    let _ = core.request_pin_board(id).await;
                }
                "pin_replacing" => {
                    let unpin_ids = str_vec_arg(args, "unpin");
                    let pin_id = str_arg(args, "id");
                    let _ = core
                        .request_action(Command::PinReplacing { unpin_ids, pin_id })
                        .await;
                }
                "move" => {
                    let id = str_arg(args, "id");
                    let to_other = args
                        .get("to_other")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    core.request_unit(Command::MoveConversation { id, to_other })
                        .await;
                }
                "request_delete" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::RequestDeleteConversation { id })
                        .await;
                }
                "confirm_delete" => {
                    let id = str_arg(args, "id");
                    let last_cli_msg_id = host.last_message_id(&id);
                    core.request_unit(Command::ConfirmDeleteConversation {
                        id: id.clone(),
                        last_cli_msg_id,
                    })
                    .await;
                    host.remove_messages(&id);
                }
                "mark_read" => {
                    let id = str_arg(args, "id");
                    if is_u5 {
                        core.request_unit(Command::MarkRead { id }).await;
                        if pending_send_task.is_none() {
                            let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                .await;
                        }
                    } else {
                        let seen_target = host.seen_target_for(&id);
                        core.request_unit(Command::MarkConversationRead { id, seen_target })
                            .await;
                    }
                }
                "mark_unread" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::MarkConversationUnread { id })
                        .await;
                }
                "hide" => {
                    let id = str_arg(args, "id");
                    let pin = str_arg(args, "pin");
                    let _ = core
                        .request_action(Command::HideConversation { id, pin })
                        .await;
                }
                "hide_new_pin" => {
                    let id = str_arg(args, "id");
                    let pin = str_arg(args, "pin");
                    let _ = core
                        .request_action(Command::HideConversationNewPin { id, pin })
                        .await;
                }
                "unhide" => {
                    let id = str_arg(args, "id");
                    let pin = args.get("pin").and_then(Value::as_str).map(str::to_owned);
                    let _ = core
                        .request_action(Command::UnhideConversation { id, pin })
                        .await;
                }
                "set_pin" => {
                    let pin = str_arg(args, "pin");
                    let changed = args
                        .get("changed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let _ = core
                        .request_action(Command::SetHiddenPin { pin, changed })
                        .await;
                }
                "reset_pin" => {
                    let _ = core.request_action(Command::ResetHiddenPin).await;
                }
                "sync_hidden" => {
                    core.request_unit(Command::SyncHiddenConversations).await;
                }
                "apply_server_hidden" => {
                    let pin = str_arg(args, "pin");
                    let thread_ids = str_vec_arg(args, "thread_ids");
                    core.request_unit(Command::ApplyServerHiddenConversations { pin, thread_ids })
                        .await;
                }
                "hidden_search" => {
                    let query = str_arg(args, "query");
                    let _ = core.request_hidden_search(query).await;
                }
                "unlock_from_pin_search" => {
                    let id = str_arg(args, "id");
                    let _ = core.request_bool(Command::UnlockFromPinSearch { id }).await;
                }
                "relock_hidden" => {
                    core.request_unit(Command::RelockHidden).await;
                }
                "handle_conversation_actions" => {
                    let state = args
                        .get("state")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    core.request_unit(Command::HandleConversationActions { state })
                        .await;
                }
                "handle_conversation_extras" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let state = args
                        .get("state")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    core.request_unit(Command::HandleConversationExtras { state })
                        .await;
                }
                "label_create" => {
                    let name = str_arg(args, "name");
                    let color_hex = args
                        .get("color_hex")
                        .and_then(Value::as_str)
                        .unwrap_or("#0068FF")
                        .to_owned();
                    let conversation_ids = str_vec_arg(args, "conversation_ids");
                    let ms = now_ms.unwrap_or(1_700_000_000_000);
                    let r4 = rand4.clone().unwrap_or_else(|| "0000".to_owned());
                    core.request_unit(Command::CreateConversationLabel {
                        name,
                        color_hex,
                        conversation_ids,
                        now_ms: ms,
                        rand4: r4,
                    })
                    .await;
                }
                "label_update" => {
                    let id = str_arg(args, "id");
                    let name = str_arg(args, "name");
                    let color_hex = args
                        .get("color_hex")
                        .and_then(Value::as_str)
                        .unwrap_or("#0068FF")
                        .to_owned();
                    core.request_unit(Command::UpdateConversationLabel {
                        id,
                        name,
                        color_hex,
                    })
                    .await;
                }
                "label_delete" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::DeleteConversationLabel { id })
                        .await;
                }
                "label_assign" => {
                    let conversation_id = str_arg(args, "conversation_id");
                    let label_id = args
                        .get("label_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    core.request_unit(Command::SetConversationLabel {
                        conversation_id,
                        label_id,
                    })
                    .await;
                }
                "label_reorder" => {
                    let ids = str_vec_arg(args, "ids");
                    core.request_unit(Command::ReorderConversationLabels { ids })
                        .await;
                }
                "set_filter" => {
                    let filter_type = args
                        .get("type")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        .unwrap_or(0);
                    let label_ids = str_vec_arg(args, "label_ids");
                    core.request_unit(Command::SetConversationFilter {
                        filter_type,
                        label_ids,
                    })
                    .await;
                }
                "sync_labels" => {
                    core.request_unit(Command::SyncConversationLabels).await;
                }
                // U5 send domain commands
                "send_text" => {
                    let id = str_arg(args, "id");
                    let text_arg = str_arg(args, "text");
                    let quote_id = args
                        .get("quote_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let mentions: Vec<Mention> = args
                        .get("mentions")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|m| Mention {
                                    uid: m
                                        .get("uid")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                    pos: m.get("pos").and_then(Value::as_i64).unwrap_or(0),
                                    len: m.get("len").and_then(Value::as_i64).unwrap_or(0),
                                    is_all: m
                                        .get("is_all")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let styles: Vec<TextStyle> = args
                        .get("styles")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|st| TextStyle {
                                    start: st.get("start").and_then(Value::as_i64).unwrap_or(0),
                                    len: st.get("len").and_then(Value::as_i64).unwrap_or(0),
                                    st: st
                                        .get("st")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let urgency = args.get("urgency").and_then(Value::as_i64).unwrap_or(0);
                    let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    let client_id = if !text_arg.trim().is_empty() && !id.is_empty() {
                        client.next_client_id()
                    } else {
                        0
                    };
                    let send_cmd = Command::SendText {
                        conv_id: id,
                        text: text_arg,
                        quote_id,
                        mentions,
                        styles,
                        urgency,
                        client_id,
                        now_ms: ts_ms,
                        is_e2ee: None,
                        ttl_ms: None,
                        link: None,
                    };
                    if is_async {
                        let target_held = transport.held_arrived_count() + 1;
                        let core_bg = Arc::clone(&core);
                        pending_send_task =
                            Some(tokio::spawn(
                                async move { core_bg.request_bool(send_cmd).await },
                            ));
                        let _ = core.settle().await;
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            transport.wait_for_held_arrival(target_held),
                        )
                        .await;
                    } else {
                        let ok = core.request_bool(send_cmd).await;
                        last_send_result = Some(ok);
                    }
                }
                "await_send" => {
                    if let Some((idx, handle)) = pending_media_send_task.take() {
                        let outcome = handle
                            .await
                            .map_err(|e| format!("await_send join error: {e}"))?;
                        results.insert(
                            idx.to_string(),
                            media::normalize_media_paths(&media::encode_composer_outcome(&outcome)),
                        );
                    }
                    if let Some(handle) = pending_send_task.take() {
                        let ok = handle
                            .await
                            .map_err(|e| format!("await_send join error: {e}"))?;
                        last_send_result = Some(ok);
                    }
                }
                "notify_typing" => {
                    let id = str_arg(args, "id");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::NotifyTyping {
                        conv_id: id,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "handle_typing" => {
                    let state_map = args
                        .get("state")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    core.request_unit(Command::HandleTyping { state: state_map })
                        .await;
                }
                "set_pref" => {
                    let key = str_arg(args, "key");
                    if key == "olaz.sendTyping" {
                        let enabled = args.get("value").and_then(Value::as_bool).unwrap_or(true);
                        core.request_unit(Command::SetSendTypingEnabled { enabled })
                            .await;
                    }
                }
                "clear_client_auth" => {
                    client.with_session(|s| {
                        s.zpw_sek = None;
                        s.secret_key = None;
                        s.account = None;
                    });
                }
                "await_typing_expiry" => {
                    let id = str_arg(args, "id");
                    let dur = Duration::from_millis(timeout_ms.unwrap_or(15_000));
                    let wait_fut = async {
                        loop {
                            if core
                                .full_snapshot()
                                .await
                                .is_none_or(|snap| !snap.typing.contains_key(&id))
                            {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    };
                    tokio::time::timeout(dur, wait_fut)
                        .await
                        .map_err(|_| format!("timed out awaiting typing expiry for `{id}`"))?;
                }
                "search" => {
                    let conv_id = str_arg(args, "conv_id");
                    let query = str_arg(args, "query");
                    let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(50);
                    let (hits, _ver) = core.search_messages(conv_id, query, limit).await;
                    search_results.insert(
                        step_index.to_string(),
                        Value::Array(hits.into_iter().map(|m| Value::String(m.id)).collect()),
                    );
                }
                "ensure_loaded" => {
                    if is_u11 {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                    let conv_id = str_arg(args, "conv_id");
                    let target = if let Some(msg_json) = args.get("message") {
                        decode_step_message(msg_json, &conv_id)
                    } else if let Some(msg_id) = args.get("msg_id").and_then(Value::as_str) {
                        let mem_hit = core.full_snapshot().await.and_then(|snap| {
                            snap.messages.windows.get(&conv_id).and_then(|list| {
                                list.iter()
                                    .find(|m| m.id == msg_id || m.client_id == msg_id)
                                    .cloned()
                            })
                        });
                        if mem_hit.is_some() {
                            mem_hit
                        } else if let Some(store_arc) = host.attached_store() {
                            let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
                            store
                                .message(&conv_id, msg_id)
                                .ok()
                                .flatten()
                                .and_then(|row| olaz_core::decode_db_stored(&row))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let msg = target.ok_or_else(|| {
                        "ensure_loaded could not resolve target message".to_owned()
                    })?;
                    let (loaded, _ver) = core.ensure_message_loaded(conv_id, msg).await;
                    if is_u11 {
                        let _ = core.settle().await;
                        results.insert(step_index.to_string(), Value::Bool(loaded));
                    }
                    search_results.insert(step_index.to_string(), Value::Bool(loaded));
                }
                "load_quoted" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let mem_hit = core.full_snapshot().await.and_then(|snap| {
                        snap.messages
                            .windows
                            .get(&conv_id)
                            .and_then(|list| list.iter().find(|m| m.id == msg_id).cloned())
                    });
                    let target = if mem_hit.is_some() {
                        mem_hit
                    } else if let Some(store_arc) = host.attached_store() {
                        let store = store_arc.lock().unwrap_or_else(PoisonError::into_inner);
                        store
                            .message(&conv_id, &msg_id)
                            .ok()
                            .flatten()
                            .and_then(|row| olaz_core::decode_db_stored(&row))
                    } else {
                        None
                    };
                    let msg = target
                        .ok_or_else(|| format!("load_quoted could not find msg_id `{msg_id}`"))?;
                    let (quoted_id, _ver) = core.load_quoted_message(conv_id, msg).await;
                    search_results.insert(
                        step_index.to_string(),
                        quoted_id.map_or(Value::Null, Value::String),
                    );
                }
                "request_forward" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let msg = core
                        .full_snapshot()
                        .await
                        .and_then(|s| {
                            s.messages
                                .windows
                                .get(&conv_id)?
                                .iter()
                                .find(|m| m.id == msg_id)
                                .cloned()
                        })
                        .ok_or_else(|| {
                            format!("request_forward missing msg {msg_id} in {conv_id}")
                        })?;
                    core.request_unit(Command::RequestForward {
                        message: Box::new(msg),
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "select" => {
                    let conv_id = str_arg(args, "conv_id");
                    let ids = str_vec_arg(args, "ids");
                    if ids.is_empty() {
                        selection = None;
                    } else {
                        let list = core
                            .full_snapshot()
                            .await
                            .and_then(|s| s.messages.windows.get(&conv_id).cloned())
                            .unwrap_or_default();
                        let first_msg =
                            list.iter()
                                .find(|m| m.id == ids[0])
                                .cloned()
                                .ok_or_else(|| {
                                    format!("select missing first msg {} in {conv_id}", ids[0])
                                })?;
                        let mut sel = TestSelection {
                            conv_id: first_msg.conversation_id.clone(),
                            ids: Vec::new(),
                            anchor: None,
                        };
                        if is_selectable_msg(&first_msg) {
                            sel.ids.push(first_msg.id.clone());
                            sel.anchor = Some(first_msg.id.clone());
                        }
                        for toggle_id in ids.iter().skip(1) {
                            let Some(target) = list.iter().find(|m| &m.id == toggle_id) else {
                                continue;
                            };
                            if !is_selectable_msg(target) {
                                continue;
                            }
                            if let Some(pos) = sel.ids.iter().position(|x| x == toggle_id) {
                                sel.ids.remove(pos);
                                sel.anchor = Some(toggle_id.clone());
                            } else if sel.ids.len() < 100 {
                                sel.ids.push(toggle_id.clone());
                                sel.anchor = Some(toggle_id.clone());
                            }
                        }
                        selection = Some(sel);
                    }
                }
                "forward_selection" => {
                    let selected: Vec<ChatMessage> = if let Some(sel) = selection.as_ref() {
                        let id_set: std::collections::HashSet<&str> =
                            sel.ids.iter().map(String::as_str).collect();
                        core.full_snapshot()
                            .await
                            .and_then(|s| s.messages.windows.get(&sel.conv_id).cloned())
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|m| id_set.contains(m.id.as_str()))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    core.request_unit(Command::ForwardSelection { messages: selected })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "forward" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let targets = str_vec_arg(args, "targets");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    let msg = core
                        .full_snapshot()
                        .await
                        .and_then(|s| {
                            s.messages
                                .windows
                                .get(&conv_id)?
                                .iter()
                                .find(|m| m.id == msg_id)
                                .cloned()
                        })
                        .ok_or_else(|| format!("forward missing msg {msg_id} in {conv_id}"))?;
                    if is_u15 {
                        host.set_virtual_now_ms(ts_ms);
                    }
                    let outcome = core
                        .request_forward_outcome(Command::Forward {
                            message: Box::new(msg),
                            targets,
                            now_ms: ts_ms,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let encoded_fwd = encode_forward_outcome_json(&outcome);
                    forward_results.insert(step_idx.to_string(), encoded_fwd.clone());
                    if is_u15 {
                        results.insert(step_idx.to_string(), encoded_fwd);
                    }
                }
                "forward_all" => {
                    let targets = str_vec_arg(args, "targets");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    // Drain any earlier mirror changes so clear_selection reflects this op.
                    while let Ok(Some(_)) =
                        tokio::time::timeout(Duration::ZERO, core.next_changes()).await
                    {
                    }
                    let outcome = core
                        .request_forward_outcome(Command::ForwardAll {
                            targets,
                            caption: str_arg(args, "caption"),
                            now_ms: ts_ms,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    while let Ok(Some(batch)) =
                        tokio::time::timeout(Duration::ZERO, core.next_changes()).await
                    {
                        if batch.clear_selection {
                            selection = None;
                        }
                    }
                    forward_results
                        .insert(step_idx.to_string(), encode_forward_outcome_json(&outcome));
                }
                // U6 message_actions domain commands
                "react" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let emoji = str_arg(args, "emoji");
                    let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    let react_cmd = Command::React {
                        conv_id,
                        msg_id,
                        emoji,
                        remove_all: false,
                        now_ms: ts_ms,
                    };
                    if is_async {
                        let target_held = transport.held_arrived_count() + 1;
                        let core_bg = Arc::clone(&core);
                        pending_action_task = Some(tokio::spawn(async move {
                            core_bg.request_unit(react_cmd).await;
                        }));
                        let _ = core.settle().await;
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            transport.wait_for_held_arrival(target_held),
                        )
                        .await;
                    } else {
                        core.request_unit(react_cmd).await;
                        if pending_send_task.is_none() {
                            let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                .await;
                        }
                    }
                }
                "await_action" => {
                    if let Some(handle) = pending_action_task.take() {
                        handle
                            .await
                            .map_err(|e| format!("await_action join error: {e}"))?;
                    }
                    for handle in std::mem::take(&mut pending_extra_action_tasks) {
                        handle
                            .await
                            .map_err(|e| format!("await_action extra join error: {e}"))?;
                    }
                    if pending_send_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "remove_my_reactions" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::React {
                        conv_id,
                        msg_id,
                        emoji: String::new(),
                        remove_all: true,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "recall" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::Recall {
                        conv_id,
                        msg_id,
                        is_e2ee_thread: None,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "recall_many" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_ids = str_vec_arg(args, "msg_ids");
                    let use_confirm = args.get("confirm").and_then(Value::as_bool).unwrap_or(true);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::RecallMany {
                        conv_id,
                        msg_ids,
                        confirm: use_confirm,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "delete_for_me" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let confirmed = args
                        .get("confirmed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::DeleteForMe {
                        conv_id,
                        msg_id,
                        confirmed,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "delete_many" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_ids = str_vec_arg(args, "msg_ids");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::DeleteMany {
                        conv_id,
                        msg_ids,
                        confirm: true,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "undo_delete" => {
                    core.request_unit(Command::UndoDelete).await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "dismiss_delete_undo" => {
                    core.request_unit(Command::DismissDeleteUndo).await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "await_delete_undo_expiry" => {
                    let dur = Duration::from_millis(timeout_ms.unwrap_or(8_000));
                    let wait_fut = async {
                        loop {
                            if core
                                .full_snapshot()
                                .await
                                .is_none_or(|snap| snap.delete_undo.is_none())
                            {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    };
                    tokio::time::timeout(dur, wait_fut)
                        .await
                        .map_err(|_| "timed out awaiting deleteUndo expiry".to_owned())?;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "answer_confirm" => {
                    let ok = args.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    if is_u13 {
                        let confirm_id = if let Some(explicit) = args
                            .get("confirm")
                            .and_then(|c| c.get("id"))
                            .and_then(Value::as_str)
                        {
                            explicit.to_owned()
                        } else {
                            core.full_snapshot()
                                .await
                                .and_then(|s| s.composer_confirm)
                                .map(|c| c.id)
                                .unwrap_or_default()
                        };
                        core.request_unit(Command::AnswerComposerConfirm { confirm_id, ok })
                            .await;
                        tokio::task::yield_now().await;
                        tokio::task::yield_now().await;
                    } else {
                        let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                        let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                        let confirm_cmd = Command::AnswerMessageConfirm { ok, now_ms: ts_ms };
                        if is_async {
                            let core_c = Arc::clone(&core);
                            let task = tokio::spawn(async move {
                                core_c.request_unit(confirm_cmd).await;
                            });
                            if pending_action_task.is_none() {
                                pending_action_task = Some(task);
                            } else {
                                pending_extra_action_tasks.push(task);
                            }
                            tokio::task::yield_now().await;
                            let _ = core.settle().await;
                        } else {
                            core.request_unit(confirm_cmd).await;
                            if pending_send_task.is_none() && pending_action_task.is_none() {
                                let _ =
                                    tokio::time::timeout(Duration::from_secs(5), core.wait_idle())
                                        .await;
                            }
                        }
                    }
                }
                "star" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
                    core.request_unit(Command::SetStarred {
                        conv_id,
                        msg_id,
                        on,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "load_auto_delete" => {
                    core.request_unit(Command::LoadAutoDelete).await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "set_auto_delete" => {
                    let conv_id = str_arg(args, "conv_id");
                    let ttl = args.get("ttl").and_then(Value::as_i64).unwrap_or(0);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    core.request_unit(Command::SetAutoDelete {
                        conv_id,
                        ttl,
                        now_ms: ts_ms,
                    })
                    .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "prune_expired" => {
                    let conv_id = str_arg(args, "conv_id");
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    prune_next_expiry_ms = core
                        .request_opt_i64(Command::PruneExpiredMessages {
                            conv_id,
                            now_ms: ts_ms,
                        })
                        .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                // U16 notify domain commands
                "set_now_ms" => {
                    if let Some(ms) = args.get("ms").and_then(Value::as_i64) {
                        baseline_now_ms = ms;
                        host.set_current_now_ms(ms);
                    }
                }
                "set_enabled" => {
                    let enabled = args.get("on").and_then(Value::as_bool).unwrap_or(false);
                    core.request_unit(Command::SetNotificationsEnabled { enabled })
                        .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "set_sound" => {
                    let enabled = args.get("on").and_then(Value::as_bool).unwrap_or(false);
                    core.request_unit(Command::SetNotificationSound { enabled })
                        .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "set_preview" => {
                    let shown = args.get("on").and_then(Value::as_bool).unwrap_or(false);
                    core.request_unit(Command::SetMessagePreview { shown })
                        .await;
                }
                "mute" => {
                    let conv_id = str_arg(args, "conv_id");
                    let raw_dur = args.get("duration").and_then(Value::as_i64).unwrap_or(1) as i32;
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    let duration_secs = mute_duration_secs_utc(raw_dur, eff_now_ms);
                    core.request_unit(Command::MuteConversation {
                        conv_id,
                        duration_secs,
                        now_ms: eff_now_ms,
                    })
                    .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "unmute" => {
                    let conv_id = str_arg(args, "conv_id");
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    core.request_unit(Command::UnmuteConversation {
                        conv_id,
                        now_ms: eff_now_ms,
                    })
                    .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "is_muted" => {
                    let conv_id = str_arg(args, "conv_id");
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    if let Some(res) = core
                        .request(Command::IsConversationMuted {
                            conv_id,
                            now_ms: eff_now_ms,
                        })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "settings_payload" => {
                    let payload = args
                        .get("json")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    core.request_unit(Command::HandleNotificationSettingsPayload { payload })
                        .await;
                }
                "load_prefs" => {
                    core.request_unit(Command::LoadNotificationPreferences)
                        .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "incoming" => {
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    let msgs: Vec<ChatMessage> = args
                        .get("messages")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(parse_incoming_message).collect())
                        .unwrap_or_default();
                    core.request_unit(Command::NotifyIncomingBatch {
                        messages: msgs,
                        now_ms: eff_now_ms,
                    })
                    .await;
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "card_action" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let action_ref = str_arg(args, "ref");
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    host.set_current_now_ms(eff_now_ms);
                    if let Some(res) = core
                        .request(Command::PerformCardAction {
                            conv_id,
                            msg_id,
                            action_ref,
                        })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                    host.set_current_now_ms(baseline_now_ms);
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "suggested_stickers" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    if let Some(res) = core
                        .request(Command::SuggestedStickers { conv_id, msg_id })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "contact_card" => {
                    let uid = str_arg(args, "uid");
                    if let Some(res) = core.request(Command::ContactCardState { uid }).await {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "contact_profile" => {
                    let uid = str_arg(args, "uid");
                    if let Some(res) = core.request(Command::ContactProfile { uid }).await {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "prep_friend" => {
                    let uid = str_arg(args, "uid");
                    let conv_id = str_arg(args, "conv_id");
                    let via_raw = args.get("via").and_then(Value::as_str).unwrap_or("add");
                    let via = FriendRequestOriginKind::from_raw(via_raw);
                    if let Some(res) = core
                        .request(Command::PrepareFriendRequest { uid, conv_id, via })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "submit_friend" => {
                    let uid = str_arg(args, "uid");
                    let message = str_arg(args, "message");
                    if let Some(res) = core
                        .request(Command::SubmitFriendRequest { uid, message })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "invite_preview" => {
                    let url = str_arg(args, "url");
                    if let Some(res) = core.request(Command::GroupInvitePreview { url }).await {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "join_group" => {
                    let url = str_arg(args, "url");
                    let preview_group_id = args
                        .get("preview_group_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if let Some(res) = core
                        .request(Command::JoinGroup {
                            url,
                            preview_group_id,
                        })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "reminder_watch" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let signature = str_arg(args, "signature");
                    let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                    let watch_cmd = Command::ReminderWatch {
                        conv_id,
                        msg_id,
                        signature,
                    };
                    if is_async {
                        let core_bg = Arc::clone(&core);
                        let handle = tokio::spawn(async move {
                            core_bg
                                .request(watch_cmd)
                                .await
                                .map_or(Value::Null, op_result_to_u16_json)
                        });
                        pending_watch_task = Some((step_index, handle));
                        let _ = core.settle().await;
                        tokio::task::yield_now().await;
                    } else if let Some(res) = core.request(watch_cmd).await {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "advance_reminder_ms" => {
                    let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(0);
                    tokio::time::advance(Duration::from_millis(ms)).await;
                    tokio::task::yield_now().await;
                    let _ = core.settle().await;
                }
                "await_reminder_watch" => {
                    if let Some((watch_idx, handle)) = pending_watch_task.take() {
                        let val = handle
                            .await
                            .map_err(|e| format!("await_reminder_watch join error: {e}"))?;
                        u16_results.insert(watch_idx.to_string(), val);
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "respond_reminder" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let accept = args.get("accept").and_then(Value::as_bool).unwrap_or(false);
                    if let Some(res) = core
                        .request(Command::RespondReminder {
                            conv_id,
                            msg_id,
                            accept,
                        })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "reminder_responders" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    if let Some(res) = core
                        .request(Command::ReminderResponders { conv_id, msg_id })
                        .await
                    {
                        u16_results.insert(step_index.to_string(), op_result_to_u16_json(res));
                    }
                }
                "reset_card_state" => {
                    core.request_unit(Command::ResetCardState).await;
                    tokio::task::yield_now().await;
                }
                "policy" => {
                    let eff_now_ms = now_ms.unwrap_or(baseline_now_ms);
                    let ref_now_sec = (eff_now_ms as f64) / 1000.0;
                    let m_indef = MuteInfo {
                        start_time: ref_now_sec,
                        duration: -1.0,
                    };
                    let m_same_day = MuteInfo {
                        start_time: ref_now_sec,
                        duration: 3600.0,
                    };
                    let m_next_day = MuteInfo {
                        start_time: ref_now_sec,
                        duration: 35200.0,
                    };
                    let newly_added = notification_policy::newly_hidden(
                        &["1".to_owned(), "2".to_owned()],
                        &["2".to_owned(), "3".to_owned(), "4".to_owned()],
                    );
                    let newly_same =
                        notification_policy::newly_hidden(&["1".to_owned()], &["1".to_owned()]);
                    u16_results.insert(
                        step_index.to_string(),
                        json!({
                            "should_suppress": {
                                "baseline": notification_policy::should_suppress(true, true, Some("5"), "5", 4.0, 180.0),
                                "inactive_app": notification_policy::should_suppress(false, true, Some("5"), "5", 4.0, 180.0),
                                "hidden_window": notification_policy::should_suppress(true, false, Some("5"), "5", 4.0, 180.0),
                                "other_conv": notification_policy::should_suppress(true, true, Some("6"), "5", 4.0, 180.0),
                                "empty_tag": notification_policy::should_suppress(true, true, Some("5"), "", 4.0, 180.0),
                                "nil_open": notification_policy::should_suppress(true, true, None, "5", 4.0, 180.0),
                                "idle_179": notification_policy::should_suppress(true, true, Some("5"), "5", 179.0, 180.0),
                                "idle_180": notification_policy::should_suppress(true, true, Some("5"), "5", 180.0, 180.0),
                            },
                            "refuses_reply": {
                                "known_unlocked": notification_policy::refuses_reply(true, false),
                                "known_locked": notification_policy::refuses_reply(true, true),
                                "unknown_unlocked": notification_policy::refuses_reply(false, false),
                                "unknown_locked": notification_policy::refuses_reply(false, true),
                            },
                            "newly_hidden_added": newly_added,
                            "newly_hidden_unchanged": newly_same,
                            "body": {
                                "preview_on": notification_policy::body("Mẹ: xin chào", true),
                                "preview_off": notification_policy::body("Mẹ: xin chào", false),
                            },
                            "mute_texts": {
                                "indefinite_desc": mute_description_utc(m_indef, eff_now_ms),
                                "indefinite_status": mute_status_text_utc(m_indef, eff_now_ms),
                                "same_day_desc": mute_description_utc(m_same_day, eff_now_ms),
                                "same_day_status": mute_status_text_utc(m_same_day, eff_now_ms),
                                "next_day_desc": mute_description_utc(m_next_day, eff_now_ms),
                                "next_day_status": mute_status_text_utc(m_next_day, eff_now_ms),
                            },
                        }),
                    );
                }
                // U7 board pins domain commands
                "refresh_board" => {
                    let conv_id = str_arg(args, "conv_id");
                    let _ = core.refresh_board_pins(conv_id).await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "pin_message" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    core.request_unit(Command::PinMessage { conv_id, msg_id })
                        .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }

                "request_unpin" => {
                    let conv_id = str_arg(args, "conv_id");
                    let topic_ref = str_arg(args, "ref");
                    core.request_unit(Command::RequestUnpin { conv_id, topic_ref })
                        .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "request_unpin_message" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    core.request_unit(Command::RequestUnpinMessage { conv_id, msg_id })
                        .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "pins_state" => {
                    if is_u12 {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                    let state_json = args
                        .get("json")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    core.request_unit(Command::HandlePinsState { state_json })
                        .await;
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "pin_event" => {
                    let act_type = str_arg(args, "act_type");
                    let act = str_arg(args, "act");
                    let data = args
                        .get("data")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let convs = pin_topic_event_conversations(&act_type, &act, &data);
                    results.insert(
                        step_index.to_string(),
                        Value::Array(convs.iter().cloned().map(Value::String).collect()),
                    );
                    for cid in convs {
                        core.request_unit(Command::HandlePinTopicEvent { conv_id: cid })
                            .await;
                    }
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                "can_pin" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let val = core
                        .full_snapshot()
                        .await
                        .and_then(|snap| {
                            snap.messages
                                .windows
                                .get(&conv_id)
                                .and_then(|list| {
                                    list.iter()
                                        .find(|m| m.id == msg_id || m.client_id == msg_id)
                                })
                                .map(|msg| can_pin_message(&snap.pins.lists, msg))
                        })
                        .unwrap_or(false);
                    results.insert(step_index.to_string(), Value::Bool(val));
                }
                "is_pinned" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let val = core
                        .full_snapshot()
                        .await
                        .and_then(|snap| {
                            snap.messages
                                .windows
                                .get(&conv_id)
                                .and_then(|list| {
                                    list.iter()
                                        .find(|m| m.id == msg_id || m.client_id == msg_id)
                                })
                                .map(|msg| is_pinned(&snap.pins.lists, msg))
                        })
                        .unwrap_or(false);
                    results.insert(step_index.to_string(), Value::Bool(val));
                }
                "load_pinned" => {
                    let conv_id = str_arg(args, "conv_id");
                    let topic_ref = str_arg(args, "ref");
                    let loaded = core.load_pinned_message(conv_id, topic_ref).await;
                    results.insert(
                        step_index.to_string(),
                        loaded.map_or(Value::Null, Value::String),
                    );
                    if pending_send_task.is_none() && pending_action_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                // U12 polls domain commands
                "watch_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let ts_ms = host.virtual_now_ms();
                    core.request_unit(Command::WatchPoll {
                        id,
                        conv_id,
                        now_ms: ts_ms,
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "retry_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let ts_ms = host.virtual_now_ms();
                    core.request_unit(Command::RetryPoll {
                        id,
                        conv_id,
                        now_ms: ts_ms,
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "rewatch_polls" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let ts_ms = host.virtual_now_ms();
                    core.request_unit(Command::RewatchPolls { now_ms: ts_ms })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "refresh_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let ts_ms = host.virtual_now_ms();
                    core.request_unit(Command::RefreshPoll { id, now_ms: ts_ms })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "poll_voters" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let voters = core.request_poll_voters(id).await;
                    let val = match voters {
                        None => Value::Null,
                        Some(v) => {
                            let groups: Vec<Value> = v
                                .groups
                                .iter()
                                .map(|g| {
                                    let users: Vec<Value> = g
                                        .users
                                        .iter()
                                        .map(|u| {
                                            json!({
                                                "uid": u.uid,
                                                "name": u.name,
                                                "avatar": u.avatar,
                                                "is_me": u.is_me,
                                            })
                                        })
                                        .collect();
                                    json!({
                                        "id": g.id,
                                        "content": g.content,
                                        "votes": g.votes,
                                        "users": users,
                                    })
                                })
                                .collect();
                            json!({
                                "restricted": v.restricted,
                                "groups": groups,
                            })
                        }
                    };
                    u12_results.insert(step_index.to_string(), val);
                }
                "refresh_poll_pin" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let pin_state = core.request_poll_pin_state(id, conv_id).await;
                    u12_results.insert(
                        step_index.to_string(),
                        encode_u12_poll_pin_state(&pin_state),
                    );
                }
                "pin_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let confirming = args
                        .get("confirming")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let outcome = core.request_poll_pin_outcome(id, conv_id, confirming).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let outcome_json = match outcome {
                        olaz_core::PollPinOutcome::Done => json!({ "status": "done" }),
                        olaz_core::PollPinOutcome::NeedsConfirmation(confirm) => json!({
                            "status": "needs_confirmation",
                            "ref": confirm.ref_id,
                            "limit": confirm.limit,
                            "kind": confirm.kind,
                            "title": confirm.title,
                            "message": confirm.message(),
                        }),
                        olaz_core::PollPinOutcome::Failed(res) => json!({
                            "status": "failed",
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Pin),
                        }),
                    };
                    u12_results.insert(step_index.to_string(), outcome_json);
                }
                "unpin_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let res = core
                        .request_poll_action(Command::UnpinPoll { id, conv_id })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    u12_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Unpin),
                        }),
                    );
                }
                "vote_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let snap = core.full_snapshot().await.unwrap_or_default();
                    let detail = if args.get("detail_from").and_then(Value::as_str) == Some("state")
                    {
                        snap.polls.details.get(&id).cloned()
                    } else if let Some(df_obj) = args.get("detail_from").and_then(Value::as_object)
                    {
                        olaz_core::PollDetail::from_json(df_obj)
                    } else {
                        snap.polls.details.get(&id).cloned()
                    };
                    let detail =
                        detail.ok_or_else(|| format!("vote_poll missing detail for {id}"))?;
                    let mut draft = olaz_core::PollVoteDraft::new(&detail);
                    if let Some(toggles) = args
                        .get("draft")
                        .and_then(|d| d.get("toggle"))
                        .and_then(Value::as_array)
                    {
                        for item in toggles {
                            if let Some(opt_id) = item.as_str() {
                                draft.toggle(opt_id);
                            }
                        }
                    }
                    if let Some(added_arr) = args
                        .get("draft")
                        .and_then(|d| d.get("added"))
                        .and_then(Value::as_array)
                    {
                        for item in added_arr {
                            let row_id = draft.add_row();
                            let idx = draft.added.len() - 1;
                            draft.added[idx].text = item
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let voted = item.get("voted").and_then(Value::as_bool).unwrap_or(false);
                            draft.set_added_voted(&row_id, voted);
                        }
                    }
                    let (new_opts, voted_ids) = draft.request(&detail);
                    let new_opts_json: Vec<Value> = new_opts
                        .iter()
                        .map(|o| json!({ "content": o.content, "voted": o.voted }))
                        .collect();
                    let applied = draft.applied(&detail);
                    let has_changes = draft.has_changes();
                    let votes_nothing = draft.votes_nothing();
                    let has_duplicates = draft.has_duplicates(&detail);
                    let can_submit = draft.can_submit();
                    let ts_ms = host.virtual_now_ms();
                    let res = core
                        .request_poll_action(Command::VotePoll {
                            id,
                            conv_id,
                            draft,
                            detail: Some(detail),
                            now_ms: ts_ms,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    u12_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Vote),
                            "request": {
                                "new_options": new_opts_json,
                                "voted_ids": voted_ids,
                            },
                            "applied": encode_u12_poll_detail(&applied),
                            "has_changes": has_changes,
                            "votes_nothing": votes_nothing,
                            "has_duplicates": has_duplicates,
                            "can_submit": can_submit,
                        }),
                    );
                }
                "lock_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let ts_ms = host.virtual_now_ms();
                    let res = core
                        .request_poll_action(Command::LockPoll {
                            id,
                            conv_id,
                            now_ms: ts_ms,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    u12_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Lock),
                        }),
                    );
                }
                "share_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let id = str_arg(args, "id");
                    let conv_id = str_arg(args, "conv_id");
                    let res = core
                        .request_poll_action(Command::SharePoll { id, conv_id })
                        .await;
                    u12_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Share),
                        }),
                    );
                }
                "create_poll" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let conv_id = str_arg(args, "conv_id");
                    let can_pin = args
                        .get("can_pin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let cfg = olaz_core::PollConfig::from_json(
                        args.get("config").and_then(Value::as_object),
                    );
                    let ts_ms = host.virtual_now_ms();
                    let mut draft = olaz_core::PollCreateDraft::new(&cfg, ts_ms);
                    if let Some(d_obj) = args.get("draft").and_then(Value::as_object) {
                        draft.question = d_obj
                            .get("question")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if let Some(opts) = d_obj.get("options").and_then(Value::as_array) {
                            draft.options = opts
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect();
                        }
                        draft.has_deadline = d_obj
                            .get("has_deadline")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if let Some(dl_ms) = d_obj.get("deadline_ms").and_then(Value::as_i64) {
                            draft.deadline_ms = dl_ms;
                        }
                        draft.pin = d_obj.get("pin").and_then(Value::as_bool).unwrap_or(false);
                        draft.multi = d_obj.get("multi").and_then(Value::as_bool).unwrap_or(true);
                        draft.allow_add = d_obj
                            .get("allow_add")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        draft.hide_preview = d_obj
                            .get("hide_preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        draft.anonymous = d_obj
                            .get("anonymous")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    }
                    let spec = draft.spec(&cfg, can_pin);
                    let res = core
                        .request_poll_action(Command::CreatePoll {
                            conv_id,
                            draft,
                            config: cfg,
                            can_pin,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    u12_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "error": res.error,
                            "pin_skipped": res.pin_skipped,
                            "message": res.message(olaz_core::PollAction::Create),
                            "spec": spec,
                        }),
                    );
                }
                "note_poll_messages" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let conv_id = str_arg(args, "conv_id");
                    let items: Vec<olaz_core::PollMessageNotice> = args
                        .get("ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|row| olaz_core::PollMessageNotice {
                                    msg_id: str_arg(row, "id"),
                                    poll_id: str_arg(row, "poll_id"),
                                    conv_id: conv_id.clone(),
                                    date_ms: row
                                        .get("date_ms")
                                        .and_then(Value::as_i64)
                                        .unwrap_or(0),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let ts_ms = host.virtual_now_ms();
                    core.request_unit(Command::NotePollMessages {
                        notices: items,
                        now_ms: ts_ms,
                        host_already_armed: false,
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "advance_ms" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let ms = args.get("ms").and_then(Value::as_i64).unwrap_or(0);
                    let (now_after, ready) = host.advance_virtual_clock(ms);
                    for (poll_id, seq) in ready {
                        core.request_unit(Command::FirePollDebounce {
                            poll_id,
                            seq,
                            now_ms: now_after,
                        })
                        .await;
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "poll_state" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    if let Some(j_map) = args.get("json").and_then(Value::as_object).cloned() {
                        core.request_unit(Command::HandlePollState { state: j_map })
                            .await;
                    }
                }
                "reset_polls" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    host.clear_virtual_poll_timers();
                    core.request_unit(Command::ResetPolls { sync_epoch: 0 })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "poll_model_checks" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let checks = args
                        .get("checks")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let check_results = run_u12_poll_model_checks(checks, &core).await;
                    u12_results.insert(step_index.to_string(), check_results);
                }
                // U9 contacts domain commands
                "contacts_sync" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    core.request_unit(Command::PerformContactsSync).await;
                    inner_runner.flush_host().await;
                    let _ = core.settle().await;
                    inner_runner.flush_store().await;
                    let _ = core.settle().await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "accept_request" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::AcceptFriendRequest { uid: id })
                        .await;
                    inner_runner.flush_store().await;
                    let _ = core.settle().await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "decline_request" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::DeclineFriendRequest { uid: id })
                        .await;
                    let _ = core.settle().await;
                }
                "cancel_request" => {
                    let id = str_arg(args, "id");
                    core.request_unit(Command::CancelFriendRequest { uid: id })
                        .await;
                    let _ = core.settle().await;
                }
                "send_request" => {
                    let id = str_arg(args, "id");
                    let message = str_arg(args, "message");
                    core.request_unit(Command::SendFriendRequest { uid: id, message })
                        .await;
                    inner_runner.flush_store().await;
                    let _ = core.settle().await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "find_by_phone" => {
                    let phone = str_arg(args, "phone");
                    let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                    if is_async {
                        let target_held = transport.held_arrived_count() + 1;
                        let core_bg = Arc::clone(&core);
                        pending_contacts_task = Some(tokio::spawn(async move {
                            core_bg
                                .request_unit(Command::FindFriendByPhone { phone })
                                .await;
                        }));
                        let _ = core.settle().await;
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            transport.wait_for_held_arrival(target_held),
                        )
                        .await;
                    } else {
                        core.request_unit(Command::FindFriendByPhone { phone })
                            .await;
                        let _ = core.settle().await;
                    }
                }
                "await_contacts" => {
                    if let Some(handle) = pending_contacts_task.take() {
                        handle
                            .await
                            .map_err(|e| format!("await_contacts join error: {e}"))?;
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "reset_search" => {
                    core.request_unit(Command::ResetFriendSearch).await;
                }
                "contacts_state" => {
                    let state_val = args.get("json").cloned().unwrap_or_else(|| json!({}));
                    let state_json = serde_json::to_string(&state_val).unwrap_or_default();
                    core.request_unit(Command::HandleContactsState { state_json })
                        .await;
                }
                "lookup" => {
                    let _ = core.settle().await;
                    let uid = str_arg(args, "uid");
                    let val = match core.identity_snapshot().lookup_person(&uid) {
                        Some(hit) => json!({ "name": hit.name, "avatar": hit.avatar }),
                        None => Value::Null,
                    };
                    u9_lookups.insert(step_index.to_string(), val);
                }
                "mention_name" => {
                    let _ = core.settle().await;
                    let uid = str_arg(args, "uid");
                    let val = match core.identity_snapshot().mention_display_name(&uid) {
                        Some(name) => json!({ "name": name, "avatar": "" }),
                        None => Value::Null,
                    };
                    u9_lookups.insert(step_index.to_string(), val);
                }
                "load_blocked" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    core.request_unit(Command::LoadBlockedUsers).await;
                    let _ = core.settle().await;
                }
                "set_blocked" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let uid = str_arg(args, "uid");
                    let blocked = args
                        .get("blocked")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let name = str_arg(args, "name");
                    core.request_unit(Command::SetBlocked { uid, blocked, name })
                        .await;
                    inner_runner.flush_host().await;
                    let _ = core.settle().await;
                }
                "save_alias" => {
                    if pending_watch_task.is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                    let uid = str_arg(args, "uid");
                    let name = str_arg(args, "name");
                    let res = core.request_save_alias(uid, name).await;
                    inner_runner.flush_store().await;
                    let _ = core.settle().await;
                    u16_results.insert(
                        step_index.to_string(),
                        json!({
                            "ok": res.ok,
                            "text": res.text,
                        }),
                    );
                    last_alias_result = Some(res);
                }
                // U11 cloud domain commands
                "refresh_cloud" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    host.record("refresh_cloud", json!({}));
                    core.request_unit(Command::RefreshCloud).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "cloud_list" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let conv_id = args
                        .get("conv_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let kind = args
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(CloudItemKind::from_raw);
                    let sort_by_size = args
                        .get("sort_by_size")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let ascending = args
                        .get("ascending")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let offset = args.get("offset").and_then(Value::as_i64).unwrap_or(0);
                    let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(60);
                    let page = core
                        .request_cloud_page(Command::CloudList {
                            conv_id,
                            kind,
                            sort_by_size,
                            ascending,
                            offset,
                            limit,
                        })
                        .await;
                    results.insert(step_idx.to_string(), encode_cloud_page(&page));
                }
                "cloud_fetch" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let key = str_arg(args, "key");
                    let fetch = core.request_cloud_fetch(Command::CloudFetch { key }).await;
                    results.insert(step_idx.to_string(), encode_cloud_fetch(&fetch));
                }
                "cloud_thumbnail" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let key = str_arg(args, "key");
                    let thumb = core
                        .request_media_resolution(Command::CloudThumbnail { key })
                        .await;
                    results.insert(step_idx.to_string(), encode_media_resolution(&thumb));
                }
                "cloud_delete" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let keys = str_vec_arg(args, "keys");
                    let res = core
                        .request_cloud_action(Command::CloudDelete { keys })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    results.insert(step_idx.to_string(), encode_cloud_action_result(&res));
                }
                "cloud_set_offload" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let enabled = args
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let res = core
                        .request_cloud_action(Command::CloudSetOffload { enabled })
                        .await;
                    results.insert(step_idx.to_string(), encode_cloud_action_result(&res));
                }
                "reset_cloud" => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    core.request_unit(Command::ResetCloud).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                // U13 stickers + composer side-actions commands
                "sticker_tabs" => {
                    let tabs = core.request_sticker_tabs().await;
                    results.insert(step_index.to_string(), encode_sticker_tabs(tabs));
                }
                "stickers_in_tab" => {
                    let id = args.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let list = core
                        .request_sticker_entries(Command::StickersInTab { id })
                        .await;
                    results.insert(step_index.to_string(), encode_stickers(list));
                }
                "search_stickers" => {
                    let text = str_arg(args, "text");
                    let list = core
                        .request_sticker_entries(Command::SearchStickers { text })
                        .await;
                    results.insert(step_index.to_string(), encode_stickers(list));
                }
                "typing_suggestions" => {
                    let conv_id = str_arg(args, "conv_id");
                    let text = str_arg(args, "text");
                    let list = core
                        .request_sticker_entries(Command::TypingStickerSuggestions {
                            conv_id,
                            text,
                            is_e2ee: None,
                        })
                        .await;
                    results.insert(step_index.to_string(), encode_stickers(list));
                }
                "send_sticker" => {
                    let conv_id = str_arg(args, "conv_id");
                    let st = args.get("sticker").unwrap_or(&Value::Null);
                    let sticker = StickerEntry {
                        cate_id: st.get("cate_id").and_then(Value::as_i64).unwrap_or(0),
                        sticker_id: st.get("id").and_then(Value::as_i64).unwrap_or(0),
                        url: st
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        animation: None,
                    };
                    let source = match args.get("source").and_then(Value::as_str) {
                        Some("recent") => StickerSource::Recent,
                        Some("search") => StickerSource::Search,
                        Some("suggestion") => StickerSource::Suggestion,
                        _ => StickerSource::Category,
                    };
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    let client_id = client.next_client_id();
                    let outcome = core
                        .request_card_action(Command::SendSticker {
                            conv_id,
                            sticker,
                            source,
                            client_id,
                            now_ms: ts_ms,
                            is_e2ee: None,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    results.insert(step_index.to_string(), encode_card_action_outcome(&outcome));
                }
                "sticker_setting" => {
                    let setting = core
                        .request_sticker_suggest_setting(Command::StickerSetting)
                        .await;
                    results.insert(step_index.to_string(), encode_suggest_setting(setting));
                }
                "set_sticker_suggest" => {
                    let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let setting = core
                        .request_sticker_suggest_setting(Command::SetStickerSuggest { enabled })
                        .await;
                    results.insert(step_index.to_string(), encode_suggest_setting(setting));
                }
                "my_card" => {
                    let info = core.request_my_card().await;
                    results.insert(step_index.to_string(), encode_my_card(info));
                }
                "send_my_card" => {
                    // Drain any in-flight boot HTTP/host work so `send_e2ee_contact_card`
                    // lands deterministically after `start_bootstrap` in both Rust and Swift.
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let conv_id = str_arg(args, "conv_id");
                    let with_phone = args
                        .get("with_phone")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let ts_ms = now_ms.unwrap_or(1_700_000_000_000);
                    let outcome = core
                        .request_composer_outcome(Command::SendMyCard {
                            conv_id,
                            with_phone,
                            client_id: None,
                            now_ms: ts_ms,
                            is_e2ee: None,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    results.insert(step_index.to_string(), encode_composer_outcome(&outcome));
                }
                "reminder_info" => {
                    let conv_id = str_arg(args, "conv_id");
                    let info = core.request_reminder_info(conv_id).await;
                    results.insert(step_index.to_string(), encode_reminder_info(info));
                }
                "create_reminder" => {
                    let conv_id = str_arg(args, "conv_id");
                    let title = str_arg(args, "title");
                    let start_ms = args.get("start_ms").and_then(Value::as_i64).unwrap_or(0);
                    let repeat_mode = args.get("repeat").and_then(Value::as_i64).unwrap_or(0);
                    let pin = args.get("pin").and_then(Value::as_bool).unwrap_or(false);
                    let outcome = core
                        .request_composer_outcome(Command::CreateReminder {
                            conv_id,
                            title,
                            start_ms,
                            repeat_mode,
                            pin,
                        })
                        .await;
                    results.insert(step_index.to_string(), encode_composer_outcome(&outcome));
                }
                "advance_confirm_ms" => {
                    let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(0);
                    host.advance_confirm_ms(ms);
                    tokio::task::yield_now().await;
                    tokio::task::yield_now().await;
                    let _ = core.settle().await;
                }
                "drop_confirms" => {
                    core.request_unit(Command::DropComposerConfirms).await;
                }
                "composer_report" => {
                    let conv_id = str_arg(args, "conv_id");
                    let outcome = args
                        .get("outcome")
                        .map_or(ComposerOutcome::Done, decode_composer_outcome);
                    core.request_unit(Command::ComposerReport { conv_id, outcome })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "send_media" => {
                    let conv_id = str_arg(args, "conv_id");
                    let files = args
                        .get("files")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let paths = host.register_media_step_files(&files);
                    let ms = now_ms.unwrap_or(1_700_000_000_000);
                    host.set_media_now_ms(ms);
                    let outcome = core
                        .request_composer_outcome(Command::SendMedia {
                            conv_id,
                            paths,
                            caption: str_arg(args, "caption"),
                            now_ms: ms,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    results.insert(
                        step_idx.to_string(),
                        media::normalize_media_paths(&media::encode_composer_outcome(&outcome)),
                    );
                }
                "send_files" => {
                    let conv_id = str_arg(args, "conv_id");
                    let files = args
                        .get("files")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let paths = host.register_media_step_files(&files);
                    let ms = now_ms.unwrap_or(1_700_000_000_000);
                    host.set_media_now_ms(ms);
                    let is_async = args.get("async").and_then(Value::as_bool).unwrap_or(false);
                    if is_async {
                        let core_clone = core.clone();
                        let handle = tokio::spawn(async move {
                            core_clone
                                .request_composer_outcome(Command::SendFiles {
                                    conv_id,
                                    paths,
                                    now_ms: ms,
                                })
                                .await
                        });
                        pending_media_send_task = Some((step_idx, handle));
                    } else {
                        let outcome = core
                            .request_composer_outcome(Command::SendFiles {
                                conv_id,
                                paths,
                                now_ms: ms,
                            })
                            .await;
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                        results.insert(
                            step_idx.to_string(),
                            media::normalize_media_paths(&media::encode_composer_outcome(&outcome)),
                        );
                    }
                }
                "resolve_media" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let kind = args
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(MediaKind::from_str_tag)
                        .unwrap_or(MediaKind::Photo);
                    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                    let ms = now_ms.unwrap_or(1_700_000_000_000);
                    let res = core
                        .request_resolve_media(Command::ResolveMedia {
                            conv_id,
                            msg_id,
                            kind,
                            force,
                            now_ms: ms,
                            request_token: 0,
                        })
                        .await;
                    results.insert(
                        step_idx.to_string(),
                        media::normalize_media_paths(&media::encode_media_resolution(&res)),
                    );
                }
                "resolve_file" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let name = str_arg(args, "name");
                    let url = args.get("url").and_then(Value::as_str).map(str::to_owned);
                    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                    let res = core
                        .request_resolve_file(Command::ResolveFile {
                            conv_id,
                            msg_id,
                            name,
                            url,
                            force,
                            request_token: 0,
                        })
                        .await;
                    results.insert(
                        step_idx.to_string(),
                        media::normalize_media_paths(&media::encode_file_resolution(&res)),
                    );
                }
                "shared_media" => {
                    let conv_id = str_arg(args, "conv_id");
                    let kind = args
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(SharedMediaKind::from_str_tag)
                        .unwrap_or(SharedMediaKind::Images);
                    let use_prev = args
                        .get("after_prev")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let after_cursor = if use_prev {
                        last_shared_media_cursor.clone()
                    } else {
                        args.get("after").and_then(Value::as_str).map(str::to_owned)
                    };
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map_or(60, |n| usize::try_from(n).unwrap_or(60));
                    // `simulate_store_error` is a recorder seam (Swift returns nil before asking the
                    // core); the core itself has no test-only error switch.
                    let simulate_store_error = args
                        .get("simulate_store_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let page = if simulate_store_error {
                        None
                    } else {
                        core.request_shared_media(Command::SharedMedia {
                            conv_id,
                            kind,
                            after_cursor,
                            limit,
                        })
                        .await
                    };
                    last_shared_media_cursor = page.as_ref().and_then(|p| p.cursor.clone());
                    results.insert(
                        step_idx.to_string(),
                        media::normalize_media_paths(&media::encode_shared_media_page(
                            page.as_ref(),
                        )),
                    );
                }
                "file_key" => {
                    let conv_id = str_arg(args, "conv_id");
                    let msg_id = str_arg(args, "msg_id");
                    let name = str_arg(args, "name");
                    let url = args.get("url").and_then(Value::as_str);
                    let key = file_download_key(&conv_id, &msg_id, url, &name);
                    let remembered = core
                        .request_optional_string(Command::CheckRememberedDownloadedFile {
                            key: key.clone(),
                        })
                        .await;
                    results.insert(
                        step_idx.to_string(),
                        media::normalize_media_paths(&json!({
                            "key": key,
                            "path": remembered,
                        })),
                    );
                }
                // U10 groups
                "create_group" => {
                    let name = str_arg(args, "name");
                    let members = str_vec_arg(args, "members");
                    let avatar = args.get("avatar").and_then(|av| {
                        if av.is_null() {
                            return None;
                        }
                        let b64 = av.get("jpeg_b64").and_then(Value::as_str)?;
                        let side = av
                            .get("side")
                            .and_then(Value::as_u64)
                            .and_then(|n| u32::try_from(n).ok())
                            .unwrap_or(240);
                        let jpeg = decode_foundation_base64(b64).ok()?;
                        Some(GroupAvatarUpload { jpeg, side })
                    });
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let outcome = core
                        .request_group_create(Command::CreateGroup {
                            name,
                            members,
                            avatar,
                            community: false,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    let outcome_json = match outcome {
                        GroupCreateOutcome::Created { id, failed } => json!({
                            "status": "created",
                            "id": id,
                            "failed": failed,
                        }),
                        GroupCreateOutcome::Exists { id, text } => json!({
                            "status": "exists",
                            "id": id,
                            "text": text,
                        }),
                        GroupCreateOutcome::Invalid { text, dropped } => json!({
                            "status": "invalid",
                            "text": text,
                            "dropped": dropped,
                        }),
                        GroupCreateOutcome::Failed {
                            title,
                            message,
                            closes,
                        } => json!({
                            "status": "failed",
                            "title": title,
                            "message": message,
                            "closes": closes,
                        }),
                        GroupCreateOutcome::Pending { text } => json!({
                            "status": "pending",
                            "text": text,
                        }),
                    };
                    results.insert(step_index.to_string(), outcome_json);
                }
                "rename_group" => {
                    let group_id = str_arg(args, "id");
                    let name = str_arg(args, "name");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::RenameGroup {
                            group_id,
                            name,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "invite" => {
                    let group_id = str_arg(args, "id");
                    let member_ids = str_vec_arg(args, "members");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::InviteGroupMembers {
                            group_id,
                            member_ids,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "kick" => {
                    let group_id = str_arg(args, "id");
                    let member_id = str_arg(args, "member");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::KickGroupMember {
                            group_id,
                            member_id,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "leave_group" => {
                    let group_id = str_arg(args, "id");
                    let silent = args.get("silent").and_then(Value::as_bool).unwrap_or(false);
                    let disperse = args
                        .get("disperse")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let _ = core
                        .request_bool(Command::LeaveGroup {
                            group_id,
                            silent,
                            disperse,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "refresh_group" => {
                    let group_id = str_arg(args, "id");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    core.request_unit(Command::RefreshGroupMetadata {
                        group_id,
                        now_ms: step_now,
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "load_members" => {
                    let group_id = str_arg(args, "id");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let members = core
                        .request_mention_candidates(Command::LoadGroupMembers {
                            group_id,
                            now_ms: step_now,
                        })
                        .await;
                    let arr: Vec<Value> = members
                        .into_iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "name": c.name,
                                "avatar": c.avatar,
                                "is_all": c.is_all,
                            })
                        })
                        .collect();
                    results.insert(step_index.to_string(), Value::Array(arr));
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "set_admin" => {
                    let group_id = str_arg(args, "id");
                    let uid = str_arg(args, "uid");
                    let admin = args.get("admin").and_then(Value::as_bool).unwrap_or(true);
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::SetGroupAdmin {
                            group_id,
                            uid,
                            admin,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "change_owner" => {
                    let group_id = str_arg(args, "id");
                    let uid = str_arg(args, "uid");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::ChangeGroupOwner {
                            group_id,
                            uid,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "block_member" => {
                    let group_id = str_arg(args, "id");
                    let uid = str_arg(args, "uid");
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::BlockGroupMember {
                            group_id,
                            uid,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "pending" => {
                    let group_id = str_arg(args, "id");
                    let list = core.request_group_pending(group_id).await;
                    let val = match list {
                        Some(items) => Value::Array(
                            items
                                .into_iter()
                                .map(|p| {
                                    json!({
                                        "id": p.id,
                                        "name": p.name,
                                        "avatar": p.avatar,
                                    })
                                })
                                .collect(),
                        ),
                        None => Value::Null,
                    };
                    results.insert(step_index.to_string(), val);
                }
                "review_pending" => {
                    let group_id = str_arg(args, "id");
                    let uids = str_vec_arg(args, "uids");
                    let approve = args.get("approve").and_then(Value::as_bool).unwrap_or(true);
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::ReviewGroupPending {
                            group_id,
                            uids,
                            approve,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "join_approval" => {
                    let group_id = str_arg(args, "id");
                    let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    let _ = core
                        .request_bool(Command::SetGroupSetting {
                            group_id,
                            key: "joinAppr".to_owned(),
                            on,
                            now_ms: step_now,
                        })
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                "group_link" => {
                    let group_id = str_arg(args, "id");
                    let link = core
                        .request_group_link(Command::FetchGroupLink { group_id })
                        .await;
                    let val = match link {
                        Some(l) => json!({ "link": l.link, "enabled": l.enabled }),
                        None => Value::Null,
                    };
                    results.insert(step_index.to_string(), val);
                }
                "set_group_link" => {
                    let group_id = str_arg(args, "id");
                    let renew = args.get("renew").and_then(Value::as_bool).unwrap_or(true);
                    let link = core
                        .request_group_link(Command::SetGroupLink { group_id, renew })
                        .await;
                    let val = match link {
                        Some(l) => json!({ "link": l.link, "enabled": l.enabled }),
                        None => Value::Null,
                    };
                    results.insert(step_index.to_string(), val);
                }
                "group_notice" => {
                    let act = str_arg(args, "act");
                    let data = args
                        .get("data")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let ts = args.get("ts").and_then(Value::as_i64).unwrap_or(0);
                    let step_now = now_ms.unwrap_or(FIXED_TEST_NOW_SECS * 1000);
                    core.request_unit(Command::HandleGroupEventNotice {
                        act,
                        data,
                        ts,
                        now_ms: step_now,
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                }
                other => return Err(format!("unknown step cmd: {other}")),
            },
            Step::Await {
                predicate,
                timeout_ms,
            } => {
                if case.domain == "session" {
                    let wait_fut = core.wait_until(|snap| predicate.matches(snap));
                    let _ = tokio::time::timeout(Duration::from_secs(3600), wait_fut).await;
                } else {
                    let dur = Duration::from_millis(timeout_ms.unwrap_or(10_000));
                    let wait_fut = core.wait_for_predicate(|snap| predicate.matches(snap));
                    let _ = tokio::time::timeout(dur, wait_fut).await;
                    if is_u7 {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
            }
            Step::AwaitHost {
                await_host,
                timeout_ms,
            } => {
                let dur = Duration::from_millis(timeout_ms.unwrap_or(15_000));
                tokio::time::timeout(dur, host.await_call(await_host, &mut host_cursor))
                    .await
                    .map_err(|_| format!("timed out awaiting host call `{await_host}`"))?;
                if is_u3 && (await_host == "apply_parsed_events" || await_host == "apply_batch") {
                    if pending_send_task.is_some() {
                        inner_runner.flush_host().await;
                        let _ = core.settle().await;
                        inner_runner.flush_store().await;
                        let _ = core.settle().await;
                    } else {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
            }
            Step::WsPush { ws_push } => {
                ws_driver.push(*ws_push);
            }
            Step::HttpRelease { http_release } => {
                transport.release_http(*http_release);
            }
            Step::UploadRelease { upload_release } => {
                host.release_media_uploads(*upload_release);
            }
            Step::Snapshot { snapshot } => {
                if is_u3 {
                    if pending_send_task.is_some()
                        || pending_action_task.is_some()
                        || pending_media_send_task.is_some()
                        || pending_contacts_task.is_some()
                        || pending_watch_task.is_some()
                    {
                        inner_runner.flush_host().await;
                        let _ = core.settle().await;
                        inner_runner.flush_store().await;
                        let _ = core.settle().await;
                    } else {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
                    }
                }
                if let Some(snap) = capture_case_snapshot(
                    &core,
                    &host,
                    &SnapshotOpts {
                        is_u3,
                        is_u4,
                        is_u5,
                        is_u6,
                        is_u16,
                        current_now_ms: baseline_now_ms,
                        is_u7,
                        is_u9,
                        is_u10,
                        is_u8,
                        is_u12,
                        is_u11,
                        is_u13,
                        is_u14,
                        is_u15,
                        last_send_result,
                        send_logs: &send_logs,
                        prune_next_expiry_ms,
                        action_logs: &action_logs,
                        group_logs: &group_logs,
                        u16_results: &u16_results,
                        pin_logs: &pin_logs,
                        u9_lookups: &u9_lookups,
                        last_alias_result: last_alias_result.as_ref(),
                        selection: selection.as_ref(),
                        forward_results: &forward_results,
                        u12_results: &u12_results,
                        watched_check_ids: case.seed.watched_check_ids.as_deref(),
                        seeded_member_cache: case.seed.group_member_cache.as_ref(),
                        results: &results,
                        search_results: &search_results,
                    },
                )
                .await
                {
                    snapshots.insert(snapshot.clone(), snap);
                }
            }
        }
    }

    if !transport.has_repeat_entries() {
        let _ = tokio::time::timeout(Duration::from_secs(5), core.wait_idle()).await;
    } else {
        let mut prev_reqs = transport.recorded_count();
        for _ in 0..200 {
            if tokio::time::timeout(Duration::from_millis(50), core.wait_idle())
                .await
                .is_ok()
            {
                break;
            }
            let now_reqs = transport.recorded_count();
            if now_reqs == prev_reqs {
                break;
            }
            prev_reqs = now_reqs;
        }
    }

    if let Some(handle) = pending_send_task.take() {
        let ok = handle
            .await
            .map_err(|e| format!("trailing send task join error: {e}"))?;
        last_send_result = Some(ok);
    }
    if let Some(handle) = pending_action_task.take() {
        handle
            .await
            .map_err(|e| format!("trailing action task join error: {e}"))?;
    }
    if let Some(handle) = pending_contacts_task.take() {
        handle
            .await
            .map_err(|e| format!("trailing contacts task join error: {e}"))?;
    }
    if let Some((watch_idx, handle)) = pending_watch_task.take() {
        let val = handle
            .await
            .map_err(|e| format!("trailing watch task join error: {e}"))?;
        u16_results.insert(watch_idx.to_string(), val);
    }
    let final_state = capture_case_snapshot(
        &core,
        &host,
        &SnapshotOpts {
            is_u3,
            is_u4,
            is_u5,
            is_u6,
            is_u16,
            current_now_ms: baseline_now_ms,
            is_u7,
            is_u9,
            is_u10,
            is_u8,
            is_u12,
            is_u11,
            is_u13,
            is_u14,
            is_u15,
            last_send_result,
            send_logs: &send_logs,
            prune_next_expiry_ms,
            action_logs: &action_logs,
            group_logs: &group_logs,
            u16_results: &u16_results,
            pin_logs: &pin_logs,
            u9_lookups: &u9_lookups,
            last_alias_result: last_alias_result.as_ref(),
            selection: selection.as_ref(),
            forward_results: &forward_results,
            u12_results: &u12_results,
            watched_check_ids: case.seed.watched_check_ids.as_deref(),
            seeded_member_cache: case.seed.group_member_cache.as_ref(),
            results: &results,
            search_results: &search_results,
        },
    )
    .await
    .ok_or_else(|| "actor stopped before final snapshot".to_owned())?;
    core.stop();

    Ok(CaseRunResult {
        snapshots,
        final_state,
        requests: transport.recorded_requests_sorted(),
        host: host.calls(),
    })
}

/// Thin wrapper allowing `Arc<ScriptedTransport>` to implement `olaz_net::http::Transport`.
struct ArcTransport(Arc<ScriptedTransport>);

impl Transport for ArcTransport {
    fn send(
        &self,
        request: RequestSpec,
    ) -> impl Future<Output = Result<RawResponse, NetError>> + Send {
        let inner = Arc::clone(&self.0);
        async move { inner.send(request).await }
    }
}

/// Canonicalizes JSON values by recursively sorting all object keys.
pub fn canonicalize_json(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonicalize_json(v)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

pub fn canonical_json_string(val: &Value) -> String {
    serde_json::to_string(&canonicalize_json(val)).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct Mismatch {
    pub path: String,
    pub expected: Value,
    pub actual: Value,
}

/// Exact canonical JSON comparison (keys sorted, exact integers, no float tolerance).
pub fn diff_json(path: &str, expected: &Value, actual: &Value, out: &mut Vec<Mismatch>) {
    match (expected, actual) {
        (Value::Object(exp), Value::Object(act)) => {
            let mut keys: Vec<&String> = exp.keys().chain(act.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match (exp.get(key), act.get(key)) {
                    (Some(e), Some(a)) => diff_json(&child_path, e, a, out),
                    (Some(e), None) => out.push(Mismatch {
                        path: child_path,
                        expected: canonicalize_json(e),
                        actual: Value::String("<missing>".to_owned()),
                    }),
                    (None, Some(a)) => out.push(Mismatch {
                        path: child_path,
                        expected: Value::String("<missing>".to_owned()),
                        actual: canonicalize_json(a),
                    }),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(exp), Value::Array(act)) => {
            let len = exp.len().max(act.len());
            for i in 0..len {
                let child_path = format!("{path}[{i}]");
                match (exp.get(i), act.get(i)) {
                    (Some(e), Some(a)) => diff_json(&child_path, e, a, out),
                    (Some(e), None) => out.push(Mismatch {
                        path: child_path,
                        expected: canonicalize_json(e),
                        actual: Value::String("<missing>".to_owned()),
                    }),
                    (None, Some(a)) => out.push(Mismatch {
                        path: child_path,
                        expected: Value::String("<missing>".to_owned()),
                        actual: canonicalize_json(a),
                    }),
                    (None, None) => {}
                }
            }
        }
        (Value::Number(e), Value::Number(a)) => {
            if e.to_string() != a.to_string() {
                out.push(Mismatch {
                    path: path.to_owned(),
                    expected: Value::Number(e.clone()),
                    actual: Value::Number(a.clone()),
                });
            }
        }
        (e, a) => {
            if e != a {
                out.push(Mismatch {
                    path: path.to_owned(),
                    expected: canonicalize_json(e),
                    actual: canonicalize_json(a),
                });
            }
        }
    }
}

/// Compares actual run output against `case.expect`, filtering out matching `known_diffs`
/// (marking used entries in `used_known_diffs`).
pub fn compare_case(
    case: &Case,
    actual: &CaseRunResult,
    known_diffs: &[KnownDiff],
    used_known_diffs: &mut [bool],
) -> Vec<Mismatch> {
    let mut expected_reqs = case.expect.requests.clone();
    expected_reqs.sort_by(|a, b| {
        let ka = a.get("kind").and_then(Value::as_str).unwrap_or("");
        let kb = b.get("kind").and_then(Value::as_str).unwrap_or("");
        let pa = a.get("path").and_then(Value::as_str).unwrap_or("");
        let pb = b.get("path").and_then(Value::as_str).unwrap_or("");
        (ka, pa, canonical_json_string(a)).cmp(&(kb, pb, canonical_json_string(b)))
    });

    let expected_root = json!({
        "snapshots": case.expect.snapshots,
        "final": case.expect.final_state,
        "requests": expected_reqs,
        "host": case.expect.host,
    });
    let actual_root = json!({
        "snapshots": actual.snapshots,
        "final": actual.final_state,
        "requests": actual.requests,
        "host": actual.host,
    });

    let mut raw_mismatches = Vec::new();
    diff_json("", &expected_root, &actual_root, &mut raw_mismatches);

    let mut remaining = Vec::new();
    for m in raw_mismatches {
        let matched_known = known_diffs.iter().enumerate().find(|(_, kd)| {
            kd.domain == case.domain
                && kd.name == case.name
                && kd.path == m.path
                && canonical_json_string(&kd.actual) == canonical_json_string(&m.actual)
        });
        if let Some((idx, _)) = matched_known {
            used_known_diffs[idx] = true;
        } else {
            remaining.push(m);
        }
    }
    remaining
}

/// Helper to build a synthetic `LoginStep` check for unit tests.
pub fn is_login_step(snap: &SessionSnapshot, expected: &str) -> bool {
    matches!(&snap.phase, Phase::Login(l) if l.step.kind_name() == expected)
}

/// Helper to inspect `LoginStep::Failed` message rendered in English.
pub fn failed_message_en(snap: &SessionSnapshot) -> Option<String> {
    match &snap.phase {
        Phase::Login(l) => match &l.step {
            LoginStep::Failed(olaz_core::state::FailReason::Text(s)) => Some(s.clone()),
            LoginStep::Failed(olaz_core::state::FailReason::Core(c)) => {
                Some(render_core_fail_en(c))
            }
            _ => None,
        },
        _ => None,
    }
}

// UTC-only test formatting helpers (Swift owns Calendar formatting and until-8am duration).
fn civil_from_days_utc(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
}

fn hh_mm_and_dd_mm_utc(until_ms: i64, now_ms: i64) -> (String, Option<String>) {
    let until_sec = until_ms.div_euclid(1000);
    let now_sec = now_ms.div_euclid(1000);
    let until_days = until_sec.div_euclid(86_400);
    let now_days = now_sec.div_euclid(86_400);
    let sec_of_day = until_sec.rem_euclid(86_400);
    let hh = sec_of_day / 3600;
    let mm = (sec_of_day % 3600) / 60;
    let hm = format!("{hh:02}:{mm:02}");
    let until_ymd = civil_from_days_utc(until_days);
    let now_ymd = civil_from_days_utc(now_days);
    let dm = if until_ymd == now_ymd {
        None
    } else {
        Some(format!("{:02}/{:02}", until_ymd.2, until_ymd.1))
    };
    (hm, dm)
}

fn mute_description_utc(info: MuteInfo, now_ms: i64) -> String {
    let Some(until_ms) = info.until_ms() else {
        return info.format_description(None, None);
    };
    let (hm, dm) = hh_mm_and_dd_mm_utc(until_ms, now_ms);
    info.format_description(Some(&hm), dm.as_deref())
}

fn mute_status_text_utc(info: MuteInfo, now_ms: i64) -> String {
    let Some(until_ms) = info.until_ms() else {
        return info.format_status_text(None, None);
    };
    let (hm, dm) = hh_mm_and_dd_mm_utc(until_ms, now_ms);
    info.format_status_text(Some(&hm), dm.as_deref())
}

fn mute_duration_secs_utc(raw: i32, now_ms: i64) -> i64 {
    match raw {
        1 => 3600,
        2 => 4 * 3600,
        3 => {
            let now_sec = now_ms.div_euclid(1000);
            let sec_of_day = now_sec.rem_euclid(86_400);
            let target_sec_of_day = 8 * 3600;
            if sec_of_day < target_sec_of_day {
                target_sec_of_day - sec_of_day
            } else {
                86_400 - sec_of_day + target_sec_of_day
            }
        }
        _ => -1,
    }
}
