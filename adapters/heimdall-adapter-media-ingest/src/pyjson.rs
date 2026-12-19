//! yt-dlp's info JSON as the reference handles it: `json.loads(bytes)` into Python values, and
//! `canonical_json(value)` (`json.dumps(sort_keys=True, separators=(",", ":"), ensure_ascii=False)`)
//! for the evidence copy.
//!
//! `serde_json` can't stand in: Python keeps integers of any size exactly, reads `NaN`, `Infinity`
//! and `-Infinity`, keeps a `\ud800` escape without its pair as a lone surrogate, and keeps a dict's
//! keys in the order they first came (the last value of a repeated key wins). [`PyJson`] holds all
//! of that, so the evidence copy and the values read from it come out as the reference's do.

use std::fmt::Write as _;

use heimdall_adapter_sdk::pystr;
use heimdall_core::canonical::py_float_repr;

/// A string as Python holds it. Rust strings can't hold a lone surrogate: one is kept as U+FFFD and
/// the string marked, so writing it fails as `str.encode()` fails on it.
#[derive(Debug, Clone, PartialEq)]
pub struct PyStr {
    pub text: String,
    pub lone_surrogate: bool,
}

impl PyStr {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_owned(), lone_surrogate: false }
    }
}

/// A value `json.loads` makes.
#[derive(Debug, Clone, PartialEq)]
pub enum PyJson {
    Null,
    Bool(bool),
    /// The digits `int()` reads, as `str(int)` writes them back (`-0` is `0`).
    Int(String),
    Float(f64),
    Str(PyStr),
    List(Vec<PyJson>),
    /// In first-insertion order.
    Dict(Vec<(PyStr, PyJson)>),
}

/// Why the reference's `json.loads` raised: the run ends with this exception uncaught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    /// `JSONDecodeError`, `UnicodeDecodeError`, `ValueError` or `RecursionError`.
    pub exception: &'static str,
    pub message: String,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.exception, self.message)
    }
}

/// Python's limit on the digits `int()` reads from text (`sys.get_int_max_str_digits()`).
const INT_MAX_STR_DIGITS: usize = 4300;
/// Nesting deeper than this is refused (CPython's C stack guard stops the scanner about here).
const MAX_DEPTH: usize = 1000;

impl PyJson {
    /// `dict.get(key)` on a dict; None otherwise.
    pub fn get(&self, key: &str) -> Option<&PyJson> {
        match self {
            PyJson::Dict(items) => {
                items.iter().find(|(k, _)| k.text == key && !k.lone_surrogate).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            PyJson::Null => false,
            PyJson::Bool(b) => *b,
            PyJson::Int(digits) => digits != "0",
            PyJson::Float(f) => *f != 0.0,
            PyJson::Str(s) => !s.text.is_empty(),
            PyJson::List(items) => !items.is_empty(),
            PyJson::Dict(items) => !items.is_empty(),
        }
    }

    /// `str(value)`.
    pub fn py_str(&self) -> String {
        match self {
            PyJson::Str(s) => s.text.clone(),
            other => other.py_repr(),
        }
    }

    /// `repr(value)`.
    pub fn py_repr(&self) -> String {
        match self {
            PyJson::Null => "None".to_owned(),
            PyJson::Bool(true) => "True".to_owned(),
            PyJson::Bool(false) => "False".to_owned(),
            PyJson::Int(digits) => digits.clone(),
            PyJson::Float(f) if f.is_nan() => "nan".to_owned(),
            PyJson::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
            PyJson::Float(f) => py_float_repr(*f),
            PyJson::Str(s) => pystr::repr(&s.text),
            PyJson::List(items) => {
                let parts: Vec<String> = items.iter().map(PyJson::py_repr).collect();
                format!("[{}]", parts.join(", "))
            }
            PyJson::Dict(items) => {
                let parts: Vec<String> =
                    items.iter().map(|(k, v)| format!("{}: {}", pystr::repr(&k.text), v.py_repr())).collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }
}

// ---------- json.loads ----------

fn decode_error(message: &str, pos: usize) -> LoadError {
    LoadError { exception: "JSONDecodeError", message: format!("{message}: char {pos}") }
}

/// `json.loads(raw)` on bytes: decoded as `json.detect_encoding` picks (UTF-8, with or without a BOM,
/// UTF-16 or UTF-32), with `surrogatepass`. A lone surrogate in UTF-16 or UTF-32 bytes is refused
/// here (Python reads it; yt-dlp never writes it).
pub fn loads(raw: &[u8]) -> Result<PyJson, LoadError> {
    let text = decode(raw)?;
    let chars: Vec<char> = text.chars().collect();
    parse_chars(&chars)
}

fn unicode_error(codec: &str, why: &str) -> LoadError {
    LoadError {
        exception: "UnicodeDecodeError",
        message: format!("'{codec}' codec can't decode bytes: {why}"),
    }
}

fn decode(raw: &[u8]) -> Result<String, LoadError> {
    let starts = |p: &[u8]| raw.starts_with(p);
    let (codec, body, big): (&str, &[u8], bool) = if starts(&[0, 0, 0xfe, 0xff]) {
        ("utf-32", &raw[4..], true)
    } else if starts(&[0xff, 0xfe, 0, 0]) {
        ("utf-32", &raw[4..], false)
    } else if starts(&[0xfe, 0xff]) {
        ("utf-16", &raw[2..], true)
    } else if starts(&[0xff, 0xfe]) {
        ("utf-16", &raw[2..], false)
    } else if starts(&[0xef, 0xbb, 0xbf]) {
        ("utf-8", &raw[3..], false)
    } else if raw.len() >= 4 && raw[0] == 0 {
        if raw[1] != 0 { ("utf-16", raw, true) } else { ("utf-32", raw, true) }
    } else if raw.len() >= 4 && raw[1] == 0 {
        if raw[2] != 0 || raw[3] != 0 { ("utf-16", raw, false) } else { ("utf-32", raw, false) }
    } else if raw.len() == 2 && raw[0] == 0 {
        ("utf-16", raw, true)
    } else if raw.len() == 2 && raw[1] == 0 {
        ("utf-16", raw, false)
    } else {
        ("utf-8", raw, false)
    };
    match codec {
        "utf-8" => std::str::from_utf8(body)
            .map(str::to_owned)
            .map_err(|e| unicode_error("utf-8", &format!("invalid data at position {}", e.valid_up_to()))),
        "utf-16" => {
            if body.len() % 2 != 0 {
                return Err(unicode_error("utf-16", "truncated data"));
            }
            let units = body.chunks(2).map(|c| {
                if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }
            });
            char::decode_utf16(units)
                .collect::<Result<String, _>>()
                .map_err(|_| unicode_error("utf-16", "lone surrogate"))
        }
        _ => {
            if body.len() % 4 != 0 {
                return Err(unicode_error("utf-32", "truncated data"));
            }
            body.chunks(4)
                .map(|c| {
                    let b = [c[0], c[1], c[2], c[3]];
                    let u = if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
                    char::from_u32(u)
                        .ok_or_else(|| unicode_error("utf-32", "code point not in range(0x110000)"))
                })
                .collect()
        }
    }
}

/// `json.loads(text)` on text.
pub fn loads_str(text: &str) -> Result<PyJson, LoadError> {
    let chars: Vec<char> = text.chars().collect();
    if chars.first() == Some(&'\u{feff}') {
        return Err(LoadError {
            exception: "JSONDecodeError",
            message: "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_owned(),
        });
    }
    parse_chars(&chars)
}

fn parse_chars(chars: &[char]) -> Result<PyJson, LoadError> {
    let mut p = Parser { s: chars, depth: 0 };
    let start = p.ws(0);
    let (value, end) = p.value(start)?;
    let end = p.ws(end);
    if end != chars.len() {
        return Err(decode_error("Extra data", end));
    }
    Ok(value)
}

struct Parser<'a> {
    s: &'a [char],
    depth: usize,
}

impl Parser<'_> {
    fn at(&self, i: usize) -> Option<char> {
        self.s.get(i).copied()
    }

    fn ws(&self, mut i: usize) -> usize {
        while matches!(self.at(i), Some(' ' | '\t' | '\n' | '\r')) {
            i += 1;
        }
        i
    }

    fn starts(&self, i: usize, word: &str) -> bool {
        let w: Vec<char> = word.chars().collect();
        self.s.get(i..i + w.len()) == Some(&w[..])
    }

    fn value(&mut self, i: usize) -> Result<(PyJson, usize), LoadError> {
        let expecting = || decode_error("Expecting value", i);
        match self.at(i) {
            None => Err(expecting()),
            Some('"') => {
                let (s, end) = self.string(i + 1)?;
                Ok((PyJson::Str(s), end))
            }
            Some('{') => self.nested(i, true),
            Some('[') => self.nested(i, false),
            Some('n') if self.starts(i, "null") => Ok((PyJson::Null, i + 4)),
            Some('t') if self.starts(i, "true") => Ok((PyJson::Bool(true), i + 4)),
            Some('f') if self.starts(i, "false") => Ok((PyJson::Bool(false), i + 5)),
            Some('N') if self.starts(i, "NaN") => Ok((PyJson::Float(f64::NAN), i + 3)),
            Some('I') if self.starts(i, "Infinity") => Ok((PyJson::Float(f64::INFINITY), i + 8)),
            Some('-') if self.starts(i, "-Infinity") => Ok((PyJson::Float(f64::NEG_INFINITY), i + 9)),
            Some(c) if c == '-' || c.is_ascii_digit() => self.number(i).ok_or_else(expecting)?,
            Some(_) => Err(expecting()),
        }
    }

    fn nested(&mut self, i: usize, object: bool) -> Result<(PyJson, usize), LoadError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(LoadError {
                exception: "RecursionError",
                message: "maximum recursion depth exceeded while decoding a JSON document".to_owned(),
            });
        }
        let out = if object { self.object(i + 1) } else { self.array(i + 1) };
        self.depth -= 1;
        out
    }

    fn number(&self, i: usize) -> Option<Result<(PyJson, usize), LoadError>> {
        let digit = |j: usize| self.at(j).is_some_and(|c| c.is_ascii_digit());
        let mut j = i;
        if self.at(j) == Some('-') {
            j += 1;
        }
        match self.at(j) {
            Some('0') => j += 1,
            Some('1'..='9') => {
                while digit(j) {
                    j += 1;
                }
            }
            _ => return None,
        }
        let mut float = false;
        if self.at(j) == Some('.') && digit(j + 1) {
            float = true;
            j += 1;
            while digit(j) {
                j += 1;
            }
        }
        if matches!(self.at(j), Some('e' | 'E')) {
            let mut k = j + 1;
            if matches!(self.at(k), Some('+' | '-')) {
                k += 1;
            }
            if digit(k) {
                float = true;
                while digit(k) {
                    k += 1;
                }
                j = k;
            }
        }
        let text: String = self.s[i..j].iter().collect();
        if float {
            // Rust's parse and Python's `float()` both round correctly.
            return Some(Ok((PyJson::Float(text.parse().unwrap_or(f64::NAN)), j)));
        }
        let unsigned = text.trim_start_matches('-');
        if unsigned.len() > INT_MAX_STR_DIGITS {
            return Some(Err(LoadError {
                exception: "ValueError",
                message: format!(
                    "Exceeds the limit ({INT_MAX_STR_DIGITS} digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
                    unsigned.len()
                ),
            }));
        }
        let digits = if unsigned == "0" { "0".to_owned() } else { text };
        Some(Ok((PyJson::Int(digits), j)))
    }

    fn hex4(&self, i: usize) -> Option<u32> {
        let mut v = 0u32;
        for k in 0..4 {
            v = v * 16 + self.at(i + k)?.to_digit(16)?;
        }
        Some(v)
    }

    /// From just after the opening quote; returns the string and the index after the closing one.
    fn string(&self, start: usize) -> Result<(PyStr, usize), LoadError> {
        let begin = start - 1;
        let mut out = String::new();
        let mut lone = false;
        let mut i = start;
        loop {
            let Some(c) = self.at(i) else {
                return Err(decode_error("Unterminated string starting at", begin));
            };
            match c {
                '"' => return Ok((PyStr { text: out, lone_surrogate: lone }, i + 1)),
                '\\' => {
                    let Some(e) = self.at(i + 1) else {
                        return Err(decode_error("Unterminated string starting at", begin));
                    };
                    match e {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\x08'),
                        'f' => out.push('\x0c'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let Some(u) = self.hex4(i + 2) else {
                                return Err(decode_error("Invalid \\uXXXX escape", i + 1));
                            };
                            i += 6;
                            if (0xd800..0xdc00).contains(&u)
                                && self.at(i) == Some('\\')
                                && self.at(i + 1) == Some('u')
                                && let Some(low) = self.hex4(i + 2)
                                && (0xdc00..0xe000).contains(&low)
                            {
                                let cp = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
                                out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                                i += 6;
                            } else if let Some(ch) = char::from_u32(u) {
                                out.push(ch);
                            } else {
                                out.push('\u{fffd}');
                                lone = true;
                            }
                            continue;
                        }
                        _ => return Err(decode_error("Invalid \\escape", i)),
                    }
                    i += 2;
                }
                c if (c as u32) < 0x20 => return Err(decode_error("Invalid control character at", i)),
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
    }

    fn object(&mut self, start: usize) -> Result<(PyJson, usize), LoadError> {
        let mut items: Vec<(PyStr, PyJson)> = Vec::new();
        let mut i = self.ws(start);
        if self.at(i) == Some('}') {
            return Ok((PyJson::Dict(items), i + 1));
        }
        loop {
            if self.at(i) != Some('"') {
                return Err(decode_error("Expecting property name enclosed in double quotes", i));
            }
            let (key, end) = self.string(i + 1)?;
            i = self.ws(end);
            if self.at(i) != Some(':') {
                return Err(decode_error("Expecting ':' delimiter", i));
            }
            i = self.ws(i + 1);
            let (value, end) = self.value(i)?;
            match items.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => items.push((key, value)),
            }
            i = self.ws(end);
            match self.at(i) {
                Some('}') => return Ok((PyJson::Dict(items), i + 1)),
                Some(',') => i = self.ws(i + 1),
                _ => return Err(decode_error("Expecting ',' delimiter", i)),
            }
        }
    }

    fn array(&mut self, start: usize) -> Result<(PyJson, usize), LoadError> {
        let mut items = Vec::new();
        let mut i = self.ws(start);
        if self.at(i) == Some(']') {
            return Ok((PyJson::List(items), i + 1));
        }
        loop {
            let (value, end) = self.value(i)?;
            items.push(value);
            i = self.ws(end);
            match self.at(i) {
                Some(']') => return Ok((PyJson::List(items), i + 1)),
                Some(',') => i = self.ws(i + 1),
                _ => return Err(decode_error("Expecting ',' delimiter", i)),
            }
        }
    }
}

// ---------- canonical_json ----------

/// `canonical_json(value).encode()`. A lone surrogate anywhere fails as `str.encode()` fails on it
/// (`UnicodeEncodeError`).
pub fn canonical_bytes(value: &PyJson) -> Result<Vec<u8>, LoadError> {
    let mut out = String::new();
    write(value, &mut out)?;
    Ok(out.into_bytes())
}

fn encode_error() -> LoadError {
    LoadError {
        exception: "UnicodeEncodeError",
        message: "'utf-8' codec can't encode character: surrogates not allowed".to_owned(),
    }
}

fn write_str(s: &PyStr, out: &mut String) -> Result<(), LoadError> {
    if s.lone_surrogate {
        return Err(encode_error());
    }
    out.push('"');
    for c in s.text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(())
}

fn write(value: &PyJson, out: &mut String) -> Result<(), LoadError> {
    match value {
        PyJson::Null => out.push_str("null"),
        PyJson::Bool(true) => out.push_str("true"),
        PyJson::Bool(false) => out.push_str("false"),
        PyJson::Int(digits) => out.push_str(digits),
        PyJson::Float(f) => out.push_str(&py_float_repr(*f)),
        PyJson::Str(s) => write_str(s, out)?,
        PyJson::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out)?;
            }
            out.push(']');
        }
        PyJson::Dict(items) => {
            let mut sorted: Vec<&(PyStr, PyJson)> = items.iter().collect();
            // Python sorts by code point; Rust's `str` order is the same.
            sorted.sort_by(|a, b| a.0.text.cmp(&b.0.text));
            out.push('{');
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(k, out)?;
                out.push(':');
                write(v, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon(text: &str) -> String {
        String::from_utf8(canonical_bytes(&loads_str(text).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn values_python_keeps() {
        assert_eq!(
            canon(r#"{"b":1,"a":[1.0,-0,1e400,NaN,-Infinity,123456789012345678901234567890]}"#),
            r#"{"a":[1.0,0,Infinity,NaN,-Infinity,123456789012345678901234567890],"b":1}"#
        );
        assert_eq!(canon(r#"{"a":1,"a":2}"#), r#"{"a":2}"#);
        assert_eq!(canon("\"\\u00e9\\u0001\\ud83d\\ude00\""), "\"é\\u0001😀\"");
        assert!(canonical_bytes(&loads_str(r#""\ud800""#).unwrap()).is_err());
        assert!(loads_str("[1,]").is_err());
        assert!(loads_str("1.").is_err());
        assert_eq!(canon("1E5"), "100000.0");
    }

    #[test]
    fn str_and_repr() {
        let v = loads_str(r#"[1, "a'", null, true, 1.5, {"k": "v"}, NaN]"#).unwrap();
        assert_eq!(v.py_str(), r#"[1, "a'", None, True, 1.5, {'k': 'v'}, nan]"#);
    }
}
