//! The encrypted media of one call: packets out over the relay and the direct path, packets in
//! checked, decrypted and counted.
//!
//! Which string is the media key differs between Zalo clients, so every plausible one is tried
//! until a packet passes authentication; from then on that key serves both directions.
//!
//! Ported from zalux-r `zalo-core/src/call/transport.rs` (GPL-3.0-only, see NOTICE.md).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::link::{Link, lock};
use crate::pace::Pace;
use crate::packet::Stream;
use crate::rtcp::{self, Feedback, Incoming, Note};
use crate::rtp::{self, Packetizer, RtpPacket};
use crate::srtp::{KEY_LEN, SrtpKey, TagLen};

/// At most one key frame request in this time.
const KEY_FRAME_INTERVAL: Duration = Duration::from_millis(600);
/// Video packets sent in one go, so that a key frame does not overflow a router's queue.
const VIDEO_BURST: usize = 4;
/// Video packets kept to send again, more than a second's.
const KEPT_PACKETS: usize = 256;

struct Keys {
    /// Most likely first, never empty.
    list: Vec<SrtpKey>,
    active: usize,
    tag: TagLen,
    /// A packet passed with `active`.
    proven: bool,
}

/// Every key the strings of a call can stand for, most likely first.
fn candidate_keys(own: &[&str], session: &str) -> Vec<SrtpKey> {
    let bytes = session.as_bytes();
    let mut keys: Vec<SrtpKey> = own
        .iter()
        .chain([&session])
        .filter_map(|k| SrtpKey::new(k.as_bytes()))
        .collect();
    keys.extend(
        own.iter()
            .chain([&session])
            .filter_map(|k| SrtpKey::from_base64(k)),
    );
    keys.extend(
        [
            bytes.get(KEY_LEN..),
            bytes.get(2 * KEY_LEN..),
            bytes.len().checked_sub(KEY_LEN).map(|at| &bytes[at..]),
        ]
        .into_iter()
        .flatten()
        .filter_map(SrtpKey::new),
    );
    let mut unique: Vec<SrtpKey> = Vec::new();
    for key in keys {
        if !unique.contains(&key) {
            unique.push(key);
        }
    }
    unique
}

struct Receiving {
    audio: Incoming,
    video: Incoming,
    feedback: Feedback,
    peer_ssrc: u32,
    video_ssrc: u32,
    /// The peer's last audio sender report.
    sender_report: Option<(u32, Instant)>,
    last_video: Option<Instant>,
    last_key_frame_request: Option<Instant>,
}

/// One authenticated packet.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// An Opus packet with its index (rollover and number).
    Audio(u64, Vec<u8>),
    Video(RtpPacket, u32),
    /// A number of the video stream used by a bandwidth probe.
    Probe(u64),
}

/// Where our own video goes.
pub trait VideoOut: Send + Sync {
    /// One encoded H.264 frame, in Annex-B.
    fn send_video(&self, annexb: &[u8], capture_us: u64);
    /// Bits a second for our video, as the line allows now.
    fn video_bit_rate(&self) -> u32;
    /// True once after a key frame was asked for.
    fn take_key_frame_wanted(&self) -> bool;
}

pub struct Media {
    pub link: Link,
    own_id: u32,
    peer_id: u32,
    /// SSRC of what goes through the relay: the id the stream was opened with.
    relay_ssrc: u32,
    started: Instant,
    keys: Mutex<Keys>,
    sending: Mutex<Packetizer>,
    receiving: Mutex<Receiving>,
    audio_packets: AtomicU32,
    /// Whole pictures of the peer since the last status.
    pub pictures: AtomicU32,
    /// For the log at the end of the call: audio and video packets taken, and those refused.
    totals: [AtomicU32; 3],
    /// The peer asked for a key frame of our video.
    key_frame_wanted: AtomicBool,
    pace: Mutex<Pace>,
    kept: Kept,
    /// For the log: video packets sent again, and key frames asked for.
    repaired: [AtomicU32; 2],
}

/// Our last video packets before encryption, each with its rollover counter.
#[derive(Default)]
pub struct Kept(Mutex<VecDeque<(Vec<u8>, u32)>>);

impl Kept {
    /// Keeps `packets` and sends each, a few at a time.
    pub fn send(&self, packets: Vec<(Vec<u8>, u32)>, send: impl Fn((Vec<u8>, u32))) {
        for (i, packet) in packets.into_iter().enumerate() {
            if i > 0 && i % VIDEO_BURST == 0 {
                std::thread::sleep(Duration::from_micros(250));
            }
            {
                let mut kept = lock(&self.0);
                if kept.len() == KEPT_PACKETS {
                    kept.pop_front();
                }
                kept.push_back(packet.clone());
            }
            send(packet);
        }
    }

    pub fn find(&self, seq: u16) -> Option<(Vec<u8>, u32)> {
        lock(&self.0)
            .iter()
            .rfind(|(p, _)| p[2..4] == seq.to_be_bytes())
            .cloned()
    }
}

impl VideoOut for Media {
    fn send_video(&self, annexb: &[u8], capture_us: u64) {
        let packets = lock(&self.sending).video(annexb, capture_us);
        self.kept.send(packets, |p| self.send(Stream::Video, p));
    }

    fn video_bit_rate(&self) -> u32 {
        lock(&self.pace).rate
    }

    fn take_key_frame_wanted(&self) -> bool {
        self.key_frame_wanted.swap(false, Ordering::Relaxed)
    }
}

impl Media {
    /// `own_keys` are the media keys the server or the peer named, best first; `session` is the
    /// fallback. `None` when none of them is long enough.
    pub fn new(
        link: Link,
        own_id: u32,
        peer_id: u32,
        relay_ssrc: u32,
        own_keys: &[&str],
        session: &str,
    ) -> Option<Self> {
        let list = candidate_keys(own_keys, session);
        if list.is_empty() {
            return None;
        }
        Some(Self {
            link,
            own_id,
            peer_id,
            relay_ssrc,
            started: Instant::now(),
            keys: Mutex::new(Keys {
                list,
                active: 0,
                tag: TagLen::Bits80,
                proven: false,
            }),
            sending: Mutex::new(Packetizer::new(relay_ssrc)),
            receiving: Mutex::new(Receiving {
                audio: Incoming::new(rtp::AUDIO_CLOCK),
                video: Incoming::new(rtp::VIDEO_CLOCK),
                feedback: Feedback::default(),
                peer_ssrc: peer_id,
                video_ssrc: 0,
                sender_report: None,
                last_video: None,
                last_key_frame_request: None,
            }),
            audio_packets: AtomicU32::new(0),
            pictures: AtomicU32::new(0),
            totals: Default::default(),
            key_frame_wanted: AtomicBool::new(false),
            pace: Mutex::default(),
            kept: Kept::default(),
            repaired: Default::default(),
        })
    }

    /// The peer named another key in the middle of the call.
    pub fn add_key(&self, key: &str) {
        let mut keys = lock(&self.keys);
        for key in candidate_keys(&[key], "") {
            if !keys.list.contains(&key) {
                keys.list.push(key);
                keys.proven = false;
            }
        }
    }

    // ------------------------------------------------------------ sending

    fn send(&self, stream: Stream, (mut packet, roc): (Vec<u8>, u32)) {
        let (key, tag) = {
            let keys = lock(&self.keys);
            (keys.list[keys.active].clone(), keys.tag)
        };
        let direct = self.link.direct_alive();
        // Audio takes both paths (the copies are dropped on arrival); video takes the better one.
        if !(direct && stream == Stream::Video)
            && let Some(srtp) = key.protect(&packet, roc, tag)
        {
            self.link.send_relay(stream, &srtp);
        }
        if direct || stream == Stream::Audio {
            packet[8..12].copy_from_slice(&self.own_id.to_be_bytes());
            if let Some(srtp) = key.protect(&packet, roc, tag) {
                self.link.send_direct(stream, &srtp);
            }
        }
    }

    pub fn send_audio(&self, opus: &[u8]) {
        let packet = lock(&self.sending).audio(opus);
        self.send(Stream::Audio, packet);
    }

    /// Sends the video packets with these numbers once more. Without it the peer's picture stands
    /// still until the next key frame.
    fn send_again(&self, missing: &[u16]) {
        for seq in missing {
            if let Some((mut packet, roc)) = self.kept.find(*seq) {
                rtp::set_transport_seq(&mut packet, lock(&self.sending).next_transport_seq());
                self.repaired[0].fetch_add(1, Ordering::Relaxed);
                self.send(Stream::Video, (packet, roc));
            }
        }
    }

    fn send_rtcp(&self, stream: Stream, packet: &[u8]) {
        self.link.send_relay(stream, packet);
        self.link.send_direct(stream, packet);
    }

    pub fn send_feedback(&self) {
        let packets = {
            let mut r = lock(&self.receiving);
            let peer = r.peer_ssrc;
            r.feedback.take(self.own_id, peer)
        };
        for packet in packets {
            self.send_rtcp(Stream::AudioRtcp, &packet);
        }
    }

    pub fn send_audio_report(&self) {
        let sent = lock(&self.sending).audio_sent;
        let report = {
            let mut r = lock(&self.receiving);
            let last = r.sender_report.map(|(ntp, at)| (ntp, at.elapsed()));
            let peer = r.peer_ssrc;
            rtcp::report(self.own_id, peer, sent, &mut r.audio, last)
        };
        if let Some(report) = report {
            self.send_rtcp(Stream::AudioRtcp, &report);
        }
    }

    pub fn send_video_report(&self) {
        let sent = lock(&self.sending).video_sent;
        let report = {
            let mut r = lock(&self.receiving);
            let peer = r.video_ssrc;
            rtcp::report(self.own_id, peer, sent, &mut r.video, None)
        };
        if let Some(report) = report {
            self.send_rtcp(Stream::VideoRtcp, &report);
        }
    }

    /// Asks the peer for a key frame, at most every 600 ms.
    pub fn request_key_frame(&self) {
        let peer = {
            let mut r = lock(&self.receiving);
            if r.last_key_frame_request
                .is_some_and(|at| at.elapsed() < KEY_FRAME_INTERVAL)
            {
                return;
            }
            r.last_key_frame_request = Some(Instant::now());
            if r.video_ssrc == 0 {
                r.peer_ssrc
            } else {
                r.video_ssrc
            }
        };
        self.send_rtcp(
            Stream::VideoRtcp,
            &rtcp::key_frame_request(self.own_id, peer),
        );
    }

    /// Says goodbye on every path.
    pub fn send_end(&self) {
        let mut ids = vec![self.own_id, self.relay_ssrc];
        ids.dedup();
        for id in ids {
            let bye = rtcp::bye(id);
            self.send_rtcp(Stream::AudioRtcp, &bye);
            self.send_rtcp(Stream::VideoRtcp, &bye);
        }
        self.link.end();
    }

    // ------------------------------------------------------------ receiving

    /// Checks one SRTP packet. `direct` is the sender when it did not come through the relay.
    pub fn receive(&self, srtp: &[u8], direct: Option<SocketAddr>) -> Option<Received> {
        let header = rtp::parse_header(srtp)?;
        let ours = [self.own_id, self.relay_ssrc].contains(&header.ssrc);
        if header.ssrc == 0 || (ours && header.ssrc != self.peer_id) {
            return None;
        }
        let now = self.started.elapsed();
        let mut r = lock(&self.receiving);
        let video = rtp::is_video(header.payload_type);
        if !video && !rtp::is_audio(header.payload_type) {
            // Probes come unencrypted, so only the relay's are believed. Leaving them out of the
            // feedback reads as a dead line, and the peer then never starts its video.
            if direct.is_some() {
                return None;
            }
            if let Some(seq) = rtp::transport_seq(srtp) {
                r.feedback.add(seq, now);
            }
            let index = r.video.index(header.seq);
            let probe = header.payload_type == rtp::PT_VIDEO_PROBE
                && header.ssrc == r.video_ssrc
                && r.video.is_near(index)
                && r.video.accept(index, header.timestamp, now);
            return probe.then_some(Received::Probe(index));
        }

        let stream = if video { &mut r.video } else { &mut r.audio };
        let index = stream.index(header.seq);
        let roc = u32::try_from(index >> 16).ok()?;
        let Some(plain) = self.decrypt(srtp, roc) else {
            self.totals[2].fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let packet = rtp::parse(&plain)?;
        self.totals[usize::from(video)].fetch_add(1, Ordering::Relaxed);
        if let Some(from) = direct {
            self.link.trust_direct(from);
        }
        let new = stream.accept(index, header.timestamp, now);
        if let Some(seq) = packet.transport_seq {
            r.feedback.add(seq, now);
        }
        if !new {
            return None;
        }
        if video {
            r.video_ssrc = header.ssrc;
            r.last_video = Some(Instant::now());
            Some(Received::Video(packet, roc))
        } else {
            r.peer_ssrc = header.ssrc;
            self.audio_packets.fetch_add(1, Ordering::Relaxed);
            Some(Received::Audio(index, packet.payload))
        }
    }

    fn decrypt(&self, srtp: &[u8], roc: u32) -> Option<Vec<u8>> {
        let mut keys = lock(&self.keys);
        if let Some(rtp) = keys.list[keys.active].unprotect(srtp, roc, keys.tag) {
            if !keys.proven {
                tracing::info!(candidate = keys.active, "call media key works");
            }
            keys.proven = true;
            return Some(rtp);
        }
        if keys.proven {
            return None;
        }
        let (active, tag, rtp) = keys.list.iter().enumerate().find_map(|(i, key)| {
            [TagLen::Bits80, TagLen::Bits32]
                .into_iter()
                .find_map(|tag| Some((i, tag, key.unprotect(srtp, roc, tag)?)))
        })?;
        tracing::info!(candidate = active, ?tag, "call media key found");
        (keys.active, keys.tag, keys.proven) = (active, tag, true);
        Some(rtp)
    }

    pub fn receive_rtcp(&self, video: bool, data: &[u8]) {
        for note in rtcp::parse(data) {
            match note {
                Note::SenderReport(ntp) if !video => {
                    lock(&self.receiving).sender_report = Some((ntp, Instant::now()));
                }
                Note::KeyFrameWanted => {
                    self.repaired[1].fetch_add(1, Ordering::Relaxed);
                    self.key_frame_wanted.store(true, Ordering::Relaxed);
                }
                Note::Arrival(_, loss, round_trip) if video => {
                    lock(&self.pace).report(loss, round_trip, self.started.elapsed());
                }
                Note::Missing(numbers) if video => self.send_again(&numbers),
                Note::SenderReport(_) | Note::Arrival(..) | Note::Missing(_) => {}
            }
        }
    }

    /// Audio packets since the last call.
    pub fn take_audio_packets(&self) -> u32 {
        self.audio_packets.swap(0, Ordering::Relaxed)
    }

    /// What went through, to see afterwards which half of a bad call failed.
    pub fn log_totals(&self, call_id: u32) {
        let [audio, video, refused] = [0, 1, 2].map(|i| self.totals[i].load(Ordering::Relaxed));
        let (audio_sent, video_sent, video_octets) = {
            let sent = lock(&self.sending);
            let video = sent.video_sent;
            (sent.audio_sent.packets, video.packets, video.octets)
        };
        let [again, key_frames] = [0, 1].map(|i| self.repaired[i].load(Ordering::Relaxed));
        {
            let pace = lock(&self.pace);
            let (rate, loss, round_trip) = (pace.rate, pace.loss, pace.round_trip);
            tracing::info!(
                video_octets,
                rate,
                loss,
                ?round_trip,
                again,
                key_frames,
                "call video"
            );
        }
        tracing::info!(
            call_id,
            audio_sent,
            video_sent,
            audio,
            video,
            refused,
            relay = self.link.relay.is_some(),
            direct = self.link.direct_alive(),
            "call packets"
        );
    }

    /// Time since the last video packet, `None` before the first.
    pub fn video_silence(&self) -> Option<Duration> {
        lock(&self.receiving).last_video.map(|at| at.elapsed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Relay;

    const SESSION: &str =
        "SessionStringOfTheCallWithMoreThanSixtyCharactersSoThatOffsetsExistToo0123";

    fn media(own_id: u32, peer_id: u32, keys: &[&str]) -> Media {
        let link = Link::new(77, own_id < peer_id).unwrap();
        Media::new(link, own_id, peer_id, own_id, keys, SESSION).unwrap()
    }

    fn sealed(m: &Media, opus: &[u8]) -> Vec<u8> {
        let (packet, roc) = lock(&m.sending).audio(opus);
        let keys = lock(&m.keys);
        keys.list[keys.active]
            .protect(&packet, roc, keys.tag)
            .unwrap()
    }

    #[test]
    fn finds_the_key_the_peer_uses_and_answers_with_it() {
        let peer_key = "the-key-the-peer-announced-later";
        let a = media(1, 2, &[]);
        let b = media(2, 1, &[peer_key]);
        let packet = sealed(&b, &[1, 2, 3]);
        assert_eq!(a.receive(&packet, None), None, "unknown key");
        a.add_key(peer_key);
        assert!(matches!(
            a.receive(&packet, None),
            Some(Received::Audio(_, opus)) if opus == [1, 2, 3]
        ));
        assert_eq!(a.receive(&packet, None), None, "a copy");
        let back = sealed(&a, &[4]);
        assert!(b.receive(&back, None).is_some());
        assert_eq!(a.receive(&back, None), None, "our own echo");

        // Another place in the session string, and the short tag.
        let c = media(1, 2, &[]);
        lock(&b.keys).list = vec![SrtpKey::new(&SESSION.as_bytes()[KEY_LEN..]).unwrap()];
        lock(&b.keys).tag = TagLen::Bits32;
        assert!(c.receive(&sealed(&b, &[5]), None).is_some());
        assert_eq!(lock(&c.keys).tag, TagLen::Bits32);
    }

    #[test]
    fn a_forged_packet_moves_nothing() {
        let a = media(1, 2, &[]);
        let b = media(2, 1, &[]);
        let from = "192.0.2.7:99".parse().unwrap();
        let mut packet = sealed(&b, &[1, 2, 3]);
        packet[2] ^= 0x80;
        assert_eq!(a.receive(&packet, Some(from)), None);
        assert!(!a.link.direct_alive());
        assert!(lock(&a.receiving).feedback.take(1, 2).is_empty());
        assert!(a.receive(&sealed(&b, &[1]), Some(from)).is_some());
        assert!(a.link.direct_alive());
        assert_eq!(a.take_audio_packets(), 1);
    }

    #[test]
    fn probes_are_acknowledged_and_reported() {
        let a = media(1, 2, &[]);
        let b = media(2, 1, &[]);
        let nal = [0, 0, 0, 1, 0x65, 7];
        let (video, roc) = lock(&b.sending).video(&nal, 0).remove(0);
        let srtp = lock(&b.keys).list[0]
            .protect(&video, roc, TagLen::Bits80)
            .unwrap();
        assert!(matches!(
            a.receive(&srtp, None),
            Some(Received::Video(p, 0)) if p.payload == nal
        ));
        let mut header = rtp::parse_header(&video).unwrap();
        header.payload_type = rtp::PT_VIDEO_PROBE;
        header.seq += 1;
        let probe = rtp::build(header, 9, &[0; 8]);
        let from = "192.0.2.7:99".parse().unwrap();
        assert_eq!(a.receive(&probe, Some(from)), None);
        assert_eq!(
            a.receive(&probe, None),
            Some(Received::Probe(u64::from(header.seq)))
        );
        let feedback = lock(&a.receiving).feedback.take(1, 2);
        assert_eq!(feedback[0][12..16], [0, 1, 0, 9], "numbers 1 to 9");
    }

    #[test]
    fn both_paths_carry_audio_and_one_carries_video() {
        let relay = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        for s in [&relay, &peer] {
            s.set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
        }
        let mut link = Link::new(77, true).unwrap();
        link.relay = Some(Relay {
            addr: relay.local_addr().unwrap(),
            stream_id: [1; 4],
            own_id: 1,
        });
        let m = Media::new(link, 1, 2, 1, &[], SESSION).unwrap();
        let kinds = |s: &std::net::UdpSocket, at: usize| {
            let mut buf = [0; 2048];
            let mut out = Vec::new();
            while s.recv_from(&mut buf).is_ok() {
                out.push(buf[at]);
            }
            out
        };
        let frame = [0, 0, 0, 1, 0x65, 7];
        m.send_audio(&[1]);
        m.send_video(&frame, 0);
        assert_eq!(kinds(&relay, 0), [0x03, 0x0d]);
        m.link.trust_direct(peer.local_addr().unwrap());
        m.send_audio(&[1]);
        m.send_video(&frame, 40_000);
        assert_eq!(kinds(&relay, 0), [0x03]);
        assert_eq!(kinds(&peer, 7), [0x06, 0x08]);
        m.request_key_frame();
        m.request_key_frame();
        assert_eq!(kinds(&relay, 0), [0x0f], "one request only");
        kinds(&peer, 7);

        // The peer misses the second frame.
        let number = {
            let kept = lock(&m.kept.0);
            [kept[1].0[2], kept[1].0[3]]
        };
        let nack = |number: [u8; 2]| {
            let [high, low] = number;
            [0x81, 205, 0, 3, 0, 0, 0, 2, 0, 0, 0, 1, high, low, 0, 0]
        };
        m.receive_rtcp(true, &nack(number));
        m.receive_rtcp(true, &nack([0xff, 0xff]));
        let mut buf = [0; 2048];
        let (len, _) = peer.recv_from(&mut buf).unwrap();
        let again = &buf[9..len];
        assert_eq!((buf[7], &again[2..4]), (0x08, &number[..]));
        assert_eq!(
            rtp::transport_seq(again),
            Some(5),
            "a new number of its own"
        );
        assert!(kinds(&peer, 7).is_empty(), "nothing for an unknown number");
    }
}
