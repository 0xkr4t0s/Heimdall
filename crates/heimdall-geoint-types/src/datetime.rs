//! A `datetime` field as pydantic reads and writes it.
//!
//! Python keeps a time without a zone apart from one in UTC, and writes it back without a zone, so
//! the type holds an optional offset. Reading follows pydantic's lax rules: an ISO 8601 string
//! (`T`, `t`, space or `_` between date and time, seconds and fraction optional, `Z` or `±HH[:]MM`),
//! a bare date (midnight, no zone), or a Unix timestamp as a number or a number string (seconds, or
//! milliseconds past 2·10¹⁰). Writing follows pydantic's JSON: microseconds only when not zero, and
//! `Z` for a zero offset.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::fmt;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// Past this many seconds a timestamp is read as milliseconds (pydantic's watershed).
const MS_WATERSHED: f64 = 20_000_000_000.0;

/// A Python `datetime`: a wall-clock time to the microsecond, with or without a UTC offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PyDateTime {
    /// The wall-clock time.
    pub local: PrimitiveDateTime,
    /// The offset, or `None` for a time without a zone.
    pub offset: Option<UtcOffset>,
}

impl PyDateTime {
    /// An aware time.
    pub fn from_offset(at: OffsetDateTime) -> Self {
        let local = PrimitiveDateTime::new(at.date(), at.time());
        let micro = local.time().microsecond();
        let local = local.replace_nanosecond(micro * 1000).unwrap_or(local);
        Self { local, offset: Some(at.offset()) }
    }

    /// The instant, reading a time without a zone as UTC (the reference's `_as_utc`).
    pub fn utc(&self) -> OffsetDateTime {
        self.local.assume_offset(self.offset.unwrap_or(UtcOffset::UTC))
    }

    /// Reads a decoded JSON value as pydantic reads a `datetime` field.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        match value {
            Value::Number(n) => from_timestamp(n.as_f64().ok_or("Input should be a valid datetime")?),
            Value::String(s) => Self::parse(s),
            _ => Err("Input should be a valid datetime".to_owned()),
        }
    }

    /// Reads a string as pydantic reads it into a `datetime` field.
    pub fn parse(text: &str) -> Result<Self, String> {
        if let Some(ts) = number_string(text) {
            return from_timestamp(ts);
        }
        parse_iso(text.as_bytes()).ok_or_else(|| format!("Input should be a valid datetime, got {text:?}"))
    }
}

impl fmt::Display for PyDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (d, t) = (self.local.date(), self.local.time());
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            d.year(),
            u8::from(d.month()),
            d.day(),
            t.hour(),
            t.minute(),
            t.second()
        )?;
        if t.microsecond() != 0 {
            write!(f, ".{:06}", t.microsecond())?;
        }
        match self.offset {
            None => Ok(()),
            Some(o) if o.is_utc() => f.write_str("Z"),
            Some(o) => {
                let sign = if o.is_negative() { '-' } else { '+' };
                let (h, m, s) = o.as_hms();
                write!(f, "{sign}{:02}:{:02}", h.unsigned_abs(), m.unsigned_abs())?;
                if s != 0 {
                    write!(f, ":{:02}", s.unsigned_abs())?;
                }
                Ok(())
            }
        }
    }
}

impl Serialize for PyDateTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PyDateTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::from_value(&Value::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// A string pydantic reads as a timestamp: `[+-]digits[.digits[(e|E)[+-]digits]]`, where the
/// digits before the point may be left out (`.5`).
fn number_string(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - start
    };
    let before = digits(&mut i);
    if before == 0 && b.get(i) != Some(&b'.') {
        return None;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if digits(&mut i) == 0 && before == 0 {
            return None;
        }
        if i < b.len() && matches!(b[i], b'e' | b'E') {
            i += 1;
            if i < b.len() && matches!(b[i], b'+' | b'-') {
                i += 1;
            }
            if digits(&mut i) == 0 {
                return None;
            }
        }
    }
    if i != b.len() {
        return None;
    }
    text.parse::<f64>().ok()
}

fn from_timestamp(ts: f64) -> Result<PyDateTime, String> {
    let err = || "Input should be a valid datetime, the timestamp is out of range".to_owned();
    if !ts.is_finite() {
        return Err(err());
    }
    // As pydantic does it, quirks kept: the whole part is the floor and the fraction's absolute
    // value is added to it, so -1.25 reads as -2 + 0.25; the fraction is scaled by whether the
    // number is past the watershed and the whole part by whether its floor is, so 20000000000.5
    // reads as 20000000000 seconds and 500 microseconds.
    let whole = ts.floor();
    let fraction = ts.fract().abs();
    let fraction_us =
        if ts.abs() > MS_WATERSHED { fraction * 1_000.0 } else { fraction * 1_000_000.0 }.round();
    let micros = if whole.abs() > MS_WATERSHED { whole * 1_000.0 } else { whole * 1_000_000.0 } + fraction_us;
    // Years 1 to 9999, as Python's datetime allows.
    if !(-62_135_596_800_000_000.0..=253_402_300_799_999_999.0).contains(&micros) {
        return Err(err());
    }
    #[allow(clippy::cast_possible_truncation)] // integral and in range, checked above
    let nanos = i128::from(micros as i64) * 1000;
    let at = OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| err())?;
    Ok(PyDateTime::from_offset(at))
}

fn two(b: &[u8], at: usize) -> Option<u8> {
    match (b.get(at), b.get(at + 1)) {
        (Some(x @ b'0'..=b'9'), Some(y @ b'0'..=b'9')) => Some((x - b'0') * 10 + (y - b'0')),
        _ => None,
    }
}

fn parse_iso(b: &[u8]) -> Option<PyDateTime> {
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = i32::from(two(b, 0)?) * 100 + i32::from(two(b, 2)?);
    let month = Month::try_from(two(b, 5)?).ok()?;
    let date = Date::from_calendar_date(year, month, two(b, 8)?).ok()?;
    if year == 0 {
        return None;
    }
    if b.len() == 10 {
        return Some(PyDateTime { local: date.midnight(), offset: None });
    }
    if !matches!(b[10], b'T' | b't' | b' ' | b'_') {
        return None;
    }
    let hour = two(b, 11)?;
    if b.get(13) != Some(&b':') {
        return None;
    }
    let minute = two(b, 14)?;
    let mut i = 16;
    let mut second = 0;
    let mut micro = 0u32;
    if b.get(i) == Some(&b':') {
        second = two(b, i + 1)?;
        i += 3;
        if matches!(b.get(i), Some(b'.' | b',')) {
            i += 1;
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                if i - start < 6 {
                    micro = micro * 10 + u32::from(b[i] - b'0');
                }
                i += 1;
            }
            let n = i - start;
            if n == 0 {
                return None;
            }
            for _ in n..6 {
                micro *= 10;
            }
        }
    }
    let time = Time::from_hms_micro(hour, minute, second, micro).ok()?;
    let offset = match b.get(i) {
        None => None,
        Some(b'Z' | b'z') => {
            i += 1;
            Some(UtcOffset::UTC)
        }
        Some(sign @ (b'+' | b'-')) => {
            let h = two(b, i + 1)?;
            i += 3;
            if b.get(i) == Some(&b':') {
                i += 1;
            }
            let m = two(b, i)?;
            i += 2;
            if h > 23 || m > 59 {
                return None;
            }
            let (h, m) = (i8::try_from(h).ok()?, i8::try_from(m).ok()?);
            let off =
                if *sign == b'-' { UtcOffset::from_hms(-h, -m, 0) } else { UtcOffset::from_hms(h, m, 0) };
            Some(off.ok()?)
        }
        Some(_) => return None,
    };
    if i != b.len() {
        return None;
    }
    Some(PyDateTime { local: PrimitiveDateTime::new(date, time), offset })
}

/// An `Option<PyDateTime>` field that may be missing (defaults to `None`).
pub fn de_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PyDateTime>, D::Error> {
    match Option::<Value>::deserialize(d)? {
        None => Ok(None),
        Some(v) => PyDateTime::from_value(&v).map(Some).map_err(D::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_like_pydantic() {
        let cases = [
            ("2024-01-02T03:04:05Z", "2024-01-02T03:04:05Z"),
            ("2024-01-02 03:04:05.5+0200", "2024-01-02T03:04:05.500000+02:00"),
            ("2024-01-02", "2024-01-02T00:00:00"),
            ("1.5", "1970-01-01T00:00:01.500000Z"),
            ("2024-01-02T03:04:05-00:00", "2024-01-02T03:04:05Z"),
        ];
        for (input, output) in cases {
            assert_eq!(PyDateTime::parse(input).map(|d| d.to_string()), Ok(output.to_owned()), "{input}");
        }
        assert!(PyDateTime::parse("2024-01-02T24:00:00").is_err());
        assert!(PyDateTime::parse("1e3").is_err());
    }
}
