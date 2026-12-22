//! Which files hold a day. Pure.
//!
//! GDELT puts out one zipped table every quarter of an hour, one for news in English and one for
//! translated news. For English there is also one file per day, put out the next morning, with the
//! same events; before 2015-02-19 there is nothing else. A file's day is the day GDELT read the news.

use time::macros::date;
use time::{Date, Duration, OffsetDateTime};

/// The first whole day of the 15-minute files.
const FIRST_QUARTERS: Date = date!(2015 - 02 - 19);
/// How long after its time a file may still be missing without being a gap.
const SETTLE: Duration = Duration::hours(2);

/// One file of GDELT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub day: Date,
    /// Its path under the endpoint.
    pub path: String,
    /// It should be there by now, so a "not found" is a gap in the source.
    pub due: bool,
}

/// The days of a range that have begun, first to last.
pub fn days(from: Date, to: Date, now: OffsetDateTime) -> Vec<Date> {
    let last = to.min(now.date());
    std::iter::successors(Some(from), |d| d.next_day()).take_while(|d| *d <= last).collect()
}

fn digits(day: Date) -> String {
    format!("{:04}{:02}{:02}", day.year(), u8::from(day.month()), day.day())
}

/// The English file of a whole day; None for today, which can't have one.
pub fn whole_day(day: Date, now: OffsetDateTime) -> Option<File> {
    (day < now.date()).then(|| File {
        day,
        path: format!("events/{}.export.CSV.zip", digits(day)),
        due: day < FIRST_QUARTERS,
    })
}

/// The 15-minute files of a day so far.
pub fn quarters(day: Date, translated: bool, now: OffsetDateTime) -> Vec<File> {
    if day < FIRST_QUARTERS {
        return Vec::new();
    }
    let start = day.midnight().assume_utc();
    let kind = if translated { "translation.export" } else { "export" };
    (0..96)
        .map(|n| start + Duration::minutes(15 * n))
        .take_while(|t| *t <= now)
        .map(|t| File {
            day,
            path: format!("gdeltv2/{}{:02}{:02}00.{kind}.CSV.zip", digits(day), t.hour(), t.minute()),
            due: t + SETTLE < now,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    const NOW: OffsetDateTime = datetime!(2026-12-22 06:40 UTC);

    #[test]
    fn geo006_a_past_day_is_one_english_file_and_96_translated_ones() {
        let day = date!(2026 - 12 - 20);
        let whole = whole_day(day, NOW).unwrap();
        assert_eq!((whole.path.as_str(), whole.due), ("events/20261220.export.CSV.zip", false));
        let files = quarters(day, true, NOW);
        assert_eq!(files.len(), 96);
        assert_eq!(files[0].path, "gdeltv2/20261220000000.translation.export.CSV.zip");
        assert_eq!(files[95].path, "gdeltv2/20261220234500.translation.export.CSV.zip");
        assert!(files.iter().all(|f| f.due));
    }

    #[test]
    fn geo006_today_is_read_up_to_now_and_tomorrow_not_at_all() {
        let today = NOW.date();
        assert_eq!(whole_day(today, NOW), None);
        let files = quarters(today, false, NOW);
        assert_eq!(files.last().unwrap().path, "gdeltv2/20261222063000.export.CSV.zip");
        assert_eq!(files.iter().filter(|f| !f.due).count(), 8);
        assert_eq!(days(date!(2026 - 12 - 21), date!(2026 - 12 - 30), NOW), [date!(2026 - 12 - 21), today]);
        assert!(days(date!(2026 - 12 - 23), date!(2026 - 12 - 30), NOW).is_empty());
    }

    #[test]
    fn geo006_before_2015_there_are_only_whole_days() {
        let day = date!(2014 - 07 - 17);
        assert!(whole_day(day, NOW).unwrap().due);
        assert!(quarters(day, false, NOW).is_empty() && quarters(day, true, NOW).is_empty());
    }
}
