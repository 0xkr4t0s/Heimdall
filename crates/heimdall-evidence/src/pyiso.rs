//! `datetime.fromisoformat` (Python 3.12) for the evidence list cursor, in the forms a client can
//! send: a date (`2026-12-18` or `20261218`), then optionally any one separator character and a
//! time (`HH`, `HH:MM`, `HH:MM:SS`, `HHMM`, `HHMMSS`, with `.` or `,` and fraction digits, of which
//! the first six count), then optionally `Z` or an offset (`±HH`, `±HH:MM`, `±HHMM`, `±HH:MM:SS`).
//! ISO week dates (`2026-W51-5`), which Python also reads, are refused here.
//!
//! A time without an offset is returned as UTC: asyncpg sends a naive datetime to a `timestamptz`
//! parameter as UTC.

use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

fn date(s: &str) -> Option<Date> {
    let (y, m, d) = match s.len() {
        10 if s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' => (&s[..4], &s[5..7], &s[8..]),
        8 => (&s[..4], &s[4..6], &s[6..]),
        _ => return None,
    };
    let month = Month::try_from(u8::try_from(digits(m)?).ok()?).ok()?;
    Date::from_calendar_date(i32::try_from(digits(y)?).ok()?, month, u8::try_from(digits(d)?).ok()?).ok()
}

/// `HH[:MM[:SS[.fff]]]` or `HH[MM[SS[.fff]]]`: hour, minute, second, microsecond.
fn clock(s: &str) -> Option<(u8, u8, u8, u32)> {
    let (main, frac) = match s.find(['.', ',']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let parts: Vec<&str> = if main.contains(':') {
        main.split(':').collect()
    } else {
        if main.len() % 2 != 0 {
            return None;
        }
        (0..main.len()).step_by(2).map(|i| &main[i..i + 2]).collect()
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let num = |i: usize| parts.get(i).map_or(Some(0), |p| digits(p));
    let (h, m, sec) = (num(0)?, num(1)?, num(2)?);
    let micros = match frac {
        None => 0,
        Some(f) => {
            if parts.len() != 3 || f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let six: String = f.chars().take(6).collect();
            digits(&six)? * 10u32.pow(6 - six.len() as u32)
        }
    };
    Some((u8::try_from(h).ok()?, u8::try_from(m).ok()?, u8::try_from(sec).ok()?, micros))
}

fn offset(s: &str) -> Option<UtcOffset> {
    if s == "Z" {
        return Some(UtcOffset::UTC);
    }
    let sign: i8 = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (h, m, sec, micros) = clock(&s[1..])?;
    if micros != 0 {
        return None;
    }
    let to_i8 = |v: u8| i8::try_from(v).ok();
    UtcOffset::from_hms(sign * to_i8(h)?, sign * to_i8(m)?, sign * to_i8(sec)?).ok()
}

pub fn fromisoformat(text: &str) -> Option<OffsetDateTime> {
    let date_len = if text.len() >= 10 && text.as_bytes().get(4) == Some(&b'-') { 10 } else { 8 };
    let date = date(text.get(..date_len)?)?;
    let rest = &text[date_len..];
    if rest.is_empty() {
        return Some(PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_utc());
    }
    // Any one character separates the date from the time.
    let sep_len = rest.chars().next()?.len_utf8();
    let rest = &rest[sep_len..];
    let tz_at = rest.find(['Z', '+', '-']);
    let (clock_text, tz) = match tz_at {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let (h, m, s, micros) = clock(clock_text)?;
    let time = Time::from_hms_micro(h, m, s, micros).ok()?;
    let local = PrimitiveDateTime::new(date, time);
    match tz {
        None => Some(local.assume_utc()),
        Some(tz) => Some(local.assume_offset(offset(tz)?)),
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn reads_what_python_reads() {
        assert_eq!(fromisoformat("2026-12-18T17:21:27+00:00"), Some(datetime!(2026-12-18 17:21:27 UTC)));
        assert_eq!(
            fromisoformat("2026-12-18T17:21:27.000120+00:00"),
            Some(datetime!(2026-12-18 17:21:27.000120 UTC))
        );
        assert_eq!(fromisoformat("2026-12-18 17:21:27Z"), Some(datetime!(2026-12-18 17:21:27 UTC)));
        assert_eq!(fromisoformat("2026-12-18"), Some(datetime!(2026-12-18 00:00 UTC)));
        assert_eq!(fromisoformat("20261218T1721"), Some(datetime!(2026-12-18 17:21 UTC)));
        assert_eq!(fromisoformat("2026-12-18T18:21:27+01:00"), Some(datetime!(2026-12-18 18:21:27 +01:00)));
        assert_eq!(
            fromisoformat("2026-12-18T17:21:27.1234567"),
            Some(datetime!(2026-12-18 17:21:27.123456 UTC))
        );
        assert_eq!(fromisoformat("nope"), None);
        assert_eq!(fromisoformat("2026-13-01"), None);
        assert_eq!(fromisoformat("2026-12-18T25:00"), None);
    }
}
