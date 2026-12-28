//! The steps of a group call, on the same line as 1-1 calls: one call at a time, either kind.
//!
//! The order of the signals is ported from zalux-r `zalo-app/src/group_engine.rs`
//! (GPL-3.0-only, see NOTICE.md).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use olaz_api::JsonObject;
use serde_json::Value;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::{
    Call, CallEngine, CallError, CallPhase, EndReason, Inbox, Input, MAX_OFFER_AGE, OwnCamera,
    OwnMicrophone, RING_IN, RING_OUT, Stop, new_call_id, object, relay_ms, unix_time, with_link,
};
use crate::event::CallEvent;
use crate::group::media::GroupMedia;
use crate::group::room::{Change, Group, MemberState, Person, Room, Server, refusal};
use crate::group::wire;
use crate::link::{Link, lock};
use crate::media::VideoOut;
use crate::talk::{Flags, PeerNews, Talk};

mod command {
    pub const REQUEST_ROOM: i64 = 12433;
    pub const REQUEST_PEOPLE: i64 = 12434;
    pub const ADD_PERSON: i64 = 12435;
    pub const ANSWER: i64 = 12436;
    pub const CANCEL: i64 = 12437;
    pub const LEAVE: i64 = 12438;
    pub const FINISH: i64 = 12446;
    pub const PING: i64 = 12097;
    pub const BROADCAST: i64 = 12098;
}

const TICK: Duration = Duration::from_millis(200);
/// Pings in a row that fail before the call counts as lost.
const PINGS_LOST: u32 = 5;
/// The call is over once nobody was heard or seen for this long after somebody said so.
const QUIET: Duration = Duration::from_secs(2);
/// If they are still there after this long, the call goes on.
const OVER_WITHIN: Duration = Duration::from_secs(5);
/// Without pings, sound or pictures of the others this fresh keep the call.
const HEARD_LATELY: Duration = Duration::from_secs(12);
/// Somebody new hears about our microphone and camera twice: now and this much later.
const GREET_AGAIN: Duration = Duration::from_secs(2);
/// A late request about a call we just left does not ring; one after this invites us anew.
const RING_AGAIN: Duration = Duration::from_secs(10);

impl CallEngine {
    /// Calls people of a group. Returns the new call's id. The host's
    /// [`group_calls`](super::CallHost::group_calls) must be true, or no answer gets through.
    pub fn start_group(&self, group: Group, video: bool) -> Result<u32, CallError> {
        let call_id = new_call_id();
        let room = Room::start(call_id, group, video);
        self.run(call_id, room.peer_id(), move |call, inbox| async move {
            call.place_group(inbox, room).await
        })?;
        Ok(call_id)
    }

    /// Rings more people of the group into the running group call.
    pub fn add_people(&self, call_id: u32, people: Vec<Person>) {
        self.send(call_id, Input::Add(people));
    }

    /// An event about a group call that is not the current one.
    pub(super) fn handle_group_event(&self, event: CallEvent, age: Duration) {
        let call_id = event.call_id;
        {
            let mut line = lock(&self.shared.line);
            if event.is_end() {
                line.end(call_id);
            }
            let just_ended = line
                .ended
                .iter()
                .any(|(id, at)| *id == call_id && at.elapsed() < RING_AGAIN);
            if event.act != "group_request" || age > MAX_OFFER_AGE || just_ended {
                return;
            }
        }
        let room = Room::from_request(&event);
        if room.host != 0 && room.host == room.own {
            // Started on another device of this account.
            return;
        }
        // Refused only when another call began this instant.
        let _ = self.run(call_id, room.peer_id(), move |call, inbox| async move {
            call.ring_group(inbox, room).await
        });
    }
}

/// How a group call ends for us.
#[derive(Clone, Copy)]
enum End {
    /// It is over for everybody; the server knows.
    Theirs,
    Ours(EndReason),
}

impl Call {
    fn show_members(&self, room: &Room) {
        self.shared.host.members(self.id, room.members());
    }

    /// Sends a signal and refuses a reply with an error anywhere in it.
    async fn group_signal(&self, command: i64, params: Value) -> Result<Value, Stop> {
        let reply = Value::Object(self.signal(command, params).await?);
        if let Some(code) = refusal(&reply) {
            tracing::warn!(command, code, "group call signal refused");
            return Err(Stop::Failed);
        }
        Ok(reply)
    }

    fn end_group(&self, stop: Stop, give_up: impl FnOnce()) -> EndReason {
        match stop {
            Stop::Over(reason) => reason,
            Stop::HungUp => {
                give_up();
                EndReason::HungUp
            }
            Stop::Failed => {
                give_up();
                EndReason::Failed
            }
        }
    }

    // ------------------------------------------------------------ calling

    async fn place_group(self: Arc<Self>, mut inbox: Inbox, mut room: Room) -> EndReason {
        self.show_members(&room);
        self.update(CallPhase::Calling { video: room.video });
        let request = self.group_signal(command::REQUEST_ROOM, room.request_room());
        let reply = match inbox.during(request).await {
            Ok(Ok(reply)) => reply,
            // Nobody's phone rings yet.
            Ok(Err(stop)) | Err(stop) => return self.end_group(stop, || {}),
        };
        room.read(&reply);
        if room.host == 0 {
            match inbox.during(self.shared.signals.own_short_id()).await {
                Ok(id) => room.host = id.unwrap_or_default(),
                Err(stop) => {
                    return self.end_group(stop, || self.queue(command::CANCEL, room.cancel()));
                }
            }
        }
        room.own = room.host;
        let opened = self.open_group(&mut inbox, &room).await;
        let (link, server) = match opened {
            Ok(open) => open,
            Err(stop) => {
                return self.end_group(stop, || self.queue(command::CANCEL, room.cancel()));
            }
        };
        self.meet(inbox, room, link, Some(server), true).await
    }

    // ------------------------------------------------------------ being called

    async fn ring_group(self: Arc<Self>, mut inbox: Inbox, mut room: Room) -> EndReason {
        self.show_members(&room);
        self.update(CallPhase::Incoming {
            video: room.video,
            name: room.name.clone(),
            avatar: room.avatar.clone(),
        });
        let deadline = tokio::time::Instant::now() + RING_IN;
        if room.own == 0 {
            let id = inbox.during(self.shared.signals.own_short_id());
            match tokio::time::timeout_at(deadline, id).await {
                Ok(Ok(id)) => room.own = id.unwrap_or_default(),
                Ok(Err(Stop::HungUp)) => return self.refuse_group(&room),
                Ok(Err(_)) | Err(_) => return EndReason::Missed,
            }
        }
        let camera = loop {
            let Ok(input) = tokio::time::timeout_at(deadline, inbox.next()).await else {
                return EndReason::Missed;
            };
            match input {
                Input::Answer { camera } => break camera,
                Input::HangUp => return self.refuse_group(&room),
                Input::Event(event) => match room.apply(&event) {
                    Change::Over => return EndReason::Missed,
                    Change::Answered(id) if id == room.own => return EndReason::AnsweredElsewhere,
                    Change::Members | Change::Answered(_) => self.show_members(&room),
                    Change::Nothing | Change::Ringing => {}
                },
                _ => {}
            }
        };
        self.update(CallPhase::Connecting);
        let answer = self.group_signal(command::ANSWER, room.about_us());
        match inbox.during(answer).await {
            Ok(Ok(reply)) => room.read(&reply),
            Ok(Err(stop)) | Err(stop) => return self.leave_group(stop, &room),
        }
        match self.open_group(&mut inbox, &room).await {
            Ok((link, _)) => self.meet(inbox, room, link, None, camera).await,
            Err(stop) => self.leave_group(stop, &room),
        }
    }

    fn refuse_group(&self, room: &Room) -> EndReason {
        self.queue(command::ANSWER, room.refuse());
        EndReason::Declined
    }

    fn leave_group(&self, stop: Stop, room: &Room) -> EndReason {
        self.end_group(stop, || self.queue(command::LEAVE, room.about_us()))
    }

    // ------------------------------------------------------------ media server

    /// Opens our stream on a media server and returns which one took it.
    async fn open_group(&self, inbox: &mut Inbox, room: &Room) -> Result<(Link, Server), Stop> {
        let (own, host) = (room.own, room.own == room.host);
        let Some(first) = room.servers.first().map(|s| s.rtp) else {
            tracing::warn!(call_id = self.id, "the group call names no server");
            return Err(Stop::Failed);
        };
        if own == 0 || room.session.is_empty() {
            tracing::warn!(
                call_id = self.id,
                own_known = own != 0,
                "group call incomplete"
            );
            return Err(Stop::Failed);
        }
        let all: Vec<_> = room.servers.iter().map(|s| s.rtp).collect();
        let hellos = [host, !host].map(|h| wire::hello(own, &room.session, room.video, h));
        let link = Link::new(self.id, host).map_err(|_| Stop::Failed)?;
        let open = with_link(link, move |link| {
            // The other role's hello is a second try: some servers took only that one.
            let mut open = |servers: &[_], hellos: &[_], ms| {
                link.open_with(servers, hellos, &[own], wire::parse_reply, relay_ms(ms))
            };
            open(&[first], &hellos[..1], 1800)
                .or_else(|_| open(&[first], &hellos, 2200))
                .or_else(|_| open(&all, &hellos, 3000))
        });
        let (mut link, opened) = inbox.during(open).await??;
        self.log_relay(&opened);
        let relay = link.relay.filter(|_| opened.is_ok()).ok_or(Stop::Failed)?;
        let server = room.servers.iter().find(|s| s.rtp == relay.addr);
        let server = server.cloned().ok_or(Stop::Failed)?;
        link.rtcp = server.rtcp;
        Ok((link, server))
    }

    // ------------------------------------------------------------ talking

    /// The call from the open stream to its end. `invite_on` is set when we start the call:
    /// phones ring only once we are ready.
    async fn meet(
        self: Arc<Self>,
        inbox: Inbox,
        room: Room,
        link: Link,
        invite_on: Option<Server>,
        camera: bool,
    ) -> EndReason {
        let ours = invite_on.is_some();
        let give_up = |room: &Room| {
            if ours {
                self.queue(command::CANCEL, room.cancel());
            } else {
                self.queue(command::LEAVE, room.about_us());
            }
        };
        let media = GroupMedia::new(
            link,
            room.own,
            room.key.as_deref(),
            room.session.clone(),
            room.video,
            ours,
        );
        let flags = Flags::default();
        flags.video.store(room.video, Ordering::Relaxed);
        let (input, host) = (self.input.clone(), Arc::clone(&self.shared.host));
        let talk = media
            .ok_or_else(|| "no media key".to_owned())
            .and_then(|m| {
                Talk::start_group(
                    m,
                    flags,
                    move |news| {
                        let _ = input.send(Input::Peer(news));
                    },
                    move |member, frame| host.member_frame(member, frame),
                )
            });
        let talk = match talk {
            Ok(talk) => talk,
            Err(error) => {
                tracing::error!(error, "the group call could not start");
                give_up(&room);
                return EndReason::Failed;
            }
        };
        let (host, audio) = (Arc::clone(&self.shared.host), Arc::clone(&talk.audio));
        // Opening the devices can take a while.
        let sound = tokio::task::spawn_blocking(move || host.start_audio(audio)).await;
        let mut meeting = Meeting {
            camera: OwnCamera::new(&self, Arc::clone(&talk.media) as Arc<dyn VideoOut>),
            call: Arc::clone(&self),
            talk,
            room,
            muted: false,
            connected: None,
            speakers: Vec::new(),
            replies: JoinSet::new(),
            pings_lost: 0,
            over: None,
        };
        let end = match sound {
            Ok(Ok(())) => meeting.run(inbox, invite_on, camera).await,
            failure => {
                tracing::warn!(?failure, "no sound devices for the call");
                End::Ours(EndReason::Failed)
            }
        };
        meeting.camera.stop();
        let Meeting {
            talk,
            camera,
            room,
            connected,
            ..
        } = meeting;
        talk.media.log_totals(self.id);
        let host = Arc::clone(&self.shared.host);
        let _ = tokio::task::spawn_blocking(move || {
            talk.media.send_bye();
            // First, or a late frame starts a decoder that nobody stops.
            talk.stop();
            host.stop_audio();
        })
        .await;
        let reason = match end {
            End::Theirs => EndReason::PeerHungUp,
            End::Ours(reason) => {
                give_up_or_finish(&self, &room, connected, give_up);
                reason
            }
        };
        camera.close().await;
        reason
    }
}

/// Tells the server that we go. `connected` is when and at what time of day somebody was there.
fn give_up_or_finish(
    call: &Call,
    room: &Room,
    connected: Option<(Instant, u64)>,
    give_up: impl FnOnce(&Room),
) {
    let Some((since, entered)) = connected else {
        give_up(room);
        return;
    };
    call.queue(command::LEAVE, room.about_us());
    call.queue(command::FINISH, room.finish(since.elapsed(), entered));
}

/// What came back from the server while the call went on.
enum Reply {
    Ping(Result<JsonObject, String>),
    /// About the account that was to be added.
    Added(String, Result<JsonObject, String>),
}

/// A group call with our stream open.
struct Meeting {
    call: Arc<Call>,
    talk: Talk<GroupMedia>,
    camera: OwnCamera,
    room: Room,
    muted: bool,
    /// Since when, and at what time in milliseconds, somebody else was in it with us.
    connected: Option<(Instant, u64)>,
    speakers: Vec<u32>,
    replies: JoinSet<Reply>,
    pings_lost: u32,
    /// When and how somebody said that the call is over. See [`Meeting::said_over`].
    over: Option<(Instant, End)>,
}

impl Meeting {
    async fn run(&mut self, mut inbox: Inbox, invite_on: Option<Server>, camera: bool) -> End {
        let waiting = invite_on.is_some();
        self.set_own();
        if self.room.video && camera {
            self.camera.open();
        }
        if let Some(server) = invite_on {
            let command = command::REQUEST_PEOPLE;
            let request = self.call.signal(command, self.room.request_people(&server));
            match inbox.during(request).await {
                Ok(Ok(reply)) => {
                    let reply = Value::Object(reply);
                    // It names who could not be called; the others ring.
                    if let Some(code) = refusal(&reply) {
                        tracing::warn!(command, code, "not everybody can be called");
                    }
                    self.room.read(&reply);
                }
                Ok(Err(_)) => return End::Ours(EndReason::Failed),
                Err(Stop::Over(_)) => return End::Theirs,
                Err(_) => return End::Ours(EndReason::HungUp),
            }
        } else {
            self.connect();
        }
        self.show();
        self.broadcast();

        let started = Instant::now();
        let mut greet_at = (!waiting).then(|| started + GREET_AGAIN);
        let mut ping_at = started + self.room.interval;
        let mut totals_at = started + Duration::from_secs(10);
        let mut microphone = OwnMicrophone::new();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now = Instant::now();
                    if let Some(end) = self.ended() {
                        return end;
                    }
                    if self.connected.is_none() && now >= started + RING_OUT {
                        return End::Ours(EndReason::NoAnswer);
                    }
                    if greet_at.is_some_and(|at| now >= at) {
                        greet_at = None;
                        self.broadcast();
                    }
                    if now >= ping_at {
                        ping_at = now + self.room.interval;
                        self.ping();
                    }
                    if now >= totals_at {
                        totals_at = now + Duration::from_secs(10);
                        self.talk.media.log_totals(self.call.id);
                    }
                    microphone.check(&self.call, &self.talk.audio);
                    self.tell_speakers();
                    if self.room.note_pictures(&self.talk.media.showing()) {
                        self.connect();
                        self.show();
                    }
                }
                input = inbox.next() => match input {
                    Input::HangUp => return End::Ours(EndReason::HungUp),
                    Input::Peer(PeerNews::Ended) => {
                        self.said_over("media server", End::Ours(EndReason::PeerHungUp));
                    }
                    Input::Peer(PeerNews::Camera(_)) | Input::Answer { .. } => {}
                    Input::Mute(muted) => {
                        self.talk.audio.set_muted(muted);
                        self.muted = muted;
                        self.own_changed();
                    }
                    // As in Zalo PC, a voice call stays one.
                    Input::Camera(on) => if self.room.video && self.camera.set(on) {
                        self.camera_changed();
                    },
                    Input::Add(people) => self.add(people),
                    Input::Event(event) => match self.room.apply(&event) {
                        Change::Over => self.said_over(&event.act, End::Theirs),
                        Change::Answered(id) if id != self.room.own => {
                            self.connect();
                            self.show();
                            self.broadcast();
                            greet_at = Some(Instant::now() + GREET_AGAIN);
                        }
                        Change::Ringing if self.connected.is_none() => {
                            self.call.update(CallPhase::Ringing);
                        }
                        Change::Members => {
                            if self.room.anybody_joined() {
                                self.connect();
                            }
                            self.show();
                        }
                        Change::Nothing | Change::Ringing | Change::Answered(_) => {}
                    },
                },
                ok = self.camera.opening() => {
                    self.camera.opened(ok);
                    self.camera_changed();
                }
                Some(reply) = self.replies.join_next() => {
                    // A crashed request is a failed one, and a ping counts by itself.
                    if let Ok(reply) = reply && !self.take_reply(reply) {
                        return End::Ours(EndReason::ConnectionLost);
                    }
                }
            }
        }
    }

    /// The server, or whoever began the call, says that it is over. That may be about one member
    /// or one connection only, so the call ends when the others really are gone: [`Self::ended`].
    fn said_over(&mut self, by: &str, end: End) {
        if self.over.is_some_and(|(at, _)| at.elapsed() < OVER_WITHIN) {
            return;
        }
        let heard = self.talk.media.hears(QUIET);
        tracing::info!(
            call_id = self.call.id,
            by,
            heard,
            "group call said to be over"
        );
        self.over = Some((Instant::now(), end));
        // It tells who is left.
        self.ping();
    }

    fn ended(&self) -> Option<End> {
        let (at, end) = self.over?;
        if at.elapsed() < OVER_WITHIN {
            (!self.talk.media.hears(QUIET)).then_some(end)
        } else {
            (!self.room.anybody_joined()).then_some(End::Ours(EndReason::PeerHungUp))
        }
    }

    /// Somebody else is there: the time runs.
    fn connect(&mut self) {
        if self.connected.is_none() {
            let entered = u64::try_from(unix_time().as_millis()).unwrap_or_default();
            self.connected = Some((Instant::now(), entered));
            self.call.update(CallPhase::Connected {
                video: self.room.video,
            });
        }
    }

    fn set_own(&mut self) {
        self.room
            .set_own(MemberState::Joined, self.muted, self.camera.is_on());
    }

    /// Hands the members to the app and to the media.
    fn show(&self) {
        let (present, cameras) = self.room.senders();
        self.talk.audio.keep_voices(&present);
        self.talk.media.set_members(present, cameras);
        self.call.show_members(&self.room);
    }

    fn broadcast(&self) {
        self.call.queue(
            command::BROADCAST,
            self.room.own_state(self.muted, self.camera.is_on()),
        );
    }

    fn own_changed(&mut self) {
        self.set_own();
        self.show();
        self.broadcast();
    }

    fn camera_changed(&mut self) {
        let on = self.camera.is_on();
        self.talk.flags.own_camera.store(on, Ordering::Relaxed);
        self.talk.media.tell_camera(on);
        self.own_changed();
    }

    fn tell_speakers(&mut self) {
        let now = self.talk.audio.speakers();
        let host = &self.call.shared.host;
        for id in now.iter().filter(|id| !self.speakers.contains(id)) {
            host.speaking(self.call.id, *id, true);
        }
        for id in self.speakers.iter().filter(|id| !now.contains(id)) {
            host.speaking(self.call.id, *id, false);
        }
        self.speakers = now;
    }

    // ------------------------------------------------------------ server

    fn ping(&mut self) {
        let signals = Arc::clone(&self.call.shared.signals);
        let params = object(self.room.own_state(self.muted, self.camera.is_on()));
        self.replies
            .spawn(async move { Reply::Ping(signals.signal(command::PING, params).await) });
    }

    fn add(&mut self, people: Vec<Person>) {
        self.room.invite(&people);
        self.show();
        for person in people {
            let signals = Arc::clone(&self.call.shared.signals);
            let params = object(self.room.add_person(&person.user_id));
            self.replies.spawn(async move {
                let reply = signals.signal(command::ADD_PERSON, params).await;
                Reply::Added(person.user_id, reply)
            });
        }
    }

    /// `false` when the server stopped answering.
    fn take_reply(&mut self, reply: Reply) -> bool {
        match reply {
            Reply::Ping(reply) => {
                let reply = reply.map(Value::Object);
                let ok = reply.as_ref().is_ok_and(|r| self.room.apply_ping(r));
                self.pings_lost = if ok { 0 } else { self.pings_lost + 1 };
                let heard = self.talk.media.hears(HEARD_LATELY);
                if !ok {
                    let refused = reply.as_ref().map(refusal);
                    tracing::warn!(
                        lost = self.pings_lost,
                        ?refused,
                        heard,
                        "group call ping failed"
                    );
                }
                // Until somebody answers the server may say that it knows no such call.
                if self.pings_lost >= PINGS_LOST && self.connected.is_some() && !heard {
                    return false;
                }
                if self.room.anybody_joined() {
                    self.connect();
                }
            }
            Reply::Added(user_id, reply) => {
                let reply = reply.map(Value::Object);
                let refused = reply.as_ref().map(refusal);
                if refused != Ok(None) {
                    tracing::warn!(?refused, "could not add somebody to the call");
                    self.room.not_added(&user_id);
                }
                if let Ok(reply) = &reply {
                    self.room.read(reply);
                }
            }
        }
        self.show();
        true
    }
}
