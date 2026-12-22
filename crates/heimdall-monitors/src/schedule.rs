//! When a monitor is due, and what a failed check does to it. Pure.

use heimdall_core::ErrorClass;
use time::{Duration, OffsetDateTime};

/// The shortest and longest time between two checks, in seconds: 15 minutes and 90 days.
pub const MIN_EVERY_S: i32 = 900;
pub const MAX_EVERY_S: i32 = 90 * 86_400;

/// Failures in a row that raise an alert.
pub const ALERT_AFTER: i32 = 3;

const DAY_S: i64 = 86_400;

/// The next time after `now` on the grid `due`, `due + every`, …: a check that starts late doesn't
/// move the ones after it, and checks missed while Heimdall was off are made up by one.
pub fn next_due(due: OffsetDateTime, every_s: i32, now: OffsetDateTime) -> OffsetDateTime {
    let every = i64::from(every_s.max(1));
    let late = (now - due).whole_seconds().max(0);
    due + Duration::seconds((late / every + 1) * every)
}

/// How long to leave a source alone after the `failures`th failure in a row: the monitor's own time,
/// doubled with each further failure up to a day (or its own time, when that is longer).
pub fn backoff(every_s: i32, failures: i32) -> Duration {
    let every = i64::from(every_s.max(1));
    let doublings = u32::try_from(failures - 1).unwrap_or(0).min(20);
    Duration::seconds((every << doublings).min(every.max(DAY_S)))
}

/// Whether trying again by itself can't help, so the monitor is paused: the source refuses Heimdall
/// (never retried on its own, docs/02 §7), or the input or the configuration is wrong.
pub fn pauses(error_class: &str) -> bool {
    [ErrorClass::Blocked, ErrorClass::ChallengeRequired, ErrorClass::InvalidInput, ErrorClass::NotConfigured]
        .iter()
        .any(|c| c.as_str() == error_class)
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn core008_a_late_check_doesnt_move_the_next_one() {
        let due = datetime!(2026-12-22 06:00 UTC);
        assert_eq!(next_due(due, 3600, datetime!(2026-12-22 06:00:40 UTC)), datetime!(2026-12-22 07:00 UTC));
        assert_eq!(next_due(due, 3600, due), datetime!(2026-12-22 07:00 UTC));
        // Off for a week: one check, then the next hour as ever.
        assert_eq!(next_due(due, 3600, datetime!(2026-12-29 09:20 UTC)), datetime!(2026-12-29 10:00 UTC));
        // Asked for ahead of time.
        assert_eq!(next_due(due, 3600, datetime!(2026-12-22 05:00 UTC)), datetime!(2026-12-22 07:00 UTC));
    }

    #[test]
    fn core008_failures_back_off_to_a_day_at_most() {
        let hours = |f| backoff(3600, f).whole_hours();
        assert_eq!([1, 2, 3, 5, 6, 40].map(hours), [1, 2, 4, 16, 24, 24]);
        assert_eq!(backoff(MAX_EVERY_S, 9), Duration::days(90));
    }

    #[test]
    fn core008_only_what_cant_heal_by_itself_pauses() {
        let paused: Vec<&str> = ErrorClass::ALL.iter().map(|c| c.as_str()).filter(|c| pauses(c)).collect();
        assert_eq!(paused, ["InvalidInput", "ChallengeRequired", "Blocked", "NotConfigured"]);
        assert!(!pauses("InternalError"));
    }
}
