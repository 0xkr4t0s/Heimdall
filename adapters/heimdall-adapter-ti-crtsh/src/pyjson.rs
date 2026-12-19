//! `json.loads(raw)` of `bytes` as CPython 3.12 runs it, down to the text of its errors, because the
//! reference puts that text in the run's error ("crt.sh did not answer with JSON: Expecting value:
//! line 1 column 1 (char 0)").
//!
//! The bytes are decoded as `json.detect_encoding` picks (UTF-8 unless a BOM or zero bytes say
//! otherwise) with `surrogatepass`, then scanned as `_json.c` scans a `str`: positions count code
//! points, a repeated key keeps its first place and its last value, and `NaN`, `Infinity` and
//! `-Infinity` are numbers. Text is held as code points so that a lone surrogate, which Python reads,
//! survives until it is turned into a Rust `String` (as U+FFFD).

/// A value as `json.loads` makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum PyJson {
    Null,
    Bool(bool),
    /// An `int`: its decimal digits with an optional leading `-`.
    Int(String),
    Float(f64),
    Str(Vec<u32>),
    List(Vec<PyJson>),
    Object(Vec<(Vec<u32>, PyJson)>),
}

impl PyJson {
    /// `dict.get(key)` on an object.
    pub fn get(&self, key: &str) -> Option<&PyJson> {
        let PyJson::Object(pairs) = self else { return None };
        let key: Vec<u32> = key.chars().map(u32::from).collect();
        pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }
}

/// Code points as a Rust string; a lone surrogate becomes U+FFFD.
pub fn text(points: &[u32]) -> String {
    points.iter().map(|&p| char::from_u32(p).unwrap_or('\u{fffd}')).collect()
}

/// `json.loads(data)`, or the text of the `JSONDecodeError` or `UnicodeDecodeError` it raises.
pub fn loads(data: &[u8]) -> Result<PyJson, String> {
    let doc = decode(data)?;
    Parser { s: &doc }.document()
}

// ---------- decoding ----------

fn decode(b: &[u8]) -> Result<Vec<u32>, String> {
    let starts = |p: &[u8]| b.starts_with(p);
    if starts(&[0, 0, 0xfe, 0xff]) || starts(&[0xff, 0xfe, 0, 0]) {
        return utf32(&b[4..], starts(&[0, 0, 0xfe, 0xff]), "utf-32", 4);
    }
    if starts(&[0xfe, 0xff]) || starts(&[0xff, 0xfe]) {
        let big = starts(&[0xfe, 0xff]);
        return utf16(&b[2..], big, if big { "utf-16-be" } else { "utf-16-le" }, 2);
    }
    if starts(&[0xef, 0xbb, 0xbf]) {
        return utf8(&b[3..]);
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] != 0 { utf16(b, true, "utf-16-be", 0) } else { utf32(b, true, "utf-32-be", 0) };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 {
                utf16(b, false, "utf-16-le", 0)
            } else {
                utf32(b, false, "utf-32-le", 0)
            };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return utf16(b, true, "utf-16-be", 0);
        }
        if b[1] == 0 {
            return utf16(b, false, "utf-16-le", 0);
        }
    }
    utf8(b)
}

/// A `UnicodeDecodeError`'s text.
fn decode_error(codec: &str, data: &[u8], start: usize, end: usize, reason: &str) -> String {
    if end - start == 1 {
        format!("'{codec}' codec can't decode byte 0x{:02x} in position {start}: {reason}", data[start])
    } else {
        format!("'{codec}' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
    }
}

const fn cont(b: u8) -> bool {
    b & 0xc0 == 0x80
}

/// CPython's UTF-8 decoder (`Objects/stringlib/codecs.h`) with the `surrogatepass` handler: the
/// same verdicts and the same error ranges.
fn utf8(d: &[u8]) -> Result<Vec<u32>, String> {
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

/// UTF-16 with `surrogatepass` (lone surrogates come through). `offset` is where `d` starts in the
/// bytes the codec saw, for the error's position.
fn utf16(d: &[u8], big: bool, codec: &str, offset: usize) -> Result<Vec<u32>, String> {
    let units: Vec<u16> = d
        .chunks_exact(2)
        .map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
        .collect();
    if d.len() % 2 == 1 {
        let at = d.len() - 1;
        return Err(format!(
            "'{codec}' codec can't decode byte 0x{:02x} in position {}: truncated data",
            d[at],
            at + offset
        ));
    }
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = u32::from(units[i]);
        if (0xd800..0xdc00).contains(&u) && i + 1 < units.len() && (0xdc00..0xe000).contains(&units[i + 1]) {
            out.push(0x10000 + ((u - 0xd800) << 10) + (u32::from(units[i + 1]) - 0xdc00));
            i += 2;
        } else {
            out.push(u);
            i += 1;
        }
    }
    Ok(out)
}

fn utf32(d: &[u8], big: bool, codec: &str, offset: usize) -> Result<Vec<u32>, String> {
    let mut out = Vec::with_capacity(d.len() / 4);
    for (i, c) in d.chunks(4).enumerate() {
        let at = i * 4 + offset;
        if c.len() != 4 {
            return Err(format!(
                "'{codec}' codec can't decode bytes in position {at}-{}: truncated data",
                at + c.len() - 1
            ));
        }
        let v = if big {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        if v > 0x10ffff {
            return Err(format!(
                "'{codec}' codec can't decode bytes in position {at}-{}: code point not in range",
                at + 3
            ));
        }
        out.push(v);
    }
    Ok(out)
}

// ---------- scanning ----------

struct Parser<'a> {
    s: &'a [u32],
}

const fn is_ws(c: u32) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0a | 0x0d)
}

const fn is_digit(c: u32) -> bool {
    matches!(c, 0x30..=0x39)
}

/// Why a scan failed: a `JSONDecodeError` (message and position), or `StopIteration(idx)`, which
/// `raw_decode` turns into "Expecting value" at `idx`.
enum Fail {
    At(&'static str, usize),
    Stop(usize),
}

type Scan<T> = Result<(T, usize), Fail>;

impl Parser<'_> {
    fn at(&self, i: usize) -> u32 {
        self.s.get(i).copied().unwrap_or(0)
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while i < self.s.len() && is_ws(self.s[i]) {
            i += 1;
        }
        i
    }

    /// The text of `JSONDecodeError(msg, doc, pos)`.
    fn error(&self, msg: &str, pos: usize) -> String {
        let before = &self.s[..pos.min(self.s.len())];
        let line = before.iter().filter(|&&c| c == 0x0a).count() + 1;
        let col = match before.iter().rposition(|&c| c == 0x0a) {
            Some(nl) => pos - nl,
            None => pos + 1,
        };
        format!("{msg}: line {line} column {col} (char {pos})")
    }

    fn document(self) -> Result<PyJson, String> {
        let start = self.skip_ws(0);
        let (value, end) = self.value(start).map_err(|f| match f {
            Fail::At(msg, pos) => self.error(msg, pos),
            Fail::Stop(pos) => self.error("Expecting value", pos),
        })?;
        let end = self.skip_ws(end);
        if end != self.s.len() {
            return Err(self.error("Extra data", end));
        }
        Ok(value)
    }

    fn matches(&self, i: usize, word: &str) -> bool {
        word.chars().enumerate().all(|(k, c)| self.s.get(i + k) == Some(&u32::from(c)))
    }

    fn value(&self, idx: usize) -> Scan<PyJson> {
        if idx >= self.s.len() {
            return Err(Fail::Stop(idx));
        }
        match self.s[idx] {
            0x22 => self.string(idx + 1).map(|(s, e)| (PyJson::Str(s), e)),
            0x7b => self.object(idx + 1),
            0x5b => self.list(idx + 1),
            0x6e if self.matches(idx, "null") => Ok((PyJson::Null, idx + 4)),
            0x74 if self.matches(idx, "true") => Ok((PyJson::Bool(true), idx + 4)),
            0x66 if self.matches(idx, "false") => Ok((PyJson::Bool(false), idx + 5)),
            0x4e if self.matches(idx, "NaN") => Ok((PyJson::Float(f64::NAN), idx + 3)),
            0x49 if self.matches(idx, "Infinity") => Ok((PyJson::Float(f64::INFINITY), idx + 8)),
            0x2d if self.matches(idx, "-Infinity") => Ok((PyJson::Float(f64::NEG_INFINITY), idx + 9)),
            _ => self.number(idx),
        }
    }

    /// `_match_number_unicode`, its bounds checks included (a `.` or an `e` that is the last
    /// character ends the number before it).
    fn number(&self, start: usize) -> Scan<PyJson> {
        let len = self.s.len();
        let last = len - 1; // `value` saw a character at `start`
        let mut idx = start;
        if self.at(idx) == 0x2d {
            idx += 1;
            if idx > last {
                return Err(Fail::Stop(start));
            }
        }
        match self.at(idx) {
            0x31..=0x39 => {
                idx += 1;
                while idx <= last && is_digit(self.s[idx]) {
                    idx += 1;
                }
            }
            0x30 => idx += 1,
            _ => return Err(Fail::Stop(start)),
        }
        let mut is_float = false;
        if idx < last && self.s[idx] == 0x2e && is_digit(self.s[idx + 1]) {
            is_float = true;
            idx += 2;
            while idx <= last && is_digit(self.s[idx]) {
                idx += 1;
            }
        }
        if idx < last && matches!(self.s[idx], 0x65 | 0x45) {
            let e_start = idx;
            idx += 1;
            if idx < last && matches!(self.s[idx], 0x2d | 0x2b) {
                idx += 1;
            }
            while idx <= last && is_digit(self.s[idx]) {
                idx += 1;
            }
            if is_digit(self.s[idx - 1]) {
                is_float = true;
            } else {
                idx = e_start;
            }
        }
        let text: String = self.s[start..idx].iter().filter_map(|&c| char::from_u32(c)).collect();
        let value = if is_float {
            PyJson::Float(text.parse::<f64>().unwrap_or(f64::NAN))
        } else if text == "-0" {
            PyJson::Int("0".to_owned())
        } else {
            PyJson::Int(text)
        };
        Ok((value, idx))
    }

    fn hex4(&self, from: usize, err_at: usize) -> Result<u32, Fail> {
        let mut c = 0;
        for i in from..from + 4 {
            let d = char::from_u32(self.at(i))
                .and_then(|ch| ch.to_digit(16))
                .ok_or(Fail::At("Invalid \\uXXXX escape", err_at))?;
            c = (c << 4) | d;
        }
        Ok(c)
    }

    /// `scanstring_unicode`: `end` is the index after the opening quote.
    fn string(&self, mut end: usize) -> Scan<Vec<u32>> {
        let begin = end - 1;
        let len = self.s.len();
        let mut out = Vec::new();
        loop {
            let mut next = end;
            let mut c = 0;
            while next < len {
                c = self.s[next];
                if c == 0x22 || c == 0x5c {
                    break;
                }
                if c <= 0x1f {
                    return Err(Fail::At("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len || (c != 0x22 && c != 0x5c) {
                return Err(Fail::At("Unterminated string starting at", begin));
            }
            out.extend_from_slice(&self.s[end..next]);
            next += 1;
            if c == 0x22 {
                return Ok((out, next));
            }
            if next == len {
                return Err(Fail::At("Unterminated string starting at", begin));
            }
            let e = self.s[next];
            if e == 0x75 {
                next += 1;
                end = next + 4;
                if end >= len {
                    return Err(Fail::At("Invalid \\uXXXX escape", next - 1));
                }
                let mut ch = self.hex4(next, end - 5)?;
                next = end;
                if (0xd800..0xdc00).contains(&ch)
                    && end + 6 < len
                    && self.s[next] == 0x5c
                    && self.s[next + 1] == 0x75
                {
                    end += 6;
                    let c2 = self.hex4(next + 2, end - 5)?;
                    if (0xdc00..0xe000).contains(&c2) {
                        ch = 0x10000 + ((ch - 0xd800) << 10) + (c2 - 0xdc00);
                    } else {
                        end -= 6;
                    }
                }
                out.push(ch);
            } else {
                end = next + 1;
                let ch = match e {
                    0x22 | 0x5c | 0x2f => e,
                    0x62 => 0x08,
                    0x66 => 0x0c,
                    0x6e => 0x0a,
                    0x72 => 0x0d,
                    0x74 => 0x09,
                    _ => return Err(Fail::At("Invalid \\escape", end - 2)),
                };
                out.push(ch);
            }
        }
    }

    fn list(&self, idx: usize) -> Scan<PyJson> {
        let mut items = Vec::new();
        let mut idx = self.skip_ws(idx);
        if idx < self.s.len() && self.s[idx] == 0x5d {
            return Ok((PyJson::List(items), idx + 1));
        }
        loop {
            let (value, next) = self.value(idx)?;
            items.push(value);
            idx = self.skip_ws(next);
            if idx < self.s.len() && self.s[idx] == 0x5d {
                return Ok((PyJson::List(items), idx + 1));
            }
            if idx >= self.s.len() || self.s[idx] != 0x2c {
                return Err(Fail::At("Expecting ',' delimiter", idx));
            }
            idx = self.skip_ws(idx + 1);
        }
    }

    fn object(&self, idx: usize) -> Scan<PyJson> {
        let mut pairs: Vec<(Vec<u32>, PyJson)> = Vec::new();
        let mut idx = self.skip_ws(idx);
        if idx < self.s.len() && self.s[idx] == 0x7d {
            return Ok((PyJson::Object(pairs), idx + 1));
        }
        loop {
            if idx >= self.s.len() || self.s[idx] != 0x22 {
                return Err(Fail::At("Expecting property name enclosed in double quotes", idx));
            }
            let (key, next) = self.string(idx + 1)?;
            idx = self.skip_ws(next);
            if idx >= self.s.len() || self.s[idx] != 0x3a {
                return Err(Fail::At("Expecting ':' delimiter", idx));
            }
            idx = self.skip_ws(idx + 1);
            let (value, next) = self.value(idx)?;
            match pairs.iter_mut().find(|(k, _)| *k == key) {
                Some(pair) => pair.1 = value,
                None => pairs.push((key, value)),
            }
            idx = self.skip_ws(next);
            if idx < self.s.len() && self.s[idx] == 0x7d {
                return Ok((PyJson::Object(pairs), idx + 1));
            }
            if idx >= self.s.len() || self.s[idx] != 0x2c {
                return Err(Fail::At("Expecting ',' delimiter", idx));
            }
            idx = self.skip_ws(idx + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_pythons() {
        assert_eq!(loads(b"<html>").unwrap_err(), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(loads(b"\n\n <p>").unwrap_err(), "Expecting value: line 3 column 2 (char 3)");
        assert_eq!(loads(b"[1,]").unwrap_err(), "Expecting value: line 1 column 4 (char 3)");
        assert_eq!(loads(b"[1 2]").unwrap_err(), "Expecting ',' delimiter: line 1 column 4 (char 3)");
        assert_eq!(loads(b"{} x").unwrap_err(), "Extra data: line 1 column 4 (char 3)");
        assert_eq!(loads(b"\"ab").unwrap_err(), "Unterminated string starting at: line 1 column 1 (char 0)");
        assert_eq!(
            loads(b"\xff[]").unwrap_err(),
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        assert_eq!(
            loads(b"[\"\xe2\x82\"]").unwrap_err(),
            "'utf-8' codec can't decode bytes in position 2-3: invalid continuation byte"
        );
        assert_eq!(loads(b"\"\xed\xa0\x80\""), Ok(PyJson::Str(vec![0xd800])));
        assert_eq!(loads(b"-0"), Ok(PyJson::Int("0".to_owned())));
        assert_eq!(loads(b"1.e5"), Err("Extra data: line 1 column 2 (char 1)".to_owned()));
    }
}
