//! JSON read as Python's `json.loads` reads it, for what pydantic then checks: object keys keep the
//! order they were sent in (a repeated key keeps its first place and takes the last value), and an
//! integer keeps every digit. `serde_json::Value` sorts keys and turns large integers into floats,
//! and pydantic's errors depend on both.

use serde_json::{Map, Number, Value};

/// A JSON value with its keys in order and its integers as written.
#[derive(Debug, Clone, PartialEq)]
pub enum OJson {
    Null,
    Bool(bool),
    /// The digits as sent, with a leading `-` if negative.
    Int(String),
    Float(f64),
    Str(String),
    Array(Vec<OJson>),
    Object(Vec<(String, OJson)>),
}

impl OJson {
    /// Parse `text`; `None` where it isn't one JSON value (with whitespace around it).
    pub fn parse(text: &str) -> Option<Self> {
        let mut p = Parser { s: text.as_bytes(), text, i: 0, depth: 0 };
        p.ws();
        let v = p.value()?;
        p.ws();
        (p.i == p.s.len()).then_some(v)
    }

    pub fn get(&self, key: &str) -> Option<&OJson> {
        match self {
            Self::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// As a `serde_json::Value` (keys sorted; integers beyond 64 bits become floats).
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Int(digits) => digits
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| digits.parse::<u64>().map(Value::from))
                .unwrap_or_else(|_| {
                    digits.parse::<f64>().ok().and_then(Number::from_f64).map_or(Value::Null, Value::Number)
                }),
            Self::Float(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
            Self::Str(s) => Value::String(s.clone()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(pairs) => {
                Value::Object(pairs.iter().map(|(k, v)| (k.clone(), v.to_value())).collect::<Map<_, _>>())
            }
        }
    }
}

const MAX_DEPTH: usize = 200;

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
    depth: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.s[self.i..].starts_with(lit.as_bytes()) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<OJson> {
        match *self.s.get(self.i)? {
            b'n' => self.eat("null").then_some(OJson::Null),
            b't' => self.eat("true").then_some(OJson::Bool(true)),
            b'f' => self.eat("false").then_some(OJson::Bool(false)),
            b'"' => self.string().map(OJson::Str),
            b'[' => self.array(),
            b'{' => self.object(),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<()> {
        self.depth += 1;
        (self.depth <= MAX_DEPTH).then_some(())
    }

    fn array(&mut self) -> Option<OJson> {
        self.nested()?;
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.eat("]") {
            self.depth -= 1;
            return Some(OJson::Array(items));
        }
        loop {
            self.ws();
            items.push(self.value()?);
            self.ws();
            if self.eat("]") {
                break;
            }
            if !self.eat(",") {
                return None;
            }
        }
        self.depth -= 1;
        Some(OJson::Array(items))
    }

    fn object(&mut self) -> Option<OJson> {
        self.nested()?;
        self.i += 1;
        let mut pairs: Vec<(String, OJson)> = Vec::new();
        self.ws();
        if self.eat("}") {
            self.depth -= 1;
            return Some(OJson::Object(pairs));
        }
        loop {
            self.ws();
            if self.s.get(self.i) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.ws();
            if !self.eat(":") {
                return None;
            }
            self.ws();
            let value = self.value()?;
            match pairs.iter_mut().find(|(k, _)| *k == key) {
                Some(pair) => pair.1 = value,
                None => pairs.push((key, value)),
            }
            self.ws();
            if self.eat("}") {
                break;
            }
            if !self.eat(",") {
                return None;
            }
        }
        self.depth -= 1;
        Some(OJson::Object(pairs))
    }

    fn number(&mut self) -> Option<OJson> {
        let start = self.i;
        self.eat("-");
        let digits_start = self.i;
        while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
            self.i += 1;
        }
        let int_digits = &self.s[digits_start..self.i];
        if int_digits.is_empty() || (int_digits.len() > 1 && int_digits[0] == b'0') {
            return None;
        }
        let mut is_float = false;
        if self.s.get(self.i) == Some(&b'.') {
            is_float = true;
            self.i += 1;
            let frac = self.i;
            while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == frac {
                return None;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            is_float = true;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            let exp = self.i;
            while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == exp {
                return None;
            }
        }
        let token = &self.text[start..self.i];
        if is_float {
            token.parse::<f64>().ok().map(OJson::Float)
        } else {
            Some(OJson::Int(token.to_owned()))
        }
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.i..];
            let stop = rest.find(['"', '\\']).unwrap_or(rest.len());
            let chunk = &rest[..stop];
            if chunk.chars().any(|c| (c as u32) < 0x20) {
                return None;
            }
            out.push_str(chunk);
            self.i += stop;
            match self.s.get(self.i)? {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                _ => {
                    self.i += 1;
                    let c = *self.s.get(self.i)?;
                    self.i += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xD800..0xDC00).contains(&first) && self.s[self.i..].starts_with(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let second = self.hex4()?;
                                if (0xDC00..0xE000).contains(&second) {
                                    let code = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                                    out.push(char::from_u32(code)?);
                                    continue;
                                }
                                self.i = save;
                            }
                            // A lone surrogate: Python keeps it; Rust text can't, so it becomes U+FFFD.
                            out.push(char::from_u32(first).unwrap_or('\u{fffd}'));
                        }
                        _ => return None,
                    }
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let hex = self.text.get(self.i..self.i + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(hex, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_keep_their_order_and_a_repeat_its_first_place() {
        let v = OJson::parse(r#"{"b": 1, "a": 2, "b": 3}"#);
        assert_eq!(
            v,
            Some(OJson::Object(vec![
                ("b".to_owned(), OJson::Int("3".to_owned())),
                ("a".to_owned(), OJson::Int("2".to_owned()))
            ]))
        );
    }

    #[test]
    fn integers_keep_every_digit() {
        assert_eq!(
            OJson::parse("123456789012345678901234567890"),
            Some(OJson::Int("123456789012345678901234567890".to_owned()))
        );
        assert_eq!(OJson::parse("1e3"), Some(OJson::Float(1000.0)));
        assert_eq!(OJson::parse("01"), None);
        assert_eq!(OJson::parse(r#""\ud83d\ude42""#), Some(OJson::Str("🙂".to_owned())));
    }
}
