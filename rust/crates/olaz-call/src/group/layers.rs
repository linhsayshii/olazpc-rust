//! The qualities ("layers") of a member's video. Zalo's phones send up to three at once in one
//! stream, and the media server passes on what each member asked for. The packets' own numbers
//! then have holes where nothing is missing; every quality counts its packets itself.
//!
//! Read from ZaloCall 26.12.10.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::h264::{FrameAssembler, VideoFrame};
use crate::rtcp::Incoming;
use crate::rtp::{self, RtpPacket};

/// Without a picture for this long a quality has stopped, and a lesser one may take over.
const STOPPED: Duration = Duration::from_millis(500);
/// How long a request for missing packets gets before the next one.
const ASK_AGAIN: Duration = Duration::from_millis(100);
/// The picture has gone on without a packet this old.
const TOO_LATE: Duration = Duration::from_millis(500);
/// More at once is a line that was gone: a key frame helps, not packets.
const MAX_MISSING: u64 = 64;

struct Layer {
    numbers: Incoming,
    frames: FrameAssembler,
    newest: u64,
    /// By index: since when it is missing, and when we last asked.
    missing: BTreeMap<u64, (Instant, Option<Instant>)>,
}

impl Layer {
    fn new() -> Self {
        Self {
            numbers: Incoming::new(rtp::VIDEO_CLOCK),
            frames: FrameAssembler::default(),
            newest: 0,
            missing: BTreeMap::new(),
        }
    }

    fn note(&mut self, index: u64) {
        self.missing.remove(&index);
        if self.newest != 0 && index > self.newest {
            let hole = self.newest + 1..index;
            if hole.end - hole.start <= MAX_MISSING {
                let now = Instant::now();
                self.missing.extend(hole.map(|i| (i, (now, None))));
            }
        }
        self.newest = self.newest.max(index);
    }
}

#[derive(Default)]
pub struct Layers {
    all: BTreeMap<u8, Layer>,
    /// The one on the screen, and since when its last picture is there.
    shown: Option<(u8, Instant)>,
}

impl Layers {
    /// Adds a packet. Returns the pictures to show, and whether one is missing that only a key
    /// frame can replace.
    pub fn push(
        &mut self,
        rtp::Layer { id, target, number }: rtp::Layer,
        mut packet: RtpPacket,
        now: Duration,
    ) -> (Vec<VideoFrame>, bool) {
        let layer = self.all.entry(id).or_insert_with(Layer::new);
        let index = layer.numbers.index(number);
        if !layer.numbers.accept(index, packet.timestamp, now) {
            return (Vec::new(), false);
        }
        layer.note(index);
        packet.seq = number;
        let roc = u32::try_from(index >> 16).unwrap_or(u32::MAX);
        let (mut frames, lost) = layer.frames.push(packet, roc);

        if self.shown.is_none_or(|(shown, _)| shown != id) {
            let better = self.shown.is_none_or(|(shown, _)| id > shown);
            let stopped = self.shown.is_none_or(|(_, at)| at.elapsed() > STOPPED);
            // A decoder can change over only at a key frame.
            let key = frames.iter().position(|f| f.key);
            let Some(key) = key.filter(|_| better || stopped || id == target) else {
                return (Vec::new(), stopped && !frames.is_empty());
            };
            frames.drain(..key);
        }
        if !frames.is_empty() {
            self.shown = Some((id, Instant::now()));
        }
        (frames, lost)
    }

    /// The packets of quality `id` to ask for now, if it is the one on the screen.
    pub fn missing(&mut self, id: u8) -> Vec<u16> {
        if self.shown.is_some_and(|(shown, _)| shown != id) {
            return Vec::new();
        }
        let Some(layer) = self.all.get_mut(&id) else {
            return Vec::new();
        };
        layer
            .missing
            .retain(|_, (since, _)| since.elapsed() < TOO_LATE);
        let due = layer.missing.iter_mut().filter_map(|(index, (_, asked))| {
            let due = asked.is_none_or(|at| at.elapsed() >= ASK_AGAIN);
            due.then(|| {
                *asked = Some(Instant::now());
                #[expect(clippy::cast_possible_truncation, reason = "the number on the wire")]
                let number = *index as u16;
                number
            })
        });
        due.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Picture `n` of a quality, in two packets.
    fn picture(id: u8, n: u16, key: bool) -> Vec<(rtp::Layer, RtpPacket)> {
        let kind = if key { 0x65 } else { 0x41 };
        let halves = [
            [&[0x1c, 0x80, 0, 0, 0, 1, kind][..], &[id; 9]].concat(),
            [&[0x1c, 0x40][..], &[id; 9]].concat(),
        ];
        (0..)
            .zip(halves)
            .map(|(half, payload)| {
                let packet = RtpPacket {
                    payload_type: if key { rtp::PT_H264_KEY } else { rtp::PT_H264 },
                    marker: half == 1,
                    // The server left out the two other qualities.
                    seq: (n * 2 + half) * 3 + u16::from(id),
                    timestamp: 1000 + u32::from(n) * 3000,
                    ssrc: 7,
                    transport_seq: None,
                    payload,
                };
                let number = 65_530u16.wrapping_add(n * 2 + half);
                (
                    rtp::Layer {
                        id,
                        target: 2,
                        number,
                    },
                    packet,
                )
            })
            .collect()
    }

    fn push(layers: &mut Layers, packets: Vec<(rtp::Layer, RtpPacket)>) -> (usize, bool) {
        packets
            .into_iter()
            .fold((0, false), |(count, any), (id, packet)| {
                let (frames, lost) = layers.push(id, packet, Duration::ZERO);
                (count + frames.len(), any | lost)
            })
    }

    #[test]
    fn holes_left_by_other_qualities_are_no_loss() {
        let mut layers = Layers::default();
        for n in 0..20 {
            // Also past the end of the 16 bits.
            let (count, lost) = push(&mut layers, picture(2, n, n == 0));
            assert_eq!((count, lost && n > 0), (1, false), "{n}");
        }
        // A packet comes late, and a copy of it.
        let (mut a, b) = (picture(2, 20, false), picture(2, 21, false));
        let late = a.pop().unwrap();
        assert_eq!(push(&mut layers, a), (0, false));
        assert_eq!(push(&mut layers, b), (0, false));
        assert!(layers.missing(1).is_empty(), "not on the screen");
        assert_eq!(layers.missing(2), [35], "65530 + 41, past the end");
        assert!(layers.missing(2).is_empty(), "asked for just now");
        std::thread::sleep(ASK_AGAIN);
        assert_eq!(layers.missing(2), [35]);
        assert_eq!(push(&mut layers, vec![late.clone(), late]), (2, false));
        std::thread::sleep(ASK_AGAIN);
        assert!(layers.missing(2).is_empty());
    }

    #[test]
    fn one_quality_is_shown_at_a_time() {
        let mut layers = Layers::default();
        assert_eq!(
            push(&mut layers, picture(1, 0, false)),
            (0, true),
            "no key frame"
        );
        assert_eq!(push(&mut layers, picture(1, 1, true)).0, 1);
        assert_eq!(push(&mut layers, picture(2, 1, false)), (0, false));
        assert_eq!(push(&mut layers, picture(1, 2, false)), (1, false));
        assert_eq!(push(&mut layers, picture(2, 2, true)), (1, false), "better");
        assert_eq!(push(&mut layers, picture(1, 3, true)), (0, false));
        std::thread::sleep(STOPPED);
        assert_eq!(push(&mut layers, picture(1, 4, false)), (0, true));
        assert_eq!(push(&mut layers, picture(1, 5, true)), (1, false));
    }
}
