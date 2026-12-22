//! Whole calls between two engines on this machine, over a small copy of Zalo's server and relay.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use olaz_api::JsonObject;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::link::lock;
use crate::rtp::FRAME_SAMPLES;
use crate::{
    CallAudio, CallCamera, CallEngine, CallHost, CallPhase, CallUpdate, EndReason, Signals,
    VideoFrame,
};

const SHORT: [u32; 2] = [100_000_001, 100_000_002];
const ACCOUNT: [&str; 2] = ["3000000000000000001", "3000000000000000002"];

fn session() -> String {
    "S3ss1on-".repeat(19)
}

// ---------------------------------------------------------------- relay

/// Takes hellos with the right session and passes packets between the two streams.
struct FakeRelay {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl FakeRelay {
    fn start() -> Self {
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
struct FakeServer {
    relay: SocketAddr,
    /// Goes to the callee with the call request instead of only the session.
    key: Option<String>,
    engines: [OnceLock<CallEngine>; 2],
    log: Mutex<Vec<(usize, i64, JsonObject)>>,
}

impl FakeServer {
    fn deliver(&self, to: usize, act: &str, call_id: &Value, params: &Value) {
        let data = json!({
            "callId": call_id, "uidFrom": SHORT[1 - to].to_string(), "uidN": ACCOUNT[1 - to],
            "uidTo": SHORT[to], "Dname": "Lan", "params": params.to_string()
        });
        if let Some(engine) = self.engines[to].get() {
            engine.handle_event(act, &json!(data.to_string()), Duration::ZERO);
        }
    }

    fn sent(&self, side: usize) -> Vec<i64> {
        lock(&self.log)
            .iter()
            .filter(|(s, ..)| *s == side)
            .map(|(_, c, _)| *c)
            .collect()
    }

    fn params(&self, side: usize, command: i64) -> JsonObject {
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

// ---------------------------------------------------------------- app

/// Hums into the microphone and remembers what the loudspeaker played last.
struct FakeApp {
    updates: UnboundedSender<CallPhase>,
    call_id: Mutex<u32>,
    audio_on: Arc<AtomicBool>,
    heard: Arc<Mutex<Vec<i16>>>,
    camera: Mutex<Option<Arc<CallCamera>>>,
    frames: Mutex<Vec<VideoFrame>>,
    no_devices: AtomicBool,
}

impl CallHost for FakeApp {
    fn changed(&self, update: CallUpdate) {
        *lock(&self.call_id) = update.call_id;
        let _ = self.updates.send(update.phase);
    }

    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        if self.no_devices.load(Ordering::Relaxed) {
            return Err("no devices".to_owned());
        }
        self.audio_on.store(true, Ordering::Relaxed);
        let (on, heard) = (Arc::clone(&self.audio_on), Arc::clone(&self.heard));
        std::thread::spawn(move || {
            let mut phase = 0.0f32;
            let mut out = [0; FRAME_SAMPLES];
            let mut next = std::time::Instant::now();
            while on.load(Ordering::Relaxed) {
                let hum: Vec<i16> = (0..FRAME_SAMPLES)
                    .map(|_| {
                        phase += 400.0 * std::f32::consts::TAU / 16_000.0;
                        #[expect(clippy::cast_possible_truncation, reason = "test")]
                        let sample = (phase.sin() * 8000.0) as i16;
                        sample
                    })
                    .collect();
                audio.capture(&hum);
                audio.playback(&mut out);
                *lock(&heard) = out.to_vec();
                next += Duration::from_millis(20);
                std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
            }
        });
        Ok(())
    }

    fn stop_audio(&self) {
        self.audio_on.store(false, Ordering::Relaxed);
    }

    fn start_camera(&self, camera: Arc<CallCamera>) -> Result<(), String> {
        *lock(&self.camera) = Some(camera);
        Ok(())
    }

    fn stop_camera(&self) {
        *lock(&self.camera) = None;
    }

    fn video_frame(&self, frame: VideoFrame) {
        lock(&self.frames).push(frame);
    }
}

struct Phone {
    engine: CallEngine,
    app: Arc<FakeApp>,
    updates: UnboundedReceiver<CallPhase>,
}

impl Phone {
    async fn next(&mut self) -> CallPhase {
        tokio::time::timeout(Duration::from_secs(90), self.updates.recv())
            .await
            .expect("the call is stuck")
            .unwrap()
    }

    /// Skips updates until `phase`.
    async fn until(&mut self, phase: CallPhase) {
        while self.next().await != phase {}
    }

    fn id(&self) -> u32 {
        *lock(&self.app.call_id)
    }

    /// Waits until the loudspeaker is loud, or quiet.
    async fn hears(&self, loud: bool) {
        eventually(|| {
            let peak = lock(&self.app.heard).iter().map(|s| s.unsigned_abs()).max();
            peak.is_some_and(|p| if loud { p > 3000 } else { p < 100 })
        })
        .await;
    }
}

#[track_caller]
fn eventually(mut check: impl FnMut() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        for _ in 0..500 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened, from {caller}");
    }
}

fn phones(relay: SocketAddr, key: Option<&str>) -> (Arc<FakeServer>, Phone, Phone) {
    let server = Arc::new(FakeServer {
        relay,
        key: key.map(str::to_owned),
        engines: Default::default(),
        log: Mutex::default(),
    });
    let phone = |side: usize| {
        let (updates, receiver) = unbounded_channel();
        let app = Arc::new(FakeApp {
            updates,
            call_id: Mutex::default(),
            audio_on: Arc::default(),
            heard: Arc::default(),
            camera: Mutex::default(),
            frames: Mutex::default(),
            no_devices: AtomicBool::new(false),
        });
        let engine = CallEngine::new(
            Arc::new(Side(Arc::clone(&server), side)),
            Arc::clone(&app) as Arc<dyn CallHost>,
            Handle::current(),
        );
        assert!(server.engines[side].set(engine.clone()).is_ok());
        Phone {
            engine,
            app,
            updates: receiver,
        }
    };
    let (a, b) = (phone(0), phone(1));
    (server, a, b)
}

/// A port nobody listens on.
fn dead_addr() -> SocketAddr {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

async fn connect(a: &mut Phone, b: &mut Phone, video: bool) {
    a.engine.start(ACCOUNT[1], video).unwrap();
    assert_eq!(a.next().await, CallPhase::Calling { video });
    assert_eq!(
        b.next().await,
        CallPhase::Incoming {
            video,
            name: "Lan".to_owned(),
            avatar: String::new()
        }
    );
    assert_eq!(a.next().await, CallPhase::Ringing);
    b.engine.answer(b.id(), true);
    a.until(CallPhase::Connected { video }).await;
    b.until(CallPhase::Connected { video }).await;
}

// ---------------------------------------------------------------- calls

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_call() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    connect(&mut a, &mut b, false).await;
    assert_eq!(a.engine.start("1", false), Err(crate::CallError::Busy));
    a.hears(true).await;
    b.hears(true).await;

    a.engine.set_muted(a.id(), true);
    b.until(CallPhase::PeerMuted(true)).await;
    b.hears(false).await;
    a.engine.set_muted(a.id(), false);
    b.hears(true).await;

    b.engine.hang_up(b.id());
    a.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
    b.until(CallPhase::Ended(EndReason::HungUp)).await;
    assert!(!a.app.audio_on.load(Ordering::Relaxed));
    assert!(!b.app.audio_on.load(Ordering::Relaxed));
    assert_eq!(server.sent(0)[..3], [401, 416, 408]);
    assert_eq!(server.sent(1)[..2], [407, 402]);
    eventually(|| server.sent(1).ends_with(&[409, 406])).await;
    let line = server.params(1, 406);
    assert_eq!(
        (&line["role"], &line["status"]),
        (&json!(false), &json!(50))
    );
    assert_eq!(line["partnerId"], ACCOUNT[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_call_with_the_servers_key() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, Some("the-media-key-the-server-gives-out"));
    connect(&mut a, &mut b, true).await;
    b.hears(true).await;
    let camera = lock(&a.app.camera).clone().unwrap();
    let mut frame = vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65];
    frame.extend([7; 20_000]);
    for i in 0..5 {
        camera.send(&frame, i * 40_000);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    eventually(|| lock(&b.app.frames).len() == 5).await;
    {
        let frames = lock(&b.app.frames);
        assert_eq!(frames.len(), 5);
        assert!(frames.iter().all(|f| f.key && !f.hevc && f.annexb == frame));
    }
    // B has sent no picture, so A asks for one.
    let own = lock(&b.app.camera).clone().unwrap();
    eventually(|| own.take_key_frame_wanted()).await;

    a.engine.set_camera(a.id(), false);
    b.until(CallPhase::PeerCamera(false)).await;
    assert!(lock(&a.app.camera).is_none());
    camera.send(&frame, 300_000);
    eventually(|| server.params(0, 12006)["isOnCam"] == 0).await;
    a.engine.hang_up(a.id());
    b.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
    assert_eq!(
        lock(&b.app.frames).len(),
        5,
        "nothing after the camera is off"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_call_becomes_a_video_call() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    connect(&mut a, &mut b, false).await;
    a.engine.set_camera(a.id(), true);
    a.until(CallPhase::Video).await;
    b.until(CallPhase::Video).await;
    b.until(CallPhase::PeerCamera(true)).await;
    // B agrees.
    eventually(|| server.sent(1).contains(&12056)).await;
    assert!(lock(&b.app.camera).is_none(), "but its camera stays off");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_outlives_its_relay() {
    let relay = FakeRelay::start();
    let (_server, mut a, mut b) = phones(relay.addr, None);
    connect(&mut a, &mut b, false).await;
    b.hears(true).await;
    // Long enough to find the direct path.
    tokio::time::sleep(Duration::from_millis(600)).await;
    drop(relay);
    tokio::time::sleep(Duration::from_millis(500)).await;
    lock(&b.app.heard).clear();
    b.hears(true).await;
    a.hears(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_any_relay_goes_direct() {
    let (_server, mut a, mut b) = phones(dead_addr(), None);
    a.engine.start(ACCOUNT[1], false).unwrap();
    b.next().await;
    b.engine.answer(b.id(), false);
    a.until(CallPhase::Connected { video: false }).await;
    b.until(CallPhase::Connected { video: false }).await;
    a.hears(true).await;
    b.hears(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refusing_and_giving_up() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    a.engine.start(ACCOUNT[1], false).unwrap();
    b.next().await;
    b.engine.hang_up(b.id());
    a.until(CallPhase::Ended(EndReason::Declined)).await;
    assert_eq!(b.next().await, CallPhase::Ended(EndReason::Declined));
    eventually(|| server.sent(1).ends_with(&[402, 406])).await;
    assert_eq!(server.params(1, 402)["status"], 3);
    assert_eq!(server.params(1, 406)["status"], 160);
    // The server repeats the request: it does not ring twice.
    server.deliver(1, "request", &json!(b.id()), &json!({}));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(b.updates.try_recv().is_err());

    a.engine.start(ACCOUNT[1], false).unwrap();
    b.next().await;
    a.engine.hang_up(a.id());
    b.until(CallPhase::Ended(EndReason::Missed)).await;
    a.until(CallPhase::Ended(EndReason::HungUp)).await;
    eventually(|| server.sent(0).ends_with(&[409, 405, 406])).await;
    assert_eq!(server.params(0, 406)["duration"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_devices_and_old_requests() {
    let (server, _a, mut b) = phones(dead_addr(), None);
    server.deliver(1, "request", &json!(5), &json!({}));
    b.next().await;
    server.deliver(1, "answer", &json!(5), &json!({"status": 0}));
    b.until(CallPhase::Ended(EndReason::AnsweredElsewhere))
        .await;

    let old = json!({"callId": 6, "uidFrom": "1"});
    b.engine
        .handle_event("request", &old, Duration::from_secs(61));
    server.deliver(1, "cancel", &json!(7), &json!({}));
    server.deliver(1, "request", &json!(7), &json!({}));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(b.updates.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_sound_devices_end_the_call_on_both_sides() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    b.app.no_devices.store(true, Ordering::Relaxed);
    a.engine.start(ACCOUNT[1], false).unwrap();
    b.next().await;
    b.engine.answer(b.id(), false);
    b.until(CallPhase::Ended(EndReason::Failed)).await;
    a.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
    eventually(|| server.sent(1).contains(&409)).await;
}

/// The clock runs by itself whenever everyone waits.
#[tokio::test(start_paused = true)]
async fn nobody_answers() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    a.engine.start(ACCOUNT[1], false).unwrap();
    b.until(CallPhase::Ended(EndReason::Missed)).await;
    a.until(CallPhase::Ended(EndReason::NoAnswer)).await;
    eventually(|| server.sent(0).ends_with(&[409, 405, 406])).await;
}

#[tokio::test(start_paused = true)]
async fn a_silent_peer_ends_the_call() {
    let relay = FakeRelay::start();
    let (server, mut a, _b) = phones(relay.addr, None);
    a.engine.start(ACCOUNT[1], false).unwrap();
    a.until(CallPhase::Ringing).await;
    // Someone answers and never sends anything.
    server.deliver(0, "answer", &json!(a.id()), &json!({"status": 0}));
    a.until(CallPhase::Ended(EndReason::ConnectionLost)).await;
}
