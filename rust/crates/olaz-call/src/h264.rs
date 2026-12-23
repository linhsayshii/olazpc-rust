//! Puts received video packets back together into whole frames (Annex-B), in order.
//!
//! The payload formats and the parameter-set rules come from zalux-r `call_video.rs`
//! (GPL-3.0-only, see NOTICE.md); the ordering is simpler here: frames leave in sequence order.

use std::collections::{BTreeMap, BTreeSet};

use crate::rtp::{self, RtpPacket};

const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Frames held back while an earlier one misses packets.
const MAX_PENDING: usize = 4;

/// One encoded frame, ready for a decoder.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub annexb: Vec<u8>,
    pub key: bool,
    /// H.265 instead of H.264.
    pub hevc: bool,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoFrame")
            .field("bytes", &self.annexb.len())
            .field("key", &self.key)
            .field("hevc", &self.hevc)
            .finish()
    }
}

#[derive(Default)]
struct Unit {
    /// Keyed by `rollover << 16 | seq`.
    packets: BTreeMap<u64, RtpPacket>,
    bytes: usize,
    ended: bool,
}

#[derive(Default)]
pub struct FrameAssembler {
    /// Keyed by RTP timestamp.
    pending: BTreeMap<u32, Unit>,
    last_index: Option<u64>,
    /// Indexes taken by bandwidth probes, which are not a loss.
    probes: BTreeSet<u64>,
    /// Latest parameter sets by NAL type (H.264 7 and 8, H.265 32 to 34).
    params: BTreeMap<(bool, u8), Vec<u8>>,
}

enum Nal {
    Param(u8),
    Key,
    Slice,
    Other,
    Drop,
}

fn classify(nal: &[u8], hevc: bool) -> Nal {
    if hevc {
        match (nal[0] >> 1) & 0x3f {
            kind @ 32..=34 => Nal::Param(kind),
            16..=21 => Nal::Key,
            0..=9 => Nal::Slice,
            _ => Nal::Other,
        }
    } else {
        match nal[0] & 0x1f {
            kind @ (7 | 8) => Nal::Param(kind),
            5 => Nal::Key,
            1..=4 => Nal::Slice,
            // Scalable-coding units, which plain H.264 decoders refuse.
            14 | 15 | 20 => Nal::Drop,
            _ => Nal::Other,
        }
    }
}

/// `(first, last)` marks of a fragment, `None` for a payload that stands alone.
fn fragment_marks(payload: &[u8]) -> Option<(bool, bool)> {
    let zalo = payload.len() >= 2 && payload[0] == 0x1c && payload[1] & 0x3f == 0;
    let fu_a = payload.len() >= 2 && payload[0] & 0x1f == 28;
    (zalo || fu_a).then(|| (payload[1] & 0x80 != 0, payload[1] & 0x40 != 0))
}

pub fn has_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

fn append_payload(out: &mut Vec<u8>, payload: &[u8]) {
    if has_start_code(payload) {
        out.extend_from_slice(payload);
    } else if let Some((first, _)) = fragment_marks(payload) {
        let body = &payload[2..];
        if first && !has_start_code(body) {
            out.extend_from_slice(&[0, 0, 0, 1]);
            let kind = payload[1] & 0x1f;
            if kind != 0 {
                out.push(payload[0] & 0xe0 | kind);
            }
        }
        out.extend_from_slice(body);
    } else if payload.first().is_some_and(|b| b & 0x1f == 24) {
        // STAP-A: several NAL units, each with a 16-bit length.
        let mut rest = &payload[1..];
        while let Some((len, tail)) = rest.split_first_chunk::<2>() {
            let Some((nal, tail)) = tail.split_at_checked(usize::from(u16::from_be_bytes(*len)))
            else {
                break;
            };
            rtp::push_nal(out, nal);
            rest = tail;
        }
    } else {
        rtp::push_nal(out, payload);
    }
}

impl FrameAssembler {
    /// The peer switched its video source: what is half received will not be completed.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_index = None;
        self.probes.clear();
    }

    /// Index `rollover << 16 | seq` was a bandwidth probe.
    pub fn note_probe(&mut self, index: u64) {
        self.probes.insert(index);
        if self.probes.len() > 256 {
            self.probes.pop_first();
        }
    }

    /// Adds one packet. Returns the frames now complete, and whether video was lost (ask the
    /// peer for a key frame).
    pub fn push(&mut self, packet: RtpPacket, roc: u32) -> (Vec<VideoFrame>, bool) {
        let index = u64::from(roc) << 16 | u64::from(packet.seq);
        if self.last_index.is_some_and(|last| index <= last) {
            return (Vec::new(), false);
        }
        let timestamp = packet.timestamp;
        for (ts, unit) in &mut self.pending {
            if *ts != timestamp
                && unit
                    .packets
                    .last_key_value()
                    .is_some_and(|(i, _)| *i < index)
            {
                unit.ended = true;
            }
        }
        let unit = self.pending.entry(timestamp).or_default();
        unit.ended |=
            packet.marker || fragment_marks(&packet.payload).is_some_and(|(_, last)| last);
        unit.bytes += packet.payload.len();
        unit.packets.insert(index, packet);
        if unit.bytes > MAX_FRAME_BYTES {
            self.pending.remove(&timestamp);
            return (Vec::new(), true);
        }

        let mut frames = Vec::new();
        let mut lost = false;
        while let Some((timestamp, skip)) = self.next_ready() {
            lost |= skip;
            let Some(unit) = self.pending.remove(&timestamp) else {
                break;
            };
            let first = unit.packets.first_key_value().map(|(i, _)| *i);
            self.last_index = unit.packets.last_key_value().map(|(i, _)| *i);
            self.pending
                .retain(|_, u| u.packets.first_key_value().map(|(i, _)| *i) > first);
            if let Some(frame) = self.build(&unit) {
                // A key frame repairs whatever was lost before it.
                lost &= !frame.key;
                frames.push(frame);
            }
        }
        while self.pending.len() > MAX_PENDING {
            // Nothing pending can be completed: give up on the oldest.
            let oldest = self
                .pending
                .iter()
                .min_by_key(|(_, u)| u.packets.first_key_value().map(|(i, _)| *i))
                .map(|(ts, _)| *ts);
            if let Some(unit) = oldest.and_then(|ts| self.pending.remove(&ts)) {
                self.last_index = unit.packets.last_key_value().map(|(i, _)| *i);
            }
            lost = true;
        }
        (frames, lost)
    }

    /// Every index strictly between `a` and `b` was a probe.
    fn adjacent(&self, a: u64, b: u64) -> bool {
        b.saturating_sub(a) <= 64 && (a + 1..b).all(|i| self.probes.contains(&i))
    }

    fn is_complete(&self, unit: &Unit) -> bool {
        let mut payloads = unit.packets.values().map(|p| fragment_marks(&p.payload));
        let first = payloads.next().flatten();
        let last = payloads.next_back().map_or(first, |mark| mark);
        let marks_ok = match first {
            None => true,
            Some((starts, _)) => starts && last.is_some_and(|(_, ends)| ends),
        };
        unit.ended
            && marks_ok
            && unit
                .packets
                .keys()
                .zip(unit.packets.keys().skip(1))
                .all(|(a, b)| self.adjacent(*a, *b))
    }

    fn is_key(unit: &Unit) -> bool {
        unit.packets
            .values()
            .next()
            .is_some_and(|p| matches!(p.payload_type, rtp::PT_H264_KEY | rtp::PT_HEVC_KEY))
    }

    /// The frame to hand out next, and whether that leaves out something lost.
    fn next_ready(&self) -> Option<(u32, bool)> {
        let mut units: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(ts, u)| Some((*u.packets.first_key_value()?.0, *ts, u)))
            .collect();
        units.sort_unstable_by_key(|(first, ..)| *first);
        let (first, timestamp, unit) = units.first()?;
        let follows = self
            .last_index
            .is_none_or(|last| self.adjacent(last, *first));
        if follows && self.is_complete(unit) {
            return Some((*timestamp, false));
        }
        // Something before is missing. A key frame does not need it; otherwise wait a little.
        let waited = units.len() >= MAX_PENDING;
        units
            .iter()
            .find(|(_, _, u)| (waited || Self::is_key(u)) && self.is_complete(u))
            .map(|(_, ts, _)| (*ts, true))
    }

    fn build(&mut self, unit: &Unit) -> Option<VideoFrame> {
        let hevc = rtp::is_hevc(unit.packets.values().next()?.payload_type);
        let mut raw = Vec::with_capacity(unit.bytes);
        for packet in unit.packets.values() {
            append_payload(&mut raw, &packet.payload);
        }
        let mut body = Vec::with_capacity(raw.len());
        let mut own_params = BTreeSet::new();
        let (mut picture, mut key) = (false, false);
        for nal in rtp::split_nals(&raw) {
            match classify(nal, hevc) {
                Nal::Drop => continue,
                Nal::Param(kind) => {
                    own_params.insert(kind);
                    self.params.insert((hevc, kind), nal.to_vec());
                }
                Nal::Key => (picture, key) = (true, true),
                Nal::Slice => picture = true,
                Nal::Other => {}
            }
            rtp::push_nal(&mut body, nal);
        }
        if !picture {
            return None;
        }
        let mut annexb = Vec::with_capacity(body.len());
        if key {
            // Some peers send the parameter sets once, apart from the key frames.
            for ((h, kind), nal) in &self.params {
                if *h == hevc && !own_params.contains(kind) {
                    rtp::push_nal(&mut annexb, nal);
                }
            }
        }
        annexb.extend_from_slice(&body);
        Some(VideoFrame { annexb, key, hevc })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::{PT_H264, PT_H264_KEY, Packetizer, parse};

    fn frame(kind: u8, fill: u8, len: usize) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 1, kind];
        out.extend(vec![fill; len]);
        out
    }

    fn key(len: usize) -> Vec<u8> {
        [
            &[0, 0, 0, 1, 0x67, 0x42][..],
            &[0, 0, 0, 1, 0x68, 0xce],
            &frame(0x65, 0xaa, len),
        ]
        .concat()
    }

    /// Frames cut by our own packetizer: key, then `deltas` deltas of `len` bytes.
    fn stream(deltas: usize, len: usize) -> (Vec<Vec<u8>>, Vec<Vec<RtpPacket>>) {
        let mut p = Packetizer::new(1);
        let mut frames = vec![key(3000)];
        #[expect(clippy::cast_possible_truncation, reason = "test")]
        frames.extend((0..deltas).map(|i| frame(0x41, i as u8 + 1, len)));
        let packets = frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                p.video(f, i as u64 * 41_000)
                    .iter()
                    .map(|(b, _)| parse(b).unwrap())
                    .collect()
            })
            .collect();
        (frames, packets)
    }

    fn run(asm: &mut FrameAssembler, packets: Vec<RtpPacket>) -> (Vec<Vec<u8>>, bool) {
        let mut lost = false;
        let mut out = Vec::new();
        for p in packets {
            let (frames, l) = asm.push(p, 0);
            lost |= l;
            out.extend(frames.into_iter().map(|f| f.annexb));
        }
        (out, lost)
    }

    #[test]
    fn frames_come_back_whole() {
        let (frames, packets) = stream(3, 2000);
        let mut asm = FrameAssembler::default();
        let (out, lost) = run(&mut asm, packets.concat());
        assert!(out == frames, "frames differ");
        assert!(!lost);
    }

    #[test]
    fn reordered_packets_keep_the_frame_order() {
        let (frames, packets) = stream(3, 2000);
        let mut flat = packets.concat();
        // The last packet of the second frame arrives after the whole third frame.
        let second_end = packets[0].len() + packets[1].len() - 1;
        let late = flat.remove(second_end);
        flat.insert(second_end + packets[2].len(), late);
        flat.swap(0, 2);
        let (out, lost) = run(&mut FrameAssembler::default(), flat);
        assert!(out == frames, "frames differ");
        assert!(!lost);
    }

    #[test]
    fn a_lost_packet_drops_its_frame_and_asks_for_a_key_frame() {
        let (frames, mut packets) = stream(6, 2000);
        packets[2].remove(0);
        let (out, lost) = run(&mut FrameAssembler::default(), packets.concat());
        assert!(lost);
        assert!(out.contains(&frames[1]) && !out.contains(&frames[2]));
        assert!(out.ends_with(&frames[3..]), "later frames still arrive");
    }

    #[test]
    fn a_key_frame_does_not_wait_for_a_lost_one() {
        let mut p = Packetizer::new(1);
        let mut packets = Vec::new();
        for (i, f) in [key(10), frame(0x41, 1, 2000), key(10)].iter().enumerate() {
            packets.push(
                p.video(f, i as u64 * 41_000)
                    .iter()
                    .map(|(b, _)| parse(b).unwrap())
                    .collect::<Vec<_>>(),
            );
        }
        packets[1].pop();
        let (out, lost) = run(&mut FrameAssembler::default(), packets.concat());
        assert_eq!(out, [key(10), key(10)]);
        assert!(!lost, "the key frame already repaired it");
    }

    #[test]
    fn a_probe_inside_a_frame_is_not_a_loss() {
        let (frames, packets) = stream(1, 10);
        let mut flat = packets.concat();
        // Free one seq inside the key frame, as a probe would take it.
        let probe = flat[1].seq;
        for p in &mut flat[1..] {
            p.seq += 1;
        }
        let mut asm = FrameAssembler::default();
        asm.note_probe(u64::from(probe));
        let (out, lost) = run(&mut asm, flat);
        assert!(out == frames, "frames differ");
        assert!(!lost);
    }

    #[test]
    fn standard_payloads_and_remembered_parameter_sets() {
        let packet = |seq, timestamp, payload_type, marker, payload: &[u8]| RtpPacket {
            payload_type,
            marker,
            seq,
            timestamp,
            ssrc: 1,
            transport_seq: None,
            payload: payload.to_vec(),
        };
        let mut asm = FrameAssembler::default();
        // STAP-A with both parameter sets: no picture yet.
        let stap = [0x18, 0, 2, 0x67, 1, 0, 2, 0x68, 2];
        let (out, _) = asm.push(packet(1, 10, PT_H264_KEY, true, &stap), 0);
        assert!(out.is_empty());
        // FU-A key frame in two parts, without parameter sets.
        asm.push(packet(2, 20, PT_H264_KEY, false, &[0x7c, 0x85, 9]), 0);
        let (out, _) = asm.push(packet(3, 20, PT_H264_KEY, true, &[0x7c, 0x45, 8]), 0);
        assert_eq!(out.len(), 1);
        assert!(out[0].key);
        assert_eq!(
            out[0].annexb,
            [
                0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 9, 8
            ]
        );
        // A single NAL, and a duplicate of it that must not come out twice.
        let single = packet(4, 30, PT_H264, true, &[0x41, 7]);
        assert_eq!(asm.push(single.clone(), 0).0.len(), 1);
        assert!(asm.push(single, 0).0.is_empty());
    }

    #[test]
    fn random_payloads_never_panic() {
        let mut asm = FrameAssembler::default();
        for i in 0..20_000u32 {
            let len = usize::from(rand::random::<u8>() % 12);
            let payload: Vec<u8> = (0..len).map(|_| rand::random::<u8>()).collect();
            #[expect(clippy::cast_possible_truncation, reason = "test")]
            let packet = RtpPacket {
                payload_type: if rand::random() { PT_H264 } else { 121 },
                marker: rand::random(),
                seq: (i as u16).wrapping_add(rand::random::<u16>() % 5),
                timestamp: i / 3,
                ssrc: 1,
                transport_seq: None,
                payload,
            };
            asm.push(packet, i >> 16);
            assert!(asm.pending.len() <= MAX_PENDING);
        }
    }
}
