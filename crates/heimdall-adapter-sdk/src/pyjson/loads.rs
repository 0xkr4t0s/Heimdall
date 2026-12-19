//! `json.loads` as CPython 3.12 runs it, down to the text of its exceptions.
//!
//! Bytes are decoded as `json.detect_encoding` picks the codec (UTF-8 unless a BOM or zero bytes
//! say otherwise) with `surrogatepass`, by ports of CPython's decoders, so a bad byte gives Python's
//! `UnicodeDecodeError` text. The text is then scanned as `_json.c` scans a `str`: positions count
//! code points, a repeated key keeps its first place and its last value, `NaN`, `Infinity` and
//! `-Infinity` are numbers, and an integer past 4,300 digits is `int()`'s `ValueError`.

use super::value::{PyJson, PyStr};

/// Why `json.loads` failed: the exception Python raises, its text as `str(exc)` gives it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    /// `json.JSONDecodeError` (`Expecting value: line 1 column 1 (char 0)`).
    #[error("{0}")]
    Json(String),
    /// `UnicodeDecodeError` (`'utf-8' codec can't decode byte 0xff in position 0: invalid start
    /// byte`).
    #[error("{0}")]
    Decode(String),
    /// `RecursionError`: a document nested deeper than [`MAX_DEPTH`]. Holds what was being decoded
    /// (`object` or `array`).
    #[error("maximum recursion depth exceeded while decoding a JSON {0} from a unicode string")]
    Recursion(&'static str),
    /// `ValueError` from `int()` on an integer of more than [`MAX_INT_DIGITS`] digits. Holds the
    /// count.
    #[error(
        "Exceeds the limit (4300 digits) for integer string conversion: value has {0} digits; use sys.set_int_max_str_digits() to increase the limit"
    )]
    IntTooLong(usize),
}

impl LoadError {
    /// The exception's class name.
    pub fn exception(&self) -> &'static str {
        match self {
            LoadError::Json(_) => "JSONDecodeError",
            LoadError::Decode(_) => "UnicodeDecodeError",
            LoadError::Recursion(_) => "RecursionError",
            LoadError::IntTooLong(_) => "ValueError",
        }
    }

    /// Whether it is a `ValueError` (`JSONDecodeError` and `UnicodeDecodeError` are too), what an
    /// `except ValueError` catches.
    pub fn is_value_error(&self) -> bool {
        !matches!(self, LoadError::Recursion(_))
    }
}

/// CPython's default `sys.get_int_max_str_digits()`.
pub const MAX_INT_DIGITS: usize = 4300;

/// How deep a document may nest. CPython's limit depends on the C stack left to the scanner (about
/// 8,000 levels from a shallow call on 3.12); this one is fixed, and low enough for a 2 MiB thread
/// stack.
pub const MAX_DEPTH: usize = 1000;

/// `json.loads(data)` of `bytes`.
pub fn loads(data: &[u8]) -> Result<PyJson, LoadError> {
    let text = decode(data)?;
    Scanner { s: &text }.document()
}

/// `json.loads(text)` of a `str`: a leading BOM is refused as Python refuses it.
pub fn loads_str(text: &str) -> Result<PyJson, LoadError> {
    if text.starts_with('\u{feff}') {
        return Err(LoadError::Json(
            "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_owned(),
        ));
    }
    let points: Vec<u32> = text.chars().map(u32::from).collect();
    Scanner { s: &points }.document()
}

// ---------- decoding ----------

/// `data.decode(json.detect_encoding(data), "surrogatepass")`, as code points.
pub fn decode(b: &[u8]) -> Result<Vec<u32>, LoadError> {
    let starts = |p: &[u8]| b.starts_with(p);
    // With a BOM Python decodes with "utf-32" or "utf-16", which take the BOM off and name the byte
    // order in their errors, counting positions from the BOM.
    if starts(&[0, 0, 0xfe, 0xff]) {
        return utf32(b, 4, true);
    }
    if starts(&[0xff, 0xfe, 0, 0]) {
        return utf32(b, 4, false);
    }
    if starts(&[0xfe, 0xff]) {
        return utf16(b, 2, true);
    }
    if starts(&[0xff, 0xfe]) {
        return utf16(b, 2, false);
    }
    if starts(&[0xef, 0xbb, 0xbf]) {
        return utf8(&b[3..]);
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] != 0 { utf16(b, 0, true) } else { utf32(b, 0, true) };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 { utf16(b, 0, false) } else { utf32(b, 0, false) };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return utf16(b, 0, true);
        }
        if b[1] == 0 {
            return utf16(b, 0, false);
        }
    }
    utf8(b)
}

/// A `UnicodeDecodeError`'s text, for the bytes `start..end` of `data`.
fn decode_error(codec: &str, data: &[u8], start: usize, end: usize, reason: &str) -> LoadError {
    LoadError::Decode(if end - start == 1 {
        format!("'{codec}' codec can't decode byte 0x{:02x} in position {start}: {reason}", data[start])
    } else {
        format!("'{codec}' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
    })
}

const fn cont(b: u8) -> bool {
    b & 0xc0 == 0x80
}

/// CPython's UTF-8 decoder (`Objects/stringlib/codecs.h`) with the `surrogatepass` handler: the
/// same verdicts and the same error ranges. After a BOM (`utf-8-sig`) positions count from the
/// byte after it, as Python's do.
fn utf8(d: &[u8]) -> Result<Vec<u32>, LoadError> {
    let mut out = Vec::with_capacity(d.len());
    let mut s = 0;
    let n = d.len();
    'scan: while s < n {
        let ch = d[s];
        if ch < 0x80 {
            out.push(u32::from(ch));
            s += 1;
            continue;
        }
        // 0: unexpected end, 1: invalid start, k: invalid continuation at byte k-1.
        let fail: u8 = 'check: {
            if ch < 0xc2 {
                break 'check 1;
            }
            if ch < 0xe0 {
                if n - s < 2 {
                    break 'check 0;
                }
                if !cont(d[s + 1]) {
                    break 'check 2;
                }
                out.push((u32::from(ch & 0x1f) << 6) | u32::from(d[s + 1] & 0x3f));
                s += 2;
                continue 'scan;
            }
            if ch < 0xf0 {
                let bad2 = |c2: u8| !cont(c2) || (if c2 < 0xa0 { ch == 0xe0 } else { ch == 0xed });
                if n - s < 3 {
                    if n - s < 2 {
                        break 'check 0;
                    }
                    break 'check if bad2(d[s + 1]) { 2 } else { 0 };
                }
                if bad2(d[s + 1]) {
                    break 'check 2;
                }
                if !cont(d[s + 2]) {
                    break 'check 3;
                }
                out.push(
                    (u32::from(ch & 0x0f) << 12)
                        | (u32::from(d[s + 1] & 0x3f) << 6)
                        | u32::from(d[s + 2] & 0x3f),
                );
                s += 3;
                continue 'scan;
            }
            if ch < 0xf5 {
                let bad2 = |c2: u8| !cont(c2) || (if c2 < 0x90 { ch == 0xf0 } else { ch == 0xf4 });
                if n - s < 4 {
                    if n - s < 2 {
                        break 'check 0;
                    }
                    if bad2(d[s + 1]) {
                        break 'check 2;
                    }
                    if n - s < 3 {
                        break 'check 0;
                    }
                    break 'check if cont(d[s + 2]) { 0 } else { 3 };
                }
                if bad2(d[s + 1]) {
                    break 'check 2;
                }
                if !cont(d[s + 2]) {
                    break 'check 3;
                }
                if !cont(d[s + 3]) {
                    break 'check 4;
                }
                out.push(
                    (u32::from(ch & 0x07) << 18)
                        | (u32::from(d[s + 1] & 0x3f) << 12)
                        | (u32::from(d[s + 2] & 0x3f) << 6)
                        | u32::from(d[s + 3] & 0x3f),
                );
                s += 4;
                continue 'scan;
            }
            1
        };
        // `surrogatepass`: three bytes that encode a surrogate are taken as it.
        if fail >= 2 && n - s >= 3 && d[s] & 0xf0 == 0xe0 && cont(d[s + 1]) && cont(d[s + 2]) {
            let p = (u32::from(d[s] & 0x0f) << 12)
                | (u32::from(d[s + 1] & 0x3f) << 6)
                | u32::from(d[s + 2] & 0x3f);
            if (0xd800..=0xdfff).contains(&p) {
                out.push(p);
                s += 3;
                continue 'scan;
            }
        }
        return Err(match fail {
            0 => decode_error("utf-8", d, s, n, "unexpected end of data"),
            1 => decode_error("utf-8", d, s, s + 1, "invalid start byte"),
            k => decode_error("utf-8", d, s, s + usize::from(k) - 1, "invalid continuation byte"),
        });
    }
    Ok(out)
}

/// UTF-16 with `surrogatepass` (pairs join, lone surrogates come through), from byte `from` of `d`
/// (after a BOM).
fn utf16(d: &[u8], from: usize, big: bool) -> Result<Vec<u32>, LoadError> {
    let codec = if big { "utf-16-be" } else { "utf-16-le" };
    let body = &d[from..];
    if body.len() % 2 == 1 {
        let at = d.len() - 1;
        return Err(decode_error(codec, d, at, at + 1, "truncated data"));
    }
    let units: Vec<u32> = body
        .chunks_exact(2)
        .map(|c| {
            u32::from(if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
        })
        .collect();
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

/// UTF-32 with `surrogatepass`, from byte `from` of `d` (after a BOM).
fn utf32(d: &[u8], from: usize, big: bool) -> Result<Vec<u32>, LoadError> {
    let codec = if big { "utf-32-be" } else { "utf-32-le" };
    let mut out = Vec::with_capacity(d.len() / 4);
    for (i, c) in d[from..].chunks(4).enumerate() {
        let at = from + i * 4;
        if c.len() != 4 {
            return Err(decode_error(codec, d, at, d.len(), "truncated data"));
        }
        let v = if big {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        if v > 0x10ffff {
            return Err(decode_error(codec, d, at, at + 4, "code point not in range(0x110000)"));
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

    fn document(&self) -> Result<PyJson, LoadError> {
        let start = self.skip_ws(0);
        let (value, end) = self.scan(start, 0)?;
        let end = self.skip_ws(end);
        if end != self.s.len() {
            return Err(self.error("Extra data", end));
        }
        Ok(value)
    }

    fn word(&self, i: usize, word: &str) -> bool {
        word.chars().enumerate().all(|(k, c)| self.at(i + k) == Some(u32::from(c)))
    }

    /// `scan_once` at `i`: the value and where it ends.
    fn scan(&self, i: usize, depth: usize) -> Result<(PyJson, usize), LoadError> {
        let Some(c) = self.at(i) else { return Err(self.error("Expecting value", i)) };
        match char::from_u32(c).unwrap_or('\0') {
            '"' => self.string(i + 1).map(|(s, end)| (PyJson::Str(s), end)),
            '{' if depth >= MAX_DEPTH => Err(LoadError::Recursion("object")),
            '[' if depth >= MAX_DEPTH => Err(LoadError::Recursion("array")),
            '{' => self.object(i + 1, depth + 1),
            '[' => self.array(i + 1, depth + 1),
            'n' if self.word(i, "null") => Ok((PyJson::Null, i + 4)),
            't' if self.word(i, "true") => Ok((PyJson::Bool(true), i + 4)),
            'f' if self.word(i, "false") => Ok((PyJson::Bool(false), i + 5)),
            'N' if self.word(i, "NaN") => Ok((PyJson::Float(f64::NAN), i + 3)),
            'I' if self.word(i, "Infinity") => Ok((PyJson::Float(f64::INFINITY), i + 8)),
            '-' if self.word(i, "-Infinity") => Ok((PyJson::Float(f64::NEG_INFINITY), i + 9)),
            _ => self.number(i),
        }
    }

    /// `_match_number_unicode`, its bounds checks included (a `.` or an `e` that is the last
    /// character ends the number before it).
    fn number(&self, start: usize) -> Result<(PyJson, usize), LoadError> {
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
        // Only ASCII digits, signs, `.` and `e` got here.
        let numstr: String = self.s[start..i].iter().filter_map(|&c| char::from_u32(c)).collect();
        let value = if is_float {
            PyJson::Float(numstr.parse::<f64>().unwrap_or(f64::NAN))
        } else {
            let digits = numstr.strip_prefix('-').unwrap_or(&numstr);
            if digits.len() > MAX_INT_DIGITS {
                return Err(LoadError::IntTooLong(digits.len()));
            }
            if digits == "0" { PyJson::Int("0".to_owned()) } else { PyJson::Int(numstr) }
        };
        Ok((value, i))
    }

    fn hex4(&self, from: usize) -> Option<u32> {
        let mut v = 0;
        for i in from..from + 4 {
            v = (v << 4) | char::from_u32(self.at(i)?)?.to_digit(16)?;
        }
        Some(v)
    }

    /// `scanstring_unicode` from just after the opening quote.
    fn string(&self, mut end: usize) -> Result<(PyStr, usize), LoadError> {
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
                return Ok((PyStr::from_points(&out), next));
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

    fn array(&self, start: usize, depth: usize) -> Result<(PyJson, usize), LoadError> {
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
        Ok((PyJson::List(items), i + 1))
    }

    fn object(&self, start: usize, depth: usize) -> Result<(PyJson, usize), LoadError> {
        let len = self.s.len();
        let mut pairs: Vec<(PyStr, PyJson)> = Vec::new();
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
        Ok((PyJson::Dict(pairs), i + 1))
    }
}
