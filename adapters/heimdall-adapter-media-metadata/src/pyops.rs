//! The tools' JSON as the reference reads and writes it, through the SDK's `pyjson`
//! (`json.loads(str)` and `json.dumps(ensure_ascii=False, indent=2)`), and the Python operations the
//! reference applies to the values it reads that the SDK doesn't carry.

use heimdall_adapter_sdk::pyjson::{self, DumpOptions, LoadError};
pub use heimdall_adapter_sdk::pyjson::{PyJson as Json, PyStr, float_repr as float_str};
use heimdall_adapter_sdk::{pyfloat, pystr};
use serde_json::{Number, Value};

/// A tool's tags (or a dict's items) in the order it wrote them.
pub type Items = Vec<(PyStr, Json)>;

/// `json.loads(text)`.
pub fn loads(text: &str) -> Result<Json, LoadError> {
    pyjson::loads_str(text)
}

/// `json.dumps(value, ensure_ascii=False, indent=2)`. A lone surrogate comes out as U+FFFD: the
/// reference fails to encode it, so check [`Json::has_lone_surrogate`] first.
pub fn dumps_indent(value: &Json) -> String {
    pyjson::dumps(value, &DumpOptions { indent: Some(2), ensure_ascii: false, ..DumpOptions::default() })
}

/// The JSON the result carries: what `model_dump(mode="json")` makes of a value under `Any`
/// (non-finite floats become null), in `serde_json`'s form (keys sorted, integers past 64 bits as
/// the nearest float).
pub fn to_value(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Int(digits) => int_value(digits),
        Json::Float(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Json::Str(s) => Value::String(s.to_string()),
        Json::List(items) => Value::Array(items.iter().map(to_value).collect()),
        Json::Dict(items) => Value::Object(items.iter().map(|(k, v)| (k.to_string(), to_value(v))).collect()),
    }
}

/// An integer written in decimal digits, as a JSON number.
pub fn int_value(digits: &str) -> Value {
    if let Ok(n) = digits.parse::<i64>() {
        return Value::from(n);
    }
    if let Ok(n) = digits.parse::<u64>() {
        return Value::from(n);
    }
    digits.parse::<f64>().ok().and_then(Number::from_f64).map_or(Value::Null, Value::Number)
}

/// Python operations on a value that the SDK's [`PyJson`] doesn't carry.
pub trait JsonExt {
    /// `value in (None, "", 0)`: equal to None, the empty string, or zero (`False == 0 == 0.0`).
    fn is_none_empty_or_zero(&self) -> bool;
    /// `isinstance(value, int | float)` (a bool is an int).
    fn is_number(&self) -> bool;
}

impl JsonExt for Json {
    fn is_none_empty_or_zero(&self) -> bool {
        match self {
            Json::Null | Json::Bool(false) => true,
            Json::Int(digits) => digits == "0",
            Json::Float(f) => *f == 0.0,
            Json::Str(s) => s.is_empty(),
            _ => false,
        }
    }

    fn is_number(&self) -> bool {
        matches!(self, Json::Bool(_) | Json::Int(_) | Json::Float(_))
    }
}

/// An exception the reference doesn't catch: the run ends as `InternalError` with
/// `"<type>: <message>"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyError {
    pub kind: &'static str,
    pub message: String,
}

impl PyError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

impl std::fmt::Display for PyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

/// `float(value)` for a number (`isinstance(value, int | float)`): an int too large for a float is
/// `OverflowError`.
pub fn number_to_float(value: &Json) -> Result<Option<f64>, PyError> {
    match value {
        Json::Bool(b) => Ok(Some(if *b { 1.0 } else { 0.0 })),
        Json::Float(f) => Ok(Some(*f)),
        Json::Int(digits) => int_to_float(digits).map(Some),
        _ => Ok(None),
    }
}

/// `float(int(digits))`.
pub fn int_to_float(digits: &str) -> Result<f64, PyError> {
    let f = digits.parse::<f64>().unwrap_or(f64::NAN);
    if f.is_infinite() {
        return Err(PyError::new("OverflowError", "int too large to convert to float"));
    }
    Ok(f)
}

/// `float(text)` for a `str`: Python also reads the other Unicode decimal digits and strips Unicode
/// whitespace.
pub fn str_to_float(text: &str) -> Option<f64> {
    let ascii: String = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                c
            } else {
                pystr::digit_value(c).and_then(|d| char::from_digit(d, 10)).unwrap_or(c)
            }
        })
        .collect();
    pyfloat::parse(&ascii)
}
