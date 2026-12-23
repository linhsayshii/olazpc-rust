//! Our video packets on their way out: spread over time, and kept to be sent again.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use crate::link::lock;

/// Before encryption, with the rollover counter that needs.
pub type Packet = (Vec<u8>, u32);

/// How often [`Outbox::due`] should be asked.
pub const STEP: Duration = Duration::from_millis(5);
/// As many as ZaloCall keeps, some seconds' worth.
const KEPT: usize = 600;
/// Nothing waits longer than this, whatever the bit rate.
const LONGEST: Duration = Duration::from_millis(250);

/// Sends at two and a half times the video's bit rate, like ZaloCall. A frame sent all at once
/// (a key frame is 20 to 50 packets) fills a router's queue, and the peer takes the uneven
/// arrival for a bad line and holds every picture back.
#[derive(Default)]
pub struct Outbox(Mutex<State>);

#[derive(Default)]
struct State {
    waiting: VecDeque<Packet>,
    kept: VecDeque<Packet>,
    /// Bytes that may still go now; below zero after a packet larger than that.
    credit: i64,
}

impl Outbox {
    pub fn add(&self, packets: Vec<Packet>) {
        lock(&self.0).waiting.extend(packets);
    }

    /// The packets to send now, `passed` after the call before.
    pub fn due(&self, bit_rate: u32, passed: Duration) -> Vec<Packet> {
        let mut state = lock(&self.0);
        let waiting: usize = state.waiting.iter().map(|(p, _)| p.len()).sum();
        let share = |bytes: u128, time: Duration| {
            let now = bytes * passed.as_micros() / time.as_micros();
            i64::try_from(now).unwrap_or(i64::MAX)
        };
        let step = share(u128::from(bit_rate) * 5 / 2 / 8, Duration::from_secs(1))
            .max(share(waiting as u128, LONGEST))
            .max(1);
        // What was not used does not add up to a burst.
        state.credit = (state.credit + step).min(step);
        let mut out = Vec::new();
        while state.credit > 0
            && let Some(packet) = state.waiting.pop_front()
        {
            state.credit -= i64::try_from(packet.0.len()).unwrap_or(i64::MAX);
            if state.kept.len() == KEPT {
                state.kept.pop_front();
            }
            state.kept.push_back(packet.clone());
            out.push(packet);
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.0).waiting.is_empty()
    }

    /// A packet that went out, by its number.
    pub fn find(&self, seq: u16) -> Option<Packet> {
        lock(&self.0)
            .kept
            .iter()
            .rfind(|(p, _)| p[2..4] == seq.to_be_bytes())
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(packets: u16) -> Vec<Packet> {
        (0..packets)
            .map(|seq| {
                let mut packet = vec![0; 1200];
                packet[2..4].copy_from_slice(&seq.to_be_bytes());
                (packet, 0)
            })
            .collect()
    }

    #[test]
    fn a_large_frame_is_spread_and_stays_in_order() {
        let out = Outbox::default();
        assert!(out.due(1_000_000, STEP).is_empty());
        out.add(frame(30));
        assert!(out.find(0).is_none(), "not sent yet");
        let steps: Vec<usize> = (0..40).map(|_| out.due(1_000_000, STEP).len()).collect();
        assert!(steps[0] > 0, "begins at once");
        assert_eq!(steps.iter().sum::<usize>(), 30);
        assert!(steps.iter().all(|n| *n <= 2), "{steps:?}");
        let last = steps.iter().rposition(|n| *n > 0).unwrap();
        // 36 kB at 2.5 Mbit/s.
        assert!((20..=25).contains(&last), "{last}");
        assert_eq!(out.find(29).unwrap().0[2..4], [0, 29]);
    }

    #[test]
    fn a_slow_line_does_not_pile_up_seconds() {
        let out = Outbox::default();
        out.add(frame(200));
        let sent: usize = (0..200).map(|_| out.due(150_000, STEP).len()).sum();
        assert!(sent > 190, "{sent} of 200 within a second");
    }
}
