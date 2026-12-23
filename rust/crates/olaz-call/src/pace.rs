//! How many bits a second our video may take, from what the peer's reports say about it.

use std::time::Duration;

/// Fits 640x480 with movement; Zalo's phones send about as much.
const MOST: u32 = 1_500_000;
const LEAST: u32 = 150_000;
/// What a call begins with, before the first report.
const START: u32 = 1_000_000;
/// One change in this time, so that the next report already shows its effect.
const STEP: Duration = Duration::from_secs(1);
/// So much longer than the line's best round trip means that packets queue up on the way.
const QUEUE: Duration = Duration::from_millis(150);

/// Loss-based control as in WebRTC (draft-ietf-rmcat-gcc-02, section 6), and slower when the
/// round trip grows.
///
/// shortcut: does not read the transport-wide feedback, which shows a queue earlier; use it when
/// video on mobile networks lags.
#[derive(Debug)]
pub struct Pace {
    pub rate: u32,
    changed: Duration,
    /// The worst since the last change, in 1/256.
    pub loss: u8,
    pub round_trip: Duration,
    best_round_trip: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            rate: START,
            changed: Duration::ZERO,
            loss: 0,
            round_trip: Duration::ZERO,
            best_round_trip: Duration::MAX,
        }
    }
}

impl Pace {
    /// `loss` in 1/256 since the report before; `now` on any clock that starts at the call.
    pub fn report(&mut self, loss: u8, round_trip: Option<Duration>, now: Duration) {
        self.loss = self.loss.max(loss);
        if let Some(time) = round_trip {
            self.round_trip = time;
            self.best_round_trip = self.best_round_trip.min(time);
        }
        if now.saturating_sub(self.changed) < STEP {
            return;
        }
        let queued = self.round_trip.saturating_sub(self.best_round_trip) > QUEUE;
        let (rate, loss) = (self.rate, u32::from(self.loss));
        self.rate = match loss {
            // More than 10 %: down by half of what is lost.
            26.. => rate / 512 * (512 - loss),
            _ if queued => rate / 100 * 85,
            // Up to 2 %.
            0..=5 => rate / 100 * 108,
            _ => rate,
        }
        .clamp(LEAST, MOST);
        (self.changed, self.loss) = (now, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn the_rate_follows_the_line() {
        let mut pace = Pace::default();
        let mut now = Duration::ZERO;
        let mut run = |pace: &mut Pace, seconds: u32, loss, round_trip| {
            for _ in 0..seconds * 5 {
                now += 200 * MS;
                pace.report(loss, Some(round_trip * MS), now);
            }
            pace.rate
        };
        assert_eq!(run(&mut pace, 10, 0, 40), MOST);
        assert_eq!(run(&mut pace, 5, 12, 40), MOST, "5 % lost is no reason yet");
        let lossy = run(&mut pace, 3, 64, 40);
        assert!((900_000..1_100_000).contains(&lossy), "{lossy}");
        let slow = run(&mut pace, 3, 0, 400);
        assert!((500_000..700_000).contains(&slow), "{slow}");
        assert_eq!(run(&mut pace, 60, 255, 400), LEAST);
        assert_eq!(run(&mut pace, 60, 0, 40), MOST);
    }
}
