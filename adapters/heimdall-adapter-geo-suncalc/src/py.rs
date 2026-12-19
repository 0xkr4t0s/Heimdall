//! The Python behaviours the reference's numbers depend on: `round(x, n)`, float `%` and `//`,
//! `min`/`max` argument order, `math.degrees`/`math.radians`, `datetime.timestamp()`, the
//! `timedelta` constructor's rounding of a float, and `float()`/`int()` of a config value.
//!
//! Times are held as microseconds since the Unix epoch, UTC, in the years Python's `datetime`
//! allows (1 to 9999); leaving them is an `OverflowError` in Python and a [`Crash`] here.

use heimdall_adapter_sdk::{pyfloat, pystr};
use serde_json::Value;
use time::{Date, OffsetDateTime};

/// What the reference raises without catching: Python's exception name and text,
/// `"OverflowError: date value out of range"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crash(pub String);

impl Crash {
    fn new(kind: &str, text: impl AsRef<str>) -> Self {
        Self(format!("{kind}: {}", text.as_ref()))
    }

    /// A datetime left the years 1 to 9999.
    pub fn date_out_of_range() -> Self {
        Self::new("OverflowError", "date value out of range")
    }
}

pub const US_PER_SECOND: i64 = 1_000_000;
pub const US_PER_MINUTE: i64 = 60 * US_PER_SECOND;
pub const US_PER_HOUR: i64 = 60 * US_PER_MINUTE;
pub const US_PER_DAY: i64 = 24 * US_PER_HOUR;
/// `datetime.min`, 0001-01-01T00:00:00, in microseconds since 1970.
pub const MIN_US: i64 = -62_135_596_800 * US_PER_SECOND;
/// `datetime.max`, 9999-12-31T23:59:59.999999.
pub const MAX_US: i64 = 253_402_300_800 * US_PER_SECOND - 1;

/// `timedelta`'s bound: at most 999,999,999 days either way.
const MAX_DELTA_DAYS: i64 = 999_999_999;

/// `math.radians(x)`: `x * (pi / 180)`, the constant rounded once as CPython rounds it.
pub fn radians(x: f64) -> f64 {
    x * (std::f64::consts::PI / 180.0)
}

/// `math.degrees(x)`: `x * (180 / pi)`.
pub fn degrees(x: f64) -> f64 {
    x * (180.0 / std::f64::consts::PI)
}

/// `round(x, ndigits)`: the double nearest to the decimal rounded half to even. Rust's fixed
/// formatting rounds the exact binary value half to even, as CPython's `_Py_dg_dtoa` does.
pub fn round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

/// `round(x)` of a float: the nearest integer, halves to even.
pub fn round_int(x: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)] // the reference's minutes of a day
    let n = x.round_ties_even() as i64;
    n
}

/// Python's float `%`: the result takes the divisor's sign.
pub fn modulo(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 { if (b < 0.0) != (m < 0.0) { m + b } else { m } } else { 0.0_f64.copysign(b) }
}

/// Python's float `//` (CPython's `float_floor_div`).
pub fn floor_div(a: f64, b: f64) -> f64 {
    let m = a % b;
    let mut div = (a - m) / b;
    if m != 0.0 && ((b < 0.0) != (m < 0.0)) {
        div -= 1.0;
    }
    if div != 0.0 {
        let mut floor = div.floor();
        if div - floor > 0.5 {
            floor += 1.0;
        }
        floor
    } else {
        0.0_f64.copysign(a / b)
    }
}

/// `min(a, b)`: `b` only when it is smaller (so a NaN `b` loses, a NaN `a` wins).
pub fn min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// `max(a, b)`: `b` only when it is larger.
pub fn max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// `n / d` for integers, correctly rounded as Python's true division of two ints is.
pub fn int_div(n: i64, d: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)] // exact below 2^53, which is checked
    {
        const EXACT: i64 = 1 << 53;
        if n.abs() <= EXACT && d.abs() <= EXACT {
            // Both exact as doubles: one correctly rounded division.
            return n as f64 / d as f64;
        }
        // Pick, among the neighbours of a close guess, the double nearest to n / d (ties to even).
        let guess = n as f64 / d as f64;
        let candidates = [next_down(guess), guess, next_up(guess)];
        let mut best = guess;
        let mut best_err: Option<(i128, i128)> = None;
        for c in candidates {
            let err = distance(c, n, d);
            let better = match best_err {
                None => true,
                Some(b) => {
                    let ord = cmp_frac(err, b);
                    ord.is_lt() || (ord.is_eq() && mantissa_even(c) && !mantissa_even(best))
                }
            };
            if better {
                best = c;
                best_err = Some(err);
            }
        }
        best
    }
}

/// |c - n/d| as a fraction (numerator, denominator), both non-negative; c = m * 2^e exactly.
fn distance(c: f64, n: i64, d: i64) -> (i128, i128) {
    let (m, e) = decompose(c);
    // c - n/d = (m * 2^e * d - n) / d. Scale by 2^-e when e < 0.
    let (num, den) = if e >= 0 {
        (m * (1_i128 << e) * i128::from(d) - i128::from(n), i128::from(d))
    } else {
        let shift = (-e).min(100);
        (m * i128::from(d) - (i128::from(n) << shift), i128::from(d) << shift)
    };
    (num.abs(), den.abs())
}

fn cmp_frac(a: (i128, i128), b: (i128, i128)) -> std::cmp::Ordering {
    // a.0 / a.1 vs b.0 / b.1; the products stay below 2^127 for the magnitudes used here.
    (a.0.saturating_mul(b.1)).cmp(&b.0.saturating_mul(a.1))
}

/// x = m * 2^e with m an integer (sign kept).
fn decompose(x: f64) -> (i128, i32) {
    let bits = x.to_bits();
    let sign = if bits >> 63 == 0 { 1 } else { -1 };
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = i128::from(bits & ((1 << 52) - 1));
    if exp == 0 { (sign * frac, -1074) } else { (sign * (frac | (1 << 52)), exp - 1075) }
}

fn mantissa_even(x: f64) -> bool {
    x.to_bits() & 1 == 0
}

fn next_up(x: f64) -> f64 {
    if x == 0.0 {
        return f64::from_bits(1);
    }
    let bits = x.to_bits();
    f64::from_bits(if x > 0.0 { bits + 1 } else { bits - 1 })
}

fn next_down(x: f64) -> f64 {
    -next_up(-x)
}

/// `t.timestamp()` of an aware datetime: `(t - epoch).total_seconds()`.
pub fn timestamp(us: i64) -> f64 {
    int_div(us, US_PER_SECOND)
}

/// `timedelta.total_seconds()`.
pub fn total_seconds(us: i64) -> f64 {
    int_div(us, US_PER_SECOND)
}

/// A UTC instant inside Python's years, or the `OverflowError` `datetime` raises.
pub fn in_range(us: i64) -> Result<i64, Crash> {
    if (MIN_US..=MAX_US).contains(&us) { Ok(us) } else { Err(Crash::date_out_of_range()) }
}

/// `t + d` for a datetime and a timedelta, both in microseconds.
pub fn add(t: i64, d: i64) -> Result<i64, Crash> {
    t.checked_add(d).ok_or_else(Crash::date_out_of_range).and_then(in_range)
}

/// `timedelta(<unit>=value)` for one float argument, `unit_us` microseconds per unit, rounded as
/// CPython's `delta_new` rounds it: the whole part exactly, the fraction scaled by the unit in
/// float arithmetic, the leftover microseconds half to even on the whole value's parity.
pub fn timedelta(value: f64, unit_us: i64) -> Result<i64, Crash> {
    if value.is_nan() {
        return Err(Crash::new("ValueError", "cannot convert float NaN to integer"));
    }
    if value.is_infinite() {
        return Err(Crash::new("OverflowError", "cannot convert float infinity to integer"));
    }
    let int_part = value.trunc();
    let frac = value - int_part;
    // The whole part can be far beyond any day count timedelta holds.
    if int_part.abs() > 1e20 {
        return Err(too_many_days(i128::MAX));
    }
    #[allow(clippy::cast_possible_truncation)] // bounded just above
    let mut sum = i128::from(int_part as i64) * i128::from(unit_us);
    if frac != 0.0 {
        #[allow(clippy::cast_precision_loss)] // units are at most a day of microseconds
        let scaled = unit_us as f64 * frac;
        let whole = scaled.trunc();
        let leftover = scaled - whole;
        #[allow(clippy::cast_possible_truncation)] // below a day of microseconds
        {
            sum += i128::from(whole as i64);
        }
        if leftover != 0.0 {
            let mut rounded = leftover.round(); // C round(): halves away from zero
            if (rounded - leftover).abs() == 0.5 {
                let odd = if sum.rem_euclid(2) == 1 { 1.0 } else { 0.0 };
                rounded = 2.0 * ((leftover + odd) * 0.5).round() - odd;
            }
            #[allow(clippy::cast_possible_truncation)] // -1, 0 or 1
            {
                sum += i128::from(rounded as i64);
            }
        }
    }
    let max = i128::from(MAX_DELTA_DAYS) * i128::from(US_PER_DAY) + i128::from(US_PER_DAY - 1);
    let min = -i128::from(MAX_DELTA_DAYS) * i128::from(US_PER_DAY);
    if sum < min || sum > max {
        return Err(too_many_days(sum.div_euclid(i128::from(US_PER_DAY))));
    }
    #[allow(clippy::cast_possible_truncation)] // within timedelta's bound, far inside i64
    Ok(sum as i64)
}

/// CPython's `new_delta` refusing a day count: first as a C int, then by timedelta's bound.
fn too_many_days(days: i128) -> Crash {
    if i32::try_from(days).is_err() {
        Crash::new("OverflowError", "Python int too large to convert to C int")
    } else {
        Crash::new("OverflowError", format!("days={days}; must have magnitude <= {MAX_DELTA_DAYS}"))
    }
}

/// The UTC calendar time of an instant.
pub fn utc(us: i64) -> OffsetDateTime {
    let secs = us.div_euclid(US_PER_SECOND);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..1e6
    let micros = us.rem_euclid(US_PER_SECOND) as u32;
    OffsetDateTime::from_unix_timestamp(secs)
        .map(|t| t.replace_microsecond(micros).unwrap_or(t))
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// The date of an instant, in UTC.
pub fn date(us: i64) -> Date {
    utc(us).date()
}

/// `datetime.combine(day, time(12), tzinfo=UTC)`.
pub fn noon_of(day: Date) -> i64 {
    let midnight = day.midnight().assume_utc().unix_timestamp();
    midnight * US_PER_SECOND + 12 * US_PER_HOUR
}

/// `t.isoformat()` of a UTC datetime: `+00:00`, microseconds only when not zero.
pub fn isoformat(us: i64) -> String {
    let t = utc(us);
    let mut text = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    if t.microsecond() != 0 {
        text.push_str(&format!(".{:06}", t.microsecond()));
    }
    text.push_str("+00:00");
    text
}

/// Python's name of a JSON value's type, as `TypeError`s print it.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `float(value)` of a config value.
pub fn float_of(value: &Value) -> Result<f64, Crash> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => pyfloat::parse(s).ok_or_else(|| {
            Crash::new("ValueError", format!("could not convert string to float: {}", pystr::repr(s)))
        }),
        other => Err(Crash::new(
            "TypeError",
            format!("float() argument must be a string or a real number, not '{}'", type_name(other)),
        )),
    }
}

/// `int(value)` of a config value (an `i64` here; Python's ints have no bound).
pub fn int_of(value: &Value) -> Result<i64, Crash> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_nan() {
                return Err(Crash::new("ValueError", "cannot convert float NaN to integer"));
            }
            if f.is_infinite() {
                return Err(Crash::new("OverflowError", "cannot convert float infinity to integer"));
            }
            #[allow(clippy::cast_possible_truncation)] // saturates beyond i64 (README)
            Ok(f.trunc() as i64)
        }
        Value::String(s) => parse_int(s).ok_or_else(|| {
            Crash::new("ValueError", format!("invalid literal for int() with base 10: {}", pystr::repr(s)))
        }),
        other => Err(Crash::new(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                type_name(other)
            ),
        )),
    }
}

/// `int(text)`: whitespace around, a sign, ASCII digits with single underscores between them.
fn parse_int(text: &str) -> Option<i64> {
    let text = pystr::strip(text);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let bytes = digits.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() || !bytes[bytes.len() - 1].is_ascii_digit() {
        return None;
    }
    let mut prev_underscore = false;
    let mut cleaned = String::with_capacity(bytes.len());
    for b in bytes {
        match b {
            b'0'..=b'9' => {
                cleaned.push(char::from(*b));
                prev_underscore = false;
            }
            b'_' if !prev_underscore => prev_underscore = true,
            _ => return None,
        }
    }
    let n: i64 = cleaned.parse().ok()?;
    Some(if negative { -n } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_and_modulo_follow_python() {
        assert_eq!(round(2.5, 0), 2.0);
        assert_eq!(round(1.15, 1), 1.1);
        assert!(round(-1e-9, 3).is_sign_negative());
        assert_eq!(modulo(-1.0, 360.0), 359.0);
        assert!(modulo(-360.0, 360.0).is_sign_positive());
        assert_eq!(floor_div(-1.0, 60.0), -1.0);
        assert_eq!(floor_div(119.0, 60.0), 1.0);
    }

    #[test]
    fn int_division_is_correctly_rounded() {
        // 2^60 + 1 microseconds: the conversion to a double alone would round first.
        let n = (1_i64 << 60) + 1_234_567;
        let exact = n as f64 / 1e6; // may be off by one ulp
        let ours = int_div(n, 1_000_000);
        assert!((ours - exact).abs() <= exact * f64::EPSILON);
        assert_eq!(int_div(3, 2), 1.5);
    }

    #[test]
    fn timedelta_rounds_like_cpython() {
        assert_eq!(timedelta(1.0, US_PER_DAY), Ok(US_PER_DAY));
        assert_eq!(timedelta(0.5, US_PER_HOUR), Ok(30 * US_PER_MINUTE));
        assert_eq!(timedelta(-0.5, US_PER_HOUR), Ok(-30 * US_PER_MINUTE));
        assert!(timedelta(f64::NAN, US_PER_DAY).is_err());
        assert!(timedelta(1e9, US_PER_DAY).is_err());
    }

    #[test]
    fn config_numbers_read_as_python_reads_them() {
        assert_eq!(float_of(&Value::from("1_0")), Ok(10.0));
        assert_eq!(int_of(&Value::from(2.9)), Ok(2));
        assert_eq!(int_of(&Value::from(" -3 ")), Ok(-3));
        assert!(int_of(&Value::from("3.0")).is_err());
        assert_eq!(
            float_of(&Value::Null),
            Err(Crash(
                "TypeError: float() argument must be a string or a real number, not 'NoneType'".into()
            ))
        );
    }

    #[test]
    fn isoformat_is_pythons() {
        assert_eq!(isoformat(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(isoformat(1), "1970-01-01T00:00:00.000001+00:00");
    }
}
