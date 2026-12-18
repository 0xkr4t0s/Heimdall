//! arq's cron schedule (`arq.cron.next_cron`), ported as it is. arq read the system clock with its
//! local zone; the image runs on UTC, so the port reads UTC.

use time::{Date, Duration, Month, PrimitiveDateTime, Time};

/// The options of `arq.cron.cron`: each field the time must equal, or `None` for any. `weekday`
/// counts from Monday = 0. `second` defaults to 0 and `microsecond` to 123456, as in arq.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CronSchedule {
    pub month: Option<u8>,
    pub day: Option<u8>,
    pub weekday: Option<u8>,
    pub hour: Option<u8>,
    pub minute: Option<u8>,
    pub second: Option<u8>,
    pub microsecond: u32,
}

impl Default for CronSchedule {
    fn default() -> Self {
        Self {
            month: None,
            day: None,
            weekday: None,
            hour: None,
            minute: None,
            second: Some(0),
            microsecond: 123_456,
        }
    }
}

/// The weekday names arq accepts, Monday first.
pub const WEEKDAYS: [&str; 7] = ["mon", "tues", "wed", "thurs", "fri", "sat", "sun"];

fn micros(n: i64) -> Duration {
    Duration::microseconds(n)
}

/// `next_cron(previous_dt, **options)`: the first time after `previous` (at least one second on)
/// that matches.
pub fn next_cron(previous: PrimitiveDateTime, s: &CronSchedule) -> PrimitiveDateTime {
    let mut dt = previous + Duration::SECOND;
    while let Some(next) = next_dt(dt, s) {
        dt = next;
    }
    dt
}

fn next_dt(dt: PrimitiveDateTime, s: &CronSchedule) -> Option<PrimitiveDateTime> {
    let micro = (i64::from(dt.microsecond()) - i64::from(s.microsecond)).max(0);
    let (h, m, sec) = (i64::from(dt.hour()), i64::from(dt.minute()), i64::from(dt.second()));
    let checks: [(Option<u8>, u8); 6] = [
        (s.month, u8::from(dt.month())),
        (s.day, dt.day()),
        (s.weekday, dt.weekday().number_days_from_monday()),
        (s.hour, dt.hour()),
        (s.minute, dt.minute()),
        (s.second, dt.second()),
    ];
    for (field, (want, have)) in checks.into_iter().enumerate() {
        let Some(want) = want else { continue };
        if want == have {
            continue;
        }
        return Some(match field {
            0 => {
                let (year, month) = if dt.month() == Month::December {
                    (dt.year() + 1, Month::January)
                } else {
                    (dt.year(), dt.month().next())
                };
                let date = Date::from_calendar_date(year, month, 1).unwrap_or(dt.date());
                PrimitiveDateTime::new(date, Time::MIDNIGHT)
            }
            1 | 2 => {
                dt + Duration::DAY
                    - Duration::hours(h)
                    - Duration::minutes(m)
                    - Duration::seconds(sec)
                    - micros(micro)
            }
            3 => dt + Duration::HOUR - Duration::minutes(m) - Duration::seconds(sec) - micros(micro),
            4 => dt + Duration::MINUTE - Duration::seconds(sec) - micros(micro),
            _ => dt + Duration::SECOND - micros(micro),
        });
    }
    if dt.microsecond() != s.microsecond {
        return Some(dt + micros(i64::from(s.microsecond) - i64::from(dt.microsecond())));
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn the_weekly_integrity_check_runs_sunday_at_three() {
        let s = CronSchedule { weekday: Some(6), hour: Some(3), minute: Some(0), ..CronSchedule::default() };
        // Friday 2026-12-18 → Sunday 2026-12-20 03:00:00.123456.
        assert_eq!(next_cron(datetime!(2026-12-18 22:47:00), &s), datetime!(2026-12-20 03:00:00.123456));
        // Just past one run: the next week.
        assert_eq!(
            next_cron(datetime!(2026-12-20 03:00:00.123456), &s),
            datetime!(2026-12-27 03:00:00.123456)
        );
    }

    #[test]
    fn the_agent_sweep_runs_every_minute_at_twenty_seconds() {
        let s = CronSchedule { second: Some(20), ..CronSchedule::default() };
        assert_eq!(next_cron(datetime!(2026-12-18 22:47:00), &s), datetime!(2026-12-18 22:47:20.123456));
        assert_eq!(
            next_cron(datetime!(2026-12-18 22:47:20.123456), &s),
            datetime!(2026-12-18 22:48:20.123456)
        );
    }
}
