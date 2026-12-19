//! `json.loads(bytes)` as CPython 3.12 reads an answer, and the few things the reference then does
//! with the values it gets: `.get`, truthiness, iteration, `str()`.
//!
//! The reference parses every answer with `json.loads(raw)` and puts the exception's text into the
//! error the operator sees (`RDAP answer is not JSON: Expecting value: line 1 column 1 (char 0)`),
//! and it walks the result as Python values: a string where a list was expected is iterated by
//! character, a number there raises `TypeError`. So the answer is read here into [`Py`], which keeps
//! what Python keeps (dict keys in insertion order, a repeated key in its first place with its last
//! value, integers with all their digits), with the decoder's and scanner's messages and positions.
//!
//! Text is decoded as `json.detect_encoding` picks the codec, with `surrogatepass`: UTF-8 (a BOM
//! skipped), UTF-16 and UTF-32. A lone surrogate the answer holds (escaped, or passed through by the
//! decoder) becomes U+FFFD in a [`Py::Str`]; Python keeps it.

use heimdall_adapter_sdk::pystr;

/// A value as `json.loads` makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum Py {
    None,
    Bool(bool),
    /// An `int`: its decimal digits with an optional leading `-` (never `-0`).
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Py>),
    /// A `dict`, in insertion order.
    Dict(Vec<(String, Py)>),
}

/// Why `json.loads` failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    /// `json.JSONDecodeError`, with its text (`Expecting value: line 1 column 1 (char 0)`).
    #[error("{0}")]
    Json(String),
    /// `UnicodeDecodeError`, with its text.
    #[error("{0}")]
    Decode(String),
    /// `RecursionError`, which the reference doesn't catch (an internal error there).
    #[error("maximum recursion depth exceeded while decoding a JSON document")]
    Recursion,
    /// `ValueError` from `int()` on an integer of more than 4,300 digits (CPython's
    /// `sys.get_int_max_str_digits()`), which the reference doesn't catch either. Holds the count.
    #[error(
        "Exceeds the limit (4300 digits) for integer string conversion: value has {0} digits; use sys.set_int_max_str_digits() to increase the limit"
    )]
    IntTooLong(usize),
}

/// CPython's default `sys.get_int_max_str_digits()`.
pub const MAX_INT_DIGITS: usize = 4300;

/// How deep a document may nest. CPython's limit depends on the C stack left to the scanner; this
/// one is fixed.
pub const MAX_DEPTH: usize = 1000;

impl Py {
    /// Python's type name, as `TypeError` messages give it.
    pub fn type_name(&self) -> &'static str {
        match self {
            Py::None => "NoneType",
            Py::Bool(_) => "bool",
            Py::Int(_) => "int",
            Py::Float(_) => "float",
            Py::Str(_) => "str",
            Py::List(_) => "list",
            Py::Dict(_) => "dict",
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            Py::None => false,
            Py::Bool(b) => *b,
            Py::Int(digits) => digits != "0",
            Py::Float(f) => *f != 0.0,
            Py::Str(s) => !s.is_empty(),
            Py::List(items) => !items.is_empty(),
            Py::Dict(pairs) => !pairs.is_empty(),
        }
    }

    /// `dict.get(key)` (None on anything but a dict).
    pub fn get(&self, key: &str) -> Option<&Py> {
        match self {
            Py::Dict(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Py::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(String, Py)]> {
        match self {
            Py::Dict(pairs) => Some(pairs),
            _ => None,
        }
    }

    /// `list(value)`: a string's characters, a list's items, a dict's keys; `TypeError` otherwise.
    pub fn iterate(&self) -> Result<Vec<Py>, String> {
        match self {
            Py::Str(s) => Ok(s.chars().map(|c| Py::Str(c.to_string())).collect()),
            Py::List(items) => Ok(items.clone()),
            Py::Dict(pairs) => Ok(pairs.iter().map(|(k, _)| Py::Str(k.clone())).collect()),
            other => Err(format!("'{}' object is not iterable", other.type_name())),
        }
    }

    /// `list(value or [])`: what the reference iterates where a list is expected.
    pub fn iterate_or_empty(&self) -> Result<Vec<Py>, String> {
        if self.truthy() { self.iterate() } else { Ok(Vec::new()) }
    }

    /// `str(value)`.
    pub fn py_str(&self) -> String {
        match self {
            Py::Str(s) => s.clone(),
            other => other.py_repr(),
        }
    }

    /// `repr(value)`.
    pub fn py_repr(&self) -> String {
        match self {
            Py::None => "None".to_owned(),
            Py::Bool(true) => "True".to_owned(),
            Py::Bool(false) => "False".to_owned(),
            Py::Int(digits) => digits.clone(),
            Py::Float(f) => float_repr(*f),
            Py::Str(s) => pystr::repr(s),
            Py::List(items) => format!("[{}]", items.iter().map(Py::py_repr).collect::<Vec<_>>().join(", ")),
            Py::Dict(pairs) => format!(
                "{{{}}}",
                pairs
                    .iter()
                    .map(|(k, v)| format!("{}: {}", pystr::repr(k), v.py_repr()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// `repr(float)`.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        "nan".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        heimdall_core::canonical::py_float_repr(f)
    }
}

// ---------- decoding ----------

/// `json.loads(data)` of `bytes`.
pub fn loads(data: &[u8]) -> Result<Py, LoadError> {
    let text = decode(data)?;
    Scanner { s: &text }.document()
}

/// `data.decode(json.detect_encoding(data), "surrogatepass")`, as code points.
pub fn decode(data: &[u8]) -> Result<Vec<u32>, LoadError> {
    let starts = |p: &[u8]| data.starts_with(p);
    if starts(&[0, 0, 0xfe, 0xff]) {
        utf32(&data[4..], true, "utf-32")
    } else if starts(&[0xff, 0xfe, 0, 0]) {
        utf32(&data[4..], false, "utf-32")
    } else if starts(&[0xfe, 0xff]) {
        utf16(&data[2..], true, "utf-16")
    } else if starts(&[0xff, 0xfe]) {
        utf16(&data[2..], false, "utf-16")
    } else if starts(&[0xef, 0xbb, 0xbf]) {
        utf8(&data[3..])
    } else if data.len() >= 4 && data[0] == 0 {
        if data[1] != 0 { utf16(data, true, "utf-16-be") } else { utf32(data, true, "utf-32-be") }
    } else if data.len() >= 4 && data[1] == 0 {
        if data[2] != 0 || data[3] != 0 {
            utf16(data, false, "utf-16-le")
        } else {
            utf32(data, false, "utf-32-le")
        }
    } else if data.len() == 2 && data[0] == 0 {
        utf16(data, true, "utf-16-be")
    } else if data.len() == 2 && data[1] == 0 {
        utf16(data, false, "utf-16-le")
    } else {
        utf8(data)
    }
}

fn decode_error(codec: &str, data: &[u8], start: usize, end: usize, reason: &str) -> LoadError {
    LoadError::Decode(if end - start == 1 {
        format!("'{codec}' codec can't decode byte 0x{:02x} in position {start}: {reason}", data[start])
    } else {
        format!("'{codec}' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
    })
}

/// UTF-8 with `surrogatepass`: an encoded surrogate (`ED A0..BF 80..BF`) passes as itself; any
/// other bad sequence is CPython's error for it.
fn utf8(data: &[u8]) -> Result<Vec<u32>, LoadError> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    loop {
        match std::str::from_utf8(&data[at..]) {
            Ok(text) => {
                out.extend(text.chars().map(u32::from));
                return Ok(out);
            }
            Err(e) => {
                let good = at + e.valid_up_to();
                // The prefix is valid UTF-8, so this can't fail.
                out.extend(String::from_utf8_lossy(&data[at..good]).chars().map(u32::from));
                if let [0xed, b1 @ 0xa0..=0xbf, b2 @ 0x80..=0xbf, ..] = data[good..] {
                    out.push(0xd000 | (u32::from(b1 & 0x3f) << 6) | u32::from(b2 & 0x3f));
                    at = good + 3;
                    continue;
                }
                return Err(match e.error_len() {
                    None => decode_error("utf-8", data, good, data.len(), "unexpected end of data"),
                    Some(1) if !(0xc2..=0xf4).contains(&data[good]) => {
                        decode_error("utf-8", data, good, good + 1, "invalid start byte")
                    }
                    Some(n) => decode_error("utf-8", data, good, good + n, "invalid continuation byte"),
                });
            }
        }
    }
}

/// UTF-16 with `surrogatepass`: pairs join, lone surrogates pass.
fn utf16(data: &[u8], big: bool, codec: &str) -> Result<Vec<u32>, LoadError> {
    let units: Vec<u32> = data
        .chunks_exact(2)
        .map(|c| {
            u32::from(if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
        })
        .collect();
    if data.len() % 2 == 1 {
        let at = data.len() - 1;
        return Err(decode_error(codec, data, at, at + 1, "truncated data"));
    }
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xd800..0xdc00).contains(&u) && units.get(i + 1).is_some_and(|l| (0xdc00..0xe000).contains(l)) {
            out.push(0x10000 + ((u - 0xd800) << 10) + (units[i + 1] - 0xdc00));
            i += 2;
        } else {
            out.push(u);
            i += 1;
        }
    }
    Ok(out)
}

/// UTF-32 with `surrogatepass`.
fn utf32(data: &[u8], big: bool, codec: &str) -> Result<Vec<u32>, LoadError> {
    let mut out = Vec::with_capacity(data.len() / 4);
    for (i, c) in data.chunks(4).enumerate() {
        let at = i * 4;
        if c.len() != 4 {
            return Err(decode_error(codec, data, at, data.len(), "truncated data"));
        }
        let v = if big {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        if v > 0x10ffff {
            return Err(decode_error(codec, data, at, at + 4, "code point not in range(0x110000)"));
        }
        out.push(v);
    }
    Ok(out)
}

// ---------- the scanner (CPython's `_json.c`) ----------

const fn is_ws(c: u32) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0a | 0x0d)
}

const fn is_digit(c: u32) -> bool {
    matches!(c, 0x30..=0x39)
}

fn text(units: &[u32]) -> String {
    units.iter().map(|&u| char::from_u32(u).unwrap_or('\u{fffd}')).collect()
}

struct Scanner<'a> {
    s: &'a [u32],
}

impl Scanner<'_> {
    /// `JSONDecodeError(msg, doc, pos)`.
    fn error(&self, msg: &str, pos: usize) -> LoadError {
        let before = &self.s[..pos.min(self.s.len())];
        let line = before.iter().filter(|&&c| c == 0x0a).count() + 1;
        let column = match before.iter().rposition(|&c| c == 0x0a) {
            Some(nl) => pos - nl,
            None => pos + 1,
        };
        LoadError::Json(format!("{msg}: line {line} column {column} (char {pos})"))
    }

    fn at(&self, i: usize) -> Option<u32> {
        self.s.get(i).copied()
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while self.at(i).is_some_and(is_ws) {
            i += 1;
        }
        i
    }

    fn document(&self) -> Result<Py, LoadError> {
        let start = self.skip_ws(0);
        let (value, end) = self.scan(start, 0)?;
        let end = self.skip_ws(end);
        if end != self.s.len() {
            return Err(self.error("Extra data", end));
        }
        Ok(value)
    }

    fn word(&self, i: usize, word: &str) -> bool {
        let units: Vec<u32> = word.chars().map(u32::from).collect();
        self.s.get(i..i + units.len()) == Some(units.as_slice())
    }

    /// `scan_once` at `i`: the value and where it ends.
    fn scan(&self, i: usize, depth: usize) -> Result<(Py, usize), LoadError> {
        let len = self.s.len();
        let Some(c) = self.at(i) else { return Err(self.error("Expecting value", i)) };
        match char::from_u32(c).unwrap_or('\0') {
            '"' => self.string(i + 1).map(|(s, end)| (Py::Str(s), end)),
            '{' | '[' if depth >= MAX_DEPTH => Err(LoadError::Recursion),
            '{' => self.object(i + 1, depth + 1),
            '[' => self.array(i + 1, depth + 1),
            'n' if i + 3 < len && self.word(i, "null") => Ok((Py::None, i + 4)),
            't' if i + 3 < len && self.word(i, "true") => Ok((Py::Bool(true), i + 4)),
            'f' if i + 4 < len && self.word(i, "false") => Ok((Py::Bool(false), i + 5)),
            'N' if i + 2 < len && self.word(i, "NaN") => Ok((Py::Float(f64::NAN), i + 3)),
            'I' if i + 7 < len && self.word(i, "Infinity") => Ok((Py::Float(f64::INFINITY), i + 8)),
            '-' if i + 8 < len && self.word(i, "-Infinity") => Ok((Py::Float(f64::NEG_INFINITY), i + 9)),
            _ => self.number(i),
        }
    }

    fn number(&self, start: usize) -> Result<(Py, usize), LoadError> {
        let len = self.s.len();
        let digit_at = |i: usize| self.at(i).is_some_and(is_digit);
        let mut i = start;
        if self.at(i) == Some(u32::from('-')) {
            i += 1;
            if i >= len {
                return Err(self.error("Expecting value", start));
            }
        }
        match self.at(i) {
            Some(c) if (0x31..=0x39).contains(&c) => {
                i += 1;
                while digit_at(i) {
                    i += 1;
                }
            }
            Some(0x30) => i += 1,
            _ => return Err(self.error("Expecting value", start)),
        }
        let mut is_float = false;
        // `idx < end_idx`: a `.` or an `e` needs a character after it.
        if i + 1 < len && self.at(i) == Some(u32::from('.')) && digit_at(i + 1) {
            is_float = true;
            i += 2;
            while digit_at(i) {
                i += 1;
            }
        }
        if i + 1 < len && matches!(self.at(i), Some(0x65 | 0x45)) {
            let e_start = i;
            i += 1;
            if i + 1 < len && matches!(self.at(i), Some(0x2b | 0x2d)) {
                i += 1;
            }
            while digit_at(i) {
                i += 1;
            }
            if digit_at(i - 1) {
                is_float = true;
            } else {
                i = e_start;
            }
        }
        let numstr = text(&self.s[start..i]);
        let value = if is_float {
            Py::Float(numstr.parse::<f64>().unwrap_or(f64::NAN))
        } else {
            let digits = numstr.strip_prefix('-').unwrap_or(&numstr);
            if digits.len() > MAX_INT_DIGITS {
                return Err(LoadError::IntTooLong(digits.len()));
            }
            if digits == "0" { Py::Int("0".to_owned()) } else { Py::Int(numstr) }
        };
        Ok((value, i))
    }

    fn hex4(&self, from: usize) -> Option<u32> {
        let mut v = 0;
        for i in from..from + 4 {
            v = (v << 4) | char::from_u32(self.at(i)?).filter(char::is_ascii_hexdigit)?.to_digit(16)?;
        }
        Some(v)
    }

    /// `scanstring` from just after the opening quote.
    fn string(&self, mut end: usize) -> Result<(String, usize), LoadError> {
        let len = self.s.len();
        let begin = end - 1;
        let mut out: Vec<u32> = Vec::new();
        loop {
            let mut next = end;
            let mut c = 0;
            while next < len {
                c = self.s[next];
                if c == 0x22 || c == 0x5c {
                    break;
                }
                if c <= 0x1f {
                    return Err(self.error("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len || !(c == 0x22 || c == 0x5c) {
                return Err(self.error("Unterminated string starting at", begin));
            }
            out.extend_from_slice(&self.s[end..next]);
            next += 1;
            if c == 0x22 {
                return Ok((text(&out), next));
            }
            if next == len {
                return Err(self.error("Unterminated string starting at", begin));
            }
            let e = self.s[next];
            if e != u32::from('u') {
                end = next + 1;
                out.push(match char::from_u32(e).unwrap_or('\0') {
                    '"' => 0x22,
                    '\\' => 0x5c,
                    '/' => 0x2f,
                    'b' => 0x08,
                    'f' => 0x0c,
                    'n' => 0x0a,
                    'r' => 0x0d,
                    't' => 0x09,
                    _ => return Err(self.error("Invalid \\escape", end - 2)),
                });
                continue;
            }
            next += 1;
            end = next + 4;
            if end >= len {
                return Err(self.error("Invalid \\uXXXX escape", next - 1));
            }
            let Some(mut u) = self.hex4(next) else {
                return Err(self.error("Invalid \\uXXXX escape", end - 5));
            };
            if (0xd800..0xdc00).contains(&u)
                && end + 6 < len
                && self.s[end] == 0x5c
                && self.s[end + 1] == u32::from('u')
            {
                let Some(low) = self.hex4(end + 2) else {
                    return Err(self.error("Invalid \\uXXXX escape", end + 1));
                };
                if (0xdc00..0xe000).contains(&low) {
                    u = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
                    end += 6;
                }
            }
            out.push(u);
        }
    }

    fn array(&self, start: usize, depth: usize) -> Result<(Py, usize), LoadError> {
        let len = self.s.len();
        let mut items = Vec::new();
        let mut i = self.skip_ws(start);
        if i < len && self.s[i] != u32::from(']') {
            loop {
                let (value, next) = self.scan(i, depth)?;
                items.push(value);
                i = self.skip_ws(next);
                if i < len && self.s[i] == u32::from(']') {
                    break;
                }
                if i >= len || self.s[i] != u32::from(',') {
                    return Err(self.error("Expecting ',' delimiter", i));
                }
                i = self.skip_ws(i + 1);
            }
        }
        if i >= len || self.s[i] != u32::from(']') {
            return Err(self.error("Expecting value", i));
        }
        Ok((Py::List(items), i + 1))
    }

    fn object(&self, start: usize, depth: usize) -> Result<(Py, usize), LoadError> {
        let len = self.s.len();
        let mut pairs: Vec<(String, Py)> = Vec::new();
        let mut i = self.skip_ws(start);
        if i >= len || self.s[i] != u32::from('}') {
            loop {
                if i >= len || self.s[i] != 0x22 {
                    return Err(self.error("Expecting property name enclosed in double quotes", i));
                }
                let (key, next) = self.string(i + 1)?;
                i = self.skip_ws(next);
                if i >= len || self.s[i] != u32::from(':') {
                    return Err(self.error("Expecting ':' delimiter", i));
                }
                i = self.skip_ws(i + 1);
                let (value, next) = self.scan(i, depth)?;
                match pairs.iter_mut().find(|(k, _)| *k == key) {
                    Some(slot) => slot.1 = value,
                    None => pairs.push((key, value)),
                }
                i = self.skip_ws(next);
                if i < len && self.s[i] == u32::from('}') {
                    break;
                }
                if i >= len || self.s[i] != u32::from(',') {
                    return Err(self.error("Expecting ',' delimiter", i));
                }
                i = self.skip_ws(i + 1);
            }
        }
        Ok((Py::Dict(pairs), i + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(doc: &[u8]) -> String {
        loads(doc).map(|v| format!("ok {v:?}")).unwrap_or_else(|e| e.to_string())
    }

    #[test]
    fn messages_are_cpythons() {
        assert_eq!(err(b""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(
            err(b"{\"a\":1,}"),
            "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)"
        );
        assert_eq!(err(b"[1 2]"), "Expecting ',' delimiter: line 1 column 4 (char 3)");
        assert_eq!(err(b"\"abc"), "Unterminated string starting at: line 1 column 1 (char 0)");
        assert_eq!(err(b"\"\\u12g4\""), "Invalid \\uXXXX escape: line 1 column 3 (char 2)");
        assert_eq!(err(b"[\n  \"x\n"), "Invalid control character at: line 2 column 5 (char 6)");
        assert_eq!(
            err(b"\xe2\x82"),
            "'utf-8' codec can't decode bytes in position 0-1: unexpected end of data"
        );
        assert_eq!(
            err(b"\xe2(\xa1"),
            "'utf-8' codec can't decode byte 0xe2 in position 0: invalid continuation byte"
        );
        assert_eq!(err(b"\xed\xa0\x80"), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(err(b"01"), "Extra data: line 1 column 2 (char 1)");
    }

    #[test]
    fn values_are_pythons() {
        let v = loads(br#"{"b": 1, "a": [1.5, null, true], "b": -0}"#).unwrap_or(Py::None);
        assert_eq!(v.py_repr(), "{'b': 0, 'a': [1.5, None, True]}");
        assert_eq!(loads(b"1e400").unwrap_or(Py::None).py_str(), "inf");
        assert_eq!(Py::Str("ab".into()).iterate(), Ok(vec![Py::Str("a".into()), Py::Str("b".into())]));
        assert_eq!(Py::Int("3".into()).iterate(), Err("'int' object is not iterable".to_owned()));
    }

    #[test]
    fn ints_past_cpythons_digit_limit_are_a_value_error() {
        assert!(loads("9".repeat(4300).as_bytes()).is_ok());
        assert_eq!(loads(format!("-{}", "9".repeat(4301)).as_bytes()), Err(LoadError::IntTooLong(4301)));
    }
}
