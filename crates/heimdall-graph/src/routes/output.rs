//! Responses written as FastAPI writes a `response_model`: pydantic's JSON (compact, UTF-8, its own
//! float and datetime forms), keys in the model's field order.

use std::io;

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use heimdall_core::canonical::py_float_repr;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use serde_json::Value;
use serde_json::ser::Formatter;
use time::{OffsetDateTime, UtcOffset};

/// A float as pydantic writes it in JSON: the shortest digits that read back, in decimal form for
/// exponents from -5 to 15 (`0.00001`, `123.0`) and as `<digits>e<sign><exponent>` outside them
/// (`1e-6`, `1.5e+16`); NaN and infinities as `null`.
pub fn pydantic_float(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_owned();
    }
    let repr = py_float_repr(value);
    let Some((mantissa, exponent)) = repr.split_once('e') else { return repr };
    let Ok(exponent) = exponent.parse::<i32>() else { return repr };
    if exponent == -5 {
        // Python's repr switches to the exponent form one step before pydantic does.
        let (sign, digits) = mantissa.strip_prefix('-').map_or(("", mantissa), |m| ("-", m));
        return format!("{sign}0.0000{}", digits.replace('.', ""));
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{}", exponent.unsigned_abs())
}

/// A time as pydantic writes an aware `datetime`: `2026-01-02T03:04:05Z`, with `.ffffff` only when
/// the microseconds are not zero.
pub fn pydantic_time(at: OffsetDateTime) -> String {
    let at = at.to_offset(UtcOffset::UTC);
    let micro = at.microsecond();
    let fraction = if micro == 0 { String::new() } else { format!(".{micro:06}") };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// `serialize_with` for a `datetime` field.
pub fn time<S: Serializer>(at: &OffsetDateTime, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&pydantic_time(*at))
}

/// `serialize_with` for a `datetime | None` field.
pub fn opt_time<S: Serializer>(at: &Option<OffsetDateTime>, s: S) -> Result<S::Ok, S::Error> {
    match at {
        Some(at) => time(at, s),
        None => s.serialize_none(),
    }
}

/// `serialize_with` for a float stored as `REAL`: Python reads it as the double nearest the single.
pub fn real<S: Serializer>(value: &f32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(f64::from(*value))
}

/// A dict written in its own order (insertion order in Python).
pub struct Pairs<'a, V>(pub &'a [(String, V)]);

impl<V: Serialize> Serialize for Pairs<'_, V> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// A JSON document read back from a `jsonb` column, in the order Python sees it: Postgres keeps an
/// object's keys shortest first, then by their bytes, and asyncpg's decoder keeps that order.
pub struct Jsonb<'a>(pub &'a Value);

impl Serialize for Jsonb<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.as_bytes().cmp(b.as_bytes())));
                let mut out = s.serialize_map(Some(keys.len()))?;
                for k in keys {
                    out.serialize_entry(k, &Jsonb(&map[k]))?;
                }
                out.end()
            }
            Value::Array(items) => {
                let mut out = s.serialize_seq(Some(items.len()))?;
                for item in items {
                    out.serialize_element(&Jsonb(item))?;
                }
                out.end()
            }
            other => other.serialize(s),
        }
    }
}

/// `serialize_with` for a `dict[str, Any] | None` read from `jsonb`.
pub fn opt_jsonb<S: Serializer>(value: &Option<Value>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(v) => Jsonb(v).serialize(s),
        None => s.serialize_none(),
    }
}

struct PydanticFormatter;

impl Formatter for PydanticFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(pydantic_float(value).as_bytes())
    }

    fn write_f32<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        self.write_f64(writer, f64::from(value))
    }
}

/// The bytes of `value` as pydantic's `model_dump_json` writes them.
pub fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut out = Vec::new();
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut out, PydanticFormatter))?;
    Ok(out)
}

/// A JSON response with `status`, as FastAPI answers with a response model.
pub fn json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    match to_json(value) {
        Ok(body) => (status, [(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "response could not be written");
            heimdall_http::Problem::new(500, "Internal Server Error").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn floats_and_times_as_pydantic_writes_them() {
        for (value, text) in [
            (1e-5, "0.00001"),
            (-2.5e-5, "-0.000025"),
            (1e-6, "1e-6"),
            (1.5e16, "1.5e+16"),
            (9.5e15, "9500000000000000.0"),
            (1.0, "1.0"),
            (f64::NAN, "null"),
        ] {
            assert_eq!(pydantic_float(value), text);
        }
        assert_eq!(pydantic_time(datetime!(2026-01-02 03:04:05.000120 UTC)), "2026-01-02T03:04:05.000120Z");
        assert_eq!(pydantic_time(datetime!(2026-01-02 05:04:05 +02:00)), "2026-01-02T03:04:05Z");
    }

    #[test]
    fn jsonb_keys_come_shortest_first() {
        let v = serde_json::json!({"quote": "q", "end": 3, "prompt": "p", "model": "m", "start": 1});
        let text = String::from_utf8(to_json(&Jsonb(&v)).unwrap()).unwrap();
        assert_eq!(text, r#"{"end":3,"model":"m","quote":"q","start":1,"prompt":"p"}"#);
    }
}
