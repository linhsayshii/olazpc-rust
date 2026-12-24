//! One call at a time, from the first ring to the last packet.
//!
//! Every call is one task that owns its state. The app, the realtime events and the media threads
//! talk to it through one queue, so nothing about a call changes in two places at once.
//!
//! The order of the steps is ported from zalux-r `zalo-app/src/call_engine.rs` (GPL-3.0-only,
//! see NOTICE.md).
//!
//! Left out: joining a group call that already runs, sharing this screen, and refusing a second caller (it rings out).

mod group;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use olaz_api::{JsonObject, ZaloApi};
use olaz_net::Transport;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::audio::CallAudio;
use crate::event::{CallEvent, CallGrant, Offer, PeerMedia, describe_self, find, shape, text};
use crate::group::room::{GroupMember, Person};
use crate::h264::VideoFrame;
use crate::link::{Link, RelayError, lock};
use crate::media::{Media, VideoOut};
use crate::packet::Hello;
use crate::talk::{Flags, PeerNews, Talk};

const CODEC: &str = r#"[{"dynamicFptime":0,"frmPtime":20,"name":"opus/16000/1","payload":112}]"#;

/// How long a call rings: ours, and one that comes in.
const RING_OUT: Duration = Duration::from_secs(60);
const RING_IN: Duration = Duration::from_secs(45);
/// An older call request is a leftover from before the app was connected.
const MAX_OFFER_AGE: Duration = Duration::from_secs(60);
/// Nothing from the peer for this long ends the call; a little longer before the first packet.
const SILENCE: u32 = 12;
const FIRST_SILENCE: u32 = 16;
/// Without a sample from our microphone for this long there is none. A Bluetooth one takes a while
/// to start.
const NO_MICROPHONE: Duration = Duration::from_secs(3);
/// The relay takes no shorter session.
const MIN_SESSION: usize = 100;

mod command {
    pub const REQUEST_CALL: i64 = 401;
    pub const ANSWER: i64 = 402;
    pub const CANCEL: i64 = 405;
    pub const LOG_END: i64 = 406;
    pub const RINGING: i64 = 407;
    pub const ANSWER_ACK: i64 = 408;
    pub const END: i64 = 409;
    pub const REQUEST: i64 = 416;
    pub const STATE: i64 = 12006;
    pub const TO_VIDEO: i64 = 12056;
}

/// The server side of a call.
#[async_trait::async_trait]
pub trait Signals: Send + Sync + 'static {
    /// Sends call command `command` (see `olaz_api::build_call_signal`).
    async fn signal(&self, command: i64, params: JsonObject) -> Result<JsonObject, String>;
    /// This account's 32-bit id inside calls.
    async fn own_short_id(&self) -> Option<u32>;
}

#[async_trait::async_trait]
impl<T: Transport + 'static> Signals for ZaloApi<T> {
    async fn signal(&self, command: i64, params: JsonObject) -> Result<JsonObject, String> {
        self.send_call_signal(command, &params)
            .await
            .map_err(|e| e.display_without_url())
    }

    async fn own_short_id(&self) -> Option<u32> {
        self.own_call_id().await
    }
}

/// The app's side of a call. The methods are called from the call's own threads and must return
/// quickly; `video_frame` runs on the receiving thread.
pub trait CallHost: Send + Sync + 'static {
    fn changed(&self, update: CallUpdate);
    /// Connect the microphone and the loudspeaker until [`Self::stop_audio`].
    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String>;
    fn stop_audio(&self);
    /// Send the camera's H.264 frames to `camera` until [`Self::stop_camera`].
    fn start_camera(&self, _camera: Arc<CallCamera>) -> Result<(), String> {
        Err("no camera".to_owned())
    }
    fn stop_camera(&self) {}
    /// One encoded frame of the peer's video. `false` asks the peer for a key frame: the decoder
    /// lost the thread.
    fn video_frame(&self, _frame: VideoFrame) -> bool {
        true
    }

    /// Whether the app shows group calls. Without it they are left to another program: nothing
    /// rings here.
    fn group_calls(&self) -> bool {
        false
    }
    /// Everybody in a group call, whenever something about one of them changes. Comes before the
    /// call's first [`CallUpdate`].
    fn members(&self, _call_id: u32, _members: Vec<GroupMember>) {}
    /// A member of a group call starts or stops speaking.
    fn speaking(&self, _call_id: u32, _member: u32, _on: bool) {}
    /// [`Self::video_frame`] of a member of a group call.
    fn member_frame(&self, _member: u32, _frame: VideoFrame) -> bool {
        true
    }
}

/// Where the platform's camera and encoder deliver.
pub struct CallCamera {
    out: Arc<dyn VideoOut>,
    on: AtomicBool,
}

impl CallCamera {
    /// One H.264 frame in Annex-B, a key frame with its parameter sets. Dropped once the camera
    /// is off.
    pub fn send(&self, annexb: &[u8], capture_us: u64) {
        if self.on.load(Ordering::Relaxed) {
            self.out.send_video(annexb, capture_us);
        }
    }

    /// The peer lost video: make the next frame a key frame. True once per request.
    pub fn take_key_frame_wanted(&self) -> bool {
        self.out.take_key_frame_wanted()
    }

    /// Bits a second the encoder should aim for. Follows the line, so ask before every frame.
    pub fn bit_rate(&self) -> u32 {
        self.out.video_bit_rate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallUpdate {
    pub call_id: u32,
    /// Account id of the other side; `g` and the conversation's id in a group call.
    pub peer_id: String,
    pub phase: CallPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallPhase {
    Incoming {
        video: bool,
        name: String,
        avatar: String,
    },
    Calling {
        video: bool,
    },
    /// The peer's phone rings.
    Ringing,
    Connecting,
    Connected {
        video: bool,
    },
    /// Either side turned a voice call into a video call.
    Video,
    /// Our camera runs, or it stopped or could not start.
    OwnCamera(bool),
    /// Our microphone delivers sound. Said only when it does not, and when it does again.
    OwnMicrophone(bool),
    PeerMuted(bool),
    PeerCamera(bool),
    Ended(EndReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    HungUp,
    PeerHungUp,
    /// We refused, or the peer did.
    Declined,
    Busy,
    NoAnswer,
    /// Taken or refused on another device of this account.
    AnsweredElsewhere,
    Missed,
    ConnectionLost,
    Failed,
}

impl CallPhase {
    /// The line under the peer's name. `None` once connected: the app shows the time there.
    pub fn text(&self) -> Option<&'static str> {
        Some(match self {
            Self::Incoming { video: true, .. } => "Cuộc gọi video đến",
            Self::Incoming { video: false, .. } => "Cuộc gọi thoại đến",
            Self::Calling { .. } => "Đang gọi…",
            Self::Ringing => "Đang đổ chuông…",
            Self::Connecting => "Đang kết nối…",
            Self::Ended(reason) => reason.text(),
            Self::Connected { .. }
            | Self::Video
            | Self::OwnCamera(_)
            | Self::OwnMicrophone(_)
            | Self::PeerMuted(_)
            | Self::PeerCamera(_) => return None,
        })
    }
}

impl EndReason {
    pub fn text(self) -> &'static str {
        match self {
            Self::HungUp | Self::PeerHungUp => "Cuộc gọi đã kết thúc",
            Self::Declined => "Cuộc gọi bị từ chối",
            Self::Busy => "Người nhận đang bận",
            Self::NoAnswer => "Không có người trả lời",
            Self::AnsweredElsewhere => "Đã xử lý trên thiết bị khác",
            Self::Missed => "Cuộc gọi nhỡ",
            Self::ConnectionLost => "Mất kết nối",
            Self::Failed => "Không thực hiện được cuộc gọi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    #[error("another call is going on")]
    Busy,
}

#[derive(Debug)]
enum Input {
    Answer { camera: bool },
    HangUp,
    Mute(bool),
    Camera(bool),
    Event(CallEvent),
    Peer(PeerNews),
    Add(Vec<Person>),
}

struct Current {
    call_id: u32,
    input: UnboundedSender<Input>,
}

#[derive(Default)]
struct Line {
    current: Option<Current>,
    /// The last calls that ended; a late event about one must not ring again.
    ended: VecDeque<(u32, Instant)>,
}

impl Line {
    fn end(&mut self, call_id: u32) {
        self.ended.truncate(15);
        self.ended.push_front((call_id, Instant::now()));
    }

    fn has_ended(&self, call_id: u32) -> bool {
        self.ended.iter().any(|(id, _)| *id == call_id)
    }
}

struct Shared {
    signals: Arc<dyn Signals>,
    host: Arc<dyn CallHost>,
    line: Mutex<Line>,
}

/// Places, takes and ends calls. Methods return at once; the host hears about the rest.
#[derive(Clone)]
pub struct CallEngine {
    shared: Arc<Shared>,
    runtime: Handle,
}

impl CallEngine {
    pub fn new(signals: Arc<dyn Signals>, host: Arc<dyn CallHost>, runtime: Handle) -> Self {
        Self {
            shared: Arc::new(Shared {
                signals,
                host,
                line: Mutex::default(),
            }),
            runtime,
        }
    }

    /// Calls `peer_id`. Returns the new call's id.
    pub fn start(&self, peer_id: &str, video: bool) -> Result<u32, CallError> {
        let call_id = new_call_id();
        let peer_id = peer_id.to_owned();
        self.run(call_id, peer_id, move |call, inbox| async move {
            call.place(inbox, video).await
        })?;
        Ok(call_id)
    }

    /// Takes the ringing call.
    pub fn answer(&self, call_id: u32, camera: bool) {
        self.send(call_id, Input::Answer { camera });
    }

    /// Ends, cancels or refuses the call.
    pub fn hang_up(&self, call_id: u32) {
        self.send(call_id, Input::HangUp);
    }

    pub fn set_muted(&self, call_id: u32, muted: bool) {
        self.send(call_id, Input::Mute(muted));
    }

    pub fn set_camera(&self, call_id: u32, on: bool) {
        self.send(call_id, Input::Camera(on));
    }

    /// A `voip` event from the realtime connection (`CoreHost::voip_control`). `age` is how long
    /// ago the server sent it.
    pub fn handle_event(&self, act: &str, raw_data: &Value, age: Duration) {
        tracing::info!(act, fields = shape(raw_data), "call event");
        let Some(event) = CallEvent::new(act, raw_data) else {
            return;
        };
        let call_id = event.call_id;
        if event.is_group() && !self.shared.host.group_calls() {
            return;
        }
        if self.is_current(call_id) {
            self.send(call_id, Input::Event(event));
            return;
        }
        if event.is_group() {
            self.handle_group_event(event, age);
            return;
        }
        {
            let mut line = lock(&self.shared.line);
            if event.is_end() {
                line.end(call_id);
            }
            // While one call goes on no other rings; its caller hears it ring out.
            // Only a request comes from a caller. A `ring_ring` says that a phone rings which this
            // account called, from another device when the call is not known here.
            if event.act != "request" || age > MAX_OFFER_AGE || line.has_ended(call_id) {
                return;
            }
        }
        let mut offer = Offer::default();
        offer.merge(&event);
        let peer_id = offer.peer_id.clone();
        // Refused only when another call began this instant.
        let _ = self.run(call_id, peer_id, move |call, inbox| async move {
            call.ring(inbox, offer).await
        });
    }

    fn is_current(&self, call_id: u32) -> bool {
        lock(&self.shared.line)
            .current
            .as_ref()
            .is_some_and(|c| c.call_id == call_id)
    }

    fn send(&self, call_id: u32, input: Input) {
        if let Some(current) = lock(&self.shared.line)
            .current
            .as_ref()
            .filter(|c| c.call_id == call_id)
        {
            // Refused once the call is over.
            let _ = current.input.send(input);
        }
    }

    fn run<F>(
        &self,
        call_id: u32,
        peer_id: String,
        steps: impl FnOnce(Arc<Call>, Inbox) -> F + Send + 'static,
    ) -> Result<(), CallError>
    where
        F: Future<Output = EndReason> + Send + 'static,
    {
        let (input, receiver) = unbounded_channel();
        let mut line = lock(&self.shared.line);
        if line.current.is_some() {
            return Err(CallError::Busy);
        }
        line.current = Some(Current {
            call_id,
            input: input.clone(),
        });
        drop(line);

        let (outbox, mut queued) = unbounded_channel::<(i64, JsonObject)>();
        let shared = Arc::clone(&self.shared);
        let signals = Arc::clone(&shared.signals);
        // Signals nobody waits for, in order. Goes on after the call until the last one is out.
        self.runtime.spawn(async move {
            while let Some((command, params)) = queued.recv().await {
                match signals.signal(command, params).await {
                    Ok(reply) if command == command::TO_VIDEO => {
                        let reply = Value::Object(reply);
                        // An empty text means "this version cannot" on a phone.
                        let says_why = find(&reply, &["msg"], &text).is_some_and(|t| !t.is_empty());
                        tracing::info!(says_why, fields = shape(&reply), "answer to video");
                    }
                    Ok(_) => {}
                    Err(error) => tracing::warn!(command, error, "call signal failed"),
                }
            }
        });
        let call = Arc::new(Call {
            id: call_id,
            peer_id,
            shared: Arc::clone(&shared),
            outbox,
            input,
        });
        let inbox = Inbox {
            receiver,
            waiting: VecDeque::new(),
        };
        self.runtime.spawn(async move {
            // Its own task, so that a crash in it still frees the line and the devices.
            let done = tokio::spawn(steps(Arc::clone(&call), inbox)).await;
            let reason = done.unwrap_or_else(|_| {
                shared.host.stop_camera();
                shared.host.stop_audio();
                EndReason::Failed
            });
            {
                let mut line = lock(&shared.line);
                line.current = None;
                line.end(call_id);
            }
            tracing::info!(call_id, ?reason, "call ended");
            call.update(CallPhase::Ended(reason));
        });
        Ok(())
    }
}

/// What the app and the server send to the running call.
struct Inbox {
    receiver: UnboundedReceiver<Input>,
    /// Arrived while the call was busy with something else.
    waiting: VecDeque<Input>,
}

impl Inbox {
    async fn next(&mut self) -> Input {
        if let Some(input) = self.waiting.pop_front() {
            return input;
        }
        // The call itself holds a sender, so the queue never closes.
        self.receiver.recv().await.unwrap_or(Input::HangUp)
    }

    /// Runs `work` to its end unless the call ends first. Anything else that arrives is kept.
    async fn during<T>(&mut self, work: impl Future<Output = T>) -> Result<T, Stop> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return Ok(done),
                input = self.receiver.recv() => match input {
                    None | Some(Input::HangUp) => return Err(Stop::HungUp),
                    Some(Input::Event(e)) if e.is_end() => return Err(Stop::Over(end_reason(&e))),
                    Some(other) => self.waiting.push_back(other),
                },
            }
        }
    }
}

/// Why a call stops before it connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    HungUp,
    Failed,
    /// Both the server and the peer know.
    Over(EndReason),
}

fn end_reason(event: &CallEvent) -> EndReason {
    match event.act.as_str() {
        "reject" => EndReason::Declined,
        "busy" => EndReason::Busy,
        _ => EndReason::PeerHungUp,
    }
}

fn unix_time() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn new_call_id() -> u32 {
    1_000_000_000 + (unix_time().as_millis() % 1_000_000_000) as u32
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

struct Call {
    id: u32,
    peer_id: String,
    shared: Arc<Shared>,
    outbox: UnboundedSender<(i64, JsonObject)>,
    input: UnboundedSender<Input>,
}

/// Both sides' ids inside the call, and what the hellos to the relay need.
#[derive(Clone)]
struct Party {
    own: u32,
    peer: u32,
    call_id: u32,
    session: String,
    caller: bool,
}

impl Party {
    fn hello(&self, swapped: bool, mode: u8, role: u8) -> Hello<'_> {
        let (own_id, peer_id) = if swapped {
            (self.peer, self.own)
        } else {
            (self.own, self.peer)
        };
        Hello {
            own_id,
            peer_id,
            call_id: self.call_id,
            session: &self.session,
            mode,
            role,
        }
    }

    /// Every form a relay may accept: some versions open the stream under the other side's id.
    fn all_hellos(&self) -> [Hello<'_>; 4] {
        [(false, 2), (true, 2), (false, 1), (true, 1)]
            .map(|(swapped, mode)| self.hello(swapped, mode, 0x0b))
    }
}

/// Runs a blocking step with the link and gives the link back.
async fn with_link<T: Send + 'static>(
    mut link: Link,
    step: impl FnOnce(&mut Link) -> T + Send + 'static,
) -> Result<(Link, T), Stop> {
    tokio::task::spawn_blocking(move || {
        let out = step(&mut link);
        (link, out)
    })
    .await
    .map_err(|_| Stop::Failed)
}

impl Call {
    fn update(&self, phase: CallPhase) {
        self.shared.host.changed(CallUpdate {
            call_id: self.id,
            peer_id: self.peer_id.clone(),
            phase,
        });
    }

    fn queue(&self, command: i64, params: Value) {
        // Fails only while the runtime shuts down.
        let _ = self.outbox.send((command, object(params)));
    }

    async fn signal(&self, command: i64, params: Value) -> Result<JsonObject, Stop> {
        let reply = self
            .shared
            .signals
            .signal(command, object(params))
            .await
            .map_err(|error| {
                tracing::warn!(command, error, "call signal failed");
                Stop::Failed
            })?;
        match olaz_json::int64(reply.get("error_code")) {
            None | Some(0) => Ok(reply),
            Some(code) => {
                tracing::warn!(command, code, "call signal refused");
                Err(Stop::Failed)
            }
        }
    }

    /// Tells the server that we ended the call, after `talked`.
    fn send_end(&self, talked: Duration, caller: bool) {
        self.queue(
            command::END,
            json!({"toId": self.peer_id, "callId": self.id}),
        );
        if talked.is_zero() && caller {
            self.queue(
                command::CANCEL,
                json!({"toId": self.peer_id, "callId": self.id, "callType": 1}),
            );
        }
        self.log_end(50, talked, caller);
    }

    /// From this the server makes the call's line in the conversation.
    fn log_end(&self, status: u32, talked: Duration, caller: bool) {
        self.queue(
            command::LOG_END,
            json!({
                "callId": self.id, "partnerId": self.peer_id, "status": status, "data": "{}",
                "duration": talked.as_secs(), "role": caller
            }),
        );
    }

    fn stopped(&self, stop: Stop, caller: bool) -> EndReason {
        match stop {
            Stop::Over(reason) => reason,
            Stop::HungUp | Stop::Failed => {
                self.send_end(Duration::ZERO, caller);
                if stop == Stop::HungUp {
                    EndReason::HungUp
                } else {
                    EndReason::Failed
                }
            }
        }
    }

    // ------------------------------------------------------------ calling

    async fn place(self: Arc<Self>, mut inbox: Inbox, video: bool) -> EndReason {
        self.update(CallPhase::Calling { video });
        match self.connect_out(&mut inbox, video).await {
            Ok((party, link, keys)) => self.talk(inbox, party, link, keys, video, video).await,
            Err(stop) => self.stopped(stop, true),
        }
    }

    /// Everything up to the first media packet.
    async fn connect_out(
        &self,
        inbox: &mut Inbox,
        video: bool,
    ) -> Result<(Party, Link, Vec<String>), Stop> {
        let request = self.signal(
            command::REQUEST_CALL,
            json!({
                "calleeId": self.peer_id, "callId": self.id, "codec": "[]",
                "type": if video { 3 } else { 1 }
            }),
        );
        let reply = inbox.during(request).await??;
        let Some(grant) = CallGrant::parse(&reply) else {
            tracing::warn!(call_id = self.id, "the call grant has no session or relay");
            return Err(Stop::Failed);
        };
        let party = Party {
            own: grant.own_short,
            peer: grant.peer_short,
            call_id: self.id,
            session: grant.media.session.clone(),
            caller: true,
        };
        let mode = if video { 2 } else { 1 };

        let link = Link::new(self.id, true).map_err(|_| Stop::Failed)?;
        let (p, relays) = (party.clone(), grant.media.relays.clone());
        let open = with_link(link, move |link| {
            let mut result = link.open(&relays, &[p.hello(false, mode, 0x0b)], relay_ms(3000));
            if result.is_err() && mode != 2 {
                result = link.open(&relays, &[p.hello(false, 2, 0x0b)], relay_ms(3000));
            }
            result
        });
        let (link, opened) = inbox.during(open).await??;
        self.log_relay(&opened);

        let relay = link.relay.map_or(grant.media.relays[0], |r| r.addr);
        let about = self.about_self(&link, relay, video)?;
        let request = self.signal(
            command::REQUEST,
            json!({
                "calleeId": self.peer_id, "callId": self.id, "codec": CODEC,
                "rtpAddress": relay.to_string(), "rtcpAddress": relay.to_string(),
                "session": party.session, "extendData": about
            }),
        );
        inbox.during(request).await??;

        let peer = self.wait_for_answer(inbox).await?;
        self.update(CallPhase::Connecting);
        self.queue(
            command::ANSWER_ACK,
            json!({"calleeId": self.peer_id, "callId": self.id}),
        );
        let p = party.clone();
        let answer = peer.clone();
        let mut pool = answer.relays.clone();
        pool.extend(
            grant
                .media
                .relays
                .iter()
                .filter(|r| !answer.relays.contains(r)),
        );
        let join = with_link(link, move |link| {
            link.add_candidates(answer.direct);
            // The callee chose another relay: meet it there.
            if let Some(first) = answer.relays.first()
                && link.relay.is_none_or(|r| r.addr != *first)
            {
                let target = &answer.relays[..1];
                let moved = link
                    .open(target, &[p.hello(false, mode, 0x0b)], relay_ms(4000))
                    .or_else(|_| link.open(target, &p.all_hellos(), relay_ms(3000)))
                    .or_else(|e| {
                        if answer.relays.len() < 2 {
                            return Err(e);
                        }
                        link.open(&answer.relays, &p.all_hellos(), relay_ms(4000))
                    });
                if moved.is_ok() {
                    return true;
                }
            }
            // One more try everywhere, unless the callee's relay just failed and a direct path
            // may still work.
            let direct_only = !answer.relays.is_empty() && link.has_candidates();
            link.relay.is_some()
                || direct_only
                || link.open(&pool, &p.all_hellos(), relay_ms(5000)).is_ok()
                || link.has_candidates()
        });
        let (link, reachable) = inbox.during(join).await??;
        if !reachable {
            return Err(Stop::Failed);
        }
        // Best first: what the callee named, then what the server named.
        let keys = [
            peer.key,
            Some(peer.session).filter(|s| *s != party.session),
            grant.media.key,
        ];
        Ok((party, link, keys.into_iter().flatten().collect()))
    }

    async fn wait_for_answer(&self, inbox: &mut Inbox) -> Result<PeerMedia, Stop> {
        let deadline = tokio::time::Instant::now() + RING_OUT;
        let mut key = None;
        loop {
            let Ok(input) = tokio::time::timeout_at(deadline, inbox.next()).await else {
                self.send_end(Duration::ZERO, true);
                return Err(Stop::Over(EndReason::NoAnswer));
            };
            let event = match input {
                Input::HangUp => return Err(Stop::HungUp),
                Input::Event(event) => event,
                _ => continue,
            };
            if event.is_end() {
                return Err(Stop::Over(end_reason(&event)));
            }
            key = event.key().or(key);
            if event.act == "answer" {
                let refused = match event.number(&["status"]) {
                    None | Some(0) => None,
                    Some(3) => Some(EndReason::Declined),
                    Some(_) => Some(EndReason::Busy),
                };
                if let Some(reason) = refused {
                    return Err(Stop::Over(reason));
                }
                return Ok(PeerMedia {
                    relays: event.relays(),
                    direct: event.direct(),
                    session: event.session().unwrap_or_default(),
                    key,
                });
            }
            if event.is_ring() {
                self.update(CallPhase::Ringing);
            }
        }
    }

    // ------------------------------------------------------------ being called

    async fn ring(self: Arc<Self>, mut inbox: Inbox, mut offer: Offer) -> EndReason {
        self.queue(
            command::RINGING,
            json!({"callerId": self.peer_id, "callId": self.id}),
        );
        self.update(CallPhase::Incoming {
            video: offer.video,
            name: offer.name.clone(),
            avatar: offer.avatar.clone(),
        });
        let deadline = tokio::time::Instant::now() + RING_IN;
        let camera = loop {
            let Ok(input) = tokio::time::timeout_at(deadline, inbox.next()).await else {
                return EndReason::Missed;
            };
            match input {
                Input::Answer { camera } => break camera,
                Input::HangUp => {
                    self.queue(
                        command::ANSWER,
                        json!({
                            "callerId": self.peer_id, "callId": self.id, "status": 3,
                            "codec": CODEC, "rtpAddress": "", "rtcpAddress": "",
                            "session": offer.media.session
                        }),
                    );
                    self.log_end(160, Duration::ZERO, false);
                    return EndReason::Declined;
                }
                Input::Event(event) if event.is_ring() => offer.merge(&event),
                Input::Event(event) if event.is_end() => return EndReason::Missed,
                Input::Event(event) if event.act == "answer" => {
                    return EndReason::AnsweredElsewhere;
                }
                _ => {}
            }
        };
        self.update(CallPhase::Connecting);
        let video = offer.video;
        match self.connect_in(&mut inbox, offer).await {
            Ok((party, link, keys)) => {
                self.talk(inbox, party, link, keys, video, video && camera)
                    .await
            }
            Err(stop) => self.stopped(stop, false),
        }
    }

    async fn connect_in(
        &self,
        inbox: &mut Inbox,
        offer: Offer,
    ) -> Result<(Party, Link, Vec<String>), Stop> {
        let mut own = offer.own_short;
        if own == 0 {
            let id = inbox.during(self.shared.signals.own_short_id()).await?;
            own = id.unwrap_or_default();
        }
        let media = offer.media;
        if media.session.len() < MIN_SESSION || own == 0 || offer.peer_short == 0 {
            tracing::warn!(call_id = self.id, ?media, "the call request is incomplete");
            return Err(Stop::Failed);
        }
        let Some(&first) = media.relays.first() else {
            return Err(Stop::Failed);
        };
        let party = Party {
            own,
            peer: offer.peer_short,
            call_id: self.id,
            session: media.session,
            caller: false,
        };
        let link = Link::new(self.id, false).map_err(|_| Stop::Failed)?;
        let p = party.clone();
        let open = with_link(link, move |link| {
            link.add_candidates(media.direct);
            link.open(&[first], &[p.hello(false, 2, 0x0c)], relay_ms(2500))
                .or_else(|_| link.open(&[first], &p.all_hellos(), relay_ms(1800)))
                .or_else(|e| {
                    if media.relays.len() < 2 {
                        return Err(e);
                    }
                    link.open(&media.relays, &p.all_hellos(), relay_ms(2500))
                })
        });
        let (link, opened) = inbox.during(open).await??;
        self.log_relay(&opened);
        if opened.is_err() && !link.has_candidates() {
            return Err(Stop::Failed);
        }

        let relay = link.relay.map_or(first, |r| r.addr);
        let about = self.about_self(&link, relay, offer.video)?;
        let receiver = party.peer.to_string();
        let answer = self.signal(
            command::ANSWER,
            json!({
                "callerId": self.peer_id, "callId": self.id, "status": 0, "codec": CODEC,
                "rtpAddress": relay.to_string(), "rtcpAddress": relay.to_string(),
                "session": party.session, "extendData": about,
                "answerExtra": {
                    "id": self.id, "sessId": party.session, "session": party.session,
                    "reveiverId": receiver, "receiverId": receiver,
                    "rtpSerIp": relay.to_string(), "rtpIP": relay.to_string(),
                    "protocol": 3, "platform": 1, "minBitratePC": 150, "maxBitratePC": 800
                }
            }),
        );
        inbox.during(answer).await??;
        Ok((party, link, media.key.into_iter().collect()))
    }

    fn log_relay(&self, opened: &Result<(), RelayError>) {
        match opened {
            Ok(()) => tracing::info!(call_id = self.id, "call relay open"),
            Err(error) => tracing::warn!(call_id = self.id, %error, "call relay not open"),
        }
    }

    fn about_self(&self, link: &Link, relay: SocketAddr, video: bool) -> Result<String, Stop> {
        let local = link.local_addr(relay).map_err(|error| {
            tracing::warn!(call_id = self.id, %error, "no network for the call");
            Stop::Failed
        })?;
        Ok(describe_self(relay, local, link.public, video))
    }

    // ------------------------------------------------------------ talking

    async fn talk(
        self: Arc<Self>,
        inbox: Inbox,
        party: Party,
        link: Link,
        keys: Vec<String>,
        video: bool,
        camera: bool,
    ) -> EndReason {
        let caller = party.caller;
        // Our stream on the relay carries the id it was opened with.
        let relay_ssrc = match link.relay {
            Some(relay) if caller => relay.own_id,
            _ => party.own,
        };
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let Some(media) = Media::new(
            link,
            party.own,
            party.peer,
            relay_ssrc,
            &keys,
            &party.session,
        ) else {
            return self.stopped(Stop::Failed, caller);
        };
        let flags = Flags::default();
        flags.video.store(video, Ordering::Relaxed);
        flags.peer_camera.store(video, Ordering::Relaxed);
        let (input, host) = (self.input.clone(), Arc::clone(&self.shared.host));
        let talk = Talk::start(
            media,
            party.session,
            flags,
            move |news| {
                let _ = input.send(Input::Peer(news));
            },
            move |frame| host.video_frame(frame),
        );
        let talk = match talk {
            Ok(talk) => talk,
            Err(error) => {
                tracing::error!(error, "the call could not start");
                return self.stopped(Stop::Failed, caller);
            }
        };
        let started = Instant::now();
        let (host, audio) = (Arc::clone(&self.shared.host), Arc::clone(&talk.audio));
        // Opening the devices can take a while.
        let opened = tokio::task::spawn_blocking(move || host.start_audio(audio)).await;
        let mut talking = Talking {
            call: Arc::clone(&self),
            camera: OwnCamera::new(&self, Arc::clone(&talk.media) as Arc<dyn VideoOut>),
            talk,
            voice: !video,
            asks: 0,
            agreed: false,
        };
        let end = match opened {
            Ok(Ok(())) => {
                self.update(CallPhase::Connected { video });
                talking.run(inbox, video, camera).await
            }
            failure => {
                tracing::warn!(?failure, "no sound devices for the call");
                End::Ours(EndReason::Failed)
            }
        };
        talking.camera.stop();
        let Talking { talk, camera, .. } = talking;
        talk.media.log_totals(self.id);
        let host = Arc::clone(&self.shared.host);
        let _ = tokio::task::spawn_blocking(move || {
            talk.media.send_end();
            // First, or a late frame starts a decoder that nobody stops.
            talk.stop();
            host.stop_audio();
        })
        .await;
        let reason = match end {
            End::Theirs => EndReason::PeerHungUp,
            End::Ours(reason) => {
                self.send_end(started.elapsed(), caller);
                reason
            }
        };
        camera.close().await;
        reason
    }
}

/// How long a relay may take to open. The tests' relay is on this machine.
const fn relay_ms(n: u64) -> Duration {
    Duration::from_millis(if cfg!(test) { n / 6 } else { n })
}

enum End {
    /// The server already knows.
    Theirs,
    Ours(EndReason),
}

/// A connected call.
struct Talking {
    call: Arc<Call>,
    talk: Talk,
    camera: OwnCamera,
    /// Began as a voice call.
    voice: bool,
    /// How often we asked for video.
    asks: u32,
    agreed: bool,
}

/// A camera on its way. Its `on` says whether it is still wanted.
struct Opening {
    camera: Arc<CallCamera>,
    done: JoinHandle<Result<(), String>>,
}

/// Our camera in one call.
struct OwnCamera {
    call: Arc<Call>,
    out: Arc<dyn VideoOut>,
    running: Option<Arc<CallCamera>>,
    opening: Option<Opening>,
}

impl OwnCamera {
    fn new(call: &Arc<Call>, out: Arc<dyn VideoOut>) -> Self {
        Self {
            call: Arc::clone(call),
            out,
            running: None,
            opening: None,
        }
    }

    fn is_on(&self) -> bool {
        self.running.is_some()
    }

    /// Opens the camera beside the call: it can take seconds.
    fn open(&mut self) {
        let camera = Arc::new(CallCamera {
            out: Arc::clone(&self.out),
            on: AtomicBool::new(true),
        });
        let (host, handed) = (Arc::clone(&self.call.shared.host), Arc::clone(&camera));
        let done = tokio::task::spawn_blocking(move || host.start_camera(handed));
        self.opening = Some(Opening { camera, done });
    }

    /// Whether the camera opened, once that is known. Then call [`Self::opened`].
    async fn opening(&mut self) -> bool {
        let Some(opening) = &mut self.opening else {
            return std::future::pending().await;
        };
        match (&mut opening.done).await {
            Ok(Ok(())) => true,
            failure => {
                tracing::warn!(?failure, "no camera for the call");
                false
            }
        }
    }

    fn opened(&mut self, ok: bool) {
        let Some(Opening { camera, .. }) = self.opening.take() else {
            return;
        };
        if ok && camera.on.load(Ordering::Relaxed) {
            self.running = Some(camera);
        } else if ok {
            self.call.shared.host.stop_camera();
        }
        self.call.update(CallPhase::OwnCamera(self.is_on()));
    }

    fn stop(&mut self) {
        if let Some(camera) = self.running.take() {
            camera.on.store(false, Ordering::Relaxed);
            self.call.shared.host.stop_camera();
            self.call.update(CallPhase::OwnCamera(false));
        }
    }

    /// True when this switched a running camera off.
    fn set(&mut self, on: bool) -> bool {
        if let Some(opening) = &self.opening {
            opening.camera.on.store(on, Ordering::Relaxed);
        } else if on && !self.is_on() {
            self.open();
        } else if !on && self.is_on() {
            self.stop();
            return true;
        }
        false
    }

    /// Once the call is over: the next call must find the camera free.
    async fn close(self) {
        if let Some(opening) = self.opening
            && matches!(opening.done.await, Ok(Ok(())))
        {
            self.call.shared.host.stop_camera();
        }
    }
}

/// Notices that there is no microphone, or that it went away: the person must know that nobody
/// hears them.
struct OwnMicrophone {
    heard: Instant,
    works: bool,
}

impl OwnMicrophone {
    fn new() -> Self {
        Self {
            heard: Instant::now(),
            works: true,
        }
    }

    /// To be called at least once a second.
    fn check(&mut self, call: &Call, audio: &CallAudio) {
        if audio.microphone_delivered() {
            self.heard = Instant::now();
        }
        let works = self.heard.elapsed() < NO_MICROPHONE;
        if works != self.works {
            self.works = works;
            tracing::info!(works, "call microphone");
            call.update(CallPhase::OwnMicrophone(works));
        }
    }
}

impl Talking {
    async fn run(&mut self, mut inbox: Inbox, video: bool, camera: bool) -> End {
        if video {
            if camera {
                self.camera.open();
            }
            // Off until the camera runs: a phone that waits for pictures that do not come takes
            // it for a bad network.
            self.send_camera_state();
        }
        let mut second = tokio::time::interval(Duration::from_secs(1));
        // Ticks made up at once would read as silence.
        second.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (mut heard, mut silent, mut seconds) = (0, 0, 0u32);
        let mut microphone = OwnMicrophone::new();
        loop {
            tokio::select! {
                _ = second.tick() => {
                    seconds += 1;
                    microphone.check(&self.call, &self.talk.audio);
                    if seconds.is_multiple_of(10) {
                        self.talk.media.log_totals(self.call.id);
                    }
                    let now = self.talk.media.link.heard_from_peer();
                    silent = if now == heard { silent + 1 } else { 0 };
                    heard = now;
                    if silent > if heard == 0 { FIRST_SILENCE } else { SILENCE } {
                        return End::Ours(EndReason::ConnectionLost);
                    }
                }
                input = inbox.next() => match input {
                    Input::HangUp => return End::Ours(EndReason::HungUp),
                    Input::Peer(PeerNews::Ended) => return End::Ours(EndReason::PeerHungUp),
                    Input::Peer(PeerNews::Camera(on)) => self.set_peer_camera(on),
                    Input::Mute(muted) => {
                        self.talk.audio.set_muted(muted);
                        // Zalo named it the wrong way round: 1 is muted.
                        self.send_state(-1, i8::from(muted));
                    }
                    Input::Camera(on) => self.set_camera(on),
                    Input::Answer { .. } | Input::Add(_) => {}
                    Input::Event(event) if event.is_end() => return End::Theirs,
                    Input::Event(event) => self.handle(&event),
                },
                ok = self.camera.opening() => self.camera_opened(ok),
            }
        }
    }

    /// Like ZaloCall, names only what changed; -1 leaves the other as it is.
    fn send_state(&self, camera: i8, microphone: i8) {
        self.call.queue(
            command::STATE,
            json!({
                "calleeId": self.call.peer_id, "callId": self.call.id,
                "isOnCam": camera, "isOnMic": microphone, "data": ""
            }),
        );
    }

    fn send_camera_state(&self) {
        self.send_state(i8::from(self.camera.is_on()), -1);
    }

    /// Tells the peer on both ways whether our camera runs.
    fn tell_camera(&self) {
        self.talk.media.link.forward_camera(self.camera.is_on());
        self.send_camera_state();
    }

    fn camera_opened(&mut self, ok: bool) {
        self.camera.opened(ok);
        let on = self.camera.is_on();
        self.talk.flags.own_camera.store(on, Ordering::Relaxed);
        if on && self.voice && !self.talk.flags.peer_camera.load(Ordering::Relaxed) {
            self.asks += 1;
            self.request_video(self.asks.is_multiple_of(2));
            self.show_video();
        }
        self.tell_camera();
    }

    fn set_camera(&mut self, on: bool) {
        if self.camera.set(on) {
            self.talk.flags.own_camera.store(false, Ordering::Relaxed);
            self.tell_camera();
        }
    }

    /// Asks for a video call, or agrees when the peer asked. Trial: phones ask with 0, we always
    /// sent 1, so switching the camera on again asks the other way.
    fn request_video(&self, agree: bool) {
        let status = u8::from(agree);
        tracing::info!(status, "to video");
        self.call.queue(
            command::TO_VIDEO,
            json!({"calleeId": self.call.peer_id, "callId": self.call.id, "status": status}),
        );
    }

    fn show_video(&self) {
        if !self.talk.flags.video.swap(true, Ordering::Relaxed) {
            self.call.update(CallPhase::Video);
        }
        self.talk.media.request_key_frame();
    }

    fn set_peer_camera(&self, on: bool) {
        self.talk.flags.peer_camera.store(on, Ordering::Relaxed);
        if on {
            self.show_video();
        }
        self.call.update(CallPhase::PeerCamera(on));
    }

    fn handle(&mut self, event: &CallEvent) {
        // The key can come after the answer.
        if let Some(key) = event.key() {
            self.talk.media.add_key(&key);
        }
        match event.act.as_str() {
            "mute_audio" => {
                if let Some(state) = event.number(&["type", "status", "isOnMic", "audioState"]) {
                    self.call.update(CallPhase::PeerMuted(state == 1));
                }
            }
            "onoff_camera" | "mute_video" => {
                if let Some(state) = event.number(&["type", "status", "isOnCam", "videoState"]) {
                    // 2 is a pause.
                    self.set_peer_camera(state == 1);
                }
            }
            "share_screen" => {
                self.talk.flags.reset_video.store(true, Ordering::Relaxed);
                if event.number(&["status", "type", "state"]) == Some(0) {
                    // Back to the camera, or to nothing: a new picture tells which.
                    self.talk.media.request_key_frame();
                } else {
                    self.set_peer_camera(true);
                }
            }
            // From zalux-r. Phones were not seen to ask: they refuse by themselves (ADR-039).
            "requestaudio2video" | "req_audio2video" | "audio2video" | "switch_video"
            | "change_call_type" => {
                // Once: what we send may come back to us from a peer that does the same.
                if !std::mem::replace(&mut self.agreed, true) {
                    self.request_video(true);
                }
                self.set_peer_camera(true);
            }
            "accept_audio2video" | "resp_audio2video" => self.set_peer_camera(true),
            _ => {}
        }
    }
}
