//! A small copy of Zalo's servers on this machine, so that engines can call each other without an
//! account.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use olaz_api::JsonObject;
use serde_json::{Value, json};

use crate::audio::PEER;
use crate::link::lock;
use crate::{CallAudio, CallEngine, Signals};

const SHORT: [u32; 2] = [100_000_001, 100_000_002];
/// Account ids of the two sides.
pub const ACCOUNT: [&str; 2] = ["3000000000000000001", "3000000000000000002"];

fn session() -> String {
    "S3ss1on-".repeat(19)
}

// ---------------------------------------------------------------- relay

/// Takes hellos with the right session and passes packets between the two streams.
pub struct FakeRelay {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl FakeRelay {
    pub fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let relay = Self {
            addr: socket.local_addr().unwrap(),
            stop: Arc::default(),
        };
        let stop = Arc::clone(&relay.stop);
        std::thread::spawn(move || {
            let mut streams: HashMap<[u8; 4], SocketAddr> = HashMap::new();
            let mut buf = [0; 4096];
            while !stop.load(Ordering::Relaxed) {
                let Ok((len, from)) = socket.recv_from(&mut buf) else {
                    continue;
                };
                let p = &buf[..len];
                if p.len() > 31 && p[..2] == [1, 0x7e] {
                    let mut reply = vec![0; 25];
                    reply[..2].copy_from_slice(&[2, 0x7e]);
                    reply[10..14].copy_from_slice(&p[10..14]);
                    if p[31..] == *session().as_bytes() {
                        // The stream id is simply the id it was opened with.
                        streams.insert(p[10..14].try_into().unwrap(), from);
                        reply.extend_from_slice(&p[21..25]);
                        reply.extend_from_slice(&p[10..14]);
                        let seen = format!("{}|{}", from.ip(), from.port());
                        reply.extend_from_slice(&u16::try_from(seen.len()).unwrap().to_le_bytes());
                        reply.extend_from_slice(seen.as_bytes());
                    } else {
                        reply[21..25].copy_from_slice(&(-106i32).to_le_bytes());
                    }
                    socket.send_to(&reply, from).unwrap();
                    continue;
                }
                if p[0] == 1 && p.get(18) == Some(&0x20) {
                    let receipt = [&[2], &p[1..21], &[0; 4]].concat();
                    socket.send_to(&receipt, from).unwrap();
                }
                let Some(other) = streams.values().find(|a| **a != from) else {
                    continue;
                };
                let out = match p[0] {
                    0x03 => [&[0x04], &p[5..]].concat(),
                    0x0d => [&[0x0e], &p[5..]].concat(),
                    0x05 | 0x0f => [&p[..1], &p[5..]].concat(),
                    1 if p.len() > 20 && (p[1] == 0x7e || p[18] == 0x20) => {
                        [&[2], &p[1..]].concat()
                    }
                    _ => continue,
                };
                socket.send_to(&out, other).unwrap();
            }
        });
        relay
    }
}

impl Drop for FakeRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- server

/// Turns the signals of each side into the events of the other.
pub struct FakeServer {
    relay: SocketAddr,
    /// Goes to the callee with the call request instead of only the session.
    key: Option<String>,
    engines: [OnceLock<CallEngine>; 2],
    log: Mutex<Vec<(usize, i64, JsonObject)>>,
}

impl FakeServer {
    pub fn new(relay: SocketAddr, key: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            relay,
            key: key.map(str::to_owned),
            engines: Default::default(),
            log: Mutex::default(),
        })
    }

    /// What `side` (0 or 1) sends its signals to.
    pub fn signals(self: &Arc<Self>, side: usize) -> Arc<dyn Signals> {
        Arc::new(Side(Arc::clone(self), side))
    }

    /// Delivers the events of `side` to `engine`.
    pub fn connect(&self, side: usize, engine: &CallEngine) {
        assert!(self.engines[side].set(engine.clone()).is_ok());
    }

    pub fn deliver(&self, to: usize, act: &str, call_id: &Value, params: &Value) {
        let data = json!({
            "callId": call_id, "uidFrom": SHORT[1 - to].to_string(), "uidN": ACCOUNT[1 - to],
            "uidTo": SHORT[to], "Dname": "Lan", "params": params.to_string()
        });
        if let Some(engine) = self.engines[to].get() {
            engine.handle_event(act, &json!(data.to_string()), Duration::ZERO);
        }
    }

    pub fn sent(&self, side: usize) -> Vec<i64> {
        lock(&self.log)
            .iter()
            .filter(|(s, ..)| *s == side)
            .map(|(_, c, _)| *c)
            .collect()
    }

    pub fn params(&self, side: usize, command: i64) -> JsonObject {
        lock(&self.log)
            .iter()
            .rfind(|(s, c, _)| *s == side && *c == command)
            .map(|(.., p)| p.clone())
            .unwrap()
    }
}

struct Side(Arc<FakeServer>, usize);

#[async_trait::async_trait]
impl Signals for Side {
    async fn signal(&self, command: i64, p: JsonObject) -> Result<JsonObject, String> {
        let Self(server, side) = self;
        let other = 1 - side;
        let id = p["callId"].clone();
        lock(&server.log).push((*side, command, p.clone()));
        let (act, params) = match command {
            401 => {
                let reply = json!({"data": {
                    "fromId": SHORT[*side], "toId": SHORT[other], "session": session(),
                    "rtpSerIp": server.relay.to_string(),
                    "zrtc_config": server.key.as_ref().map(|k| json!({"srtpKey": k}))
                }});
                return Ok(reply.as_object().unwrap().clone());
            }
            416 => (
                "request",
                json!({
                    "sessId": p["session"], "rtpIP": p["rtpAddress"],
                    "extendData": p["extendData"], "srtpKey": server.key
                }),
            ),
            407 => ("ring_ring", json!({})),
            402 => (
                "answer",
                json!({
                    "status": p["status"], "rtpIP": p["rtpAddress"], "sessId": p["session"],
                    "extendData": p.get("extendData")
                }),
            ),
            409 => ("end_call", json!({})),
            405 => ("cancel", json!({})),
            12006 if p["isOnMic"] == -1 => ("onoff_camera", json!({"type": p["isOnCam"]})),
            12006 => ("mute_audio", json!({"type": p["isOnMic"]})),
            12056 => ("requestaudio2video", json!({"status": p["status"]})),
            _ => return Ok(JsonObject::new()),
        };
        server.deliver(other, act, &id, &params);
        Ok(JsonObject::new())
    }

    async fn own_short_id(&self) -> Option<u32> {
        Some(SHORT[self.1])
    }
}

// ---------------------------------------------------------------- group calls

const GROUP_HELLO: u8 = 0x0b;

/// The account id of member `side` of a [`FakeGroup`].
pub fn group_account(side: usize) -> String {
    (3_000_000_000_000_000_001 + side as u64).to_string()
}

fn group_short(side: usize) -> u32 {
    100_000_001 + u32::try_from(side).unwrap()
}

/// Zalo's server and media server for one group call at a time.
///
/// The media server passes a member's packets on to those who asked for them.
pub struct FakeGroup {
    server: SocketAddr,
    pub stop: Arc<AtomicBool>,
    engines: Vec<OnceLock<CallEngine>>,
    call: Mutex<FakeRoom>,
    log: Mutex<Vec<(usize, i64, JsonObject)>>,
    /// Nobody is told their own id: the invitation leaves it out and the server never answers.
    pub ids_unknown: AtomicBool,
    /// Pings get an error.
    pub pings_refused: AtomicBool,
    /// The media server tells everybody once that the call is over, and goes on.
    pub says_over: Arc<AtomicBool>,
}

#[derive(Default)]
struct FakeRoom {
    host: usize,
    id: Value,
    video: bool,
    /// By side: `callState`, `audioState`, `videoState`.
    members: BTreeMap<usize, [i64; 3]>,
}

impl FakeRoom {
    fn members(&self) -> Value {
        let list = self.members.iter().map(|(side, [call, audio, video])| {
            json!({
                "userId": group_short(*side), "name": format!("Người {side}"), "callState": call,
                "audioState": audio, "videoState": video
            })
        });
        list.collect()
    }

    fn accounts(&self) -> Value {
        let ids = self.members.keys();
        let ids = ids.map(|s| (group_account(*s), json!(group_short(*s))));
        Value::Object(ids.collect())
    }
}

impl FakeGroup {
    /// With room for `sides` members.
    pub fn start(sides: usize) -> Arc<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let stop = Arc::default();
        let says_over = Arc::default();
        let group = Arc::new(Self {
            server: socket.local_addr().unwrap(),
            stop: Arc::clone(&stop),
            engines: (0..sides).map(|_| OnceLock::new()).collect(),
            call: Mutex::default(),
            log: Mutex::default(),
            ids_unknown: AtomicBool::default(),
            pings_refused: AtomicBool::default(),
            says_over: Arc::clone(&says_over),
        });
        std::thread::spawn(move || pass_on(&socket, &stop, &says_over));
        group
    }

    /// What member `side` sends its signals to.
    pub fn signals(self: &Arc<Self>, side: usize) -> Arc<dyn Signals> {
        Arc::new(Member(Arc::clone(self), side))
    }

    pub fn connect(&self, side: usize, engine: &CallEngine) {
        assert!(self.engines[side].set(engine.clone()).is_ok());
    }

    pub fn sent(&self, side: usize) -> Vec<i64> {
        let log = lock(&self.log);
        let own = log.iter().filter(|(s, ..)| *s == side);
        own.map(|(_, c, _)| *c).collect()
    }

    pub fn deliver(&self, to: usize, act: &str, data: &Value) {
        if let Some(engine) = self.engines[to].get() {
            engine.handle_event(act, data, Duration::ZERO);
        }
    }

    fn deliver_to_others(&self, side: usize, act: &str, data: &Value) {
        let others: Vec<_> = lock(&self.call).members.keys().copied().collect();
        for other in others.into_iter().filter(|o| *o != side) {
            self.deliver(other, act, data);
        }
    }

    fn setting(&self) -> Value {
        let addr = self.server.to_string();
        json!({
            "servers": [{"rtpaddr": addr, "rtcpaddr": addr}], "session": session(),
            "zrtcConfig": {"srtpKey": "the-key-of-the-group-and-its-salt"}
        })
    }

    fn request(&self, to: usize) {
        let mut data = {
            let call = lock(&self.call);
            json!({
                "id": call.id, "groupId": 555, "groupNoiseId": "123456789012345678",
                "groupName": "Nhà", "hostCall": group_short(call.host),
                "receiverId": group_short(to), "callType": u8::from(call.video), "interval": 3,
                "partnerInfo": call.members(), "mapNoiseId": call.accounts(),
                "callSetting": self.setting()
            })
        };
        if self.ids_unknown.load(Ordering::Relaxed) {
            data["receiverId"] = json!(0);
        }
        self.deliver(to, "group_request", &data);
    }
}

impl Drop for FakeGroup {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The media server.
fn pass_on(socket: &UdpSocket, stop: &AtomicBool, says_over: &AtomicBool) {
    // By stream: the member's address and whom it wants to hear.
    let mut members: HashMap<u32, (SocketAddr, Vec<u32>)> = HashMap::new();
    let id = |p: &[u8], at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
    let mut buf = [0; 4096];
    while !stop.load(Ordering::Relaxed) {
        let Ok((len, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let p = &buf[..len];
        if says_over.swap(false, Ordering::Relaxed) {
            let mut end = crate::packet::end_call(0, [0; 4], 0);
            end[0] = 2;
            for (addr, _) in members.values() {
                socket.send_to(&end, addr).unwrap();
            }
        }
        if p[0] == 1 && p.len() > 31 && p[18] == GROUP_HELLO {
            let text = session();
            assert_eq!(&p[31..31 + text.len()], text.as_bytes());
            members.insert(id(p, 10), (from, Vec::new()));
            let mut reply = vec![0; 25];
            reply[..2].copy_from_slice(&[2, 1]);
            reply[10..14].copy_from_slice(&p[10..14]);
            // The stream's id is the member's.
            reply[14..18].copy_from_slice(&p[10..14]);
            socket.send_to(&reply, from).unwrap();
            continue;
        }
        if p[0] == 1 && p.len() > 24 && p[18] == 0x20 && p[20] == 0x0d {
            if let Some(member) = members.get_mut(&id(p, 10)) {
                member.1 = p[24..].chunks_exact(5).map(|c| id(c, 0)).collect();
            }
            continue;
        }
        let passed = match p[0] {
            0x03 | 0x0d => p[0] + 1,
            0x05 | 0x0f => p[0],
            _ => continue,
        };
        let sender = id(p, 1);
        for (_, (addr, _)) in members
            .iter()
            .filter(|(id, (_, wanted))| **id != sender && wanted.contains(&sender))
        {
            socket
                .send_to(&[&[passed], &p[5..]].concat(), addr)
                .unwrap();
        }
    }
}

struct Member(Arc<FakeGroup>, usize);

/// The accounts in a signal, a list or JSON text of one, as sides.
fn sides(accounts: &Value) -> Vec<usize> {
    let ids: Vec<String> = match accounts {
        Value::String(s) => serde_json::from_str(s).unwrap(),
        list => serde_json::from_value(list.clone()).unwrap(),
    };
    let first: usize = group_account(0).parse().unwrap();
    let side = |id: String| id.parse::<usize>().unwrap() - first;
    ids.into_iter().map(side).collect()
}

#[async_trait::async_trait]
impl Signals for Member {
    async fn signal(&self, command: i64, p: JsonObject) -> Result<JsonObject, String> {
        let Self(server, side) = self;
        let side = *side;
        lock(&server.log).push((side, command, p.clone()));
        let own = json!({"id": p["callId"], "fromId": group_short(side)});
        let mut reply = JsonObject::new();
        match command {
            12433 => {
                let mut call = lock(&server.call);
                *call = FakeRoom {
                    host: side,
                    id: p["callId"].clone(),
                    ..FakeRoom::default()
                };
                call.members.insert(side, [2, 0, 1]);
                for invited in sides(&p["partners"]) {
                    call.members.insert(invited, [1, 0, 1]);
                }
                let mut data = server.setting();
                data["noise"] = call.accounts();
                data["hostCall"] = json!(group_short(side));
                data["groupId"] = json!(555);
                data["interval"] = json!(3);
                reply.insert("data".to_owned(), json!(data.to_string()));
            }
            12434 => {
                lock(&server.call).video = p["callType"] == 1;
                for invited in sides(&p["partners"]) {
                    server.request(invited);
                    let rings = json!({"id": p["callId"], "fromId": group_short(invited)});
                    server.deliver(side, "group_ring_ring", &rings);
                }
            }
            12435 => {
                let added = sides(&json!([p["calleeId"]]))[0];
                let data = {
                    let mut call = lock(&server.call);
                    call.members.insert(added, [1, 0, 1]);
                    json!({
                        "id": p["callId"], "toId": [group_short(added)],
                        "partnerInfo": call.members(), "mapNoiseId": call.accounts()
                    })
                };
                server.request(added);
                server.deliver_to_others(added, "group_add_user", &data);
            }
            12436 if p["data"].as_str().is_some_and(|d| d.contains("status")) => {
                lock(&server.call).members.insert(side, [4, 0, 1]);
                let mut own = own.clone();
                own["status"] = json!(3);
                server.deliver_to_others(side, "group_answer", &own);
            }
            12436 => {
                lock(&server.call).members.insert(side, [2, 0, 1]);
                server.deliver_to_others(side, "group_answer", &own);
            }
            12097 if server.pings_refused.load(Ordering::Relaxed) => {
                reply.insert("error_code".to_owned(), json!(-106));
            }
            12097 | 12098 => {
                let state = ["callState", "audioState", "videoState"];
                let state = state.map(|name| p[name].as_i64().unwrap());
                let data = {
                    let mut call = lock(&server.call);
                    call.members.insert(side, state);
                    json!({"partnerInfo": call.members(), "num_members": call.members.len()})
                };
                if command == 12097 {
                    reply.insert("data".to_owned(), data);
                } else {
                    let mut data = Value::Object(p.clone());
                    data["id"] = p["callId"].clone();
                    server.deliver_to_others(side, "group_broadcast", &data);
                }
            }
            12437 => server.deliver_to_others(side, "group_cancel", &own),
            12438 => {
                server.deliver_to_others(side, "group_end_call", &own);
                lock(&server.call).members.remove(&side);
            }
            _ => {}
        }
        Ok(reply)
    }

    async fn own_short_id(&self) -> Option<u32> {
        if self.0.ids_unknown.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        Some(group_short(self.1))
    }
}

/// The sound of a call without the call.
pub fn call_audio() -> Arc<CallAudio> {
    Arc::new(CallAudio::new().unwrap())
}

impl CallAudio {
    /// The peer says `samples`.
    pub fn peer_says(&self, samples: &[i16]) {
        self.with_voice(PEER, |playing| playing.decoded.extend(samples));
    }

    /// What would be sent to the peer: all of the microphone since the last time.
    pub fn take_captured(&self) -> Vec<i16> {
        lock(&self.captured).drain(..).collect()
    }
}
