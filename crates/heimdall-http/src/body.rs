//! JSON request bodies read as the Python API reads them: the body is only taken as JSON when its
//! `Content-Type` says so, a body that doesn't parse is a 422 at once, and a body that parses is
//! checked with the other parameters, with pydantic's locations and messages for the common
//! failures.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderMap, header};
use serde::de::{self, DeserializeOwned, Deserializer};
use serde_json::Value;

use crate::params::{
    BOOL_PARSING, FIELD_REQUIRED, INT_PARSING, Validator, literal_message, parse_bool, parse_float, parse_int,
};
use crate::problem::{FieldError, LocPart, Problem};
use crate::pyjson;

pub const NOT_AN_OBJECT: &str = "Input should be a valid dictionary or object to extract fields from";
pub const JSON_DECODE_ERROR: &str = "JSON decode error";
const INT_FRACTION: &str = "Input should be a valid integer, got a number with a fractional part";
const FLOAT_PARSING: &str = crate::params::FLOAT_PARSING;

/// A request body before it is checked against its model.
#[derive(Debug, Clone, PartialEq)]
pub enum RawBody {
    /// No body at all.
    Missing,
    /// A body whose `Content-Type` isn't JSON (none at all counts as not JSON).
    NotJson,
    /// The parsed JSON.
    Json(Value),
}

impl RawBody {
    /// Read `bytes` sent with `headers`. A JSON body that doesn't parse is the 422 FastAPI raises
    /// before anything else is checked; one that isn't text is its 400.
    pub fn read(headers: &HeaderMap, bytes: &[u8]) -> Result<Self, Problem> {
        if bytes.is_empty() {
            return Ok(Self::Missing);
        }
        let Some(content_type) = headers.get(header::CONTENT_TYPE) else { return Ok(Self::NotJson) };
        let content_type: String = content_type.as_bytes().iter().map(|&b| char::from(b)).collect();
        if !is_json_media_type(&content_type) {
            return Ok(Self::NotJson);
        }
        let Some(text) = pyjson::decode_text(bytes) else {
            return Err(Problem::new(400, "There was an error parsing the body"));
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(value) => Ok(Self::Json(value)),
            Err(e) => {
                let pos = char_position(&text, e.line(), e.column());
                Err(Problem::invalid(vec![FieldError {
                    loc: vec![LocPart::from("body"), LocPart::Index(pos as u64)],
                    msg: JSON_DECODE_ERROR.to_owned(),
                }]))
            }
        }
    }
}

impl<S: Send + Sync> FromRequest<S> for RawBody {
    type Rejection = Problem;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let headers = req.headers().clone();
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| Problem::new(400, "There was an error parsing the body"))?;
        Self::read(&headers, &bytes)
    }
}

/// `application/json` or `application/<anything>+json`, parameters ignored, as FastAPI decides it
/// with `email.message.Message`: a value without exactly one `/` counts as `text/plain`.
fn is_json_media_type(value: &str) -> bool {
    let ctype = value.split(';').next().unwrap_or("").trim().to_lowercase();
    if ctype.matches('/').count() != 1 {
        return false;
    }
    let (main, sub) = ctype.split_once('/').unwrap_or(("", ""));
    main == "application" && (sub == "json" || sub.ends_with("+json"))
}

/// Where a parse error is, counted in characters from the start. Python counts the same way but
/// sometimes points at another character of the same mistake (a trailing comma: the comma, not what
/// follows it).
fn char_position(text: &str, line: usize, column: usize) -> usize {
    let mut chars = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i + 1 == line {
            let byte = column.min(l.len());
            let byte = (0..=byte).rev().find(|b| l.is_char_boundary(*b)).unwrap_or(0);
            return chars + l[..byte].chars().count();
        }
        chars += l.chars().count() + 1;
    }
    chars
}

impl Validator {
    /// The body as `T`, or `None` with the errors recorded. `Missing` or JSON `null` is
    /// `Field required` at `["body"]`; anything but a JSON object is pydantic's "valid dictionary"
    /// error; then the first error serde finds, at its path under `body`.
    pub fn body<T: DeserializeOwned>(&mut self, raw: &RawBody) -> Option<T> {
        let body = || vec![LocPart::from("body")];
        match raw {
            RawBody::Missing | RawBody::Json(Value::Null) => {
                self.error(body(), FIELD_REQUIRED);
                None
            }
            RawBody::NotJson
            | RawBody::Json(Value::Array(_) | Value::String(_) | Value::Number(_) | Value::Bool(_)) => {
                self.error(body(), NOT_AN_OBJECT);
                None
            }
            RawBody::Json(value) => match serde_path_to_error::deserialize::<_, T>(value.clone()) {
                Ok(v) => Some(v),
                Err(e) => {
                    self.push_all(vec![body_error(&e)]);
                    None
                }
            },
        }
    }
}

fn body_error(e: &serde_path_to_error::Error<serde_json::Error>) -> FieldError {
    let mut loc = vec![LocPart::from("body")];
    for segment in e.path().iter() {
        match segment {
            serde_path_to_error::Segment::Seq { index } => loc.push(LocPart::from(*index)),
            serde_path_to_error::Segment::Map { key } => loc.push(LocPart::from(key.as_str())),
            serde_path_to_error::Segment::Enum { variant } => loc.push(LocPart::from(variant.as_str())),
            serde_path_to_error::Segment::Unknown => {}
        }
    }
    let message = e.inner().to_string();
    // serde_json appends "at line L column C" only when it parses text; a `Value` has no position.
    let message = message.split(" at line ").next().unwrap_or(&message).to_owned();
    if let Some(field) = between(&message, "missing field `", "`") {
        loc.push(LocPart::from(field));
        return FieldError { loc, msg: FIELD_REQUIRED.to_owned() };
    }
    FieldError { loc, msg: pydantic_message(&message) }
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(start)?;
    Some(&rest[..rest.find(end)?])
}

/// pydantic's words for the serde errors a request body commonly hits; other messages pass through.
fn pydantic_message(message: &str) -> String {
    if let Some(rest) = message.strip_prefix("unknown variant `") {
        // `loud`, expected one of `info`, `warning`: every second piece after the value is a choice.
        let choices: Vec<&str> = rest.split('`').skip(2).step_by(2).collect();
        return literal_message(&choices);
    }
    if let Some((_, expected)) = message.split_once(", expected ")
        && message.starts_with("invalid type:")
    {
        let expected = expected.trim();
        let msg = if expected.contains("string") || expected == "a character" {
            "Input should be a valid string"
        } else if [
            "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "integer", "usize", "isize",
        ]
        .iter()
        .any(|t| expected.contains(t))
        {
            "Input should be a valid integer"
        } else if expected.contains("f32") || expected.contains("f64") || expected.contains("float") {
            "Input should be a valid number"
        } else if expected.contains("boolean") {
            "Input should be a valid boolean"
        } else if expected.contains("sequence") || expected.contains("tuple") {
            "Input should be a valid list"
        } else if expected.contains("struct") || expected.contains("map") {
            NOT_AN_OBJECT
        } else {
            return message.to_owned();
        };
        return msg.to_owned();
    }
    message.to_owned()
}

/// A JSON body checked as `T`, for a route whose only parameters are in its body.
#[derive(Debug, Clone)]
pub struct Json<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Json<T> {
    type Rejection = Problem;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let raw = RawBody::from_request(req, state).await?;
        let mut v = Validator::new();
        let value = v.body::<T>(&raw);
        v.finish()?;
        value.map(Json).ok_or_else(|| Problem::invalid(Vec::new()))
    }
}

/// pydantic's lax conversions for body fields, for `#[serde(deserialize_with = "...")]`: a JSON
/// body may send `"7"` for an integer field, `7.0` for an integer, `"yes"` for a boolean.
pub mod lax {
    use super::*;

    /// Whether pydantic reads the float `f` as an integer: whole and strictly inside i64's range
    /// (-2^63 itself is refused).
    fn whole_in_i64(f: f64) -> bool {
        f.fract() == 0.0 && f > -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0
    }

    fn int_from(value: &Value) -> Result<i64, &'static str> {
        match value {
            Value::Bool(b) => Ok(i64::from(*b)),
            Value::Number(n) => match (n.as_i64(), n.as_f64()) {
                (Some(i), _) => Ok(i),
                (None, Some(f)) if n.is_f64() && whole_in_i64(f) => Ok(f as i64),
                (None, Some(f)) if f.fract() != 0.0 => Err(INT_FRACTION),
                (None, Some(_)) if n.is_f64() => {
                    Err("Unable to parse input string as an integer, exceeded maximum size")
                }
                _ => Err("Input should be a valid integer"),
            },
            Value::String(s) => match parse_int(s) {
                Some(crate::params::PyInt::Fits(v)) => Ok(v),
                _ => Err(INT_PARSING),
            },
            _ => Err("Input should be a valid integer"),
        }
    }

    fn float_from(value: &Value) -> Result<f64, &'static str> {
        match value {
            Value::Bool(b) => Ok(f64::from(u8::from(*b))),
            Value::Number(n) => n.as_f64().ok_or("Input should be a valid number"),
            Value::String(s) => parse_float(s).ok_or(FLOAT_PARSING),
            _ => Err("Input should be a valid number"),
        }
    }

    fn bool_from(value: &Value) -> Result<bool, &'static str> {
        match value {
            Value::Bool(b) => Ok(*b),
            // A number is read as an integer first (see `whole_in_i64`).
            Value::Number(n) => match (n.as_i64(), n.as_f64()) {
                (Some(0), _) => Ok(false),
                (Some(1), _) => Ok(true),
                (Some(_), _) => Err(BOOL_PARSING),
                (None, Some(f)) if n.is_f64() && (f == 0.0 || f == 1.0) => Ok(f == 1.0),
                (None, Some(f)) if n.is_f64() && whole_in_i64(f) => Err(BOOL_PARSING),
                _ => Err("Input should be a valid boolean"),
            },
            Value::String(s) => parse_bool(s).ok_or(BOOL_PARSING),
            _ => Err("Input should be a valid boolean"),
        }
    }

    pub fn int<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        int_from(&Value::deserialize(d)?).map_err(de::Error::custom)
    }

    pub fn opt_int<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => int_from(&v).map(Some).map_err(de::Error::custom),
        }
    }

    pub fn float<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        float_from(&Value::deserialize(d)?).map_err(de::Error::custom)
    }

    pub fn opt_float<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => float_from(&v).map(Some).map_err(de::Error::custom),
        }
    }

    pub fn bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
        bool_from(&Value::deserialize(d)?).map_err(de::Error::custom)
    }

    pub fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => bool_from(&v).map(Some).map_err(de::Error::custom),
        }
    }

    use serde::Deserialize;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::lax;

    fn int(text: &str) -> Result<i64, String> {
        lax::int(&mut serde_json::Deserializer::from_str(text)).map_err(|e| e.to_string())
    }

    fn boolean(text: &str) -> Result<bool, String> {
        lax::bool(&mut serde_json::Deserializer::from_str(text)).map_err(|e| e.to_string())
    }

    #[test]
    fn an_unknown_choice_lists_the_choices() {
        let words = |message: &str| super::pydantic_message(message);
        assert_eq!(
            words("unknown variant `loud`, expected one of `info`, `warning`, `critical`"),
            "Input should be 'info', 'warning' or 'critical'"
        );
        assert_eq!(words("unknown variant `x`, expected `a` or `b`"), "Input should be 'a' or 'b'");
    }

    /// pydantic reads a number as an integer first; messages checked against pydantic 2.13.
    #[test]
    fn numbers_read_as_pydantic_reads_them() {
        assert_eq!(int("9.21e18"), Ok(9_210_000_000_000_000_000));
        assert_eq!(int("-9223372036854774784.0"), Ok(-9_223_372_036_854_774_784));
        let too_big = "Unable to parse input string as an integer, exceeded maximum size";
        assert_eq!(int("-9223372036854775808.0").unwrap_err(), too_big);
        assert_eq!(int("1e30").unwrap_err(), too_big);
        let parsing = "Input should be a valid boolean, unable to interpret input";
        assert_eq!(boolean("-0.0"), Ok(false));
        assert_eq!(boolean("2.0").unwrap_err(), parsing);
        assert_eq!(boolean("9.2e18").unwrap_err(), parsing);
        assert_eq!(boolean("1.5").unwrap_err(), "Input should be a valid boolean");
        assert_eq!(boolean("9223372036854775808").unwrap_err(), "Input should be a valid boolean");
    }
}
