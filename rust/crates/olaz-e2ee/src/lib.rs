//! 1-1 Signal E2EE of the Zalo PC device (device 2), in Rust: what Swift `ZaloE2EEManager` does around the Signal
//! store. It keeps the identity, prekeys and sessions in the account's store under the same key and in the same JSON
//! as the Mac app (`zaloE2EEPCStoreV1`), publishes the PC bundle, answers the socket's session commands, opens received
//! messages and encrypts text, link, sticker, contact-card, GIF, photo, video and file messages.
//!
//! Used by the Linux app. The Mac app still runs `ZaloE2EEManager` (ADR-015: JavaScript decides until the shadow
//! evidence is in).
//!
//! Two differences from Swift, both on purpose:
//! - A store that cannot be read or parsed turns encryption off for the session. It never makes a new identity: that
//!   would replace the account's key on the server and end every session.
//! - Building sessions and encrypting for a peer run one send at a time, so two sends cannot replace each other's new
//!   session.
//!
//! Log lines carry shapes only: devices, counts, codes. Never ids, uids or text.

pub mod media;
pub mod open;
mod server;
#[cfg(test)]
mod tests;
pub mod wire;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use futures_executor::block_on;
use olaz_api::{E2eeListParams, LinkCard, SendMessageResult, build_e2ee_list_param_entry};
use olaz_core::StickerSendError;
use olaz_core::input::E2eeQuoteArg;
use olaz_core::runner::SharedStoreSlot;
use olaz_signal::ZaloSignalStore;
use olaz_store::Store;
use olaz_wire::{Kind, strip_user_prefix};
use serde_json::{Map, Value, json};

pub use server::{LiveServer, Server};
use wire::{Devices, JsonObject, PC_DEVICE, Resend, object};

/// Preference keys shared with the Mac app.
const STORE_KEY: &str = "zaloE2EEPCStoreV1";
const THREADS_KEY: &str = "e2eeThreadsV1";

/// Shown when a chat is encrypted and nothing could be encrypted for it.
const NOT_READY: &str = "Chưa thiết lập được mã hóa đầu cuối với người nhận. Hãy thử gửi lại.";

type Log = Box<dyn Fn(String) + Send + Sync>;
type OnThreads = Box<dyn Fn(BTreeSet<String>) + Send + Sync>;

#[derive(Default)]
struct State {
    uid: String,
    signal: Option<ZaloSignalStore>,
    /// Loading failed for `uid`: stay off until the next login.
    broken: bool,
    dirty: bool,
    threads: BTreeSet<String>,
    /// The server's device list per peer (563, 541).
    devices: BTreeMap<String, Devices>,
    bundle_checked: bool,
    /// Peers whose bundle was fetched on this connection.
    fetched: HashSet<String>,
    /// Failed deliveries already sent again (official `MAX_RETRY_COUNT` is 1).
    resent: HashSet<Resend>,
}

/// `/api/e2ee/pc/message/<path>` and the official `VERSION_MSG` of what goes there.
#[derive(Clone, Copy)]
struct Endpoint {
    path: &'static str,
    msg_type: Option<i64>,
    version: i64,
}

impl Endpoint {
    const fn plain(path: &'static str) -> Self {
        Self {
            path,
            msg_type: None,
            version: olaz_api::E2EE_MSG_VERSION,
        }
    }
}

const SMS: Endpoint = Endpoint::plain("sms");

/// One device's ciphers, in the order of the values given to [`E2ee::encrypt`]; an empty value stays an empty string.
struct Target {
    to: String,
    device: u32,
    registration_id: u32,
    ciphers: Vec<String>,
}

pub struct E2ee {
    server: Arc<dyn Server>,
    slot: SharedStoreSlot,
    state: Arc<Mutex<State>>,
    /// Held from building sessions until the message is posted.
    sending: tokio::sync::Mutex<()>,
    log: Log,
    on_threads: OnThreads,
}

impl E2ee {
    /// `on_threads` gets the whole set of encrypted chats every time it changes; the core needs it before any send.
    pub fn new(
        server: Arc<dyn Server>,
        slot: SharedStoreSlot,
        log: impl Fn(String) + Send + Sync + 'static,
        on_threads: impl Fn(BTreeSet<String>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            server,
            slot,
            state: Arc::default(),
            sending: tokio::sync::Mutex::default(),
            log: Box::new(log),
            on_threads: Box::new(on_threads),
        }
    }

    /// Forgets the account (logout, account switch).
    pub fn reset(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State::default();
    }

    /// The socket closed: the next one checks the server's bundle and the peers' devices again.
    pub fn disconnected(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.bundle_checked = false;
        state.fetched.clear();
    }

    pub fn threads(&self) -> BTreeSet<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .threads
            .clone()
    }

    /// [`Self::locked`], only when the account's Signal state could be loaded.
    async fn with<R: Send + 'static>(
        &self,
        uid: &str,
        f: impl FnOnce(&mut State, &mut Store) -> R + Send + 'static,
    ) -> Option<R> {
        self.locked(uid, |s, store| s.signal.is_some().then(|| f(s, store)))
            .await
            .flatten()
    }

    /// Runs `f` with the account's state on the blocking pool, then saves what it changed. `None`: no store is open.
    /// The list of encrypted chats goes through here, not [`Self::with`]: with a damaged Signal store the core must
    /// still know which chats are encrypted, or it would send to them in the clear.
    async fn locked<R: Send + 'static>(
        &self,
        uid: &str,
        f: impl FnOnce(&mut State, &mut Store) -> R + Send + 'static,
    ) -> Option<R> {
        let uid = strip_user_prefix(uid);
        let store = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        if uid.is_empty() {
            return None;
        }
        let state = Arc::clone(&self.state);
        let (out, note) = tokio::task::spawn_blocking(move || {
            // Always the Signal state first, then the store.
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let mut note = state.load(&uid, &mut store);
            let out = f(&mut state, &mut store);
            if let Err(e) = state.save(&mut store) {
                note = Some(format!("e2ee: store not saved kind={e}"));
            }
            (out, note)
        })
        .await
        .ok()?;
        if let Some(note) = note {
            (self.log)(note);
        }
        Some(out)
    }

    /// Loads the account's encrypted chats and Signal state. Call it as soon as the store is open. Returns whether
    /// messages can be encrypted.
    pub async fn prepare(&self, uid: &str) -> bool {
        let Some((threads, ready)) = self
            .locked(uid, |s, _| (s.threads.clone(), s.signal.is_some()))
            .await
        else {
            return false;
        };
        if !threads.is_empty() {
            (self.on_threads)(threads);
        }
        ready
    }

    /// Adds chats seen to be encrypted. There is no way back: a chat once encrypted is never sent in the clear.
    pub async fn mark_threads(&self, uid: &str, ids: Vec<String>) {
        let me = strip_user_prefix(uid);
        let changed = self
            .locked(uid, move |s, store| {
                let before = s.threads.len();
                // The stored list may not have been read yet: it must not be replaced by the new chats alone.
                let known = !s.broken
                    || store
                        .get_preference_strings(THREADS_KEY)
                        .map(|stored| s.add_threads(&me, &stored))
                        .is_ok();
                s.add_threads(&me, &ids);
                let list: Vec<String> = s.threads.iter().cloned().collect();
                (list.len() != before).then(|| {
                    let saved =
                        known && store.set_preference_strings(THREADS_KEY, &list).is_ok();
                    (s.threads.clone(), saved)
                })
            })
            .await
            .flatten();
        if let Some((threads, saved)) = changed {
            if !saved {
                (self.log)("e2ee: encrypted chat list not saved".to_owned());
            }
            (self.on_threads)(threads);
        }
    }

    // MARK: Connection

    /// The socket is up: publish this device's keys, then read which peers use encryption.
    pub async fn connected(&self, uid: &str) {
        self.sync_bundle(uid).await;
        self.fetch_peers(uid).await;
    }

    async fn sync_bundle(&self, uid: &str) {
        let Some((false, registration_id, bundle)) = self
            .with(uid, |s, _| {
                let bundle = s.signal.as_ref().and_then(|x| x.bundle_payload().ok());
                (s.bundle_checked, s.registration_id(), bundle)
            })
            .await
        else {
            return;
        };
        let Some(bundle) = bundle else { return };
        if !self.server.is_authed().await {
            return;
        }
        let known = self
            .server
            .request(
                wire::GET_KEY_ID,
                object(json!({"platformType": PC_DEVICE})),
                8,
            )
            .await;
        let same = known.as_ref().is_some_and(|a| {
            wire::key_id(a) == Some(i64::from(registration_id))
                && wire::error_code(a).unwrap_or(0) == 0
        });
        let ok = same || {
            let answer = self
                .server
                .request(wire::SUBMIT_BUNDLE, object(bundle), 10)
                .await;
            let code = answer.as_ref().map(|a| wire::error_code(a).unwrap_or(0));
            (self.log)(format!("e2ee: submitted PC bundle code={}", shown(code)));
            code == Some(0)
        };
        if ok {
            self.with(uid, |s, _| s.bundle_checked = true).await;
        }
    }

    async fn fetch_peers(&self, uid: &str) {
        if !self.server.is_authed().await {
            return;
        }
        let me = strip_user_prefix(uid);
        let mut page = 1;
        let mut threads = Vec::new();
        for _ in 0..20 {
            let Some(answer) = self
                .server
                .request(wire::GET_LIST_USER, object(json!({"reqIid": page})), 8)
                .await
            else {
                break;
            };
            if wire::error_code(&answer).unwrap_or(0) != 0 {
                break;
            }
            let list = wire::parse_peer_list(&answer, &me);
            threads.extend(list.threads);
            self.locked(uid, |s, _| s.devices.extend(list.devices))
                .await;
            match list.next {
                Some(next) if next > page => page = next,
                _ => break,
            }
        }
        (self.log)(format!("e2ee: peer list total={}", threads.len()));
        self.mark_threads(uid, threads).await;
    }

    /// REQUEST_PREKEYS (549), INIT_SESSION (543) and SESSION_OFFLINE (516).
    pub async fn signal(&self, cmd: u16, payload: JsonObject, uid: &str) {
        match cmd {
            wire::REQUEST_PRE_KEYS => self.send_pre_keys(uid).await,
            wire::INIT_SESSION | wire::SESSION_OFFLINE => self.accept_sessions(payload, uid).await,
            _ => {}
        }
    }

    async fn send_pre_keys(&self, uid: &str) {
        // `with` saves the private halves before the public ones leave this machine.
        let made = self
            .with(uid, |s, _| {
                s.dirty = true;
                let registration_id = s.registration_id();
                s.signal
                    .as_mut()
                    .map(|x| (registration_id, x.refill_pre_keys(40, &mut rand::rng())))
            })
            .await
            .flatten();
        let Some((id, keys)) = made else { return };
        let keys: Vec<Value> = keys
            .into_iter()
            .map(|(id, key)| json!({"id": id, "key": key}))
            .collect();
        let body = object(json!({"deviceId": PC_DEVICE, "id": id, "opKeys": keys}));
        self.server.request(wire::SUBMIT_PRE_KEYS, body, 8).await;
    }

    async fn accept_sessions(&self, payload: JsonObject, uid: &str) {
        let me = strip_user_prefix(uid);
        let mut done = Vec::new();
        for item in wire::parse_init_sessions(&payload) {
            if item.from.is_empty() {
                continue;
            }
            if olaz_wire::signal::is_signal_ciphertext(&item.cipher) {
                let (from, device, cipher, own) = (
                    item.from.clone(),
                    item.device,
                    item.cipher.clone(),
                    me.clone(),
                );
                let answer = self
                    .with(uid, move |s, _| {
                        let mut failed = Vec::new();
                        let opened = s
                            .open(&from, Some(i64::from(device)), &cipher, &mut failed)
                            .is_some();
                        let ack = opened
                            .then(|| s.sub_devices(&own))
                            .and_then(|body| s.encrypt_one(&from, device, &body));
                        (opened, ack, s.registration_id(), failed)
                    })
                    .await;
                let Some((opened, ack, registration_id, failed)) = answer else {
                    return;
                };
                if opened {
                    self.mark_threads(uid, vec![item.from.clone()]).await;
                }
                if item.from != me {
                    (self.log)(format!(
                        "e2ee: init session dev={} cipher={} ack={} failed=[{}]",
                        item.device,
                        cipher_type(&item.cipher),
                        if ack.is_some() { "success" } else { "failed" },
                        failed.join(",")
                    ));
                    let ts = item.ts.unwrap_or_else(|| self.server.now_ms());
                    let body = wire::ack_session_body(
                        &item.from,
                        item.device,
                        ts,
                        ack.as_deref(),
                        registration_id,
                    );
                    self.server.request(wire::ACK_INIT_SESSION, body, 6).await;
                }
            }
            if !item.msg_id.is_empty() {
                done.push(json!({
                    "gid": item.msg_id, "cmd": wire::INIT_SESSION, "subCmd": 0, "sid": item.from, "deviceId": item.device,
                }));
            }
        }
        if !done.is_empty() {
            let body = object(json!({"queueName": "", "info": done}));
            self.server
                .request(wire::DONE_PROCESS_SESSION, body, 6)
                .await;
        }
    }

    /// Delivery reports: acknowledges the failed ones so the server drops them, and sends a message again, once, to a
    /// device that could not open it.
    pub async fn deliver_reports(&self, cmd: u16, payload: &JsonObject, uid: &str) {
        let reports = wire::deliver_reports(payload);
        let failed: Vec<&JsonObject> = reports.iter().filter(|r| wire::report_failed(r)).collect();
        let shapes: Vec<String> = failed
            .iter()
            .take(8)
            .map(|r| wire::report_summary(r))
            .collect();
        (self.log)(format!(
            "e2ee deliver: cmd={cmd} reports={} failed={} [{}]",
            reports.len(),
            failed.len(),
            shapes.join("; ")
        ));
        if cmd != wire::DELIVER_SEEN_ONE_ONE {
            return;
        }
        for chunk in failed.chunks(50) {
            self.server
                .request(
                    wire::DELETE_QUEUE_ACK,
                    object(json!({"delivereds": chunk})),
                    6,
                )
                .await;
        }
        for request in failed.into_iter().filter_map(wire::resend_request) {
            let key = request.clone();
            if self.with(uid, move |s, _| s.resent.insert(key)).await == Some(true) {
                let device = request.device;
                let result = self
                    .resend(uid, request)
                    .await
                    .map_or_else(|reason| format!("skip reason={reason}"), |()| "sent".into());
                (self.log)(format!("e2ee resend: dev={device} {result}"));
            }
        }
    }

    /// Official `_doResend`: a fresh session to that one device, then the same message with `retry` 1. Plain text only,
    /// as on the Mac.
    async fn resend(&self, uid: &str, request: Resend) -> Result<(), &'static str> {
        let lookup = request.clone();
        let message = self
            .with(uid, move |_, store| {
                [&lookup.client_id, &lookup.msg_id]
                    .into_iter()
                    .filter(|id| !id.is_empty())
                    .find_map(|id| store.message(&lookup.peer, id).ok().flatten())
                    .and_then(|row| olaz_wire::decode_stored_message(&row.into()))
            })
            .await
            .flatten()
            .ok_or("message-not-stored")?;
        if !message.is_mine
            || message.kind != Kind::Text
            || message.quote.is_some()
            || message.text.is_empty()
        {
            return Err("unsupported-kind");
        }
        let client_id: i64 = request.client_id.parse().map_err(|_| "client-id")?;
        let _one_at_a_time = self.sending.lock().await;
        self.reinit(uid, &request.peer, request.device).await?;
        let values = vec![message.text.into_bytes()];
        let targets = self
            .encrypt(uid, &request.peer, Some(request.device), values)
            .await
            .ok_or("encrypt-failed")?;
        let entries = self
            .entries(uid, &targets, client_id, message.ttl_ms, 1, SMS, |c| {
                Some(object(json!({"message": c.first()?})))
            })
            .await;
        self.server
            .send(SMS.path, &request.peer, client_id, entries, 3, SMS.msg_type)
            .await
            .map(|_| ())
            .map_err(|_| "post-failed")
    }

    /// Official `initSessionWith(uid, [device], {isReinit})`.
    async fn reinit(&self, uid: &str, peer: &str, device: u32) -> Result<(), &'static str> {
        let answer = self
            .server
            .request(wire::GET_BUNDLE, wire::get_bundle_body(peer, None, true), 8)
            .await;
        let bundle = answer
            .iter()
            .flat_map(wire::parse_bundles)
            .filter(|(id, _)| id == peer)
            .flat_map(|(_, devices)| devices)
            .find(|b| wire::bundle_device(b) == Some(device))
            .ok_or("no-bundle")?;
        let (to, me) = (peer.to_owned(), strip_user_prefix(uid));
        let cipher = self
            .with(uid, move |s, _| {
                s.process_bundle(&to, device, &bundle)
                    .then(|| s.sub_devices(&me))
                    .and_then(|body| s.encrypt_one(&to, device, &body))
            })
            .await
            .flatten()
            .ok_or("bundle-failed")?;
        let answer = self
            .server
            .request(
                wire::INIT_SESSION,
                wire::init_session_body(peer, device, &cipher),
                8,
            )
            .await;
        // An answer without a code is not a yes here.
        if answer.and_then(|a| wire::error_code(&a)) == Some(0) {
            Ok(())
        } else {
            Err("init-refused")
        }
    }

    // MARK: Sending

    /// Opens the sessions a message to `peer` needs. The server's device list is read once per peer and connection: a
    /// device that signed in again has a new registration id, and a message on its old session never opens there.
    async fn ensure_sessions(&self, uid: &str, peer: &str) -> bool {
        let me = strip_user_prefix(uid);
        let id = peer.to_owned();
        let own_chat = peer == me;
        let Some((open, fetch)) = self
            .with(uid, move |s, _| {
                let open = s.sessions(&id);
                let stale =
                    s.devices
                        .get(&id)
                        .into_iter()
                        .flatten()
                        .any(|(device, key)| match open.iter().find(|o| o.0 == *device) {
                            Some((_, registration)) => {
                                *key > 0 && *registration > 0 && i64::from(*registration) != *key
                            }
                            None => true,
                        });
                (
                    !open.is_empty(),
                    open.is_empty() || stale || (!own_chat && !s.fetched.contains(&id)),
                )
            })
            .await
        else {
            return false;
        };
        if !fetch || !self.server.is_authed().await {
            return open;
        }
        let mut bundles = self.bundles(peer, Some(&me)).await;
        if !bundles
            .iter()
            .any(|(id, devices)| id == peer && !devices.is_empty())
        {
            let again = self.bundles(peer, None).await;
            if !again.is_empty() {
                bundles = again;
            }
        }
        let id = peer.to_owned();
        let Some((ready, notes)) = self
            .with(uid, move |s, _| {
                let mut notes = Vec::new();
                for (owner, devices) in bundles {
                    let before = s.sessions(&owner);
                    let side = if owner == id { "peer" } else { "own" };
                    for bundle in devices {
                        let Some(device) =
                            wire::bundle_device(&bundle).filter(|d| owner != me || *d != PC_DEVICE)
                        else {
                            continue;
                        };
                        let registration = wire::bundle_registration(&bundle);
                        if registration > 0
                            && before
                                .iter()
                                .any(|o| o.0 == device && i64::from(o.1) == registration)
                        {
                            notes.push(format!("{side}:{device}:same"));
                            continue;
                        }
                        let ok = s.process_bundle(&owner, device, &bundle);
                        notes.push(format!(
                            "{side}:{device}:{}",
                            if ok { "new" } else { "fail" }
                        ));
                        if ok && owner == id && registration > 0 {
                            wire::remember_device(
                                s.devices.entry(id.clone()).or_default(),
                                device,
                                registration,
                            );
                        }
                    }
                }
                let ready = !s.sessions(&id).is_empty();
                if ready {
                    s.fetched.insert(id);
                }
                (ready, notes)
            })
            .await
        else {
            return false;
        };
        (self.log)(format!(
            "e2ee send: sessions ready={ready} [{}]",
            notes.join(",")
        ));
        ready
    }

    async fn bundles(&self, peer: &str, me: Option<&str>) -> Vec<(String, Vec<Value>)> {
        let answer = self
            .server
            .request(wire::GET_BUNDLE, wire::get_bundle_body(peer, me, false), 8)
            .await;
        answer.map(|a| wire::parse_bundles(&a)).unwrap_or_default()
    }

    /// Encrypts `values` for every open device of `peer` and this account's other devices, or for `only` one device of
    /// the peer. The advanced ratchets are saved before this returns. `None` when no device of the peer got it all.
    async fn encrypt(
        &self,
        uid: &str,
        peer: &str,
        only: Option<u32>,
        values: Vec<Vec<u8>>,
    ) -> Option<Vec<Target>> {
        let me = strip_user_prefix(uid);
        let peer = peer.to_owned();
        self.with(uid, move |s, _| {
            let mut to: Vec<(String, u32)> = s
                .sessions(&peer)
                .into_iter()
                .map(|(d, _)| (peer.clone(), d))
                .collect();
            match only {
                Some(device) => to.retain(|t| t.1 == device),
                None if me != peer => {
                    to.extend(
                        s.sessions(&me)
                            .into_iter()
                            .filter(|(d, _)| *d != PC_DEVICE)
                            .map(|(d, _)| (me.clone(), d)),
                    );
                }
                None => {}
            }
            let targets: Vec<Target> = to
                .into_iter()
                .filter_map(|(id, device)| s.encrypt_all(id, device, &values))
                .collect();
            targets.iter().any(|t| t.to == peer).then_some(targets)
        })
        .await
        .flatten()
    }

    /// The request entries of an encrypted message. A device whose fields are incomplete is left out.
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per part of an entry"
    )]
    async fn entries(
        &self,
        uid: &str,
        targets: &[Target],
        client_id: i64,
        ttl: i64,
        retry: i64,
        endpoint: Endpoint,
        fields: impl Fn(&[String]) -> Option<JsonObject>,
    ) -> Vec<JsonObject> {
        let imei = self.server.imei();
        let sender = self
            .with(uid, |s, _| s.registration_id())
            .await
            .unwrap_or(0);
        targets
            .iter()
            .filter_map(|t| {
                let mut p = E2eeListParams::new(
                    &t.to,
                    t.device.into(),
                    client_id,
                    &imei,
                    t.registration_id.into(),
                    sender.into(),
                );
                (p.ttl, p.retry, p.version, p.extra_fields) =
                    (ttl, retry, endpoint.version, fields(&t.ciphers)?);
                Some(build_e2ee_list_param_entry(&p))
            })
            .collect()
    }

    /// Sessions, encryption and the post, for the kinds that only differ in values and field names.
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per part of the request"
    )]
    async fn post(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        endpoint: Endpoint,
        values: Vec<Vec<u8>>,
        fields: impl Fn(&[String]) -> Option<JsonObject>,
    ) -> Result<SendMessageResult, PostError> {
        let peer = strip_user_prefix(conv_id);
        let client_id = client_id
            .parse()
            .unwrap_or_else(|_| self.server.next_client_id());
        let _one_at_a_time = self.sending.lock().await;
        if peer.is_empty() || !self.ensure_sessions(uid, &peer).await {
            return Err(PostError::NotReady);
        }
        let targets = self
            .encrypt(uid, &peer, None, values)
            .await
            .ok_or(PostError::NotReady)?;
        let entries = self
            .entries(uid, &targets, client_id, ttl, 0, endpoint, fields)
            .await;
        if entries.is_empty() {
            return Err(PostError::NotReady);
        }
        self.server
            .send(
                endpoint.path,
                &peer,
                client_id,
                entries,
                3,
                endpoint.msg_type,
            )
            .await
            .map_err(PostError::Api)
    }

    /// Text, a quote, or a link with its card. `my_name` is the name shown over a quote of my own message.
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments of Host::send_e2ee_text plus the account's"
    )]
    pub async fn send_text(
        &self,
        uid: &str,
        my_name: &str,
        conv_id: &str,
        text: &str,
        client_id: &str,
        ttl: i64,
        quote: Option<E2eeQuoteArg>,
        link: Option<LinkCard>,
    ) -> Result<SendMessageResult, String> {
        if let Some(link) = link {
            let params = link.e2ee_params();
            let kind = link.media_type();
            let values = [
                text,
                &link.href,
                &link.src,
                &link.title,
                &link.desc,
                &link.thumb,
                &params,
            ]
            .map(bytes)
            .to_vec();
            return self
                .post(
                    uid,
                    conv_id,
                    client_id,
                    ttl,
                    Endpoint::plain("link"),
                    values,
                    |c| {
                        let names = ["msg", "href", "src", "title", "desc", "thumb", "prmE2EE"];
                        let mut out: JsonObject = names
                            .iter()
                            .zip(c)
                            .map(|(n, c)| ((*n).to_owned(), c.as_str().into()))
                            .collect();
                        out.insert("type".to_owned(), kind.into());
                        out.insert("mentionInfo".to_owned(), "".into());
                        (out.len() == 9).then_some(out)
                    },
                )
                .await
                .map_err(PostError::text);
        }
        let quote = match quote {
            Some(q) => self.quote(uid, my_name, q).await,
            None => None,
        };
        let Some((quote, msg_id, owner, owner_name)) = quote else {
            return self
                .post(uid, conv_id, client_id, ttl, SMS, vec![bytes(text)], |c| {
                    Some(object(json!({"message": c.first()?})))
                })
                .await
                .map_err(PostError::text);
        };
        let quoted = if quote.text.is_empty() && quote.msg_type == 1 {
            "[Tin nhắn]"
        } else {
            &quote.text
        };
        let attach = quote.attach.as_deref().unwrap_or("{}");
        // Official `sendMsgQuote`: text, quote text, attach JSON, text styles, owner name, owner global id.
        let values = [text, quoted, attach, "", &owner_name, &owner]
            .map(bytes)
            .to_vec();
        self.post(uid, conv_id, client_id, ttl, Endpoint::plain("quote"), values, |c| {
            let [message, quoted, attach, _styles, name, owner] = c else { return None };
            let mut out = object(json!({
                "message": message, "qmsg": quoted, "qmsgOwnerDName": name, "qmsgOwner": owner, "qmsgId": msg_id,
                "qmsgCliId": quote.cli_msg_id.parse::<i64>().unwrap_or(msg_id), "qmsgType": quote.msg_type,
                "qmsgTs": quote.ts_ms, "qmsgTTL": quote.ttl_ms,
            }));
            // Official `transformQuoteMessage`: no attach for a text quote.
            if quote.msg_type != 1 {
                out.insert("qmsgAttach".to_owned(), attach.as_str().into());
            }
            Some(out)
        })
        .await
        .map_err(PostError::text)
    }

    /// What a quote needs from the server: its owner's global id. Without it the message goes out unquoted.
    async fn quote(
        &self,
        uid: &str,
        my_name: &str,
        q: E2eeQuoteArg,
    ) -> Option<(E2eeQuoteArg, i64, String, String)> {
        let me = strip_user_prefix(uid);
        let msg_id = q.msg_id.trim().parse::<i64>().ok().filter(|id| *id != 0)?;
        let sender = strip_user_prefix(&q.sender_id);
        let owner = if sender.is_empty() { &me } else { &sender };
        let Some(global) = self.server.global_id(owner).await else {
            (self.log)("e2ee send: quote owner has no global id, sending without quote".to_owned());
            return None;
        };
        let name = if sender == me && !my_name.is_empty() {
            my_name.to_owned()
        } else {
            q.sender_name.clone()
        };
        Some((q, msg_id, global, name))
    }

    pub async fn send_sticker(
        &self,
        uid: &str,
        conv_id: &str,
        category: i64,
        sticker: i64,
        client_id: &str,
        ttl: i64,
    ) -> Result<SendMessageResult, StickerSendError> {
        // Four little-endian bytes each; 7 is the sticker type.
        let number = |n: i64| u32::try_from(n).ok().map(|n| n.to_le_bytes().to_vec());
        let (Some(sticker), Some(category), Some(kind)) =
            (number(sticker), number(category), number(7))
        else {
            return Err(StickerSendError::E2eeFailed);
        };
        self.post(
            uid,
            conv_id,
            client_id,
            ttl,
            Endpoint::plain("sticker"),
            vec![sticker, category, kind],
            |c| {
                let [sticker, category, kind] = c else {
                    return None;
                };
                Some(object(
                    json!({"stickerId": sticker, "cateId": category, "type": kind, "zsource": 101}),
                ))
            },
        )
        .await
        .map_err(|e| match e {
            PostError::NotReady => StickerSendError::E2eeFailed,
            PostError::Api(message) => StickerSendError::Api(message),
        })
    }

    /// Official `transformForwardMessage`: a contact card is a forward (`msgType` 6) with the card encrypted in `msgInfo`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments of Host::send_e2ee_contact_card plus the account's"
    )]
    pub async fn send_contact_card(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        contact_uid: &str,
        title: &str,
        phone: &str,
        avatar: &str,
        qr_code_url: &str,
    ) -> Result<SendMessageResult, String> {
        let contact = strip_user_prefix(contact_uid);
        let global = self.server.global_id(&contact).await.unwrap_or(contact);
        let mut desc = json!({"gUid": global});
        if !phone.is_empty() {
            desc["phone"] = phone.into();
        }
        if !qr_code_url.is_empty() {
            desc["qrCodeUrl"] = qr_code_url.into();
        }
        let desc = desc.to_string();
        let values = [title, avatar, &desc, "https://zaloapp.com"]
            .map(bytes)
            .to_vec();
        self.post(uid, conv_id, client_id, ttl, Endpoint { path: "forward", msg_type: Some(6), version: 1 }, values, |c| {
            let [title, thumb, desc, href] = c else { return None };
            let info = json!({"title": title, "thumb": thumb, "desc": desc, "href": href, "action": "recommened.user"});
            Some(object(json!({"msgInfo": info.to_string()})))
        })
        .await
        .map_err(PostError::text)
    }

    // MARK: Receiving

    /// Opens every cipher in a server batch it has the keys for; the rest stays locked.
    pub async fn open_batch(&self, payload: JsonObject, uid: &str) -> JsonObject {
        if payload.values().any(open::may_hold_cipher) {
            object(self.walk(payload.into(), uid).await)
        } else {
            payload
        }
    }

    fn walk<'a>(
        &'a self,
        node: Value,
        uid: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            match node {
                Value::Array(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        out.push(self.walk(item, uid).await);
                    }
                    Value::Array(out)
                }
                Value::Object(m) if open::is_message(&m) => {
                    if m.values().any(open::may_hold_cipher) {
                        self.open_one(m, uid).await.into()
                    } else {
                        m.into()
                    }
                }
                Value::Object(mut m) => {
                    for key in ["msgs", "groupMsgs", "pageMsgs", "data", "items"] {
                        let Some(value) = m.remove(key) else { continue };
                        let value = match &value {
                            Value::String(s)
                                if (key == "data" || key == "msgs")
                                    && s.starts_with(['{', '[']) =>
                            {
                                match olaz_json::parse_any(s.as_bytes()) {
                                    Some(inner) => self.walk(inner, uid).await.to_string().into(),
                                    None => value,
                                }
                            }
                            _ => self.walk(value, uid).await,
                        };
                        m.insert(key.to_owned(), value);
                    }
                    Value::Object(m)
                }
                other => other,
            }
        })
    }

    async fn open_one(&self, raw: JsonObject, uid: &str) -> JsonObject {
        let me = strip_user_prefix(uid);
        let original = raw.clone();
        let own = me.clone();
        let result = self
            .with(uid, move |s, store| {
                let mut failed = Vec::new();
                let opened = open::open_message(raw, &own, &mut |sender, device, cipher| {
                    s.open(sender, device, cipher, &mut failed)
                });
                let held = (!failed.is_empty()).then(|| stored_state(&opened.message, &own, store));
                (opened, held, failed)
            })
            .await;
        let Some((mut opened, held, failed)) = result else {
            return original;
        };
        if let Some(held) = held {
            (self.log)(format!(
                "e2ee: undecryptable stored={held} failed=[{}]",
                failed.join(",")
            ));
        }
        if let Some(gid) = opened.quote_owner {
            // Nearly always one of the two people in the chat, and their global ids are cached.
            let sender = wire::uid(
                opened
                    .message
                    .get("uidFrom")
                    .or_else(|| opened.message.get("fromUid")),
            );
            let mut owner = None;
            for candidate in [&me, &sender] {
                if wire::is_peer(candidate, "")
                    && self.server.global_id(candidate).await.as_ref() == Some(&gid)
                {
                    owner = Some(candidate.clone());
                    break;
                }
            }
            if owner.is_none() {
                owner = self.server.uid_of_global(&gid).await;
            }
            if let Some((quote, owner)) = opened
                .message
                .get_mut("quote")
                .and_then(Value::as_object_mut)
                .zip(owner)
            {
                quote.insert("ownerId".to_owned(), owner.into());
            }
        }
        opened.message
    }
}

/// What this machine already holds for a message that would not open: `readable` means a repeat of one read before
/// (Signal keys are single use), `no` and `locked` one that cannot be read here.
fn stored_state(raw: &Map<String, Value>, me: &str, store: &Store) -> &'static str {
    let from = wire::uid(raw.get("uidFrom").or_else(|| raw.get("fromUid")));
    let to = wire::uid(raw.get("idTo").or_else(|| raw.get("toId")));
    let real = |id: &str| !id.is_empty() && id != "0";
    let conv = if real(&from) && from != me {
        &from
    } else if real(&to) {
        &to
    } else {
        me
    };
    for key in ["msgId", "cliMsgId"] {
        let id = olaz_json::string(raw.get(key));
        if !real(&id) {
            continue;
        }
        match store.message(conv, &id) {
            Ok(Some(row)) => {
                return if row.status == "e2ee_locked" {
                    "locked"
                } else {
                    "readable"
                };
            }
            Ok(None) => {}
            Err(_) => return "unknown",
        }
    }
    "no"
}

enum PostError {
    /// No session or nothing encrypted: nothing left this machine.
    NotReady,
    Api(String),
}

impl PostError {
    fn text(self) -> String {
        match self {
            Self::NotReady => NOT_READY.to_owned(),
            Self::Api(message) => message,
        }
    }
}

fn bytes(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn shown(code: Option<i64>) -> String {
    code.map_or_else(|| "-".to_owned(), |c| c.to_string())
}

fn cipher_type(cipher: &str) -> &'static str {
    // The first byte is the type: 3 starts with "Aw…" or "Az…", 1 with "AQ…" to "AT…".
    if cipher.starts_with("Aw")
        || cipher.starts_with("Ax")
        || cipher.starts_with("Ay")
        || cipher.starts_with("Az")
    {
        "prekey"
    } else {
        "whisper"
    }
}

impl State {
    /// Opens `uid`'s Signal state once. Returns a line for the log.
    fn load(&mut self, uid: &str, store: &mut Store) -> Option<String> {
        if self.uid == uid && (self.signal.is_some() || self.broken) {
            return None;
        }
        *self = Self {
            uid: uid.to_owned(),
            ..Self::default()
        };
        let loaded = store
            .get_preference_strings(THREADS_KEY)
            .and_then(|t| Ok((t, store.get_preference_string(STORE_KEY)?)));
        let (threads, saved) = match loaded {
            Ok(found) => found,
            Err(_) => {
                self.broken = true;
                return Some("e2ee: store not readable, encryption is off".to_owned());
            }
        };
        self.add_threads(uid, &threads);
        match ZaloSignalStore::init_or_restore(&saved.unwrap_or_default(), &mut rand::rng()) {
            Ok((signal, restored)) => {
                self.signal = Some(signal);
                self.dirty = !restored;
                Some(format!(
                    "e2ee: ready restored={restored} chats={}",
                    self.threads.len()
                ))
            }
            Err(e) => {
                self.broken = true;
                Some(format!(
                    "e2ee: store not usable kind={}, encryption is off",
                    e.kind()
                ))
            }
        }
    }

    fn add_threads(&mut self, me: &str, ids: &[String]) {
        self.threads.extend(
            ids.iter()
                .map(|id| strip_user_prefix(id))
                .filter(|id| wire::is_peer(id, me)),
        );
    }

    fn save(&mut self, store: &mut Store) -> Result<(), String> {
        let Some(signal) = self.signal.as_ref().filter(|_| self.dirty) else {
            return Ok(());
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let json = signal
            .to_js_json(i64::try_from(now.as_millis()).unwrap_or(0))
            .map_err(|e| e.kind())?;
        store
            .set_preference_string(STORE_KEY, &json)
            .map_err(|_| "sqlite".to_owned())?;
        self.dirty = false;
        Ok(())
    }

    fn registration_id(&self) -> u32 {
        self.signal
            .as_ref()
            .map_or(0, |s| s.identity.registration_id)
    }

    /// `(device, registration id)` of every open session. The Signal store's futures never wait, so blocking is free.
    fn sessions(&self, uid: &str) -> Vec<(u32, u32)> {
        self.signal
            .as_ref()
            .map(|s| block_on(s.list_sessions(uid)))
            .unwrap_or_default()
    }

    fn sub_devices(&self, me: &str) -> String {
        wire::sub_devices(self.sessions(me).into_iter().map(|s| s.0))
    }

    fn process_bundle(&mut self, uid: &str, device: u32, bundle: &Value) -> bool {
        self.dirty = true;
        self.signal.as_mut().is_some_and(|s| {
            block_on(s.process_bundle(uid, device, bundle, &mut rand::rng())).is_ok()
        })
    }

    fn encrypt_one(&mut self, uid: &str, device: u32, text: &str) -> Option<String> {
        self.dirty = true;
        block_on(
            self.signal
                .as_mut()?
                .encrypt_cipher(uid, device, text.as_bytes()),
        )
        .ok()
        .map(|c| c.cipher)
    }

    /// Official `encrypt`: an empty value stays empty. A cipher of nothing makes the phone show an error instead.
    fn encrypt_all(&mut self, to: String, device: u32, values: &[Vec<u8>]) -> Option<Target> {
        self.dirty = true;
        let signal = self.signal.as_mut()?;
        let mut registration_id = 0;
        let mut ciphers = Vec::with_capacity(values.len());
        for value in values {
            if value.is_empty() {
                ciphers.push(String::new());
                continue;
            }
            let out = block_on(signal.encrypt_cipher(&to, device, value)).ok()?;
            registration_id = if out.registration_id == 0 {
                registration_id
            } else {
                out.registration_id
            };
            ciphers.push(out.cipher);
        }
        Some(Target {
            to,
            device,
            registration_id,
            ciphers,
        })
    }

    /// Tries each candidate device. A cipher none of them opens leaves one line without values in `failed`, such as
    /// `peer.whisper 0:protocol_sessionnotfound 2:…`.
    fn open(
        &mut self,
        sender: &str,
        device: Option<i64>,
        cipher: &str,
        failed: &mut Vec<String>,
    ) -> Option<Vec<u8>> {
        let signal = self.signal.as_mut()?;
        let mut tried = vec![format!(
            "{}.{}",
            if sender == self.uid { "own" } else { "peer" },
            cipher_type(cipher)
        )];
        for device in open::candidate_devices(device) {
            match block_on(signal.decrypt_cipher(sender, device, cipher, &mut rand::rng())) {
                Ok(plain) => {
                    self.dirty = true;
                    return Some(plain);
                }
                Err(e) => tried.push(format!("{device}:{}", e.kind())),
            }
        }
        failed.push(tried.join(" "));
        None
    }
}
