//! UTC time, and the timestamp text the Python backend wrote (`datetime.isoformat()`), which hashed
//! and stored values depend on.

use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

pub fn utcnow() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

/// The text Python's `datetime.isoformat()` gives for an aware datetime:
/// `2026-10-03T12:00:00+00:00`, with six fractional digits only when the microsecond isn't zero.
/// Nanoseconds below a microsecond are dropped, as Postgres and Python both store microseconds.
pub fn py_isoformat(at: OffsetDateTime) -> String {
    let mut out = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    );
    let micros = at.microsecond();
    if micros != 0 {
        out.push_str(&format!(".{micros:06}"));
    }
    out.push_str(&py_offset(at.offset()));
    out
}

fn py_offset(offset: UtcOffset) -> String {
    let (hours, minutes, seconds) = offset.as_hms();
    let sign = if offset.is_negative() { '-' } else { '+' };
    let mut out = format!("{sign}{:02}:{:02}", hours.unsigned_abs(), minutes.unsigned_abs());
    if seconds != 0 {
        out.push_str(&format!(":{:02}", seconds.unsigned_abs()));
    }
    out
}

/// Reads a timestamp written by [`py_isoformat`] or by Python's `isoformat()` on an aware datetime.
pub fn parse_py_isoformat(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn isoformat_matches_python() {
        assert_eq!(py_isoformat(datetime!(2026-10-03 12:00:00 UTC)), "2026-10-03T12:00:00+00:00");
        assert_eq!(
            py_isoformat(datetime!(2026-10-03 12:00:00.000123 UTC)),
            "2026-10-03T12:00:00.000123+00:00"
        );
        assert_eq!(py_isoformat(datetime!(2026-01-02 03:04:05.5 +05:30)), "2026-01-02T03:04:05.500000+05:30");
        assert_eq!(py_isoformat(datetime!(2026-01-02 03:04:05 -08:00)), "2026-01-02T03:04:05-08:00");
        // Below a microsecond is dropped, never rounded up.
        assert_eq!(py_isoformat(datetime!(2026-10-03 12:00:00.000000999 UTC)), "2026-10-03T12:00:00+00:00");
    }

    #[test]
    fn isoformat_round_trips() {
        let at = datetime!(2026-10-03 12:00:00.000123 UTC);
        assert_eq!(parse_py_isoformat(&py_isoformat(at)), Some(at));
        assert_eq!(parse_py_isoformat("not a time"), None);
    }
}
