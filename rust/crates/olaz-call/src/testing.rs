//! A small copy of Zalo's server and relay on this machine, so that two engines can call each
//! other without an account.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use olaz_api::JsonObject;
use serde_json::{Value, json};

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

/// The sound of a call without the call.
pub fn call_audio() -> Arc<CallAudio> {
    Arc::new(CallAudio::new().unwrap())
}

impl CallAudio {
    /// The peer says `samples`.
    pub fn peer_says(&self, samples: &[i16]) {
        lock(&self.playing).decoded.extend(samples);
    }

    /// What would be sent to the peer: all of the microphone since the last time.
    pub fn take_captured(&self) -> Vec<i16> {
        lock(&self.captured).drain(..).collect()
    }
}
