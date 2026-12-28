//! The media of a group call: ours to the server once, everybody else's from it, told apart by
//! the sender's id in each packet.
//!
//! Zalo encrypts these packets without a tag, so nothing proves a key. Which of the two known
//! keys a member uses, and how often its packet numbers already rolled over before we came, is
//! found by what makes sense as Opus or as H.264.
//!
//! The rules come from zalux-r `zalo-app/src/group_media.rs` (GPL-3.0-only, see NOTICE.md).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::layers::Layers;
use super::wire;
use crate::h264::{VideoFrame, has_start_code};
use crate::link::{Link, lock};
use crate::media::VideoOut;
use crate::outbox::{Outbox, Packet};
use crate::pace::Pace;
use crate::packet::Stream;
use crate::rtcp::{self, Feedback, Incoming, Note};
use crate::rtp::{self, Packetizer};
use crate::srtp::SrtpKey;

/// Senders listened to. Zalo lets fewer into a call; more would be somebody making up ids.
const MAX_MEMBERS: usize = 64;
/// A sender that was quiet this long may have joined anew, with new numbers.
const FORGET: Duration = Duration::from_secs(5);
/// At most one key frame request to a member in this time.
const KEY_FRAME_INTERVAL: Duration = Duration::from_millis(1500);
/// Without a member's video for this long, ask for a key frame again.
const VIDEO_STALLED: Duration = Duration::from_millis(2500);
/// Video this fresh means that a camera runs.
const SHOWING: Duration = Duration::from_millis(500);
/// Rollovers tried on the first packet of a member. ZaloCall stays at 0; zalux-r counts them.
const ROLLOVERS: u32 = 4;
/// Packets in a row that make no sense before everything is tried again.
const MISFITS: u32 = 25;

/// How to read a sender's packets: which key (`None`: not encrypted) and which rollover
/// counter.
type Way = (Option<usize>, u32);

/// One incoming stream of a member.
struct Track {
    numbers: Incoming,
    /// The ways that made sense of every packet so far, most likely first. Empty at the start.
    ways: Vec<Way>,
    misfits: u32,
    last: Instant,
}

impl Track {
    fn new(clock: u32) -> Self {
        Self {
            numbers: Incoming::new(clock),
            ways: Vec::new(),
            misfits: 0,
            last: Instant::now(),
        }
    }

    /// Decrypts a packet, `None` when it makes no sense.
    fn open(
        &mut self,
        keys: &[SrtpKey],
        packet: &[u8],
        fits: fn(&[u8]) -> bool,
    ) -> Option<Vec<u8>> {
        let header = rtp::header_len(packet)?;
        let read = |(key, roc): Way| {
            let plain = match key {
                Some(key) => keys[key].apply_group(packet, roc)?,
                None => packet.to_vec(),
            };
            fits(&plain[header..]).then_some(plain)
        };
        if self.ways.is_empty() {
            self.ways = (0..ROLLOVERS)
                .flat_map(|roc| (0..keys.len()).map(move |key| (Some(key), roc)))
                .chain([(None, 0)])
                .collect();
        }
        let mut first = None;
        let left: Vec<Way> = self
            .ways
            .iter()
            .copied()
            .filter(|way| {
                let plain = read(*way);
                let fits = plain.is_some();
                first = first.take().or(plain);
                fits
            })
            .collect();
        if first.is_some() {
            self.ways = left;
            self.misfits = 0;
        } else {
            self.misfits += 1;
            if self.misfits >= MISFITS {
                self.misfits = 0;
                self.ways.clear();
            }
        }
        first
    }
}

/// An Opus packet of one voice: mono, one frame of 20 ms (or 10), at any of the bandwidths.
fn is_opus(payload: &[u8]) -> bool {
    payload.first().is_some_and(|toc| {
        toc & 0b111 == 0
            && matches!(
                toc >> 3,
                1 | 5 | 9 | 13 | 15 | 18 | 19 | 22 | 23 | 26 | 27 | 30 | 31
            )
    })
}

/// A whole NAL unit, or a piece of one behind Zalo's `1c` mark.
fn is_h264(payload: &[u8]) -> bool {
    has_start_code(payload) || matches!(payload, [0x1c, marks, ..] if marks & 0x3f == 0)
}

struct Member {
    audio: Track,
    video: Track,
    layers: Layers,
    asked: Option<Instant>,
    /// For the log: whole pictures, times that one was missing, and that we asked for packets.
    pictures: u32,
    gaps: u32,
    asked_again: u32,
}

impl Member {
    fn new() -> Self {
        Self {
            audio: Track::new(rtp::AUDIO_CLOCK),
            video: Track::new(rtp::VIDEO_CLOCK),
            layers: Layers::default(),
            asked: None,
            pictures: 0,
            gaps: 0,
            asked_again: 0,
        }
    }
}

#[derive(Default)]
struct Receiving {
    feedback: Feedback,
    /// Whose video came last: the feedback names it.
    last_sender: u32,
    members: BTreeMap<u32, Member>,
}

/// What came from member `from`.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// An Opus packet with its index.
    Audio {
        from: u32,
        index: u64,
        opus: Vec<u8>,
    },
    Video {
        from: u32,
        frames: Vec<VideoFrame>,
        /// Something is missing: ask for a key frame.
        lost: bool,
    },
}

pub struct GroupMedia {
    pub link: Link,
    own_id: u32,
    session: String,
    video: bool,
    host: bool,
    /// Ours first.
    keys: Vec<SrtpKey>,
    started: Instant,
    sending: Mutex<Packetizer>,
    receiving: Mutex<Receiving>,
    /// Members whose media we asked for, and those among them with a camera on.
    wanted: Mutex<(Vec<u32>, Vec<u32>)>,
    key_frame_wanted: AtomicBool,
    last_key_frame: Mutex<Option<Instant>>,
    pace: Mutex<Pace>,
    outbox: Outbox,
    /// Since the last status.
    pictures: AtomicU32,
    audio_packets: AtomicU32,
    /// For the log: audio, video, and packets that made no sense.
    totals: [AtomicU32; 3],
    /// For the log: video packets sent again, those asked for that we no longer have, and key
    /// frames asked for.
    repaired: [AtomicU32; 3],
}

impl VideoOut for GroupMedia {
    fn send_video(&self, annexb: &[u8], capture_us: u64) {
        let packets = lock(&self.sending).video(annexb, capture_us);
        self.outbox.add(packets);
    }

    fn send_due_video(&self, passed: Duration) {
        for packet in self.outbox.due(self.video_bit_rate(), passed) {
            self.send_numbered(packet);
        }
    }

    fn video_bit_rate(&self) -> u32 {
        lock(&self.pace).rate.min(wire::VIDEO_BIT_RATE)
    }

    /// At most one a second, like ZaloCall: it takes the line of several pictures, and everybody
    /// may ask.
    fn take_key_frame_wanted(&self) -> bool {
        let mut last = lock(&self.last_key_frame);
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(1))
            || !self.key_frame_wanted.swap(false, Ordering::Relaxed)
        {
            return false;
        }
        *last = Some(Instant::now());
        true
    }
}

impl GroupMedia {
    /// `key` is the media key the server named; without one the session serves. `None` when
    /// neither is long enough.
    pub fn new(
        link: Link,
        own_id: u32,
        key: Option<&str>,
        session: String,
        video: bool,
        host: bool,
    ) -> Option<Self> {
        let keys: Vec<SrtpKey> = key
            .into_iter()
            .chain([session.as_str()])
            .filter_map(|k| SrtpKey::new(k.as_bytes()))
            .collect();
        if keys.is_empty() {
            return None;
        }
        Some(Self {
            link,
            own_id,
            session,
            video,
            host,
            keys,
            started: Instant::now(),
            sending: Mutex::new(Packetizer::for_group(own_id)),
            receiving: Mutex::default(),
            wanted: Mutex::default(),
            key_frame_wanted: AtomicBool::new(false),
            last_key_frame: Mutex::default(),
            pace: Mutex::default(),
            outbox: Outbox::default(),
            pictures: AtomicU32::new(0),
            audio_packets: AtomicU32::new(0),
            totals: Default::default(),
            repaired: Default::default(),
        })
    }

    // ------------------------------------------------------------ sending

    fn send(&self, stream: Stream, packet: &[u8]) {
        // ZaloCall never counts rollovers here: the server may number the packets anew.
        if let Some(srtp) = self.keys[0].apply_group(packet, 0) {
            self.link.send_relay(stream, &srtp);
        }
    }

    fn send_numbered(&self, mut packet: Packet) {
        rtp::stamp(&mut packet.0, lock(&self.sending).next_transport_seq());
        self.send(Stream::Video, &packet.0);
    }

    /// Sends the video packets with these numbers once more.
    fn send_again(&self, missing: Vec<u16>, number: fn(&[u8]) -> Option<u16>) {
        for wanted in missing {
            let packet = self.outbox.find(|p| number(p) == Some(wanted));
            self.repaired[usize::from(packet.is_none())].fetch_add(1, Ordering::Relaxed);
            if let Some(packet) = packet {
                self.send_numbered(packet);
            }
        }
    }

    pub fn send_audio(&self, opus: &[u8]) {
        let (packet, _) = lock(&self.sending).audio(opus);
        self.send(Stream::Audio, &packet);
    }

    /// Shows the server how much the line can carry. The numbers it uses go through the same
    /// feedback as the video's.
    pub fn send_probe(&self) {
        // Its number comes after those of the packets that still wait.
        if !self.outbox.is_empty() {
            return;
        }
        let packet = lock(&self.sending).group_probe();
        self.link.send_relay(Stream::Video, &packet);
    }

    pub fn ping(&self) {
        self.link.send_built(|r| {
            wire::ping(r.own_id, r.stream_id, &self.session, self.video, self.host)
        });
    }

    /// Right after the stream opened.
    pub fn begin(&self) {
        self.ping();
        self.send_layers();
        for what in [0x0f, 0x0e] {
            let seq = self.link.next_forward_seq();
            for _ in 0..2 {
                self.link
                    .send_built(|r| wire::sync(r.own_id, r.stream_id, seq, what));
            }
        }
        self.subscribe();
    }

    pub fn send_layers(&self) {
        self.link.forward(wire::FORWARD_LAYERS, &wire::layers(), 2);
    }

    pub fn subscribe(&self) {
        let others = lock(&self.wanted).0.clone();
        let quality = wire::quality_for(others.len());
        let body = wire::subscription(self.own_id, &others, quality, self.host);
        self.link.forward(wire::FORWARD_SUBSCRIPTION, &body, 2);
    }

    /// Whose media to ask for: `present`, among them `cameras` with video.
    pub fn set_members(&self, present: Vec<u32>, cameras: Vec<u32>) {
        lock(&self.receiving)
            .members
            .retain(|id, _| present.contains(id));
        let changed = {
            let mut wanted = lock(&self.wanted);
            let changed = wanted.0 != present;
            *wanted = (present, cameras);
            changed
        };
        if changed {
            self.subscribe();
        }
    }

    pub fn tell_camera(&self, on: bool) {
        self.link.forward_camera(on);
        self.link
            .forward(wire::FORWARD_VIDEO_CONTROL, &0u16.to_le_bytes(), 2);
    }

    /// Whose pictures arrive right now.
    pub fn showing(&self) -> Vec<u32> {
        let r = lock(&self.receiving);
        let shows = |m: &Member| m.video.numbers.has_any() && m.video.last.elapsed() < SHOWING;
        let members = r.members.iter().filter(|(_, m)| shows(m));
        members.map(|(id, _)| *id).collect()
    }

    /// Whether sound or pictures of anybody came in the last `time`.
    pub fn hears(&self, time: Duration) -> bool {
        let r = lock(&self.receiving);
        let mut tracks = r.members.values().flat_map(|m| [&m.audio, &m.video]);
        tracks.any(|t| t.numbers.has_any() && t.last.elapsed() < time)
    }

    pub fn send_status(&self) {
        let pictures = self.pictures.swap(0, Ordering::Relaxed);
        let audio = self.audio_packets.swap(0, Ordering::Relaxed);
        self.link.forward_status(pictures, audio);
    }

    /// shortcut: one feedback for the packets of all members, as zalux-r does, which is right if
    /// the server numbers what it passes on; one per member if a second camera stays dark.
    pub fn send_feedback(&self) {
        let packets = {
            let mut r = lock(&self.receiving);
            let sender = r.last_sender;
            r.feedback.take(self.own_id, sender)
        };
        for packet in packets {
            self.link.send_relay(Stream::AudioRtcp, &packet);
        }
    }

    /// One report per member we hear or see; alone, one on what we send.
    pub fn send_reports(&self, video: bool) {
        let sent = {
            let sending = lock(&self.sending);
            if video {
                sending.video_sent_now()
            } else {
                sending.audio_sent
            }
        };
        let reports: Vec<_> = {
            let mut r = lock(&self.receiving);
            let mut reports: Vec<_> = r
                .members
                .iter_mut()
                .filter_map(|(id, m)| {
                    let track = if video { &mut m.video } else { &mut m.audio };
                    track
                        .numbers
                        .has_any()
                        .then(|| rtcp::report(self.own_id, *id, sent, &mut track.numbers, None))
                })
                .collect();
            if reports.is_empty() {
                let mut none = Incoming::default();
                reports.push(rtcp::report(self.own_id, 0, sent, &mut none, None));
            }
            reports
        };
        let stream = if video {
            Stream::VideoRtcp
        } else {
            Stream::AudioRtcp
        };
        for report in reports.into_iter().flatten() {
            self.link.send_relay(stream, &report);
        }
    }

    /// Asks `member` for a key frame, at most every 1.5 s.
    pub fn request_key_frame(&self, member: u32) {
        {
            let mut r = lock(&self.receiving);
            let Some(m) = r.members.get_mut(&member) else {
                return;
            };
            if m.asked.is_some_and(|at| at.elapsed() < KEY_FRAME_INTERVAL) {
                return;
            }
            m.asked = Some(Instant::now());
        }
        let request = rtcp::key_frame_request(self.own_id, member);
        self.link.send_relay(Stream::VideoRtcp, &request);
    }

    /// Asks those whose camera is on but whose video does not come.
    pub fn request_missing_video(&self) {
        let cameras = lock(&self.wanted).1.clone();
        let stalled: Vec<u32> = {
            let mut r = lock(&self.receiving);
            cameras
                .into_iter()
                .filter(|id| {
                    let m = r.members.entry(*id).or_insert_with(Member::new);
                    !m.video.numbers.has_any() || m.video.last.elapsed() >= VIDEO_STALLED
                })
                .collect()
        };
        for member in stalled {
            self.request_key_frame(member);
        }
    }

    /// Says goodbye to the server only: the call goes on without us.
    pub fn send_bye(&self) {
        let bye = rtcp::bye(self.own_id);
        self.link.send_relay(Stream::AudioRtcp, &bye);
        self.link.send_relay(Stream::VideoRtcp, &bye);
    }

    // ------------------------------------------------------------ receiving

    pub fn receive(&self, packet: &[u8]) -> Option<Received> {
        let header = rtp::parse_header(packet)?;
        let from = header.ssrc;
        if from == 0 || from == self.own_id {
            return None;
        }
        let now = self.started.elapsed();
        let mut r = lock(&self.receiving);
        let r = &mut *r;
        if !r.members.contains_key(&from) && r.members.len() >= MAX_MEMBERS {
            return None;
        }
        let member = r.members.entry(from).or_insert_with(Member::new);
        if let Some(seq) = rtp::transport_seq(packet) {
            r.last_sender = from;
            r.feedback.add(seq, now);
        }

        let probe = header.payload_type == rtp::PT_VIDEO_PROBE;
        let video = probe || rtp::is_video(header.payload_type);
        if !video && !rtp::is_group_audio(header.payload_type) {
            return None;
        }
        let track = if video {
            &mut member.video
        } else {
            &mut member.audio
        };
        if track.last.elapsed() > FORGET {
            *track = Track::new(if video {
                rtp::VIDEO_CLOCK
            } else {
                rtp::AUDIO_CLOCK
            });
            if video {
                member.layers = Layers::default();
            }
        }
        let index = track.numbers.index(header.seq);
        if probe {
            // Not encrypted, so it says nothing about the way.
            if track.numbers.is_near(index) {
                track.numbers.accept(index, header.timestamp, now);
            }
            return None;
        }
        let fits = if video { is_h264 } else { is_opus };
        let Some(plain) = track.open(&self.keys, packet, fits) else {
            self.totals[2].fetch_add(1, Ordering::Relaxed);
            return None;
        };
        self.totals[usize::from(video)].fetch_add(1, Ordering::Relaxed);
        track.last = Instant::now();
        if !track.numbers.accept(index, header.timestamp, now) {
            return None;
        }
        let packet = rtp::parse(&plain)?;
        if !video {
            self.audio_packets.fetch_add(1, Ordering::Relaxed);
            return Some(Received::Audio {
                from,
                index,
                opus: packet.payload,
            });
        }
        let layer = rtp::layer(&plain).unwrap_or(rtp::Layer {
            id: 0,
            target: 0,
            number: header.seq,
        });
        let (frames, lost) = member.layers.push(layer, packet, now);
        let missing = member.layers.missing(layer.id);
        if !missing.is_empty() {
            member.asked_again += 1;
            let request = rtcp::missing_in_layer(self.own_id, from, layer.id, &missing);
            self.link.send_relay(Stream::VideoRtcp, &request);
        }
        let count = u32::try_from(frames.len()).unwrap_or_default();
        member.pictures += count;
        member.gaps += u32::from(lost);
        self.pictures.fetch_add(count, Ordering::Relaxed);
        Some(Received::Video { from, frames, lost })
    }

    pub fn receive_rtcp(&self, video: bool, data: &[u8]) {
        for note in rtcp::parse(data) {
            match note {
                Note::KeyFrameWanted => {
                    self.repaired[2].fetch_add(1, Ordering::Relaxed);
                    self.key_frame_wanted.store(true, Ordering::Relaxed);
                }
                Note::Arrival(of, loss, round_trip) if video && of == self.own_id => {
                    lock(&self.pace).report(loss, round_trip, self.started.elapsed());
                }
                Note::Missing(numbers) if video => {
                    self.send_again(numbers, |packet| rtp::parse_header(packet).map(|h| h.seq));
                }
                Note::MissingInLayer(numbers) if video => {
                    self.send_again(numbers, |packet| rtp::layer(packet).map(|l| l.number));
                }
                Note::SenderReport(_)
                | Note::Arrival(..)
                | Note::Missing(_)
                | Note::MissingInLayer(_) => {}
            }
        }
    }

    /// What went through, to see afterwards which half of a bad call failed.
    pub fn log_totals(&self, call_id: u32) {
        let [audio, video, refused] = [0, 1, 2].map(|i| self.totals[i].load(Ordering::Relaxed));
        let [again, unknown, key_frames] =
            [0, 1, 2].map(|i| self.repaired[i].load(Ordering::Relaxed));
        let (audio_sent, video_sent, video_octets) = {
            let sent = lock(&self.sending);
            let video = sent.video_sent;
            (sent.audio_sent.packets, video.packets, video.octets)
        };
        let rate = self.video_bit_rate();
        let (loss, round_trip) = {
            let pace = lock(&self.pace);
            (pace.loss, pace.round_trip)
        };
        let (ways, pictures): (Vec<_>, Vec<_>) = lock(&self.receiving)
            .members
            .values()
            .map(|m| {
                let ways = (m.audio.ways.first().copied(), m.video.ways.first().copied());
                (ways, (m.pictures, m.gaps, m.asked_again))
            })
            .unzip();
        tracing::info!(
            call_id,
            audio,
            video,
            refused,
            audio_sent,
            video_sent,
            rate,
            loss,
            video_octets,
            ?round_trip,
            again,
            unknown,
            key_frames,
            ?pictures,
            ?ways,
            "group call media"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "the-key-of-the-group-and-its-salt";

    fn media(key: Option<&str>, own: u32) -> GroupMedia {
        let link = Link::new(1, false).unwrap();
        GroupMedia::new(link, own, key, "S".repeat(154), true, false).unwrap()
    }

    /// What a member with this key sends as its `n`th packet after `rollovers`.
    fn voice(key: &str, n: u16, rollovers: u32) -> Vec<u8> {
        let mut packet = Packetizer::for_group(7).audio(&[0x48, 1, 2, 3]).0;
        packet[2..4].copy_from_slice(&n.to_be_bytes());
        let key = SrtpKey::new(key.as_bytes()).unwrap();
        key.apply_group(&packet, rollovers).unwrap()
    }

    fn heard(media: &GroupMedia, packet: &[u8]) -> bool {
        let opus = vec![0x48, 1, 2, 3];
        matches!(media.receive(packet), Some(Received::Audio { from: 7, opus: o, .. }) if o == opus)
    }

    /// Some packets may be read wrongly before the way is found, none after.
    #[test]
    fn finds_the_key_and_the_rollover_of_a_member() {
        let session = "S".repeat(154);
        for (key, rollovers) in [(KEY, 0), (KEY, 2), (session.as_str(), 0), (&session, 3)] {
            let media = media(Some(KEY), 9);
            for n in 65_500..65_520 {
                media.receive(&voice(key, n, rollovers));
            }
            for n in 65_520..65_535 {
                assert!(heard(&media, &voice(key, n, rollovers)), "{rollovers}");
            }
            assert!(heard(&media, &voice(key, 1, rollovers)), "past zero");
        }
        // Another key from one packet to the next, or a rollover that is counted after all.
        let media = media(Some(KEY), 9);
        for n in 0..20 {
            assert!(heard(&media, &voice(KEY, n, 0)));
        }
        for n in 20..80 {
            media.receive(&voice(&session, n, 1));
        }
        assert!(heard(&media, &voice(&session, 80, 1)));
    }

    /// A member whose packets go to `server`.
    fn member(id: u32, server: &std::net::UdpSocket) -> GroupMedia {
        let mut link = Link::new(1, false).unwrap();
        link.relay = Some(crate::link::Relay {
            addr: server.local_addr().unwrap(),
            stream_id: [1; 4],
            own_id: id,
        });
        GroupMedia::new(link, id, Some(KEY), String::new(), true, false).unwrap()
    }

    fn server() -> std::net::UdpSocket {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let wait = Some(Duration::from_millis(20));
        server.set_read_timeout(wait).unwrap();
        server
    }

    /// The next packet, without the relay's head.
    fn next(server: &std::net::UdpSocket) -> Option<Vec<u8>> {
        let mut buf = [0; 2048];
        let len = server.recv(&mut buf).ok()?;
        Some(buf[5..len].to_vec())
    }

    #[test]
    fn a_missing_packet_is_sent_again() {
        let server = server();
        let media = member(7, &server);
        media.send_video(&[&[0, 0, 0, 1, 0x65][..], &[1; 3000]].concat(), 0);
        for _ in 0..20 {
            media.send_due_video(crate::outbox::STEP);
        }
        let sent: Vec<_> = (0..3).map(|_| next(&server).unwrap()).collect();
        let number = |packet: &[u8]| rtp::layer(packet).map(|l| l.number);
        assert_eq!(number(&sent[1]), Some(2));
        // One that never was, too.
        let nack = rtcp::missing_in_layer(9, 7, 0, &[2, 18]);
        media.receive_rtcp(true, &nack);
        let again = next(&server).unwrap();
        assert_eq!(number(&again), Some(2));
        assert_eq!(again[2..4], sent[1][2..4], "the same packet");
        assert_eq!(rtp::transport_seq(&again), Some(4), "a number of its own");
        assert_ne!(again[17..20], sent[1][17..20], "and its own time");
        assert_eq!(next(&server), None);
    }

    /// Every seventh packet is lost on the way, and no key frame comes after the first.
    #[test]
    fn a_picture_stays_whole_on_a_lossy_line() {
        let server = server();
        let (sender, viewer) = (member(7, &server), member(9, &server));
        let (mut passed, mut shown) = (0, 0);
        for n in 0..60u8 {
            let kind = if n == 0 { 0x65 } else { 0x41 };
            let frame = [&[0, 0, 0, 1, kind][..], &[n | 1; 3000]].concat();
            sender.send_video(&frame, u64::from(n) * 33_000);
            for _ in 0..7 {
                sender.send_due_video(crate::outbox::STEP);
            }
            while let Some(packet) = next(&server) {
                if packet[1] == 205 {
                    sender.receive_rtcp(true, &packet);
                    continue;
                }
                passed += 1;
                if passed % 7 != 0
                    && let Some(Received::Video { frames, lost, .. }) = viewer.receive(&packet)
                {
                    assert!(!lost, "{n}");
                    shown += frames.len();
                }
            }
        }
        // The last ones may still wait for a packet.
        assert!(shown >= 57, "{shown} of 60");
    }

    #[test]
    fn our_own_and_strange_packets_are_dropped() {
        let media = media(None, 7);
        assert_eq!(media.receive(&voice(KEY, 1, 0)), None);
        assert_eq!(media.receive(&[0x80, 112]), None);
        for i in 0..2000u32 {
            let mut junk = rand::random::<[u8; 40]>();
            junk[0] = 0x80 | junk[0] & 0x1f;
            junk[1] = [97, 98, 100, 112, 61][i as usize % 5];
            media.receive(&junk);
        }
        assert!(lock(&media.receiving).members.len() <= MAX_MEMBERS);
        let link = Link::new(1, false).unwrap();
        assert!(GroupMedia::new(link, 1, None, "short".to_owned(), true, true).is_none());
    }
}
