//! JSON as Python's `json` module reads and writes it, for the files this crate shares with the
//! Python reference: an archive's metadata (read from the source, merged, written into the extract)
//! and `basemap.json`. Objects keep their keys in insertion order (a repeated key keeps its first
//! place and its last value, as a `dict` does), integers keep all their digits, and text is held as
//! UTF-16 code units so that a lone surrogate (`"\ud800"`), which Python reads and writes back,
//! survives.
//!
//! `dumps` writes `json.dumps(value)` or `json.dumps(value, indent=n)` with the default
//! `ensure_ascii=True`: everything outside printable ASCII as `\uXXXX`, floats as `repr`,
//! `NaN`/`Infinity`.

use heimdall_core::canonical::py_float_repr;

/// A value as `json.loads` makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum PyJson {
    Null,
    Bool(bool),
    /// An `int`: its decimal digits with an optional leading `-` (never `-0`).
    Int(String),
    Float(f64),
    Str(Vec<u16>),
    List(Vec<PyJson>),
    Object(Vec<(Vec<u16>, PyJson)>),
}

/// Why text didn't read. `Recursion` is Python's `RecursionError`, which is not a `ValueError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error("{0}")]
    Value(String),
    #[error("maximum recursion depth exceeded while decoding a JSON document")]
    Recursion,
}

/// How deep a document may nest. Python's C scanner stops where the C stack's recursion budget runs
/// out, which depends on what called it (about 10,000 levels at the top of a 3.12 program, fewer
/// deeper down); this parser stops at a fixed depth.
const MAX_DEPTH: usize = 2000;

impl PyJson {
    pub fn str(text: &str) -> Self {
        Self::Str(text.encode_utf16().collect())
    }

    pub fn int(value: impl std::fmt::Display) -> Self {
        Self::Int(value.to_string())
    }

    pub fn object<'a>(pairs: impl IntoIterator<Item = (&'a str, PyJson)>) -> Self {
        Self::Object(pairs.into_iter().map(|(k, v)| (k.encode_utf16().collect(), v)).collect())
    }

    /// `dict.get(key)` on an object.
    pub fn get(&self, key: &str) -> Option<&PyJson> {
        let PyJson::Object(pairs) = self else { return None };
        let key: Vec<u16> = key.encode_utf16().collect();
        pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// `d[key] = value`: replaces in place, or appends.
    pub fn set(&mut self, key: &str, value: PyJson) {
        if let PyJson::Object(pairs) = self {
            let key: Vec<u16> = key.encode_utf16().collect();
            set_pair(pairs, key, value);
        }
    }

    /// `d.update(other)` for two objects.
    pub fn update(&mut self, other: PyJson) {
        if let (PyJson::Object(pairs), PyJson::Object(more)) = (self, other) {
            for (k, v) in more {
                set_pair(pairs, k, v);
            }
        }
    }

    /// The text of a `str` value, if it is one and holds no lone surrogate.
    pub fn as_text(&self) -> Option<String> {
        match self {
            PyJson::Str(units) => String::from_utf16(units).ok(),
            _ => None,
        }
    }

    /// `json.dumps(self)` (`indent=None`) or `json.dumps(self, indent=n)`.
    pub fn dumps(&self, indent: Option<usize>) -> String {
        let mut out = String::new();
        write(self, indent, 0, &mut out);
        out
    }
}

fn set_pair(pairs: &mut Vec<(Vec<u16>, PyJson)>, key: Vec<u16>, value: PyJson) {
    if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
    } else {
        pairs.push((key, value));
    }
}

fn write(value: &PyJson, indent: Option<usize>, level: usize, out: &mut String) {
    match value {
        PyJson::Null => out.push_str("null"),
        PyJson::Bool(true) => out.push_str("true"),
        PyJson::Bool(false) => out.push_str("false"),
        PyJson::Int(digits) => out.push_str(digits),
        PyJson::Float(f) if f.is_nan() => out.push_str("NaN"),
        PyJson::Float(f) if f.is_infinite() => out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" }),
        PyJson::Float(f) => out.push_str(&py_float_repr(*f)),
        PyJson::Str(units) => write_str(units, out),
        PyJson::List(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                separator(i, indent, level + 1, out);
                write(item, indent, level + 1, out);
            }
            close(indent, level, out);
            out.push(']');
        }
        PyJson::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in pairs.iter().enumerate() {
                separator(i, indent, level + 1, out);
                write_str(k, out);
                out.push_str(": ");
                write(v, indent, level + 1, out);
            }
            close(indent, level, out);
            out.push('}');
        }
    }
}

fn separator(i: usize, indent: Option<usize>, level: usize, out: &mut String) {
    match indent {
        None => {
            if i > 0 {
                out.push_str(", ");
            }
        }
        Some(n) => {
            if i > 0 {
                out.push(',');
            }
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', n * level));
        }
    }
}

fn close(indent: Option<usize>, level: usize, out: &mut String) {
    if let Some(n) = indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n * level));
    }
}

fn write_str(units: &[u16], out: &mut String) {
    out.push('"');
    for &u in units {
        match u {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(char::from(u as u8)),
            _ => out.push_str(&format!("\\u{u:04x}")),
        }
    }
    out.push('"');
}

/// `json.loads(text)` of a `str`.
pub fn loads_str(text: &str) -> Result<PyJson, LoadError> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.first() == Some(&0xfeff) {
        return Err(LoadError::Value("Unexpected UTF-8 BOM (decode using utf-8-sig)".to_owned()));
    }
    Parser { s: &units, pos: 0 }.document()
}

/// `json.loads(data)` of `bytes`: the encoding is detected as `json.detect_encoding` does.
pub fn loads_bytes(data: &[u8]) -> Result<PyJson, LoadError> {
    let bad = |_| LoadError::Value("can't decode the bytes".to_owned());
    let starts = |p: &[u8]| data.starts_with(p);
    let units: Vec<u16> = if starts(&[0, 0, 0xfe, 0xff]) || starts(&[0xff, 0xfe, 0, 0]) {
        utf32(data, starts(&[0, 0, 0xfe, 0xff]), true)?
    } else if starts(&[0xfe, 0xff]) || starts(&[0xff, 0xfe]) {
        utf16(&data[2..], starts(&[0xfe, 0xff]))?
    } else if starts(&[0xef, 0xbb, 0xbf]) {
        std::str::from_utf8(&data[3..]).map_err(bad)?.encode_utf16().collect()
    } else if data.len() >= 4 && data[0] == 0 {
        if data[1] != 0 { utf16(data, true)? } else { utf32(data, true, false)? }
    } else if data.len() >= 4 && data[1] == 0 {
        if data[2] != 0 || data[3] != 0 { utf16(data, false)? } else { utf32(data, false, false)? }
    } else if data.len() == 2 && data[0] == 0 {
        utf16(data, true)?
    } else if data.len() == 2 && data[1] == 0 {
        utf16(data, false)?
    } else {
        std::str::from_utf8(data).map_err(bad)?.encode_utf16().collect()
    };
    Parser { s: &units, pos: 0 }.document()
}

fn utf16(data: &[u8], big: bool) -> Result<Vec<u16>, LoadError> {
    // `surrogatepass`: lone surrogates come through.
    if !data.len().is_multiple_of(2) {
        return Err(LoadError::Value("truncated data".to_owned()));
    }
    Ok(data
        .chunks_exact(2)
        .map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
        .collect())
}

fn utf32(data: &[u8], big: bool, bom: bool) -> Result<Vec<u16>, LoadError> {
    let data = if bom { &data[4..] } else { data };
    let mut units = Vec::new();
    for c in data.chunks(4) {
        if c.len() != 4 {
            return Err(LoadError::Value("truncated data".to_owned()));
        }
        let v = if big {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        match v {
            0xd800..=0xdfff => units.push(v as u16),
            _ => {
                let ch = char::from_u32(v)
                    .ok_or_else(|| LoadError::Value("code point not in range".to_owned()))?;
                let mut buf = [0u16; 2];
                units.extend_from_slice(ch.encode_utf16(&mut buf));
            }
        }
    }
    Ok(units)
}

struct Parser<'a> {
    s: &'a [u16],
    pos: usize,
}

fn err(msg: &str) -> LoadError {
    LoadError::Value(msg.to_owned())
}

impl Parser<'_> {
    fn document(mut self) -> Result<PyJson, LoadError> {
        self.ws();
        let value = self.value(0)?;
        self.ws();
        if self.pos != self.s.len() {
            return Err(err("Extra data"));
        }
        Ok(value)
    }

    fn ws(&mut self) {
        while matches!(self.s.get(self.pos), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u16> {
        self.s.get(self.pos).copied()
    }

    fn literal(&mut self, word: &str) -> bool {
        let units: Vec<u16> = word.encode_utf16().collect();
        if self.s[self.pos..].starts_with(&units) {
            self.pos += units.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<PyJson, LoadError> {
        if depth > MAX_DEPTH {
            return Err(LoadError::Recursion);
        }
        match self.peek() {
            Some(0x22) => {
                self.pos += 1;
                Ok(PyJson::Str(self.string()?))
            }
            Some(0x7b) => self.object(depth),
            Some(0x5b) => self.list(depth),
            Some(0x6e) if self.literal("null") => Ok(PyJson::Null),
            Some(0x74) if self.literal("true") => Ok(PyJson::Bool(true)),
            Some(0x66) if self.literal("false") => Ok(PyJson::Bool(false)),
            Some(0x4e) if self.literal("NaN") => Ok(PyJson::Float(f64::NAN)),
            Some(0x49) if self.literal("Infinity") => Ok(PyJson::Float(f64::INFINITY)),
            Some(0x2d) if self.s[self.pos..].starts_with(&"-Infinity".encode_utf16().collect::<Vec<_>>()) => {
                self.pos += 9;
                Ok(PyJson::Float(f64::NEG_INFINITY))
            }
            Some(c) if c == 0x2d || (0x30..=0x39).contains(&c) => self.number(),
            _ => Err(err("Expecting value")),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(0x30..=0x39)) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<PyJson, LoadError> {
        let start = self.pos;
        if self.peek() == Some(0x2d) {
            self.pos += 1;
        }
        match self.peek() {
            Some(0x30) => self.pos += 1,
            Some(0x31..=0x39) => {
                self.digits();
            }
            _ => {
                self.pos = start;
                return Err(err("Expecting value"));
            }
        }
        let int_end = self.pos;
        let mut is_float = false;
        if self.peek() == Some(0x2e) && matches!(self.s.get(self.pos + 1), Some(0x30..=0x39)) {
            self.pos += 1;
            self.digits();
            is_float = true;
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.pos += 1;
            }
            if self.digits() == 0 {
                self.pos = save;
            } else {
                is_float = true;
            }
        }
        let text: String = self.s[start..self.pos].iter().map(|&u| char::from(u as u8)).collect();
        if is_float {
            Ok(PyJson::Float(text.parse::<f64>().unwrap_or(f64::NAN)))
        } else {
            let _ = int_end;
            let digits = text.trim_start_matches('-');
            if digits == "0" { Ok(PyJson::Int("0".to_owned())) } else { Ok(PyJson::Int(text)) }
        }
    }

    fn hex4(&mut self) -> Result<u16, LoadError> {
        let mut v: u16 = 0;
        for _ in 0..4 {
            let c = self.peek().ok_or_else(|| err("Invalid \\uXXXX escape"))?;
            let d = char::from_u32(u32::from(c))
                .and_then(|c| c.to_digit(16))
                .ok_or_else(|| err("Invalid \\uXXXX escape"))?;
            v = v * 16 + d as u16;
            self.pos += 1;
        }
        Ok(v)
    }

    fn string(&mut self) -> Result<Vec<u16>, LoadError> {
        let mut out = Vec::new();
        loop {
            let c = self.peek().ok_or_else(|| err("Unterminated string"))?;
            self.pos += 1;
            match c {
                0x22 => return Ok(out),
                0x5c => {
                    let e = self.peek().ok_or_else(|| err("Unterminated string"))?;
                    self.pos += 1;
                    match e {
                        0x22 => out.push(0x22),
                        0x5c => out.push(0x5c),
                        0x2f => out.push(0x2f),
                        0x62 => out.push(0x08),
                        0x66 => out.push(0x0c),
                        0x6e => out.push(0x0a),
                        0x72 => out.push(0x0d),
                        0x74 => out.push(0x09),
                        0x75 => {
                            let u = self.hex4()?;
                            out.push(u);
                            // A high surrogate followed by an escaped low one is one character,
                            // which as UTF-16 units is the same pair.
                        }
                        _ => return Err(err("Invalid \\escape")),
                    }
                }
                c if c < 0x20 => return Err(err("Invalid control character")),
                c => out.push(c),
            }
        }
    }

    fn list(&mut self, depth: usize) -> Result<PyJson, LoadError> {
        self.pos += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(0x5d) {
            self.pos += 1;
            return Ok(PyJson::List(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(0x2c) => self.pos += 1,
                Some(0x5d) => {
                    self.pos += 1;
                    return Ok(PyJson::List(items));
                }
                _ => return Err(err("Expecting ',' delimiter")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<PyJson, LoadError> {
        self.pos += 1;
        let mut pairs: Vec<(Vec<u16>, PyJson)> = Vec::new();
        self.ws();
        if self.peek() == Some(0x7d) {
            self.pos += 1;
            return Ok(PyJson::Object(pairs));
        }
        loop {
            self.ws();
            if self.peek() != Some(0x22) {
                return Err(err("Expecting property name enclosed in double quotes"));
            }
            self.pos += 1;
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(0x3a) {
                return Err(err("Expecting ':' delimiter"));
            }
            self.pos += 1;
            self.ws();
            let value = self.value(depth + 1)?;
            set_pair(&mut pairs, key, value);
            self.ws();
            match self.peek() {
                Some(0x2c) => self.pos += 1,
                Some(0x7d) => {
                    self.pos += 1;
                    return Ok(PyJson::Object(pairs));
                }
                _ => return Err(err("Expecting ',' delimiter")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_as_python() {
        let v = loads_str(r#"{"b": 1, "a": [1.5, "é\ud83d\ude00", null, true], "b": -0, "x": "\ud800"}"#)
            .unwrap_or(PyJson::Null);
        assert_eq!(v.dumps(None), r#"{"b": 0, "a": [1.5, "\u00e9\ud83d\ude00", null, true], "x": "\ud800"}"#);
        assert_eq!(
            PyJson::object([("a", PyJson::List(vec![])), ("b", PyJson::List(vec![PyJson::int(1)]))])
                .dumps(Some(2)),
            "{\n  \"a\": [],\n  \"b\": [\n    1\n  ]\n}"
        );
        assert!(loads_str("[1,]").is_err());
        assert!(loads_str("\u{feff}{}").is_err());
        assert_eq!(loads_bytes(b"\xef\xbb\xbf{}"), Ok(PyJson::Object(vec![])));
        assert_eq!(loads_str("1e400"), Ok(PyJson::Float(f64::INFINITY)));
    }
}
