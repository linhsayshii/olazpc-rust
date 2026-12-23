//! RTP packets of a call: building, parsing, and cutting an H.264 frame into packets.
//!
//! Every packet carries the transport-wide sequence number (RFC 8285 extension id 5), shared by
//! audio and video, while each of the two streams counts its own `seq`. Group calls have other
//! extensions, see [`Packetizer::for_group`].
//!
//! Ported from zalux-r `zalo-core/src/call/rtp.rs` (GPL-3.0-only, see NOTICE.md).

use crate::rtcp;
use std::time::{Duration, Instant};

pub const PT_OPUS: u8 = 112;
/// What some members of a group call send instead.
pub const PT_OPUS_GROUP: u8 = 61;
pub const PT_OPUS_GROUP_2: u8 = 109;
/// H.264 frame without parameter sets.
pub const PT_H264: u8 = 97;
/// H.264 key frame with its parameter sets.
pub const PT_H264_KEY: u8 = 98;
/// Bandwidth probe, in the same `seq` space as the video: acknowledged, never decoded.
pub const PT_VIDEO_PROBE: u8 = 100;
pub const PT_HEVC_KEY: u8 = 121;
pub const PT_HEVC: u8 = 122;

pub const AUDIO_CLOCK: u32 = 16_000;
/// Samples of one 20 ms Opus frame.
pub const FRAME_SAMPLES: usize = 320;
pub const VIDEO_CLOCK: u32 = 90_000;
const VIDEO_CHUNK: usize = 1140;

pub fn is_audio(payload_type: u8) -> bool {
    payload_type == PT_OPUS
}

/// Group calls: phones do not agree on the type.
pub fn is_group_audio(payload_type: u8) -> bool {
    matches!(payload_type, PT_OPUS | PT_OPUS_GROUP | PT_OPUS_GROUP_2)
}

pub fn is_hevc(payload_type: u8) -> bool {
    matches!(payload_type, PT_HEVC | PT_HEVC_KEY)
}

pub fn is_video(payload_type: u8) -> bool {
    matches!(payload_type, PT_H264 | PT_H264_KEY) || is_hevc(payload_type)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket {
    pub payload_type: u8,
    pub marker: bool,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    /// Transport-wide sequence number.
    pub transport_seq: Option<u16>,
    pub payload: Vec<u8>,
}

/// Fixed header fields, readable before decryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtpHeader {
    pub payload_type: u8,
    pub marker: bool,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Length of the header with its contributing sources and extension, `None` when this is not RTP.
pub fn header_len(packet: &[u8]) -> Option<usize> {
    if packet.len() < 12 || packet[0] >> 6 != 2 {
        return None;
    }
    let mut len = 12 + 4 * usize::from(packet[0] & 0x0f);
    if packet[0] & 0x10 != 0 {
        if packet.len() < len + 4 {
            return None;
        }
        len += 4 + 4 * usize::from(be16(packet, len + 2));
    }
    (packet.len() >= len).then_some(len)
}

pub fn parse_header(packet: &[u8]) -> Option<RtpHeader> {
    header_len(packet)?;
    Some(RtpHeader {
        payload_type: packet[1] & 0x7f,
        marker: packet[1] & 0x80 != 0,
        seq: be16(packet, 2),
        timestamp: be32(packet, 4),
        ssrc: be32(packet, 8),
    })
}

/// Where the `size` bytes of extension `id` stand; the extensions are not encrypted by SRTP.
fn extension_at(packet: &[u8], id: u8, size: usize) -> Option<usize> {
    let end = header_len(packet)?;
    let start = 12 + 4 * usize::from(packet[0] & 0x0f);
    if packet[0] & 0x10 == 0 || be16(packet, start) != 0xbede {
        return None;
    }
    let mut at = start + 4;
    while at < end {
        let head = packet[at];
        if head == 0 {
            at += 1;
            continue;
        }
        let len = usize::from(head & 0x0f) + 1;
        if head >> 4 == 15 || at + 1 + len > end {
            return None;
        }
        if head >> 4 == id && len == size {
            return Some(at + 1);
        }
        at += 1 + len;
    }
    None
}

pub fn transport_seq(packet: &[u8]) -> Option<u16> {
    extension_at(packet, 5, 2).map(|at| be16(packet, at))
}

/// Which of the up to three qualities of a group call's video a packet belongs to: 0 is the
/// lowest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    pub id: u8,
    /// The quality the receiver is to show.
    pub target: u8,
    /// Counts the packets of this quality. The server leaves out the qualities that we did not
    /// ask for, so only this number tells whether something is missing.
    pub number: u16,
}

pub fn layer(packet: &[u8]) -> Option<Layer> {
    let at = extension_at(packet, 12, 3)?;
    // On the wire a quality of the picture counts three; what is between are rates of pictures.
    Some(Layer {
        id: (packet[at] >> 4) / 3,
        target: (packet[at] & 0x0f) / 3,
        number: be16(packet, at + 1),
    })
}

pub fn parse(packet: &[u8]) -> Option<RtpPacket> {
    let header = parse_header(packet)?;
    Some(RtpPacket {
        payload_type: header.payload_type,
        marker: header.marker,
        seq: header.seq,
        timestamp: header.timestamp,
        ssrc: header.ssrc,
        transport_seq: transport_seq(packet),
        payload: packet[header_len(packet)?..].to_vec(),
    })
}

pub fn build(header: RtpHeader, transport_seq: u16, payload: &[u8]) -> Vec<u8> {
    let [high, low] = transport_seq.to_be_bytes();
    build_with(header, &[[0x51, high, low, 0]], payload)
}

fn build_with(header: RtpHeader, extension: &[[u8; 4]], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 4 * extension.len() + payload.len());
    out.push(0x90); // version 2 with an extension
    out.push(u8::from(header.marker) << 7 | (header.payload_type & 0x7f));
    out.extend_from_slice(&header.seq.to_be_bytes());
    out.extend_from_slice(&header.timestamp.to_be_bytes());
    out.extend_from_slice(&header.ssrc.to_be_bytes());
    out.extend_from_slice(&[0xbe, 0xde, 0]);
    out.push(u8::try_from(extension.len()).unwrap_or_default());
    out.extend_from_slice(extension.as_flattened());
    out.extend_from_slice(payload);
    out
}

/// Numbers a packet that goes out now, for the first time or again. In a group call it also gets
/// the time: 18 bits after the point of the seconds. By both the other side measures the line.
pub fn stamp(packet: &mut [u8], transport_seq: u16) {
    if let Some(at) = extension_at(packet, 5, 2) {
        packet[at..at + 2].copy_from_slice(&transport_seq.to_be_bytes());
    }
    if let Some(at) = extension_at(packet, 3, 3) {
        let (seconds, fraction) = rtcp::ntp_now();
        let time = seconds << 18 | fraction >> 14;
        packet[at..at + 3].copy_from_slice(&time.to_be_bytes()[1..]);
    }
}

/// Now, as extension 13 carries it: NTP time without its first byte.
fn ntp_low() -> [u8; 7] {
    let (seconds, fraction) = rtcp::ntp_now();
    let ([_, a, b, c], [d, e, f, g]) = (seconds.to_be_bytes(), fraction.to_be_bytes());
    [a, b, c, d, e, f, g]
}

/// Extensions of a voice packet in a group call: level (2) and time (13). The level is what Zalo
/// PC always sends.
fn group_audio_extension() -> [[u8; 4]; 3] {
    let [a, b, c, d, e, f, g] = ntp_low();
    [[0x20, 0x50, 0xd6, a], [b, c, d, e], [f, g, 0, 0]]
}

/// Extensions of a video packet in a group call: when it goes out (3) and its transport number
/// (5), both left open for [`stamp`], quality layer with the packet's number in it (12) and time
/// (13). The server passes on no video without them, and a wrong time leaves the picture black.
fn group_video_extension(layer: [u8; 3], time: [u8; 7]) -> [[u8; 4]; 5] {
    let [l, m, n] = layer;
    let [a, b, c, d, e, f, g] = time;
    [
        [0x32, 0, 0, 0],
        [0x51, 0, 0, 0xc2],
        [l, m, n, 0xd6],
        [a, b, c, d],
        [e, f, g, 0],
    ]
}

/// Splits an Annex-B stream into NAL units without their start codes.
pub fn split_nals(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 2 < stream.len() {
        if stream[at..].starts_with(&[0, 0, 1]) {
            starts.push(at);
            at += 3;
        } else {
            at += 1;
        }
    }
    if starts.is_empty() && !stream.is_empty() {
        return vec![stream];
    }
    let ends = starts.iter().skip(1).copied().chain([stream.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            let nal = &stream[start + 3..end];
            // Zeros here belong to the next 4-byte start code: a NAL unit never ends in one.
            let len = nal.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
            &nal[..len]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

pub fn push_nal(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

/// Cuts a frame into payloads of at most 1140 bytes, marked `1c 80` first, `1c 00`, `1c 40` last.
/// A frame that fits goes out whole, without the mark.
fn split_frame(frame: &[u8]) -> Vec<Vec<u8>> {
    if frame.len() <= VIDEO_CHUNK {
        return vec![frame.to_vec()];
    }
    let count = frame.len().div_ceil(VIDEO_CHUNK);
    frame
        .chunks(VIDEO_CHUNK)
        .enumerate()
        .map(|(i, chunk)| {
            let mark = match i {
                0 => 0x80,
                i if i + 1 == count => 0x40,
                _ => 0,
            };
            [&[0x1c, mark], chunk].concat()
        })
        .collect()
}

/// `seq` with its rollover counter.
#[derive(Debug, Default)]
struct SeqCounter {
    seq: u16,
    roc: u32,
}

impl SeqCounter {
    fn next(&mut self) -> (u16, u32) {
        let now = (self.seq, self.roc);
        self.seq = self.seq.wrapping_add(1);
        if self.seq == 0 {
            self.roc = self.roc.wrapping_add(1);
        }
        now
    }
}

/// What a sender report says about one outgoing stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SentStats {
    pub timestamp: u32,
    pub packets: u32,
    pub octets: u32,
}

impl SentStats {
    fn add(&mut self, timestamp: u32, len: usize) {
        self.timestamp = timestamp;
        self.packets = self.packets.wrapping_add(1);
        self.octets = self
            .octets
            .wrapping_add(u32::try_from(len).unwrap_or(u32::MAX));
    }
}

/// Numbers and builds the outgoing packets. Each comes with the rollover counter SRTP needs.
#[derive(Debug)]
pub struct Packetizer {
    ssrc: u32,
    audio: SeqCounter,
    video: SeqCounter,
    transport_seq: u16,
    audio_ts: u32,
    video_ts_base: u32,
    /// Capture time of the first video frame, in microseconds.
    video_start_us: Option<u64>,
    /// In a group call: video packets so far, which extension 12 counts.
    layer_packets: Option<u16>,
    /// When the last video frame came.
    video_at: Option<Instant>,
    pub audio_sent: SentStats,
    pub video_sent: SentStats,
}

impl Packetizer {
    pub fn new(ssrc: u32) -> Self {
        // Starts below 0x4000 so that losing the first packets cannot hide a rollover.
        let seq = || SeqCounter {
            seq: rand::random::<u16>() & 0x3fff,
            roc: 0,
        };
        Self {
            ssrc,
            audio: seq(),
            video: seq(),
            transport_seq: 1,
            audio_ts: 0,
            video_ts_base: rand::random::<u32>() & 0x7fff_ffff,
            video_start_us: None,
            layer_packets: None,
            video_at: None,
            audio_sent: SentStats::default(),
            video_sent: SentStats::default(),
        }
    }

    /// For a group call, whose packets carry other extensions.
    pub fn for_group(ssrc: u32) -> Self {
        Self {
            layer_packets: Some(0),
            ..Self::new(ssrc)
        }
    }

    pub fn next_transport_seq(&mut self) -> u16 {
        let now = self.transport_seq;
        self.transport_seq = now.wrapping_add(1);
        now
    }

    /// One 20 ms Opus frame.
    pub fn audio(&mut self, opus: &[u8]) -> (Vec<u8>, u32) {
        let (seq, roc) = self.audio.next();
        let header = RtpHeader {
            payload_type: PT_OPUS,
            marker: false,
            seq,
            timestamp: self.audio_ts,
            ssrc: self.ssrc,
        };
        self.audio_sent.add(self.audio_ts, opus.len());
        self.audio_ts = self.audio_ts.wrapping_add(AUDIO_CLOCK / 50);
        if self.layer_packets.is_some() {
            return (build_with(header, &group_audio_extension(), opus), roc);
        }
        let transport_seq = self.next_transport_seq();
        (build(header, transport_seq, opus), roc)
    }

    /// A bandwidth probe of a group call: random bytes in the video's numbering, not encrypted.
    /// All of it is padding, and the last byte the lower half of its length.
    pub fn group_probe(&mut self) -> Vec<u8> {
        let (seq, _) = self.video.next();
        let header = RtpHeader {
            payload_type: PT_VIDEO_PROBE,
            marker: false,
            seq,
            timestamp: self.video_sent.timestamp,
            ssrc: self.ssrc,
        };
        let mut filling = rand::random::<[u8; 1000]>();
        filling[999] = 0xe8;
        let mut packet = build_with(header, &group_video_extension([0; 3], [0; 7]), &filling);
        packet[0] |= 0x20;
        stamp(&mut packet, self.next_transport_seq());
        packet
    }

    /// For a sender report: the video clock as it stands now, not at the last frame. The peer
    /// lines our picture up with our voice by it.
    pub fn video_sent_now(&self) -> SentStats {
        let since = self.video_at.map_or(Duration::ZERO, |at| at.elapsed());
        #[expect(clippy::cast_possible_truncation, reason = "RTP time wraps at 32 bits")]
        let ticks = (since.as_micros() * 9 / 100) as u32;
        SentStats {
            timestamp: self.video_sent.timestamp.wrapping_add(ticks),
            ..self.video_sent
        }
    }

    /// One encoded H.264 frame (Annex-B) captured at `capture_us`. The transport-wide number is
    /// left open, for [`stamp`] when a packet really goes out.
    pub fn video(&mut self, annexb: &[u8], capture_us: u64) -> Vec<(Vec<u8>, u32)> {
        let mut params = Vec::new();
        let mut slices = Vec::new();
        let mut key = false;
        for nal in split_nals(annexb) {
            match nal[0] & 0x1f {
                12 => {} // filler
                7 | 8 => {
                    key = true;
                    push_nal(&mut params, nal);
                }
                kind => {
                    key |= kind == 5;
                    push_nal(&mut slices, nal);
                }
            }
        }
        params.extend_from_slice(&slices);
        if params.is_empty() {
            return Vec::new();
        }

        let start = *self.video_start_us.get_or_insert(capture_us);
        #[expect(clippy::cast_possible_truncation, reason = "RTP time wraps at 32 bits")]
        let ticks = (capture_us.saturating_sub(start) * 9 / 100) as u32;
        let mut timestamp = self.video_ts_base.wrapping_add(ticks);
        // Two frames never share a timestamp, and time never runs back (another video source).
        if self.video_sent.packets > 0
            && timestamp
                .wrapping_sub(self.video_sent.timestamp)
                .wrapping_sub(1)
                >= 0x7fff_ffff
        {
            timestamp = self.video_sent.timestamp.wrapping_add(VIDEO_CLOCK / 24);
            self.video_ts_base = timestamp;
            self.video_start_us = Some(capture_us);
        }

        self.video_at = Some(Instant::now());
        let chunks = split_frame(&params);
        let count = chunks.len();
        let time = ntp_low();
        chunks
            .into_iter()
            .enumerate()
            .map(|(i, chunk)| {
                let (seq, roc) = self.video.next();
                let header = RtpHeader {
                    payload_type: if key { PT_H264_KEY } else { PT_H264 },
                    marker: i + 1 == count,
                    seq,
                    timestamp,
                    ssrc: self.ssrc,
                };
                self.video_sent.add(timestamp, chunk.len());
                let Some(number) = &mut self.layer_packets else {
                    return (build(header, 0, &chunk), roc);
                };
                *number = number.wrapping_add(1);
                let [high, low] = number.to_be_bytes();
                // The upper half is this packet's layer, the lower one the best there is. We
                // send one.
                let extension = group_video_extension([0, high, low], time);
                (build_with(header, &extension, &chunk), roc)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(packets: &[(Vec<u8>, u32)]) -> Vec<RtpPacket> {
        packets.iter().map(|(p, _)| parse(p).unwrap()).collect()
    }

    #[test]
    fn audio_and_video_count_apart_but_share_the_transport_seq() {
        let mut p = Packetizer::new(7);
        p.audio = SeqCounter { seq: 10, roc: 0 };
        p.video = SeqCounter { seq: 500, roc: 0 };
        let a1 = parse(&p.audio(&[1, 2, 3]).0).unwrap();
        let v1 = parsed(&p.video(&[0, 0, 0, 1, 0x67, 0x42], 0));
        let a2 = parse(&p.audio(&[4]).0).unwrap();
        assert_eq!((a1.seq, v1[0].seq, a2.seq), (10, 500, 11));
        assert_eq!(a2.timestamp - a1.timestamp, 320);
        assert_eq!([a1.transport_seq, a2.transport_seq], [Some(1), Some(2)]);
        assert_eq!((a1.payload_type, a1.ssrc, a1.marker), (PT_OPUS, 7, false));
        assert_eq!(a1.payload, [1, 2, 3]);
        assert_eq!(p.audio_sent.octets, 4);
    }

    #[test]
    fn seq_rollover_raises_the_counter() {
        let mut p = Packetizer::new(7);
        p.audio = SeqCounter {
            seq: 65_535,
            roc: 0,
        };
        assert_eq!(p.audio(&[1]).1, 0);
        let (next, roc) = p.audio(&[1]);
        assert_eq!((parse(&next).unwrap().seq, roc), (0, 1));
    }

    #[test]
    fn large_frames_are_cut_and_marked() {
        let mut p = Packetizer::new(9);
        let mut key = vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65];
        key.extend([0xab; 2500]);
        let f = parsed(&p.video(&key, 1_000));
        assert_eq!(f.len(), 3);
        assert!(f.iter().all(|x| x.payload_type == PT_H264_KEY));
        assert!(f.iter().all(|x| x.timestamp == f[0].timestamp));
        let marks: Vec<_> = f.iter().map(|x| (x.payload[1], x.marker)).collect();
        assert_eq!(marks, [(0x80, false), (0, false), (0x40, true)]);

        let mut delta = vec![0, 0, 0, 1, 0x41];
        delta.extend([0xcd; 1400]);
        let d = parsed(&p.video(&delta, 41_000));
        assert_eq!(d.len(), 2);
        assert!(d.iter().all(|x| x.payload_type == PT_H264));
        assert_eq!(d[0].timestamp - f[0].timestamp, 3_600);

        // Another source whose clock restarts still moves the timestamp forward.
        let e = parsed(&p.video(&delta, 5));
        assert_eq!(e[0].timestamp - d[0].timestamp, 3_750);
    }

    #[test]
    fn nals_split_on_both_start_codes() {
        let nals = split_nals(&[0, 0, 0, 1, 9, 8, 0, 0, 1, 7, 0, 0, 0, 1, 6]);
        assert_eq!(nals, [&[9u8, 8][..], &[7], &[6]]);
        assert_eq!(split_nals(&[5, 6]), [&[5u8, 6][..]]);
        assert!(split_nals(&[]).is_empty());
    }

    #[test]
    fn malformed_packets_are_refused() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x40; 20]), None);
        // The extension claims more words than the packet holds.
        let mut p = build(
            RtpHeader {
                payload_type: 112,
                marker: false,
                seq: 1,
                timestamp: 1,
                ssrc: 1,
            },
            1,
            &[1, 2],
        );
        p[15] = 200;
        assert_eq!(parse(&p), None);
        assert_eq!(transport_seq(&p), None);
    }

    /// Lengths and names of the extensions as a phone's and Zalo PC's packets have them.
    #[test]
    fn group_calls_have_other_extensions() {
        let mut p = Packetizer::for_group(7);
        let voice = p.audio(&[0x48]).0;
        assert_eq!(voice[12..16], [0xbe, 0xde, 0, 3]);
        assert_eq!((voice[16], voice[17], voice[18]), (0x20, 0x50, 0xd6));
        assert_eq!(parse(&voice).unwrap().payload, [0x48]);
        assert_eq!(transport_seq(&voice), None);

        let frame = [&[0, 0, 0, 1, 0x65][..], &[1; 3000]].concat();
        let packets = p.video(&frame, 0x0102_0304);
        assert_eq!(packets.len(), 3);
        for (n, (packet, _)) in (1u8..).zip(&packets) {
            assert_eq!(packet[12..16], [0xbe, 0xde, 0, 5]);
            assert_eq!(packet[16..20], [0x32, 0, 0, 0], "dated when it goes out");
            assert_eq!(packet[20..23], [0x51, 0, 0], "and numbered");
            assert_eq!(packet[23..27], [0xc2, 0, 0, n], "layer and count");
            let own = Layer {
                id: 0,
                target: 0,
                number: u16::from(n),
            };
            assert_eq!(layer(packet), Some(own));
            assert_eq!(packet[27], 0xd6);
            assert_eq!(packet[28..35], packets[0].0[28..35], "one time a frame");
        }
        let mut again = packets[0].0.clone();
        let time = |p: &[u8]| u32::from_be_bytes([0, p[17], p[18], p[19]]);
        stamp(&mut again, 0x0908);
        let first = time(&again);
        std::thread::sleep(Duration::from_millis(100));
        stamp(&mut again, 0x0908);
        // A tenth of a second, and what a busy machine adds.
        let passed = time(&again).wrapping_sub(first) & 0x00ff_ffff;
        assert!((26_000..262_144).contains(&passed), "{passed}");
        assert_eq!(again[20..23], [0x51, 9, 8]);
        assert_eq!(again[23..], packets[0].0[23..]);

        let probe = p.group_probe();
        assert_eq!((probe[0], probe[1035]), (0xb0, 0xe8));
        let header = parse_header(&probe).unwrap();
        assert_eq!((header.payload_type, probe.len()), (PT_VIDEO_PROBE, 1036));
        assert_eq!(transport_seq(&probe), Some(1));
    }
}
