//! Receive statistics of the two media streams, and the RTCP packets of a call (sent in clear).
//!
//! Without the transport-wide feedback the peer's congestion control sees every packet as lost
//! and never starts its video.
//!
//! Ported from zalux-r `zalo-core/src/call/transport.rs` (GPL-3.0-only, see NOTICE.md).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::rtp::SentStats;

/// Seconds from 1900 to 1970.
const NTP_EPOCH_OFFSET: u64 = 2_208_988_800;
const MAX_FEEDBACK_PACKETS: i64 = 400;
/// Packets sent again for one request: reports are not signed, and a forged one must not make us
/// send much.
const MAX_MISSING: usize = 64;
/// Packets remembered to drop copies (the relay and the direct path carry the same ones).
const COPY_WINDOW: u64 = 512;

/// One incoming stream: rollover counting (RFC 3711 3.3.1), copies, and the numbers of RFC 3550.
///
/// An index is `rollover << 16 | seq`.
#[derive(Debug, Default)]
pub struct Incoming {
    clock: u32,
    highest: Option<u64>,
    first: u64,
    seen: BTreeSet<u64>,
    received: u64,
    expected_before: u64,
    received_before: u64,
    transit: Option<i64>,
    jitter: f64,
}

impl Incoming {
    pub fn new(clock: u32) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    pub fn has_any(&self) -> bool {
        self.highest.is_some()
    }

    /// The index closest to the newest packet. Changes nothing: the packet is not verified yet.
    pub fn index(&self, seq: u16) -> u64 {
        let seq = u64::from(seq);
        let Some(highest) = self.highest else {
            return seq;
        };
        let index = highest & !0xffff | seq;
        if index + 0x8000 < highest {
            index + 0x1_0000
        } else if index > highest + 0x8000 && index >= 0x1_0000 {
            index - 0x1_0000
        } else {
            index
        }
    }

    /// Within 64 packets of the newest one.
    pub fn is_near(&self, index: u64) -> bool {
        self.highest.is_some_and(|h| h.abs_diff(index) <= 64)
    }

    /// Counts a verified packet. `false` for a copy, or one too old to tell.
    pub fn accept(&mut self, index: u64, timestamp: u32, now: Duration) -> bool {
        let highest = *self.highest.get_or_insert(index);
        if self.received == 0 {
            self.first = index;
        }
        if index + COPY_WINDOW <= highest || !self.seen.insert(index) {
            return false;
        }
        if self.seen.len() as u64 > COPY_WINDOW {
            self.seen.pop_first();
        }
        self.highest = Some(highest.max(index));
        self.first = self.first.min(index);
        self.received += 1;

        #[expect(
            clippy::cast_possible_truncation,
            reason = "both clocks wrap at 32 bits"
        )]
        let arrival = (now.as_micros() * u128::from(self.clock) / 1_000_000) as u32;
        let transit = i64::from(arrival.wrapping_sub(timestamp));
        if let Some(before) = self.transit.replace(transit) {
            // The difference of two 32-bit clocks, read as signed.
            #[expect(clippy::cast_possible_truncation, reason = "wraps on purpose")]
            let change = f64::from(((transit - before) as i32).unsigned_abs());
            self.jitter += (change - self.jitter) / 16.0;
        }
        true
    }

    /// Report block (24 bytes) on `ssrc`. `None` before the first packet.
    fn report(&mut self, ssrc: u32, last_report: Option<(u32, Duration)>) -> Option<Vec<u8>> {
        let highest = self.highest?;
        let expected = highest - self.first + 1;
        let lost = expected.saturating_sub(self.received).min(0x7f_ffff);
        let expected_now = expected.saturating_sub(self.expected_before);
        let received_now = self.received - self.received_before;
        self.expected_before = expected;
        self.received_before = self.received;
        let fraction = (expected_now.saturating_sub(received_now) * 256)
            .checked_div(expected_now)
            .map_or(0, |f| f.min(255));

        let mut out = ssrc.to_be_bytes().to_vec();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "both fit, see the limits above"
        )]
        out.extend_from_slice(&((fraction as u32) << 24 | lost as u32).to_be_bytes());
        #[expect(clippy::cast_possible_truncation, reason = "the field holds 32 bits")]
        out.extend_from_slice(&(highest as u32).to_be_bytes());
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small positive number"
        )]
        out.extend_from_slice(&(self.jitter.round() as u32).to_be_bytes());
        let (ntp, delay) = last_report.unwrap_or_default();
        #[expect(clippy::cast_possible_truncation, reason = "units of 1/65536 s, wraps")]
        let delay = (delay.as_millis() * 65_536 / 1000) as u32;
        out.extend_from_slice(&ntp.to_be_bytes());
        out.extend_from_slice(&delay.to_be_bytes());
        Some(out)
    }
}

/// Arrival times by transport-wide sequence number, for the peer's congestion control.
#[derive(Debug, Default)]
pub struct Feedback {
    /// Unwrapped sequence number to arrival, in units of 250 µs.
    arrivals: BTreeMap<i64, i64>,
    top: Option<i64>,
    next: Option<i64>,
    count: u8,
}

impl Feedback {
    pub fn add(&mut self, seq: u16, now: Duration) {
        let seq = i64::from(seq);
        let seq = self.top.map_or(seq, |top| {
            let near = top - top.rem_euclid(0x1_0000) + seq;
            match near - top {
                d if d > 0x8000 => near - 0x1_0000,
                d if d < -0x8000 => near + 0x1_0000,
                _ => near,
            }
        });
        if seq < *self.next.get_or_insert(seq) {
            return;
        }
        let units = i64::try_from(now.as_micros() / 250).unwrap_or(i64::MAX);
        self.arrivals.entry(seq).or_insert(units);
        self.top = Some(self.top.map_or(seq, |top| top.max(seq)));
    }

    /// Feedback packets (PT 205, format 15) on everything that arrived since the last call.
    pub fn take(&mut self, own_ssrc: u32, peer_ssrc: u32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let (Some(top), Some((&base, &first))) = (self.top, self.arrivals.first_key_value()) {
            // After a jump of more than one packet's worth, start at what did arrive.
            let next = self.next.unwrap_or(base);
            let base = if base - next < MAX_FEEDBACK_PACKETS {
                next
            } else {
                base
            };
            let end = top.min(base + MAX_FEEDBACK_PACKETS - 1);
            let rest = self.arrivals.split_off(&(end + 1));
            let sent = std::mem::replace(&mut self.arrivals, rest);
            out.push(encode_feedback(
                (own_ssrc, peer_ssrc),
                base..=end,
                first,
                &sent,
                self.count,
            ));
            self.count = self.count.wrapping_add(1);
            self.next = Some(end + 1);
        }
        out
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "every field is cut to its width on the wire"
)]
fn encode_feedback(
    (own_ssrc, peer_ssrc): (u32, u32),
    range: std::ops::RangeInclusive<i64>,
    first: i64,
    arrivals: &BTreeMap<i64, i64>,
    count: u8,
) -> Vec<u8> {
    // The reference time counts 64 ms.
    let reference = first.div_euclid(256);
    let mut before = reference * 256;
    let mut symbols: Vec<u16> = Vec::new();
    let mut deltas = Vec::new();
    for seq in range.clone() {
        let Some(&at) = arrivals.get(&seq) else {
            symbols.push(0);
            continue;
        };
        let delta = at - before;
        before = at;
        if let Ok(small) = u8::try_from(delta) {
            symbols.push(1);
            deltas.push(small);
        } else {
            symbols.push(2);
            let large = delta.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            deltas.extend_from_slice(&large.to_be_bytes());
        }
    }

    let mut body = Vec::new();
    body.extend_from_slice(&(*range.start() as u16).to_be_bytes());
    body.extend_from_slice(&(symbols.len() as u16).to_be_bytes());
    body.extend_from_slice(&(reference as u32).to_be_bytes()[1..]);
    body.push(count);
    let mut rest = &symbols[..];
    while let Some(&symbol) = rest.first() {
        let run = rest.iter().take_while(|s| **s == symbol).count();
        if run >= 8 {
            body.extend_from_slice(&(symbol << 13 | run as u16).to_be_bytes());
            rest = &rest[run..];
        } else {
            // Seven symbols of two bits each.
            let chunk = (0..7).fold(0b11, |bits: u16, i| {
                bits << 2 | rest.get(i).copied().unwrap_or(0)
            });
            body.extend_from_slice(&chunk.to_be_bytes());
            rest = &rest[rest.len().min(7)..];
        }
    }
    body.extend_from_slice(&deltas);
    packet(
        15,
        205,
        own_ssrc,
        &[&peer_ssrc.to_be_bytes()[..], &body].concat(),
    )
}

/// `count` is the 5-bit count or format field; the body is padded to whole words.
fn packet(count: u8, kind: u8, ssrc: u32, body: &[u8]) -> Vec<u8> {
    let words = body.len().div_ceil(4) + 1;
    let mut out = vec![0x80 | count, kind];
    out.extend_from_slice(&u16::try_from(words).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(body);
    out.resize(4 + 4 * words, 0);
    out
}

/// What we send in the source description: an empty name.
fn description(ssrc: u32) -> Vec<u8> {
    packet(1, 202, ssrc, &[1, 0, 0, 0])
}

/// Seconds and their fraction, as in a sender report.
pub fn ntp_now() -> (u32, u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    #[expect(clippy::cast_possible_truncation, reason = "NTP seconds wrap in 2036")]
    let seconds = (now.as_secs() + NTP_EPOCH_OFFSET) as u32;
    #[expect(clippy::cast_possible_truncation, reason = "a fraction below 2^32")]
    let fraction = ((u64::from(now.subsec_nanos()) << 32) / 1_000_000_000) as u32;
    (seconds, fraction)
}

/// The time since our sender report `report` left, without the `delay` the peer held it.
/// `None` when it names none, or a clock was changed.
fn round_trip(report: u32, delay: u32) -> Option<Duration> {
    let (seconds, fraction) = ntp_now();
    let now = seconds << 16 | fraction >> 16;
    let units = now.wrapping_sub(report).wrapping_sub(delay);
    (report != 0 && units < 10 << 16).then(|| Duration::from_secs_f64(f64::from(units) / 65_536.0))
}

/// Sender report when we send this stream, receiver report when we only receive it, nothing
/// before either started. `last_report` is the peer's last sender report and its age.
pub fn report(
    own_ssrc: u32,
    peer_ssrc: u32,
    sent: SentStats,
    incoming: &mut Incoming,
    last_report: Option<(u32, Duration)>,
) -> Option<Vec<u8>> {
    let block = incoming.report(peer_ssrc, last_report);
    let count = u8::from(block.is_some());
    let block = block.unwrap_or_default();
    let mut out = if sent.packets > 0 {
        let (seconds, fraction) = ntp_now();
        let fields = [seconds, fraction, sent.timestamp, sent.packets, sent.octets];
        let mut body: Vec<u8> = fields.iter().flat_map(|v| v.to_be_bytes()).collect();
        body.extend_from_slice(&block);
        packet(count, 200, own_ssrc, &body)
    } else if count == 1 {
        packet(1, 201, own_ssrc, &block)
    } else {
        return None;
    };
    out.extend_from_slice(&description(own_ssrc));
    Some(out)
}

/// Asks the peer for a key frame.
pub fn key_frame_request(own_ssrc: u32, peer_ssrc: u32) -> Vec<u8> {
    packet(1, 206, own_ssrc, &peer_ssrc.to_be_bytes())
}

/// Tells a member of a group call which packets of its video quality `layer` did not arrive.
/// `numbers` go up; `layer` is below 6, see [`rtp::Layer`](crate::rtp::Layer).
pub fn missing_in_layer(own_ssrc: u32, peer_ssrc: u32, layer: u8, numbers: &[u16]) -> Vec<u8> {
    let mut entries: Vec<(u16, u16)> = Vec::new();
    for number in numbers {
        if let Some((first, more)) = entries.last_mut()
            && let after @ 1..=16 = number.wrapping_sub(*first)
        {
            *more |= 1 << (after - 1);
        } else {
            entries.push((*number, 0));
        }
    }
    let mut body = peer_ssrc.to_be_bytes().to_vec();
    for (first, more) in entries {
        body.extend_from_slice(&first.to_be_bytes());
        body.extend_from_slice(&more.to_be_bytes());
        body.push(layer * 3);
    }
    body.resize(body.len().next_multiple_of(4), 0x63);
    packet(14, 205, own_ssrc, &body)
}

pub fn bye(ssrc: u32) -> Vec<u8> {
    packet(1, 203, ssrc, &[])
}

/// What the peer's RTCP asks or tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// Middle 32 bits of the NTP time in its sender report.
    SenderReport(u32),
    KeyFrameWanted,
    /// How a stream arrives: its SSRC, loss since the report before in 1/256, and the round trip.
    Arrival(u32, u8, Option<Duration>),
    /// Numbers of our packets that did not arrive.
    Missing(Vec<u16>),
    /// The same in a group call, where the video's numbers are those of [`rtp::layer`].
    ///
    /// [`rtp::layer`]: crate::rtp::layer
    MissingInLayer(Vec<u16>),
}

/// Reads entries of `N` bytes that name packets: a number, and a bit for each of the 16 after it.
fn missing<const N: usize>(entries: &[u8]) -> Vec<u16> {
    let entries = entries.as_chunks::<N>().0.iter();
    let numbers = entries.flat_map(|e| {
        let first = u16::from_be_bytes([e[0], e[1]]);
        let more = u16::from_be_bytes([e[2], e[3]]);
        let more = (0..16).filter(move |i| more >> i & 1 == 1);
        std::iter::once(first).chain(more.map(move |i| first.wrapping_add(i + 1)))
    });
    numbers.take(MAX_MISSING).collect()
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn parse(mut data: &[u8]) -> Vec<Note> {
    let mut notes = Vec::new();
    while data.len() >= 4 && data[0] >> 6 == 2 {
        let len = 4 * (usize::from(u16::from_be_bytes([data[2], data[3]])) + 1);
        let Some((one, rest)) = data.split_at_checked(len) else {
            break;
        };
        if one[1] == 200 && len >= 28 {
            notes.push(Note::SenderReport(be32(one, 10)));
        }
        match (one[1], one[0] & 0x1f) {
            // The first report block; we send one stream of each kind.
            (kind @ (200 | 201), 1..) => {
                let at = if kind == 200 { 28 } else { 8 };
                if len >= at + 24 {
                    let time = round_trip(be32(one, at + 16), be32(one, at + 20));
                    notes.push(Note::Arrival(be32(one, at), one[at + 4], time));
                }
            }
            (205, 1) if len > 12 => notes.push(Note::Missing(missing::<4>(&one[12..]))),
            // Zalo's own: the layer follows, and `63` up to a whole word.
            (205, 14) if len > 12 => {
                notes.push(Note::MissingInLayer(missing::<5>(&one[12..])));
            }
            // Picture loss, or a full intra request.
            (206, 1 | 4) if len >= 12 => notes.push(Note::KeyFrameWanted),
            _ => {}
        }
        data = rest;
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn indexes_follow_the_rollover_both_ways() {
        let mut s = Incoming::new(16_000);
        assert_eq!(s.index(65_530), 65_530);
        assert!(s.accept(65_530, 0, MS));
        assert_eq!(s.index(3), 0x1_0003, "past the rollover");
        assert!(s.accept(0x1_0003, 0, MS));
        assert_eq!(s.index(65_535), 65_535, "a late one from before it");
        assert!(s.accept(65_535, 0, MS));
        assert!(!s.accept(65_535, 0, MS), "a copy");
        assert_eq!(s.index(4), 0x1_0004);
        assert!(s.is_near(0x1_0010) && !s.is_near(0x1_0100));

        // Before any rollover, a packet from before the first one stays at rollover 0.
        let mut s = Incoming::new(16_000);
        s.accept(2, 0, MS);
        assert_eq!(s.index(65_535), 65_535);
    }

    #[test]
    fn feedback_layout() {
        let mut f = Feedback::default();
        f.add(65_534, 100 * MS);
        f.add(65_535, 101 * MS);
        f.add(1, 200 * MS); // 0 is missing
        let out = f.take(0x0102_0304, 0x0506_0708);
        assert_eq!(out.len(), 1);
        let p = &out[0];
        assert_eq!(p.len() % 4, 0);
        assert_eq!(p[..2], [0x8f, 205]);
        assert_eq!(usize::from(p[3]) * 4 + 4, p.len());
        assert_eq!(p[4..12], [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(p[12..16], [0xff, 0xfe, 0, 4], "first number and count");
        assert_eq!(p[16..20], [0, 0, 1, 0], "64 ms, first feedback");
        // small, small, missing, large.
        assert_eq!(p[20..22], 0b11_01_01_00_10_00_00_00u16.to_be_bytes());
        assert_eq!(p[22..26], [144, 4, 1, 140], "36 ms, 1 ms, 99 ms");

        assert!(f.take(1, 2).is_empty(), "nothing new");
        for seq in 2..40 {
            f.add(seq, 200 * MS);
        }
        let p = &f.take(1, 2)[0];
        assert_eq!(p[12..16], [0, 2, 0, 38]);
        assert_eq!(p[19], 1);
        // 200 ms is 8 ms past the reference; then a run of 38 small symbols.
        assert_eq!(p[20..22], (1u16 << 13 | 38).to_be_bytes());
    }

    #[test]
    fn feedback_never_walks_a_large_jump() {
        let mut f = Feedback::default();
        f.add(0, MS);
        f.add(30_000, MS);
        let out = f.take(1, 2);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|p| p.len() < 1200));
    }

    #[test]
    fn reports_count_losses() {
        let mut s = Incoming::new(90_000);
        assert_eq!(report(1, 2, SentStats::default(), &mut s, None), None);
        for seq in [10, 11, 13] {
            s.accept(seq, 0, MS);
        }
        let rr = report(1, 2, SentStats::default(), &mut s, None).unwrap();
        assert_eq!((rr[0], rr[1], rr.len()), (0x81, 201, 32 + 12));
        assert_eq!(rr[8..12], 2u32.to_be_bytes());
        assert_eq!(rr[12..16], [64, 0, 0, 1], "one of four lost");
        assert_eq!(rr[16..20], 13u32.to_be_bytes());

        let sent = SentStats {
            timestamp: 9,
            packets: 3,
            octets: 100,
        };
        let sr = report(1, 2, sent, &mut s, Some((7, Duration::from_secs(1)))).unwrap();
        assert_eq!((sr[0], sr[1], sr.len()), (0x81, 200, 52 + 12));
        assert_eq!(sr[16..28], [0, 0, 0, 9, 0, 0, 0, 3, 0, 0, 0, 100]);
        assert_eq!(sr[32], 0, "nothing lost since");
        assert_eq!(sr[44..52], [0, 0, 0, 7, 0, 1, 0, 0]);
        let ntp = u32::from_be_bytes(sr[10..14].try_into().unwrap());
        assert_eq!(
            parse(&sr),
            [Note::SenderReport(ntp), Note::Arrival(2, 0, None)],
            "a report of ours that never was"
        );
        assert_eq!(parse(&rr), [Note::Arrival(2, 64, None)]);

        // The peer got our report and answers half a second later.
        let half = Duration::from_millis(500);
        let back = report(2, 1, SentStats::default(), &mut s, Some((ntp, half))).unwrap();
        assert_eq!(parse(&back), [Note::Arrival(1, 0, None)], "from the future");
        let earlier = ntp.wrapping_sub(3 << 15);
        let back = report(2, 1, SentStats::default(), &mut s, Some((earlier, half))).unwrap();
        let [Note::Arrival(1, 0, Some(time))] = parse(&back)[..] else {
            panic!()
        };
        assert!((1.0..1.5).contains(&time.as_secs_f64()), "{time:?}");
    }

    #[test]
    fn requests_and_goodbye() {
        let pli = key_frame_request(1, 2);
        assert_eq!(pli, [0x81, 206, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(parse(&pli), [Note::KeyFrameWanted]);
        assert_eq!(bye(5), [0x81, 203, 0, 1, 0, 0, 0, 5]);
        assert_eq!(parse(&bye(5)), []);
        let nack = packet(1, 205, 1, &[0, 0, 0, 2, 0xff, 0xff, 0x80, 0x01]);
        assert_eq!(parse(&nack), [Note::Missing(vec![65_535, 0, 15])]);
        // In a group call: 7 and 9 of quality 0, 300 of quality 3, filled up with two bytes.
        let body = [0, 7, 0, 2, 0, 1, 44, 0, 0, 3, 0x63, 0x63];
        let nack = [&[0x8e, 205, 0, 5, 0, 0, 0, 1, 0, 0, 0, 2][..], &body].concat();
        assert_eq!(parse(&nack), [Note::MissingInLayer(vec![7, 9, 300])]);
        let numbers = [65_534, 65_535, 14, 15, 400];
        let nack = missing_in_layer(1, 2, 2, &numbers);
        assert_eq!(nack[12..17], [0xff, 0xfe, 0x80, 0x01, 6]);
        assert_eq!((nack.len(), nack[27]), (28, 0x63));
        assert_eq!(parse(&nack), [Note::MissingInLayer(numbers.to_vec())]);
        assert_eq!(parse(&[0x81, 206, 0xff, 0xff, 0, 0]), []);
    }

    #[test]
    fn jitter_grows_with_uneven_arrival() {
        let mut s = Incoming::new(16_000);
        for i in 0..100u32 {
            let late = if i % 2 == 0 { 10 } else { 0 };
            s.accept(u64::from(i), i * 320, (i * 20 + late) * MS);
        }
        // 10 ms at 16 kHz is 160 units.
        assert!((150.0..=160.0).contains(&s.jitter), "{}", s.jitter);
    }
}
