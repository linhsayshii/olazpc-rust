//! Request bodies and answers of the E2EE socket commands (Swift `ZaloE2EEManager` builders and parsers). Pure.

use std::collections::{BTreeMap, BTreeSet};

use olaz_json::{int64, string};
use olaz_wire::{is_group_id, strip_user_prefix};
use serde_json::{Map, Value, json};

pub type JsonObject = Map<String, Value>;

pub const SESSION_OFFLINE: u16 = 516;
pub const SUBMIT_BUNDLE: u16 = 540;
pub const GET_BUNDLE: u16 = 541;
pub const SUBMIT_PRE_KEYS: u16 = 542;
pub const INIT_SESSION: u16 = 543;
pub const ACK_INIT_SESSION: u16 = 544;
pub const DONE_PROCESS_SESSION: u16 = 545;
pub const REQUEST_PRE_KEYS: u16 = 549;
pub const DELIVER_SEEN_ONE_ONE: u16 = 553;
pub const DELETE_QUEUE_ACK: u16 = 557;
pub const GET_LIST_USER: u16 = 563;
pub const GET_KEY_ID: u16 = 564;

/// This client's Signal device id (official `DeviceIds.PC`).
pub const PC_DEVICE: u32 = 2;

/// Unwraps a `json!({…})` literal.
pub fn object(v: Value) -> JsonObject {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

pub fn uid(v: Option<&Value>) -> String {
    strip_user_prefix(&string(v))
}

/// The answer's `data` and `data.data`; each falls back to the level above.
fn layers(answer: &JsonObject) -> (Option<&JsonObject>, Option<&JsonObject>) {
    let outer = answer.get("data").and_then(Value::as_object);
    let inner = outer
        .and_then(|d| d.get("data"))
        .and_then(Value::as_object)
        .or(outer);
    (outer, inner)
}

/// `err` / `error_code`, innermost first; `None` when the answer carries neither.
pub fn error_code(answer: &JsonObject) -> Option<i64> {
    let (outer, inner) = layers(answer);
    [
        inner.and_then(|d| d.get("err")),
        outer.and_then(|d| d.get("err")),
        outer.and_then(|d| d.get("error_code")),
        answer.get("error_code"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| int64(Some(v)))
}

pub fn key_id(answer: &JsonObject) -> Option<i64> {
    layers(answer).1.and_then(|d| int64(d.get("keyId")))
}

/// A user a 1-1 E2EE chat can be with.
pub fn is_peer(id: &str, me: &str) -> bool {
    !id.is_empty() && id != "0" && id != me && !is_group_id(id)
}

/// `(device, registration id)` of a peer's devices as the server lists them; 0 = unknown.
pub type Devices = Vec<(u32, i64)>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PeerList {
    pub threads: BTreeSet<String>,
    pub devices: BTreeMap<String, Devices>,
    pub next: Option<i64>,
}

/// GET_LIST_USER (563).
pub fn parse_peer_list(answer: &JsonObject, me: &str) -> PeerList {
    let (outer, inner) = layers(answer);
    let page = inner.unwrap_or(answer);
    let rows = [Some(page), outer, Some(answer)]
        .into_iter()
        .flatten()
        .find_map(|d| d.get("threads"));
    let mut out = PeerList::default();
    for row in rows.and_then(Value::as_array).into_iter().flatten() {
        let fields = row.as_object();
        let id = match fields {
            Some(r) => uid(r
                .get("uid")
                .or_else(|| r.get("userId"))
                .or_else(|| r.get("id"))),
            None => uid(Some(row)),
        };
        if !is_peer(&id, me) {
            continue;
        }
        let mut devices = Devices::new();
        for d in fields
            .and_then(|r| r.get("devices"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let device = int64(d.get("di").or_else(|| d.get("deviceId")))
                .and_then(|n| u32::try_from(n).ok());
            let Some(device) = device else { continue };
            let key = int64(
                d.get("iid")
                    .or_else(|| d.get("sessionKey"))
                    .or_else(|| d.get("keyId")),
            )
            .unwrap_or(0);
            remember_device(&mut devices, device, key);
        }
        if !devices.is_empty() {
            out.devices.insert(id.clone(), devices);
        }
        out.threads.insert(id);
    }
    let more = page.get("hasMore").or_else(|| page.get("more"));
    if int64(more) == Some(1) || more == Some(&Value::Bool(true)) {
        let next = page
            .get("nextReqIid")
            .or_else(|| page.get("reqIid"))
            .or_else(|| page.get("lastIid"));
        out.next = int64(next);
    }
    out
}

pub fn remember_device(list: &mut Devices, device: u32, key: i64) {
    match list.iter_mut().find(|d| d.0 == device) {
        Some(d) => d.1 = key,
        None => list.push((device, key)),
    }
}

pub fn get_bundle_body(peer: &str, me: Option<&str>, reinit: bool) -> JsonObject {
    let mut uids = vec![json!({"uid": peer, "deviceId": -1})];
    if let Some(me) = me.filter(|me| !me.is_empty() && *me != peer) {
        uids.push(json!({"uid": me, "deviceId": -1}));
    }
    object(
        json!({"uids": uids, "isReInit": i32::from(reinit), "msgInfoNoti": 0, "isAutoUpgrade": 0}),
    )
}

/// GET_BUNDLE (541): `(uid, one bundle per device)`.
pub fn parse_bundles(answer: &JsonObject) -> Vec<(String, Vec<Value>)> {
    let (outer, inner) = layers(answer);
    let rows = [inner, outer, Some(answer)]
        .into_iter()
        .flatten()
        .find_map(|d| d.get("keys").and_then(Value::as_array));
    rows.into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = uid(entry.get("uid").or_else(|| entry.get("userId")));
            let devices = match entry.get("keys").and_then(Value::as_array) {
                Some(keys) => keys.clone(),
                None if entry.get("preKey").is_some() => vec![entry.clone()],
                None => Vec::new(),
            };
            (!id.is_empty()).then_some((id, devices))
        })
        .collect()
}

pub fn bundle_device(bundle: &Value) -> Option<u32> {
    int64(bundle.get("deviceId")).and_then(|n| u32::try_from(n).ok())
}

/// The registration id (`iKey.id`) a bundle was made with.
pub fn bundle_registration(bundle: &Value) -> i64 {
    int64(bundle.pointer("/preKey/iKey/id")).unwrap_or(0)
}

/// Official `sendAckSession`: on success the entry carries `data`, the encrypted `{"subDevice":[…]}` the initiator
/// decrypts to finish the session (until then it keeps sending PreKey messages); on failure `iid`, our registration id.
pub fn ack_session_body(
    to: &str,
    device: u32,
    ts: i64,
    cipher: Option<&str>,
    registration_id: u32,
) -> JsonObject {
    let mut entry = json!({"deviceId": device, "ts": ts});
    match cipher {
        Some(c) => entry["data"] = Value::from(c),
        None => entry["iid"] = Value::from(registration_id),
    }
    object(json!({"type": i32::from(cipher.is_some()), "uidTo": to, "data": [entry]}))
}

pub fn init_session_body(to: &str, device: u32, cipher: &str) -> JsonObject {
    object(json!({"type": 1, "uidTo": to, "data": [{"deviceId": device, "data": cipher}]}))
}

/// `{"subDevice":[…]}`: this account's other devices.
pub fn sub_devices(devices: impl IntoIterator<Item = u32>) -> String {
    let list: BTreeSet<u32> = devices.into_iter().filter(|d| *d != PC_DEVICE).collect();
    json!({"subDevice": list}).to_string()
}

/// One entry of INIT_SESSION (543) / SESSION_OFFLINE (516).
#[derive(Debug, PartialEq, Eq)]
pub struct InitSession {
    pub from: String,
    pub device: u32,
    pub cipher: String,
    pub msg_id: String,
    pub ts: Option<i64>,
}

pub fn parse_init_sessions(payload: &JsonObject) -> Vec<InitSession> {
    let node = payload
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(payload);
    let rows: Vec<&JsonObject> = match node.get("eesession").and_then(Value::as_array) {
        Some(list) => list.iter().filter_map(Value::as_object).collect(),
        None if node.contains_key("sessionData") => vec![node],
        None => Vec::new(),
    };
    rows.into_iter()
        .map(|item| {
            let parsed = match item.get("sessionData") {
                Some(Value::Object(d)) => Some(d.clone()),
                Some(Value::String(s)) => olaz_json::parse_any(s.as_bytes())
                    .map(object)
                    .filter(|d| !d.is_empty()),
                _ => None,
            };
            let d = parsed.as_ref().unwrap_or(item);
            InitSession {
                from: uid(d.get("uidFrom")),
                device: int64(d.get("deviceId"))
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0),
                cipher: string(d.get("data")),
                msg_id: string(item.get("msgId").or_else(|| d.get("msgId"))),
                ts: int64(d.get("reqServerTs").or_else(|| d.get("ts"))),
            }
        })
        .collect()
}

/// The reports of a deliver frame (official `handleAckMessage`).
pub fn deliver_reports(payload: &JsonObject) -> Vec<JsonObject> {
    let node = payload
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(payload);
    let rows = node.get("delivereds").and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect()
}

pub fn report_failed(report: &JsonObject) -> bool {
    int64(report.get("err")).unwrap_or(0) != 0
}

/// Shape only: device, error codes and retry count, never ids or uids.
pub fn report_summary(report: &JsonObject) -> String {
    let n = |key: &str| int64(report.get(key)).map_or_else(|| "-".to_owned(), |v| v.to_string());
    format!(
        "dev={} err={} errC={} retry={} fromDI={}",
        n("deviceId"),
        n("err"),
        n("errC"),
        n("retry"),
        n("fromDI")
    )
}

/// A message one device could not open, to encrypt again for that device alone.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Resend {
    pub peer: String,
    pub device: u32,
    pub client_id: String,
    pub msg_id: String,
}

/// Official `processRequestResend` gates: a failed decrypt (-1), duplicate (-4) or over-2000-keys (-6) report about a
/// message this device (2) sent, not resent yet (`retry` 0).
pub fn resend_request(report: &JsonObject) -> Option<Resend> {
    let err = int64(report.get("err")).unwrap_or(0);
    if ![-1, -4, -6].contains(&err) || int64(report.get("retry")).unwrap_or(0) != 0 {
        return None;
    }
    if int64(report.get("fromDI")).is_some_and(|d| d != i64::from(PC_DEVICE)) {
        return None;
    }
    let delivered = report
        .get("deliveredUids")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let peer = Some(uid(delivered))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| uid(report.get("threadId")));
    let client_id = string(report.get("cliMsgId"));
    let device = int64(report.get("deviceId")).and_then(|n| u32::try_from(n).ok())?;
    (!peer.is_empty() && !client_id.is_empty()).then(|| Resend {
        peer,
        device,
        client_id,
        msg_id: string(report.get("msgId")),
    })
}
