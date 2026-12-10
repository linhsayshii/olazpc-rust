//! "Gửi tin đồng thời" (official `BroadcastMsg` modal, Zalo PC 26.11): one text sent to up to 10 friends, one after
//! the other. The official client limits it on the device, not on the server: 3 times a day, 15 a week and 50 a month
//! (`broadcast.maxTimesADay` / `maxTimesAWeek` / `maxTimesAMonth`). Swift keeps the counters in the account store and
//! hands in the current day / week / month keys from its calendar; every rule and text is here.

/// Official `broadcast.maxFriend` (`limit_conversations` when the server sends one).
pub const MAX_RECIPIENTS: usize = 10;
const MAX_PER_DAY: i64 = 3;
const MAX_PER_WEEK: i64 = 15;
const MAX_PER_MONTH: i64 = 50;
/// Official `broadcast.delayTime` between two sends, in milliseconds.
pub const SEND_DELAY_MS: u64 = 10;

/// `STR_BROADCAST_OVER_LIMIT_TIP`.
pub const QUOTA_TEXT: &str = "Hiện bạn đã gửi quá giới hạn cho phép, vui lòng thử lại sau";
/// `STR_FOWARD_EMPTY`.
pub const EMPTY_TEXT: &str = "Vui lòng nhập nội dung tin nhắn";

/// `STR_BROADCAST_OVER_LIMIT`: shown when one more friend is picked than allowed.
#[must_use]
pub fn over_limit_text() -> String {
    format!("Không được chọn quá {MAX_RECIPIENTS} người nhận")
}

/// The official `broadcastTime` record: when the last broadcast went out (as calendar keys) and the counts of that
/// day, week and month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Quota {
    pub day: i64,
    pub week: i64,
    pub month: i64,
    pub day_count: i64,
    pub week_count: i64,
    pub month_count: i64,
}

/// The calendar keys of "now" (any value that is equal within the same day / week / month).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub day: i64,
    pub week: i64,
    pub month: i64,
}

impl Quota {
    /// Official `checkBroadcastTime`: refused once today's, this week's or this month's count reached its limit.
    #[must_use]
    pub fn allows(&self, now: Period) -> bool {
        !(self.day == now.day && self.day_count >= MAX_PER_DAY
            || self.week == now.week && self.week_count >= MAX_PER_WEEK
            || self.month == now.month && self.month_count >= MAX_PER_MONTH)
    }

    /// Official `setBroadcastTime`: one more broadcast in each period, counts restarting in a new one.
    #[must_use]
    pub fn recorded(&self, now: Period) -> Self {
        let next = |same: bool, count: i64| if same { count + 1 } else { 1 };
        Self {
            day: now.day,
            week: now.week,
            month: now.month,
            day_count: next(self.day == now.day, self.day_count),
            week_count: next(self.week == now.week, self.week_count),
            month_count: next(self.month == now.month, self.month_count),
        }
    }
}

/// Official `onConfirm` checks, in order: the quota, the recipient limit, then an empty text. `None` = send.
#[must_use]
pub fn refusal(quota: &Quota, now: Period, recipients: usize, text: &str) -> Option<String> {
    if !quota.allows(now) {
        return Some(QUOTA_TEXT.to_owned());
    }
    if recipients > MAX_RECIPIENTS {
        return Some(format!(
            "Không thể gửi cho quá {MAX_RECIPIENTS} người nhận. Vui lòng bỏ chọn bớt và thử lại."
        ));
    }
    text.trim().is_empty().then(|| EMPTY_TEXT.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Period = Period {
        day: 100,
        week: 14,
        month: 4,
    };

    #[test]
    fn three_a_day_then_refused_until_the_next_day() {
        let mut q = Quota::default();
        for _ in 0..3 {
            assert!(q.allows(NOW));
            q = q.recorded(NOW);
        }
        assert!(!q.allows(NOW));
        assert_eq!(refusal(&q, NOW, 1, "hi").as_deref(), Some(QUOTA_TEXT));
        let tomorrow = Period { day: 101, ..NOW };
        assert!(q.allows(tomorrow));
        let q = q.recorded(tomorrow);
        assert_eq!((q.day_count, q.week_count, q.month_count), (1, 4, 4));
    }

    #[test]
    fn week_and_month_limits() {
        let week_full = Quota {
            day: 1,
            week: NOW.week,
            month: NOW.month,
            day_count: 3,
            week_count: 15,
            month_count: 15,
        };
        assert!(!week_full.allows(NOW));
        assert!(week_full.allows(Period { week: 15, ..NOW }));
        let month_full = Quota {
            week_count: 0,
            month_count: 50,
            ..week_full
        };
        assert!(!month_full.allows(Period { week: 15, ..NOW }));
        assert!(month_full.allows(Period {
            week: 15,
            month: 5,
            ..NOW
        }));
    }

    #[test]
    fn confirm_checks() {
        let q = Quota::default();
        assert_eq!(refusal(&q, NOW, 2, "Chào cả nhà"), None);
        assert_eq!(refusal(&q, NOW, 2, "  \n"), Some(EMPTY_TEXT.to_owned()));
        assert_eq!(
            refusal(&q, NOW, 11, "x").as_deref(),
            Some("Không thể gửi cho quá 10 người nhận. Vui lòng bỏ chọn bớt và thử lại.")
        );
        assert_eq!(over_limit_text(), "Không được chọn quá 10 người nhận");
    }
}
