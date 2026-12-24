//! Whole calls between two engines on this machine, over [`crate::testing`].

mod group;

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::link::lock;
use crate::rtp::FRAME_SAMPLES;
use crate::testing::{ACCOUNT, FakeRelay, FakeServer};
use crate::{
    CallAudio, CallCamera, CallEngine, CallHost, CallPhase, CallUpdate, EndReason, GroupMember,
    Signals, VideoFrame,
};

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
    no_microphone: Arc<AtomicBool>,
    no_camera: AtomicBool,
    group: group::Seen,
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
        let no_microphone = Arc::clone(&self.no_microphone);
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
                if !no_microphone.load(Ordering::Relaxed) {
                    audio.capture(&hum);
                }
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
        if self.no_camera.load(Ordering::Relaxed) {
            // Finding out takes a while.
            std::thread::sleep(Duration::from_millis(400));
            return Err("no camera".to_owned());
        }
        *lock(&self.camera) = Some(camera);
        Ok(())
    }

    fn stop_camera(&self) {
        *lock(&self.camera) = None;
    }

    fn video_frame(&self, frame: VideoFrame) -> bool {
        lock(&self.frames).push(frame);
        true
    }

    fn group_calls(&self) -> bool {
        !self.group.off.load(Ordering::Relaxed)
    }

    fn members(&self, _call_id: u32, members: Vec<GroupMember>) {
        *lock(&self.group.members) = members;
    }

    fn speaking(&self, _call_id: u32, member: u32, on: bool) {
        lock(&self.group.speaking).insert(member, on);
    }

    fn member_frame(&self, member: u32, frame: VideoFrame) -> bool {
        lock(&self.group.frames).push((member, frame));
        true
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
    let server = FakeServer::new(relay, key);
    let [a, b] = [0, 1].map(|side| {
        let phone = phone(server.signals(side));
        server.connect(side, &phone.engine);
        phone
    });
    (server, a, b)
}

fn phone(signals: Arc<dyn Signals>) -> Phone {
    let (updates, receiver) = unbounded_channel();
    let app = Arc::new(FakeApp {
        updates,
        call_id: Mutex::default(),
        audio_on: Arc::default(),
        heard: Arc::default(),
        camera: Mutex::default(),
        frames: Mutex::default(),
        no_devices: AtomicBool::new(false),
        no_microphone: Arc::default(),
        no_camera: AtomicBool::new(false),
        group: group::Seen::default(),
    });
    let host = Arc::clone(&app) as Arc<dyn CallHost>;
    Phone {
        engine: CallEngine::new(signals, host, Handle::current()),
        app,
        updates: receiver,
    }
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
    // It is off until it runs.
    b.until(CallPhase::PeerCamera(false)).await;
    b.until(CallPhase::PeerCamera(true)).await;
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
    // Pictures say more than a camera state that came late or never.
    server.deliver(1, "onoff_camera", &json!(a.id()), &json!({"type": 0}));
    b.until(CallPhase::PeerCamera(false)).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    camera.send(&frame, 280_000);
    b.until(CallPhase::PeerCamera(true)).await;
    eventually(|| lock(&b.app.frames).len() == 6).await;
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
        6,
        "nothing after the camera is off"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_call_becomes_a_video_call() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    connect(&mut a, &mut b, false).await;
    a.engine.set_camera(a.id(), true);
    a.until(CallPhase::OwnCamera(true)).await;
    a.until(CallPhase::Video).await;
    b.until(CallPhase::Video).await;
    b.until(CallPhase::PeerCamera(true)).await;
    // B agrees.
    eventually(|| server.sent(1).contains(&12056)).await;
    assert_eq!(server.params(1, 12056)["status"], 1);
    assert!(lock(&b.app.camera).is_none(), "but its camera stays off");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_call_without_a_camera_says_so() {
    let relay = FakeRelay::start();
    let (server, mut a, mut b) = phones(relay.addr, None);
    b.app.no_camera.store(true, Ordering::Relaxed);
    connect(&mut a, &mut b, true).await;
    // Before the camera has been given up.
    a.until(CallPhase::PeerCamera(false)).await;
    assert_eq!(server.params(1, 12006)["isOnCam"], 0);
    b.until(CallPhase::OwnCamera(false)).await;
    // Never told to be on.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while let Ok(phase) = a.updates.try_recv() {
        assert_ne!(phase, CallPhase::PeerCamera(true));
    }
    // Hanging up does not wait to tell the peer, and leaves no camera behind.
    b.app.no_camera.store(false, Ordering::Relaxed);
    b.engine.set_camera(b.id(), true);
    b.engine.hang_up(b.id());
    a.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
    b.until(CallPhase::Ended(EndReason::HungUp)).await;
    assert!(lock(&b.app.camera).is_none());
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
    // Our own phone calls somebody.
    server.deliver(1, "ring_ring", &json!(8), &json!({}));
    server.deliver(1, "answer", &json!(8), &json!({"status": 0}));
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

#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_a_microphone_still_hears() {
    let relay = FakeRelay::start();
    let (_server, mut a, mut b) = phones(relay.addr, None);
    b.app.no_microphone.store(true, Ordering::Relaxed);
    connect(&mut a, &mut b, false).await;
    b.until(CallPhase::OwnMicrophone(false)).await;
    b.hears(true).await;
    a.hears(false).await;
    // One is plugged in.
    b.app.no_microphone.store(false, Ordering::Relaxed);
    b.until(CallPhase::OwnMicrophone(true)).await;
    a.hears(true).await;
    while let Ok(phase) = a.updates.try_recv() {
        assert!(!matches!(phase, CallPhase::OwnMicrophone(_)), "{phase:?}");
    }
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
