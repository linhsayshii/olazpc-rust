//! `CoreCalls`: voice and video calls, 1-1 and in groups (`olaz-call`, ADR-039), for the macOS app.
//!
//! The sound runs in Rust. The camera, H.264 and the pictures stay in Swift, which has them from
//! the system.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use olaz_call::{
    CallAudio, CallCamera, CallEngine, CallHost, CallPhase, CallUpdate, Group, GroupMember,
    MemberState, Person, Signals, VideoFrame,
};
use olaz_call_devices::{Sound, SoundKind};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::api::CoreApi;
use crate::error::CoreError;
use crate::runtime::runtime;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CallPhaseRecord {
    Incoming {
        video: bool,
        name: String,
        avatar: String,
    },
    Calling {
        video: bool,
    },
    Ringing,
    Connecting,
    Connected {
        video: bool,
    },
    /// The voice call became a video call.
    Video,
    OwnCamera {
        on: bool,
    },
    /// Our microphone delivers sound. Said only when it does not, and when it does again.
    OwnMicrophone {
        on: bool,
    },
    PeerMuted {
        muted: bool,
    },
    PeerCamera {
        on: bool,
    },
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallUpdateRecord {
    pub call_id: u32,
    /// Account id of the other side, `g` and the group's id in a group call. An incoming call may
    /// name either by its noised id.
    pub peer_id: String,
    pub phase: CallPhaseRecord,
    /// The line under the name, when this update changes it.
    pub status: Option<String>,
}

impl From<CallUpdate> for CallUpdateRecord {
    fn from(update: CallUpdate) -> Self {
        let status = update.phase.text().map(str::to_owned);
        let phase = match update.phase {
            CallPhase::Incoming {
                video,
                name,
                avatar,
            } => CallPhaseRecord::Incoming {
                video,
                name,
                avatar,
            },
            CallPhase::Calling { video } => CallPhaseRecord::Calling { video },
            CallPhase::Ringing => CallPhaseRecord::Ringing,
            CallPhase::Connecting => CallPhaseRecord::Connecting,
            CallPhase::Connected { video } => CallPhaseRecord::Connected { video },
            CallPhase::Video => CallPhaseRecord::Video,
            CallPhase::OwnCamera(on) => CallPhaseRecord::OwnCamera { on },
            CallPhase::OwnMicrophone(on) => CallPhaseRecord::OwnMicrophone { on },
            CallPhase::PeerMuted(muted) => CallPhaseRecord::PeerMuted { muted },
            CallPhase::PeerCamera(on) => CallPhaseRecord::PeerCamera { on },
            CallPhase::Ended(_) => CallPhaseRecord::Ended,
        };
        Self {
            call_id: update.call_id,
            peer_id: update.peer_id,
            phase,
            status,
        }
    }
}

/// Somebody of a group to call.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallPersonRecord {
    pub user_id: String,
    pub name: String,
    pub avatar: String,
}

impl From<CallPersonRecord> for Person {
    fn from(person: CallPersonRecord) -> Self {
        Self {
            user_id: person.user_id,
            name: person.name,
            avatar: person.avatar,
        }
    }
}

/// Somebody who is in a group call or whose phone rings.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallMemberRecord {
    /// The id inside this call, 0 until the server named it.
    pub id: u32,
    /// Account id, which may be a noised one; empty when the server did not say.
    pub user_id: String,
    pub name: String,
    pub avatar: String,
    pub ringing: bool,
    pub muted: bool,
    pub camera: bool,
    /// This account.
    pub own: bool,
}

/// `None` for somebody who left or never came.
fn present(member: GroupMember) -> Option<CallMemberRecord> {
    let ringing = match member.state {
        MemberState::Invited => true,
        MemberState::Joined => false,
        MemberState::Left | MemberState::Absent => return None,
    };
    Some(CallMemberRecord {
        id: member.id,
        user_id: member.user_id,
        name: member.name,
        avatar: member.avatar,
        ringing,
        muted: member.muted,
        camera: member.camera,
        own: member.own,
    })
}

/// The app's side of a call. Called from the call's threads, never the main one; everything but
/// `start_camera` must return quickly.
#[uniffi::export(with_foreign)]
pub trait CallScreenHost: Send + Sync {
    fn call_changed(&self, update: CallUpdateRecord);
    /// Runs the camera and its encoder until `stop_camera`. False without a camera.
    fn start_camera(&self, camera: Arc<CoreCallCamera>) -> bool;
    fn stop_camera(&self);
    /// One encoded frame of the peer's video (Annex-B). False asks the peer for a key frame.
    fn peer_frame(&self, annexb: Vec<u8>, key: bool, hevc: bool) -> bool;
    /// Who is in a group call or rings, at every change; the first time before `call_changed`.
    fn members_changed(&self, call_id: u32, members: Vec<CallMemberRecord>);
    /// A member of the group call starts or stops speaking.
    fn member_speaks(&self, call_id: u32, member: u32, on: bool);
    /// `peer_frame` of a member of the group call.
    fn member_frame(&self, member: u32, annexb: Vec<u8>, key: bool, hevc: bool) -> bool;
}

/// Takes the lines the call code logs: shapes and counts, no ids of people, keys or addresses.
#[uniffi::export(with_foreign)]
pub trait CallLogSink: Send + Sync {
    fn line(&self, line: String);
}

struct LogWriter(Arc<dyn CallLogSink>);

impl Write for LogWriter {
    /// Gets one whole event at a time.
    fn write(&mut self, event: &[u8]) -> std::io::Result<usize> {
        self.0
            .line(String::from_utf8_lossy(event).trim_end().to_owned());
        Ok(event.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Sends the log lines of calls to `sink`. Only the first call in a process counts.
#[uniffi::export]
pub fn start_call_log(sink: Arc<dyn CallLogSink>) {
    let lines = tracing_subscriber::fmt::layer()
        .without_time()
        .with_ansi(false)
        .with_writer(move || LogWriter(Arc::clone(&sink)));
    let calls = Targets::new()
        .with_target("olaz_call", LevelFilter::DEBUG)
        .with_target("olaz_call_devices", LevelFilter::DEBUG);
    let _ = tracing_subscriber::registry()
        .with(calls)
        .with(lines)
        .try_init();
}

/// Where the app's encoder delivers our video.
#[derive(uniffi::Object)]
pub struct CoreCallCamera(Arc<CallCamera>);

#[uniffi::export]
impl CoreCallCamera {
    /// One H.264 frame in Annex-B, a key frame with its parameter sets.
    // UniFFI hands bytes over as a `Vec`.
    #[expect(clippy::needless_pass_by_value)]
    pub fn send(&self, annexb: Vec<u8>, capture_us: u64) {
        self.0.send(&annexb, capture_us);
    }

    /// The next frame must be a key frame. True once per request.
    pub fn take_key_frame_wanted(&self) -> bool {
        self.0.take_key_frame_wanted()
    }

    /// Bits a second the encoder should aim for. Follows the line, so ask before every frame.
    pub fn bit_rate(&self) -> u32 {
        self.0.bit_rate()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SoundKindRecord {
    Microphone,
    Speaker,
}

impl From<SoundKindRecord> for SoundKind {
    fn from(kind: SoundKindRecord) -> Self {
        match kind {
            SoundKindRecord::Microphone => Self::Microphone,
            SoundKindRecord::Speaker => Self::Speaker,
        }
    }
}

/// A microphone or loudspeaker the person can choose.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SoundDeviceRecord {
    /// The same after a restart.
    pub id: String,
    pub name: String,
}

/// The microphones or loudspeakers there are now. Opens none; not for the main thread.
#[uniffi::export]
pub fn sound_devices(kind: SoundKindRecord) -> Vec<SoundDeviceRecord> {
    Sound::list(kind.into())
        .into_iter()
        .map(|device| SoundDeviceRecord {
            id: device.id,
            name: device.name,
        })
        .collect()
}

struct Devices {
    screen: Arc<dyn CallScreenHost>,
    sound: Arc<Sound>,
}

impl CallHost for Devices {
    fn changed(&self, update: CallUpdate) {
        self.screen.call_changed(update.into());
    }

    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        self.sound.start(audio)
    }

    fn stop_audio(&self) {
        self.sound.stop();
    }

    fn start_camera(&self, camera: Arc<CallCamera>) -> Result<(), String> {
        self.screen
            .start_camera(Arc::new(CoreCallCamera(camera)))
            .then_some(())
            .ok_or_else(|| "the app has no camera".to_owned())
    }

    fn stop_camera(&self) {
        self.screen.stop_camera();
    }

    fn video_frame(&self, frame: VideoFrame) -> bool {
        self.screen.peer_frame(frame.annexb, frame.key, frame.hevc)
    }

    fn group_calls(&self) -> bool {
        true
    }

    fn members(&self, call_id: u32, members: Vec<GroupMember>) {
        let members = members.into_iter().filter_map(present).collect();
        self.screen.members_changed(call_id, members);
    }

    fn speaking(&self, call_id: u32, member: u32, on: bool) {
        self.screen.member_speaks(call_id, member, on);
    }

    fn member_frame(&self, member: u32, frame: VideoFrame) -> bool {
        self.screen
            .member_frame(member, frame.annexb, frame.key, frame.hevc)
    }
}

/// Places and takes calls, one at a time. Methods return at once; the host hears the rest.
#[derive(uniffi::Object)]
pub struct CoreCalls {
    engine: CallEngine,
    sound: Arc<Sound>,
}

impl CoreCalls {
    fn over(
        signals: Arc<dyn Signals>,
        screen: Arc<dyn CallScreenHost>,
    ) -> Result<Arc<Self>, CoreError> {
        let sound = Arc::new(Sound::default());
        let devices = Devices {
            screen,
            sound: Arc::clone(&sound),
        };
        let runtime = runtime()?.handle().clone();
        Ok(Arc::new(Self {
            engine: CallEngine::new(signals, Arc::new(devices), runtime),
            sound,
        }))
    }
}

#[uniffi::export]
impl CoreCalls {
    #[uniffi::constructor]
    pub fn new(api: Arc<CoreApi>, screen: Arc<dyn CallScreenHost>) -> Result<Arc<Self>, CoreError> {
        Self::over(Arc::clone(&api.api) as Arc<dyn Signals>, screen)
    }

    /// Calls `peer_id`; the updates carry the new call's id. False while another call goes on.
    // UniFFI hands strings over by value.
    #[expect(clippy::needless_pass_by_value)]
    pub fn start(&self, peer_id: String, video: bool) -> bool {
        self.engine.start(&peer_id, video).is_ok()
    }

    /// Calls `people` of the group with this id (without the `g`), as [`Self::start`].
    pub fn start_group(
        &self,
        group_id: String,
        name: String,
        avatar: String,
        people: Vec<CallPersonRecord>,
        video: bool,
    ) -> bool {
        let people = people.into_iter().map(Person::from).collect();
        let group = Group {
            group_id,
            name,
            avatar,
            people,
        };
        self.engine.start_group(group, video).is_ok()
    }

    /// Rings more people of the group into the running group call.
    pub fn add_people(&self, call_id: u32, people: Vec<CallPersonRecord>) {
        self.engine
            .add_people(call_id, people.into_iter().map(Person::from).collect());
    }

    /// Takes the ringing call.
    pub fn answer(&self, call_id: u32, camera: bool) {
        self.engine.answer(call_id, camera);
    }

    /// Ends, cancels or refuses the call.
    pub fn hang_up(&self, call_id: u32) {
        self.engine.hang_up(call_id);
    }

    pub fn set_muted(&self, call_id: u32, muted: bool) {
        self.engine.set_muted(call_id, muted);
    }

    pub fn set_camera(&self, call_id: u32, on: bool) {
        self.engine.set_camera(call_id, on);
    }

    /// Uses this microphone or loudspeaker from now on, `None` for the system's choice, which also
    /// stands in while the device is away. A running call changes at once; not for the main thread.
    pub fn choose_sound_device(&self, kind: SoundKindRecord, id: Option<String>) {
        self.sound.choose(kind.into(), id);
    }

    /// A `voip` event of the realtime connection, `age_ms` after the server sent it.
    #[expect(clippy::needless_pass_by_value)]
    pub fn handle_event(&self, act: String, raw_data_json: String, age_ms: u64) {
        let data = serde_json::from_str(&raw_data_json)
            .unwrap_or(serde_json::Value::String(raw_data_json));
        self.engine
            .handle_event(&act, &data, Duration::from_millis(age_ms));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use olaz_call::testing::{ACCOUNT, FakeRelay, FakeServer};

    use super::*;

    struct Screen {
        updates: Mutex<Sender<CallUpdateRecord>>,
        members: Mutex<Vec<CallMemberRecord>>,
    }

    fn screen() -> (Arc<Screen>, Receiver<CallUpdateRecord>) {
        let (sender, updates) = channel();
        let screen = Screen {
            updates: Mutex::new(sender),
            members: Mutex::default(),
        };
        (Arc::new(screen), updates)
    }

    impl CallScreenHost for Screen {
        fn call_changed(&self, update: CallUpdateRecord) {
            let _ = self.updates.lock().unwrap().send(update);
        }
        fn start_camera(&self, _: Arc<CoreCallCamera>) -> bool {
            false
        }
        fn stop_camera(&self) {}
        fn peer_frame(&self, _: Vec<u8>, _: bool, _: bool) -> bool {
            true
        }
        fn members_changed(&self, _: u32, members: Vec<CallMemberRecord>) {
            *self.members.lock().unwrap() = members;
        }
        fn member_speaks(&self, _: u32, _: u32, _: bool) {}
        fn member_frame(&self, _: u32, _: Vec<u8>, _: bool, _: bool) -> bool {
            true
        }
    }

    struct Lines(Mutex<Vec<String>>);

    impl CallLogSink for Lines {
        fn line(&self, line: String) {
            self.0.lock().unwrap().push(line);
        }
    }

    #[test]
    fn a_refused_call_reaches_both_screens_and_the_log() {
        let lines = Arc::new(Lines(Mutex::default()));
        start_call_log(Arc::clone(&lines) as Arc<dyn CallLogSink>);
        let relay = FakeRelay::start();
        let server = FakeServer::new(relay.addr, None);
        let phone = |side: usize| {
            let (screen, updates) = screen();
            let calls = CoreCalls::over(server.signals(side), screen).unwrap();
            server.connect(side, &calls.engine);
            (calls, updates)
        };
        let ((a, at_a), (b, at_b)) = (phone(0), phone(1));
        let wait = Duration::from_secs(20);

        assert!(a.start(ACCOUNT[1].to_owned(), true));
        assert!(!a.start(ACCOUNT[1].to_owned(), true), "one call at a time");
        let ring = at_b.recv_timeout(wait).unwrap();
        assert_eq!(ring.peer_id, ACCOUNT[0]);
        assert_eq!(ring.status.as_deref(), Some("Cuộc gọi video đến"));
        b.hang_up(ring.call_id);
        let end = at_a
            .iter()
            .find(|u| u.phase == CallPhaseRecord::Ended)
            .unwrap();
        assert_eq!(end.status.as_deref(), Some("Cuộc gọi bị từ chối"));
        assert!(
            lines
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("call ended"))
        );
    }

    /// Stays unanswered: taking a call opens the microphone.
    #[test]
    fn a_group_call_rings_with_its_members() {
        let server = FakeServer::new(FakeRelay::start().addr, None);
        let (screen, updates) = screen();
        let host = Arc::clone(&screen) as Arc<dyn CallScreenHost>;
        let calls = CoreCalls::over(server.signals(0), host).unwrap();
        let request = serde_json::json!({
            "id": 5, "groupId": 555, "groupNoiseId": "777", "groupName": "Nhà", "hostCall": 2,
            "receiverId": 1, "callType": 1, "mapNoiseId": {"200": 2, "300": 3},
            "partnerInfo": [
                {"userId": 1, "name": "Tôi", "callState": 1, "audioState": 0, "videoState": 1},
                {"userId": 2, "name": "Lan", "callState": 2, "audioState": 1, "videoState": 1},
                {"userId": 3, "name": "Minh", "callState": 0, "audioState": 0, "videoState": 1}
            ]
        });
        calls.handle_event("group_request".to_owned(), request.to_string(), 0);
        let wait = Duration::from_secs(20);
        let ring = updates.recv_timeout(wait).unwrap();
        assert_eq!(ring.peer_id, "g777");
        assert!(
            matches!(ring.phase, CallPhaseRecord::Incoming { video: true, name, .. } if name == "Nhà")
        );
        let members = screen.members.lock().unwrap().clone();
        let seen: Vec<_> = members
            .iter()
            .map(|m| (m.id, m.user_id.as_str(), m.name.as_str(), m.ringing, m.own))
            .collect();
        assert_eq!(
            seen,
            [(2, "200", "Lan", false, false), (1, "", "Tôi", true, true)]
        );
        calls.hang_up(ring.call_id);
        assert_eq!(
            updates.recv_timeout(wait).unwrap().phase,
            CallPhaseRecord::Ended
        );
    }
}
