//! `json.loads(text)` of a `str` as CPython 3.12 runs it: a copy of the scanner of
//! `heimdall-adapter-media-keyframes`'s `pyjson.rs` (adapter crates can't share code but through
//! the SDK), for ffprobe's answer and the engine's lines, which the reference reads as text. A
//! leading BOM is refused as `json.loads` refuses it in a `str`; a repeated key keeps its first
//! place and its last value; `NaN`, `Infinity` and `-Infinity` are numbers; an int of more than
//! 4,300 digits is a `ValueError`, as in CPython (the fix the review made to
//! `heimdall-adapter-ti-rdap`'s copy).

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

    /// Python's truth value.
    pub fn truthy(&self) -> bool {
        match self {
            PyJson::Null => false,
            PyJson::Bool(b) => *b,
            PyJson::Int(digits) => digits.trim_start_matches('-').bytes().any(|b| b != b'0'),
            PyJson::Float(f) => *f != 0.0,
            PyJson::Str(s) => !s.is_empty(),
            PyJson::List(items) => !items.is_empty(),
            PyJson::Object(pairs) => !pairs.is_empty(),
        }
    }
}

/// Code points as a Rust string; a lone surrogate becomes U+FFFD.
pub fn text(points: &[u32]) -> String {
    points.iter().map(|&p| char::from_u32(p).unwrap_or('\u{fffd}')).collect()
}

/// `json.loads(text)`, or the text of the `JSONDecodeError` it raises.
pub fn loads_str(text: &str) -> Result<PyJson, String> {
    if text.starts_with('\u{feff}') {
        return Err("Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_owned());
    }
    let doc: Vec<u32> = text.chars().map(u32::from).collect();
    Parser { s: &doc }.document()
}

// ---------- scanning ----------

struct Parser<'a> {
    s: &'a [u32],
}

/// `sys.get_int_max_str_digits()`: `int()` of a longer decimal raises `ValueError`.
const MAX_INT_DIGITS: usize = 4300;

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
    /// A `ValueError` that isn't a `JSONDecodeError` (an int past CPython's 4,300 digits).
    Value(String),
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
            Fail::Value(msg) => msg,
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
            let digits = text.trim_start_matches('-').len();
            if digits > MAX_INT_DIGITS {
                return Err(Fail::Value(format!(
                    "Exceeds the limit ({MAX_INT_DIGITS} digits) for integer string conversion: value has \
                     {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
                )));
            }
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
        assert_eq!(loads_str("<html>").unwrap_err(), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(loads_str("[1 2]").unwrap_err(), "Expecting ',' delimiter: line 1 column 4 (char 3)");
        assert_eq!(loads_str("{} x").unwrap_err(), "Extra data: line 1 column 4 (char 3)");
        assert!(loads_str("\u{feff}{}").is_err());
        assert_eq!(loads_str("-0"), Ok(PyJson::Int("0".to_owned())));
        assert!(!loads_str("-0").unwrap().truthy());
        assert!(loads_str("NaN").unwrap().truthy());
        assert_eq!(loads_str(r#"{"a": 1, "a": []}"#).unwrap().get("a"), Some(&PyJson::List(vec![])));
    }
}
