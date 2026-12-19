//! The tools' JSON as Python's `json` module reads and writes it, and the Python operations the
//! reference applies to the values it reads.
//!
//! `serde_json::Value` sorts object keys and turns integers past 64 bits into floats; the
//! reference keeps ExifTool's tag order (which decides the `created`/`modified` pick among equals
//! and the bytes of the evidence item) and integers of any size. So [`Json`] keeps both, and
//! [`loads`] / [`dumps_indent`] follow `json.loads` / `json.dumps(ensure_ascii=False, indent=2)`.

use std::fmt::Write as _;

use heimdall_adapter_sdk::{pyfloat, pystr};
use serde_json::{Number, Value};

/// A value `json.loads` makes. Objects keep their key order; a repeated key keeps its first place
/// and its last value, as a Python dict does.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// Decimal digits with an optional `-`, as `str(int)` writes them.
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Json>),
    Dict(Vec<(String, Json)>),
}

/// What [`loads`] read, and whether a string held a lone surrogate escape (`"\ud800"`): Python keeps
/// it in the `str`, and encoding that `str` to UTF-8 later raises `UnicodeEncodeError`. Here the
/// surrogate reads as U+FFFD and the flag carries the failure to where the reference fails.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub value: Json,
    pub lone_surrogate: bool,
}

/// Python's `sys.int_info.str_digits_check_threshold` default: `int()` refuses longer digit strings.
const INT_MAX_STR_DIGITS: usize = 4300;

/// `json.loads(text)`, or `Err` where it raises `ValueError` (`JSONDecodeError`).
pub fn loads(text: &str) -> Result<Loaded, String> {
    let mut parser = Parser { s: text.as_bytes(), text, i: 0, lone_surrogate: false };
    parser.ws();
    let value = parser.value(0)?;
    parser.ws();
    if parser.i != parser.s.len() {
        return Err("Extra data".to_owned());
    }
    Ok(Loaded { value, lone_surrogate: parser.lone_surrogate })
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
    lone_surrogate: bool,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, word: &str) -> bool {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        // CPython's C scanner recurses too; past its stack a RecursionError ends the run instead.
        if depth > 10_000 {
            return Err("too deep".to_owned());
        }
        match self.peek() {
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'n') if self.eat("null") => Ok(Json::Null),
            Some(b't') if self.eat("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.eat("false") => Ok(Json::Bool(false)),
            Some(b'N') if self.eat("NaN") => Ok(Json::Float(f64::NAN)),
            Some(b'I') if self.eat("Infinity") => Ok(Json::Float(f64::INFINITY)),
            Some(b'-') if self.s[self.i..].starts_with(b"-Infinity") => {
                self.i += "-Infinity".len();
                Ok(Json::Float(f64::NEG_INFINITY))
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("Expecting value".to_owned()),
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.i += 1;
                }
            }
            _ => return Err("Expecting value".to_owned()),
        }
        let int_end = self.i;
        let mut is_float = false;
        if self.peek() == Some(b'.') && self.s.get(self.i + 1).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.i += 1;
            }
            is_float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mut j = self.i + 1;
            if matches!(self.s.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if self.s.get(j).is_some_and(u8::is_ascii_digit) {
                while self.s.get(j).is_some_and(u8::is_ascii_digit) {
                    j += 1;
                }
                self.i = j;
                is_float = true;
            }
        }
        let token = &self.text[start..self.i];
        if is_float {
            return token.parse::<f64>().map(Json::Float).map_err(|e| e.to_string());
        }
        let digits = &self.text[start..int_end];
        let unsigned = digits.strip_prefix('-').unwrap_or(digits);
        if unsigned.len() > INT_MAX_STR_DIGITS {
            return Err("Exceeds the limit (4300 digits) for integer string conversion".to_owned());
        }
        Ok(Json::Int(if unsigned == "0" { "0".to_owned() } else { digits.to_owned() }))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.s.get(self.i..self.i + 4).ok_or("Invalid \\uXXXX escape")?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err("Invalid \\uXXXX escape".to_owned());
        }
        self.i += 4;
        u32::from_str_radix(std::str::from_utf8(digits).map_err(|e| e.to_string())?, 16)
            .map_err(|e| e.to_string())
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while self.i < self.s.len() && !matches!(self.s[self.i], b'"' | b'\\' | 0..=0x1f) {
                self.i += 1;
            }
            out.push_str(&self.text[start..self.i]);
            match self.peek() {
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.i += 1;
                    let escape = self.peek().ok_or("Unterminated string")?;
                    self.i += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xd800..0xdc00).contains(&first)
                                && self.s[self.i..].starts_with(b"\\u")
                                && self
                                    .s
                                    .get(self.i + 2..self.i + 6)
                                    .and_then(|h| std::str::from_utf8(h).ok())
                                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                                    .is_some_and(|second| (0xdc00..0xe000).contains(&second))
                            {
                                self.i += 2;
                                let second = self.hex4()?;
                                0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                            } else {
                                first
                            };
                            match char::from_u32(code) {
                                Some(c) => out.push(c),
                                None => {
                                    self.lone_surrogate = true;
                                    out.push('\u{fffd}');
                                }
                            }
                        }
                        _ => return Err("Invalid \\escape".to_owned()),
                    }
                }
                // A raw control character (strict mode) or the end of the text.
                _ => return Err("Invalid control character or unterminated string".to_owned()),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, String> {
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Json::List(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Json::List(items));
                }
                _ => return Err("Expecting ',' delimiter".to_owned()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, String> {
        self.i += 1;
        let mut items: Vec<(String, Json)> = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Json::Dict(items));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err("Expecting property name enclosed in double quotes".to_owned());
            }
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("Expecting ':' delimiter".to_owned());
            }
            self.i += 1;
            self.ws();
            let value = self.value(depth + 1)?;
            match items.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => items.push((key, value)),
            }
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Json::Dict(items));
                }
                _ => return Err("Expecting ',' delimiter".to_owned()),
            }
        }
    }
}

/// `json.dumps(value, ensure_ascii=False, indent=2)`.
pub fn dumps_indent(value: &Json) -> String {
    let mut out = String::new();
    write_indent(value, 0, &mut out);
    out
}

fn write_float(f: f64, out: &mut String) {
    // float.__repr__, and the JavaScript names for the non-finite values (allow_nan).
    out.push_str(&heimdall_core::canonical::py_float_repr(f));
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn newline(level: usize, out: &mut String) {
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', 2 * level));
}

fn write_indent(value: &Json, level: usize, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Int(digits) => out.push_str(digits),
        Json::Float(f) => write_float(*f, out),
        Json::Str(s) => write_string(s, out),
        Json::List(items) if items.is_empty() => out.push_str("[]"),
        Json::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(level + 1, out);
                write_indent(item, level + 1, out);
            }
            newline(level, out);
            out.push(']');
        }
        Json::Dict(items) if items.is_empty() => out.push_str("{}"),
        Json::Dict(items) => {
            out.push('{');
            for (i, (k, v)) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(level + 1, out);
                write_string(k, out);
                out.push_str(": ");
                write_indent(v, level + 1, out);
            }
            newline(level, out);
            out.push('}');
        }
    }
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
        Json::Str(s) => Value::String(s.clone()),
        Json::List(items) => Value::Array(items.iter().map(to_value).collect()),
        Json::Dict(items) => Value::Object(items.iter().map(|(k, v)| (k.clone(), to_value(v))).collect()),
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

impl Json {
    /// `value[key]` for a dict, `dict.get`.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Dict(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            Json::Null | Json::Bool(false) => false,
            Json::Bool(true) => true,
            Json::Int(digits) => digits != "0",
            Json::Float(f) => *f != 0.0,
            Json::Str(s) => !s.is_empty(),
            Json::List(items) => !items.is_empty(),
            Json::Dict(items) => !items.is_empty(),
        }
    }

    /// `value in (None, "", 0)`: equal to None, the empty string, or zero (`False == 0 == 0.0`).
    pub fn is_none_empty_or_zero(&self) -> bool {
        match self {
            Json::Null | Json::Bool(false) => true,
            Json::Int(digits) => digits == "0",
            Json::Float(f) => *f == 0.0,
            Json::Str(s) => s.is_empty(),
            _ => false,
        }
    }

    /// `isinstance(value, int | float)` (a bool is an int).
    pub fn is_number(&self) -> bool {
        matches!(self, Json::Bool(_) | Json::Int(_) | Json::Float(_))
    }

    /// Python's type name, for the messages of the errors it raises.
    pub fn type_name(&self) -> &'static str {
        match self {
            Json::Null => "NoneType",
            Json::Bool(_) => "bool",
            Json::Int(_) => "int",
            Json::Float(_) => "float",
            Json::Str(_) => "str",
            Json::List(_) => "list",
            Json::Dict(_) => "dict",
        }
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

/// `str(f)`: `repr` with Python's names for the non-finite values.
pub fn float_str(f: f64) -> String {
    if f.is_nan() {
        "nan".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        heimdall_core::canonical::py_float_repr(f)
    }
}

/// `str(value)`.
pub fn py_str(value: &Json) -> String {
    match value {
        Json::Str(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `repr(value)`.
pub fn py_repr(value: &Json) -> String {
    match value {
        Json::Null => "None".to_owned(),
        Json::Bool(true) => "True".to_owned(),
        Json::Bool(false) => "False".to_owned(),
        Json::Int(digits) => digits.clone(),
        Json::Float(f) => float_str(*f),
        Json::Str(s) => pystr::repr(s),
        Json::List(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Json::Dict(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(k, v)| format!("{}: {}", pystr::repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_keeps_order_big_ints_and_the_last_duplicate() {
        let loaded = loads(r#"{"b": 1, "a": 123456789012345678901234567890, "b": [1.5, NaN]}"#).unwrap();
        assert_eq!(
            dumps_indent(&loaded.value),
            "{\n  \"b\": [\n    1.5,\n    NaN\n  ],\n  \"a\": 123456789012345678901234567890\n}"
        );
    }

    #[test]
    fn dumps_indents_as_python() {
        let value = loads(r#"{"a": [], "b": {}, "c": [1, -0, 1E2, "é\u0001\""], "d": null}"#).unwrap().value;
        assert_eq!(
            dumps_indent(&value),
            "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    0,\n    100.0,\n    \"é\\u0001\\\"\"\n  ],\n  \"d\": null\n}"
        );
    }

    #[test]
    fn loads_refuses_what_python_refuses() {
        for bad in ["", "01", "[1,]", "{\"a\" 1}", "\"\t\"", "1.", "-", "[", "nul", "1 2", "\"\\x\""] {
            assert!(loads(bad).is_err(), "{bad}");
        }
        assert!(loads(&"1".repeat(4301)).is_err());
        assert!(loads(&"1".repeat(4300)).is_ok());
        assert!(loads("\"\\ud800\"").unwrap().lone_surrogate);
        assert_eq!(loads("\"\\ud83d\\ude00\"").unwrap().value, Json::Str("😀".into()));
    }
}
