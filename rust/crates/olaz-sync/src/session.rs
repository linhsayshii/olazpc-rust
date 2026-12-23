//! The running phone sync requests: their keys, what has arrived, and when a request is over.
//! Port of `ZaloPhoneSyncCoordinator` and of the waiting rules in `ZaloEngine+Transfer.swift`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::SyncError;
use crate::batch::{open_batch, unpack};
use crate::plan::{Partition, Request as Body};
use crate::proto::{SyncConversation, SyncMessage, parse_conversations, parse_partitions};
use crate::seal::random;
use crate::zproto::KeyPair;

/// `batchType` of message data; 2 is the metadata (session) record.
const DATA_BATCH: i64 = 1;

/// A batch as its `upload_batch` event names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRef {
    pub batch_type: i64,
    /// Position among the batches of its type; negative when the event had none.
    pub idx: i64,
    pub is_last: bool,
}

/// A synced message with its conversation and sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedMessage {
    pub conv_id: String,
    pub is_group: bool,
    pub is_mine: bool,
    /// The sender's uid, or its global id when the request did not know the uid.
    pub sender_uid: String,
    pub message: SyncMessage,
}

/// What one downloaded batch gave.
#[derive(Debug, Default)]
pub struct Received {
    pub conversations: Vec<SyncConversation>,
    pub messages: Vec<ReceivedMessage>,
    /// Lines for `engine.log`: counts only.
    pub log: Vec<String>,
}

/// Where a request stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub batches: usize,
    pub imported: usize,
    pub conv_ids: HashSet<String>,
    pub last_activity: Option<Instant>,
    /// The batch marked as the last one was opened (earlier ones may still be on their way).
    pub last_seen: bool,
    pub in_flight: usize,
    /// How many data batches there are, once the last one named itself.
    pub expected: Option<usize>,
    pub completed: usize,
    /// Every data batch was opened and nothing is on its way.
    pub fulfilled: bool,
}

struct Request {
    ek_private: [u8; 32],
    session: Option<Vec<u8>>,
    /// Partition name → partition; `None` for the conversation list.
    partitions: Option<HashMap<String, Partition>>,
    /// Global id → uid.
    uid_of: HashMap<String, String>,
    seen: HashSet<(i64, i64)>,
    /// Batches that came before the metadata that opens them.
    waiting: Vec<(BatchRef, Vec<u8>)>,
    done: HashSet<i64>,
    state: Snapshot,
}

/// The phone sync state of one account.
#[derive(Default)]
pub struct PhoneSync {
    identity: Option<KeyPair>,
    temp_key: String,
    own_global_id: String,
    requests: HashMap<String, Request>,
}

impl PhoneSync {
    /// The one-time key the server hands out right after a QR login.
    pub fn set_temp_key(&mut self, key: &str) {
        if !key.trim().is_empty() {
            self.temp_key = key.trim().to_owned();
        }
    }

    pub fn has_temp_key(&self) -> bool {
        !self.temp_key.is_empty()
    }

    pub fn set_own_global_id(&mut self, id: &str) {
        if !id.is_empty() {
            self.own_global_id = id.to_owned();
        }
    }

    /// Reads the stored identity key (`syncIdentityKey` preference, the JSON the Swift app writes).
    pub fn load_identity(&mut self, json: &[u8]) {
        let bytes = |v: &Value, key: &str| STANDARD.decode(v.get(key)?.as_str()?).ok();
        let read = || {
            let v: Value = serde_json::from_slice(json).ok()?;
            Some(KeyPair {
                public: bytes(&v, "ikPub")?.try_into().ok()?,
                private: bytes(&v, "ikPriv")?.try_into().ok()?,
            })
        };
        if let Some(key) = read() {
            self.identity = Some(key);
        }
    }

    /// The identity key to store, once a request made or used one.
    pub fn identity_json(&self) -> Option<Vec<u8>> {
        let key = self.identity.as_ref()?;
        let public = STANDARD.encode(key.public);
        let json = json!({
            "ikPubB64": public, "ikPub": public, "ikPriv": STANDARD.encode(key.private),
        });
        Some(json.to_string().into_bytes())
    }

    /// Starts a request for the conversation list. Returns its id and the cmd 590 body.
    pub fn request_conversations(
        &mut self,
        device_name: &str,
        ussidx: usize,
    ) -> Result<(String, Value), SyncError> {
        self.request(device_name, ussidx, None, HashMap::new())
    }

    /// Starts a request for the messages of `partitions` (at most [`crate::plan::PARTITIONS_PER_REQUEST`]).
    pub fn request_messages(
        &mut self,
        partitions: &[Partition],
        uid_of: HashMap<String, String>,
        device_name: &str,
        ussidx: usize,
    ) -> Result<(String, Value), SyncError> {
        self.request(device_name, ussidx, Some(partitions), uid_of)
    }

    fn request(
        &mut self,
        device_name: &str,
        ussidx: usize,
        partitions: Option<&[Partition]>,
        uid_of: HashMap<String, String>,
    ) -> Result<(String, Value), SyncError> {
        let ik = match &self.identity {
            Some(key) => key.clone(),
            None => KeyPair::generate()?,
        };
        let ek = KeyPair::generate()?;
        let sync_id: String = random::<16>()?.iter().map(|b| format!("{b:02x}")).collect();
        let temp_key = match ussidx {
            0 => std::mem::take(&mut self.temp_key),
            _ => String::new(),
        };
        let body = Body {
            sync_id: &sync_id,
            ik_public: &STANDARD.encode(ik.public),
            ek_public: &STANDARD.encode(ek.public),
            temp_key: &temp_key,
            device_name,
            ussidx,
            partitions,
        }
        .body();
        self.identity = Some(ik);
        let by_name = |p: &Partition| (p.name.clone(), p.clone());
        self.requests.insert(
            sync_id.clone(),
            Request {
                ek_private: ek.private,
                session: None,
                partitions: partitions.map(|list| list.iter().map(by_name).collect()),
                uid_of,
                seen: HashSet::new(),
                waiting: Vec::new(),
                done: HashSet::new(),
                state: Snapshot::default(),
            },
        );
        Ok((sync_id, body))
    }

    pub fn is_active(&self, sync_id: &str) -> bool {
        self.requests.contains_key(sync_id)
    }

    pub fn finish(&mut self, sync_id: &str) {
        self.requests.remove(sync_id);
    }

    /// Drops every request and returns their ids, for the cmd 591 that tells the phone.
    pub fn finish_all(&mut self) -> Vec<String> {
        self.requests.drain().map(|(id, _)| id).collect()
    }

    /// A batch download started. `false`: the request is not ours, ignore the batch.
    pub fn batch_started(&mut self, sync_id: &str, now: Instant) -> bool {
        let Some(req) = self.requests.get_mut(sync_id) else {
            return false;
        };
        req.state.in_flight += 1;
        req.state.last_activity = Some(now);
        true
    }

    /// A batch is stored, or given up.
    pub fn batch_finished(&mut self, sync_id: &str, now: Instant) {
        if let Some(req) = self.requests.get_mut(sync_id) {
            req.state.in_flight = req.state.in_flight.saturating_sub(1);
            req.state.last_activity = Some(now);
        }
    }

    pub fn snapshot(&self, sync_id: &str) -> Option<Snapshot> {
        let req = self.requests.get(sync_id)?;
        let mut state = req.state.clone();
        state.completed = req.done.len();
        state.fulfilled = state.in_flight == 0
            && req.waiting.is_empty()
            && state.expected.is_some_and(|n| state.completed >= n);
        Some(state)
    }

    /// Opens a downloaded batch. One that came before its metadata is kept and opened with it. A repeat gives nothing.
    pub fn receive(
        &mut self,
        sync_id: &str,
        batch: BatchRef,
        blob: Vec<u8>,
        my_uid: &str,
        now: Instant,
    ) -> Received {
        let mut out = Received::default();
        let mut queue = vec![(batch, blob)];
        while let Some((batch, blob)) = queue.pop() {
            let had_session = self.has_session(sync_id);
            self.receive_one(sync_id, batch, blob, my_uid, now, &mut out);
            if !had_session
                && self.has_session(sync_id)
                && let Some(req) = self.requests.get_mut(sync_id)
            {
                queue.extend(req.waiting.drain(..).rev());
            }
        }
        out
    }

    fn has_session(&self, sync_id: &str) -> bool {
        self.requests
            .get(sync_id)
            .is_some_and(|r| r.session.is_some())
    }

    fn receive_one(
        &mut self,
        sync_id: &str,
        batch: BatchRef,
        blob: Vec<u8>,
        my_uid: &str,
        now: Instant,
        out: &mut Received,
    ) {
        let (Some(req), Some(ik)) = (self.requests.get_mut(sync_id), &self.identity) else {
            return;
        };
        let key = (batch.batch_type, batch.idx);
        if batch.idx >= 0 && req.seen.contains(&key) {
            return;
        }
        let short_id: String = sync_id.chars().take(8).collect();
        let opened = open_batch(&blob, ik, &req.ek_private, req.session.clone());
        if opened.records.is_empty() && opened.failed_count > 0 && req.session.is_none() {
            out.log.push(format!(
                "sync-v2: deferred batch sync={short_id} bytes={}",
                blob.len()
            ));
            req.waiting.push((batch, blob));
            return;
        }
        if batch.idx >= 0 {
            req.seen.insert(key);
        }

        let (mut parsed, mut unknown, mut unzipped) = (0, 0, 0);
        for record in opened.records {
            let Some(chunk) = unpack(record) else {
                unzipped += 1;
                continue;
            };
            let Some(partitions) = &req.partitions else {
                let list = parse_conversations(&chunk);
                parsed += list.len();
                out.conversations.extend(list);
                continue;
            };
            for part in parse_partitions(&chunk) {
                let Some(target) = partitions.get(&part.id) else {
                    unknown += usize::from(!part.messages.is_empty());
                    continue;
                };
                if !target.is_group && self.own_global_id.is_empty() {
                    let mut senders = part.messages.iter().map(|m| &m.sender_id);
                    if let Some(me) = senders.find(|id| !id.is_empty() && **id != target.global_id)
                    {
                        self.own_global_id = me.clone();
                    }
                }
                for message in part.messages {
                    if message.timestamp == 0 {
                        continue;
                    }
                    let is_mine = if target.is_group {
                        !self.own_global_id.is_empty() && message.sender_id == self.own_global_id
                    } else {
                        message.sender_id != target.global_id
                    };
                    let sender_uid = if is_mine {
                        my_uid
                    } else if target.is_group {
                        req.uid_of
                            .get(&message.sender_id)
                            .unwrap_or(&message.sender_id)
                    } else {
                        &target.conv_id
                    };
                    parsed += 1;
                    req.state.conv_ids.insert(target.conv_id.clone());
                    out.messages.push(ReceivedMessage {
                        conv_id: target.conv_id.clone(),
                        is_group: target.is_group,
                        is_mine,
                        sender_uid: sender_uid.to_owned(),
                        message,
                    });
                }
            }
        }

        let (meta, msg) = (opened.metadata_count, opened.message_count);
        req.session = opened.session;
        req.state.batches += 1;
        req.state.imported += parsed;
        req.state.last_activity = Some(now);
        if batch.batch_type == DATA_BATCH || (msg > 0 && meta == 0) {
            if batch.idx >= 0 {
                req.done.insert(batch.idx);
            }
            if batch.is_last {
                req.state.last_seen = true;
                if batch.idx >= 0 {
                    req.state.expected = usize::try_from(batch.idx + 1).ok();
                }
            }
        }
        out.log.push(format!(
            "sync-v2: batch db={} sync={short_id} bytes={} meta={meta} msg={msg} failed={} zstd_fail={unzipped} \
             parsed={parsed} unknown_part={unknown}",
            if req.partitions.is_some() { "message" } else { "conversation" },
            blob.len(),
            opened.failed_count + unzipped,
        ));
    }
}

// MARK: - Waiting for the phone

/// The phone's answer, from its control events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneAnswer {
    Accepted,
    Rejected,
    Busy,
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    Completed,
    Rejected,
    Busy,
    /// Nobody pressed "Đồng bộ ngay" on the phone in time.
    Unconfirmed,
}

/// Without any sign from the phone.
const UNANSWERED_LIMIT: Duration = Duration::from_secs(120);
/// After this, a request whose downloads are stuck is over.
const REQUEST_LIMIT: Duration = Duration::from_secs(180);
/// Quiet for this long after some batches: the rest is not coming.
const IDLE_LIMIT: Duration = Duration::from_secs(4);
/// Accepted, but no batch at all: nothing to send.
const EMPTY_LIMIT: Duration = Duration::from_secs(8);
/// Downloads are stuck when nothing has arrived for this long.
const STUCK_LIMIT: Duration = Duration::from_secs(15);

/// Follows one request until it is over.
#[derive(Clone, Copy, Debug)]
pub struct Wait {
    start: Instant,
    answered_at: Option<Instant>,
}

impl Wait {
    /// `answered`: the phone already accepted an earlier request of this transfer.
    pub fn new(now: Instant, answered: bool) -> Self {
        Self {
            start: now,
            answered_at: answered.then_some(now),
        }
    }

    /// The outcome and its reason (for the log), or `None` to keep waiting.
    pub fn step(
        &mut self,
        answer: Option<PhoneAnswer>,
        snapshot: Option<&Snapshot>,
        now: Instant,
    ) -> Option<(WaitOutcome, &'static str)> {
        use WaitOutcome::{Busy, Completed, Rejected, Unconfirmed};
        match answer {
            Some(PhoneAnswer::Rejected) => return Some((Rejected, "user_rejected")),
            Some(PhoneAnswer::Busy) => return Some((Busy, "mobile_busy")),
            _ => {}
        }
        let has_data = snapshot.is_some_and(|s| s.batches > 0 || s.in_flight > 0);
        if self.answered_at.is_none() && (answer.is_some() || has_data) {
            self.answered_at = Some(now);
        }
        let Some(answered_at) = self.answered_at else {
            return (now - self.start > UNANSWERED_LIMIT)
                .then_some((Unconfirmed, "unconfirmed_timeout"));
        };

        let answered = now - answered_at;
        let Some(s) = snapshot else {
            return (answered > EMPTY_LIMIT).then_some((Completed, "missing_snapshot"));
        };
        let idle = s.last_activity.map_or(answered, |at| now - at);
        let reason = if s.fulfilled {
            "fulfilled"
        } else if s.in_flight > 0 {
            // Swift stops at 180 s even while batches keep coming, and loses the rest of a large request.
            if answered < REQUEST_LIMIT || idle < STUCK_LIMIT {
                return None;
            }
            "ceiling_timeout"
        } else if s.batches > 0 && s.last_seen {
            "last_seen"
        } else if s.batches > 0 && idle > IDLE_LIMIT {
            "idle_after_batches"
        } else if s.batches == 0 && answered > EMPTY_LIMIT && idle > IDLE_LIMIT {
            "empty_chunk_timeout"
        } else {
            return None;
        };
        Some((Completed, reason))
    }
}

/// What to do about a message request the server did not acknowledge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckFailure {
    /// The socket was down, so the request never left: send it again after the reconnect.
    Resend,
    /// Ask again for fewer partitions.
    Shrink(usize),
    Fail,
}

/// Resends of one request after reconnects.
const MAX_RESENDS: usize = 3;
const SMALL_REQUEST: usize = 10;
/// Ack code: the phone is busy with another sync.
pub const ACK_BUSY: i64 = 211;

pub fn ack_failure(code: i64, connected: bool, request_size: usize, resends: usize) -> AckFailure {
    match connected {
        false if resends < MAX_RESENDS => AckFailure::Resend,
        true if request_size > SMALL_REQUEST && code != ACK_BUSY => {
            AckFailure::Shrink(SMALL_REQUEST)
        }
        _ => AckFailure::Fail,
    }
}

/// Partitions done and asked for, for the progress bar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub total: usize,
    /// Partitions of the finished requests.
    pub before: usize,
    /// Partitions of the running request.
    pub current: usize,
}

impl Progress {
    /// (whole transfer, message stage), both 0...1. The message stage is 14...72 % of the transfer and the bar never
    /// goes back (`previous`).
    pub fn at(&self, snapshot: &Snapshot, previous: f64) -> (f64, f64) {
        let total = self.total.max(1) as f64;
        let before = (self.before as f64 / total).min(1.0);
        let current = (self.current as f64 / total).min(1.0 - before);
        let inside = match snapshot.expected.filter(|n| *n > 0) {
            Some(n) => (snapshot.completed as f64 / n as f64).min(1.0),
            None => {
                let n = snapshot.batches as f64;
                (n / (n + 12.0)).min(0.95)
            }
        };
        let stage = (before + current * inside).min(1.0);
        let whole = 0.14 + stage * 0.58;
        (whole.max(previous).clamp(0.14, 0.72), stage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::build_plan;
    use crate::proto::{conversation_chunk, message_chunk};
    use crate::zproto::phone::{encrypt_message, encrypt_metadata};

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(a, b)| ((*a).into(), (*b).into()))
            .collect()
    }

    /// The phone's answer to a request body: the metadata batch and one batch per chunk.
    fn phone_batches(body: &Value, chunks: &[Vec<u8>]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let key = |name: &str| STANDARD.decode(body[name].as_str().unwrap()).unwrap();
        let phone = KeyPair::generate().unwrap();
        let (meta, session) = encrypt_metadata(b"", &phone, &key("ik"), &key("ek")).unwrap();
        let blob = |record: Vec<u8>| [&(record.len() as u32).to_le_bytes()[..], &record].concat();
        let data = chunks.iter().map(|chunk| {
            let packed = zstd::encode_all(&chunk[..], 3).unwrap();
            blob(encrypt_message(&packed, &session).unwrap())
        });
        (blob(meta), data.collect())
    }

    fn batch(batch_type: i64, idx: i64, is_last: bool) -> BatchRef {
        BatchRef {
            batch_type,
            idx,
            is_last,
        }
    }

    fn message(sender: &str, id: &str, text: &str) -> SyncMessage {
        SyncMessage {
            sender_id: sender.into(),
            global_id: id.into(),
            timestamp: 1_700_000_000_000,
            content: text.into(),
            meta: Some(Default::default()),
            ..SyncMessage::default()
        }
    }

    #[test]
    fn a_message_request_from_body_to_messages() {
        let now = Instant::now();
        let users = map(&[("111", "G111")]);
        let threads = [("111".to_owned(), false), ("g222".to_owned(), true)];
        let plan = build_plan(
            &threads,
            &users,
            &map(&[("222", "G222")]),
            None,
            &HashMap::new(),
        );
        let mut sync = PhoneSync::default();
        sync.set_temp_key(" once ");
        let (first, body) = sync.request_conversations("Mac", 0).unwrap();
        assert_eq!(body["tempKey"], "once");
        assert_eq!(body["req"]["type"], "conversation");
        sync.finish(&first);

        let uid_of = map(&[("G111", "111")]);
        let (id, body) = sync
            .request_messages(&plan.partitions, uid_of, "Mac", 1)
            .unwrap();
        assert_eq!(body["tempKey"], ""); // one-time: only request 0
        assert_eq!(body["req"]["queries"][1]["partition"], "group/G222");
        assert_eq!(body["req"]["queries"][1]["limit"], 2_147_483_647);

        let (meta, data) = phone_batches(
            &body,
            &[
                message_chunk(
                    "oneone/G111",
                    &[message("G111", "1", "chào"), message("ME", "2", "ơi")],
                ),
                message_chunk(
                    "group/G222",
                    &[message("ME", "3", "a"), message("G333", "4", "b")],
                ),
            ],
        );
        // Data before its metadata waits, then opens in the order it came; own global id is learnt from the 1-1 chat.
        for (i, blob) in data.iter().enumerate() {
            assert!(sync.batch_started(&id, now));
            let i = i as i64;
            let early = sync.receive(&id, batch(1, i, i == 1), blob.clone(), "999", now);
            assert!(early.messages.is_empty());
        }
        assert!(sync.batch_started(&id, now));
        let got = sync.receive(&id, batch(2, 0, true), meta, "999", now);
        let seen: Vec<_> = got
            .messages
            .iter()
            .map(|m| {
                (
                    m.conv_id.as_str(),
                    m.sender_uid.as_str(),
                    m.is_mine,
                    m.message.content.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("111", "111", false, "chào"),
                ("111", "999", true, "ơi"),
                ("g222", "999", true, "a"),
                ("g222", "G333", false, "b"),
            ]
        );
        assert!(!sync.snapshot(&id).unwrap().fulfilled); // still in flight
        (0..3).for_each(|_| sync.batch_finished(&id, now));
        let state = sync.snapshot(&id).unwrap();
        assert!(state.fulfilled && state.imported == 4 && state.conv_ids.len() == 2);

        let again = sync.receive(&id, batch(1, 0, false), data[0].clone(), "999", now);
        assert!(again.messages.is_empty());
        assert!(!got.log.concat().contains("chào"));
        assert_eq!(sync.finish_all(), std::slice::from_ref(&id));
        assert!(!sync.batch_started(&id, now));
    }

    #[test]
    fn the_conversation_list_and_the_stored_identity() {
        let mut sync = PhoneSync::default();
        let (id, body) = sync.request_conversations("Mac", 0).unwrap();
        let sent = SyncConversation {
            global_id: "G1".into(),
            last_ts: 5,
            ..Default::default()
        };
        let (meta, data) = phone_batches(&body, &[conversation_chunk(std::slice::from_ref(&sent))]);
        let now = Instant::now();
        sync.receive(&id, batch(2, 0, true), meta, "", now);
        let got = sync.receive(&id, batch(1, 0, true), data[0].clone(), "", now);
        assert_eq!(got.conversations, [sent]);

        // The next start keeps the identity key, in the Swift app's JSON.
        let mut next = PhoneSync::default();
        next.load_identity(&sync.identity_json().unwrap());
        assert_eq!(
            next.request_conversations("Mac", 0).unwrap().1["ik"],
            body["ik"]
        );
        next.load_identity(b"{}");
        assert_eq!(next.identity_json(), sync.identity_json());
    }

    /// Port of `phoneSyncIdleWaitAndMultiChunkProgressLogic`, except the ceiling (see [`Wait::step`]).
    #[test]
    fn waits_for_the_phone() {
        use PhoneAnswer::{Accepted, Busy, Rejected};
        let start = Instant::now();
        let at = |secs: f64| start + Duration::from_secs_f64(secs);
        let empty = Snapshot::default();
        let some = |batches, in_flight, last: f64| Snapshot {
            batches,
            in_flight,
            last_activity: Some(at(last)),
            ..Snapshot::default()
        };
        let mut wait = Wait::new(start, false);
        assert_eq!(wait.step(None, Some(&empty), at(60.0)), None);
        let late = wait.step(None, Some(&empty), at(121.0));
        assert_eq!(
            late,
            Some((WaitOutcome::Unconfirmed, "unconfirmed_timeout"))
        );
        // Accepting at 25 s starts the 8 s of "nothing to send" there.
        assert_eq!(wait.step(Some(Accepted), Some(&empty), at(25.0)), None);
        assert_eq!(wait.step(Some(Accepted), Some(&empty), at(26.0)), None);
        let reason = |s: &Snapshot, now| {
            Wait::new(start, true)
                .step(None, Some(s), now)
                .map(|(_, reason)| reason)
        };
        assert_eq!(reason(&some(30, 4, 49.0), at(50.0)), None);
        assert_eq!(reason(&some(30, 1, 180.0), at(181.0)), None); // still arriving
        assert_eq!(
            reason(&some(30, 1, 160.0), at(181.0)),
            Some("ceiling_timeout")
        );
        assert_eq!(reason(&some(10, 0, 40.0), at(42.0)), None);
        assert_eq!(
            reason(&some(10, 0, 40.0), at(44.5)),
            Some("idle_after_batches")
        );
        assert_eq!(reason(&empty, at(8.5)), Some("empty_chunk_timeout"));
        let done = Snapshot {
            fulfilled: true,
            ..some(65, 0, 55.0)
        };
        assert_eq!(reason(&done, at(55.0)), Some("fulfilled"));
        let outcome = |answer| {
            Wait::new(start, false)
                .step(Some(answer), None, start)
                .unwrap()
                .0
        };
        assert_eq!(outcome(Rejected), WaitOutcome::Rejected);
        assert_eq!(outcome(Busy), WaitOutcome::Busy);
    }

    #[test]
    fn progress_only_grows_and_failures_shrink_or_resend() {
        let at = |before, batches, expected: Option<usize>, previous| {
            let progress = Progress {
                total: 90,
                before,
                current: 30,
            };
            let s = Snapshot {
                batches,
                completed: batches,
                expected,
                ..Snapshot::default()
            };
            progress.at(&s, previous).0
        };
        let steps = [
            (0, 1, None),
            (0, 10, None),
            (0, 65, Some(65)),
            (30, 10, Some(20)),
            (60, 10, Some(10)),
        ];
        let mut last = 0.14;
        for (before, batches, expected) in steps {
            let next = at(before, batches, expected, last);
            assert!(next > last);
            last = next;
        }
        assert!((last - 0.72).abs() < 1e-9);
        assert_eq!(at(0, 0, None, 0.5), 0.5);

        assert_eq!(ack_failure(-1, false, 30, 0), AckFailure::Resend);
        assert_eq!(ack_failure(-1, false, 30, 3), AckFailure::Fail);
        assert_eq!(ack_failure(-1, true, 30, 0), AckFailure::Shrink(10));
        assert_eq!(ack_failure(ACK_BUSY, true, 30, 0), AckFailure::Fail);
        assert_eq!(ack_failure(5, true, 10, 0), AckFailure::Fail);
    }
}
