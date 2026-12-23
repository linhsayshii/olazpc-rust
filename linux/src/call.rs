//! 1-1 calls: the media and the signals are `olaz-call`, the devices `olaz-call-devices`. This file carries what they
//! report to the GTK thread, and keeps what the call window shows.

use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::glib::Bytes;
use gtk::prelude::*;
use olaz_call::{CallPhase, CallUpdate, EndReason};
use olaz_call_devices::{CallScreen, Picture};
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::engine::Event;

pub enum CallNews {
    Changed(CallUpdate),
    CameraLost,
}

/// The newest picture of one side. An older one that nobody drew yet is dropped.
pub type Film = watch::Receiver<Option<gdk::Texture>>;

/// Called from the call's threads.
pub struct Screen {
    events: UnboundedSender<Event>,
    peer: watch::Sender<Option<gdk::Texture>>,
    own: watch::Sender<Option<gdk::Texture>>,
}

impl Screen {
    /// Also returns the peer's pictures and our own.
    pub fn new(events: UnboundedSender<Event>) -> (Self, [Film; 2]) {
        let (peer, peer_film) = watch::channel(None);
        let (own, own_film) = watch::channel(None);
        (Self { events, peer, own }, [peer_film, own_film])
    }
}

impl CallScreen for Screen {
    fn changed(&self, update: CallUpdate) {
        let _ = self.events.send(Event::Call(CallNews::Changed(update)));
    }
    fn peer_picture(&self, picture: Picture) {
        self.peer.send_replace(Some(texture(&picture, false)));
    }
    fn own_picture(&self, picture: Picture) {
        self.own.send_replace(Some(texture(&picture, true)));
    }
    fn camera_lost(&self) {
        let _ = self.events.send(Event::Call(CallNews::CameraLost));
    }
}

/// `mirrored`: people expect to see themselves as in a mirror.
pub fn texture(picture: &Picture, mirrored: bool) -> gdk::Texture {
    let mut pixels = picture.to_rgba();
    let line = 4 * picture.width();
    if mirrored {
        for row in pixels.chunks_exact_mut(line.max(4)) {
            row.as_chunks_mut::<4>().0.reverse();
        }
    }
    let side = |n: usize| i32::try_from(n).unwrap_or(0);
    let (width, height) = (side(picture.width()), side(picture.height()));
    gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::R8g8b8a8, &Bytes::from_owned(pixels), line).upcast()
}

/// How long ago the server sent a call event. An event without a time counts as new, like on the Mac.
pub fn age(data: &Map<String, Value>, now_ms: i64) -> Duration {
    let sent = ["ts", "timestamp", "serverTime"].iter().find_map(|key| olaz_json::int64(data.get(*key))).unwrap_or(0);
    let sent_ms = if sent < 10_000_000_000 { sent * 1000 } else { sent };
    if sent_ms <= 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::try_from(now_ms - sent_ms).unwrap_or(0))
}

/// What the call window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallState {
    /// Rings here and waits for an answer.
    pub incoming: bool,
    pub video: bool,
    pub muted: bool,
    pub camera: bool,
    /// Our camera was wanted and is missing, taken by another program, or gone.
    pub no_camera: bool,
    pub peer_muted: bool,
    pub peer_camera: bool,
    /// The peer's phone rings.
    pub ringing: bool,
    pub since: Option<Instant>,
    pub ended: Option<EndReason>,
    line: &'static str,
}

impl CallState {
    /// `None` when `phase` does not begin a call.
    pub fn begin(phase: &CallPhase) -> Option<Self> {
        let (incoming, video) = match phase {
            CallPhase::Incoming { video, .. } => (true, *video),
            CallPhase::Calling { video } => (false, *video),
            _ => return None,
        };
        Some(Self {
            incoming,
            video,
            muted: false,
            camera: video,
            no_camera: false,
            peer_muted: false,
            peer_camera: false,
            ringing: false,
            since: None,
            ended: None,
            line: phase.text().unwrap_or_default(),
        })
    }

    pub fn apply(&mut self, phase: &CallPhase, now: Instant) {
        self.line = phase.text().unwrap_or(self.line);
        match phase {
            CallPhase::Incoming { .. } | CallPhase::Calling { .. } => {}
            CallPhase::Ringing => self.ringing = true,
            CallPhase::Connecting => (self.incoming, self.ringing) = (false, false),
            CallPhase::Connected { video } => {
                (self.incoming, self.ringing, self.since) = (false, false, Some(now));
                (self.video, self.peer_camera) = (*video, *video);
            }
            CallPhase::Video => self.video = true,
            CallPhase::OwnCamera(on) => {
                // Switched off with the button, it is already off here.
                self.no_camera = !on && (self.camera || self.no_camera);
                self.camera = *on;
            }
            CallPhase::PeerMuted(muted) => self.peer_muted = *muted,
            CallPhase::PeerCamera(on) => self.peer_camera = *on,
            CallPhase::Ended(reason) => {
                (self.incoming, self.ringing, self.ended) = (false, false, Some(*reason));
            }
        }
    }

    /// The line under the name.
    pub fn status(&self, now: Instant) -> String {
        if let Some(reason) = self.ended {
            return reason.text().to_owned();
        }
        let Some(since) = self.since else { return self.line.to_owned() };
        let all = now.saturating_duration_since(since).as_secs();
        let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
        if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes:02}:{seconds:02}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_from_ring_to_end() {
        let start = Instant::now();
        assert_eq!(CallState::begin(&CallPhase::Ringing), None);
        let mut call = CallState::begin(&CallPhase::Calling { video: false }).unwrap();
        call.apply(&CallPhase::Ringing, start);
        assert!(call.ringing);
        assert_eq!(call.status(start), "Đang đổ chuông…");
        call.apply(&CallPhase::Connected { video: false }, start);
        assert!(!call.ringing && !call.video && !call.peer_camera);
        assert_eq!(call.status(start + Duration::from_secs(65)), "01:05");
        assert_eq!(call.status(start + Duration::from_secs(3 * 3600 + 7)), "3:00:07");
        call.apply(&CallPhase::Video, start);
        call.apply(&CallPhase::PeerCamera(true), start);
        assert!(call.video && call.peer_camera && !call.camera);
        call.apply(&CallPhase::Ended(EndReason::PeerHungUp), start);
        assert_eq!(call.status(start), "Cuộc gọi đã kết thúc");
    }

    #[test]
    fn a_missing_camera_is_told_from_one_switched_off() {
        let now = Instant::now();
        let mut call = CallState::begin(&CallPhase::Calling { video: true }).unwrap();
        call.apply(&CallPhase::Connected { video: true }, now);
        call.apply(&CallPhase::OwnCamera(false), now);
        assert!(call.no_camera && !call.camera);
        call.apply(&CallPhase::OwnCamera(true), now);
        assert!(!call.no_camera && call.camera);
        // The button.
        call.camera = false;
        call.apply(&CallPhase::OwnCamera(false), now);
        assert!(!call.no_camera && !call.camera);
    }

    #[test]
    fn an_old_call_request_is_told_from_a_new_one() {
        let now = 1_797_998_295_000;
        let sent = |ts: Value| age(Map::from_iter([("ts".to_owned(), ts)]).borrow(), now);
        use std::borrow::Borrow;
        assert_eq!(sent(Value::from(now - 90_000)), Duration::from_secs(90));
        assert_eq!(sent(Value::from("1797998205")), Duration::from_secs(90));
        // The server's clock is ahead of ours.
        assert_eq!(sent(Value::from(now + 5000)), Duration::ZERO);
        assert_eq!(age(&Map::new(), now), Duration::ZERO);
    }

    #[test]
    fn our_own_picture_is_mirrored() {
        // Two dark pixels, then two bright ones, on both lines.
        let yuyv = [16, 128, 16, 128, 235, 128, 235, 128].repeat(2);
        let picture = Picture::from_yuyv(&yuyv, 4, 2, 8).unwrap();
        let first = |mirrored| {
            let mut out = vec![0; 32];
            texture(&picture, mirrored).download(&mut out, 16);
            out[0]
        };
        assert_eq!((first(false), first(true)), (0, 255));
    }
}
