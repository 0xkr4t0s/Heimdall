//! Python values as the skills lint sees them: what `tomllib`, `yaml.safe_load` and `json.loads`
//! return, with the `repr()` and `str()` its messages print, truthiness, `int()` on text and
//! `datetime.date.fromisoformat` (the C implementation of CPython 3.12).

use heimdall_adapter_sdk::pystr;
use heimdall_adapter_sdk::pyyaml::PyValue;
use heimdall_core::canonical::py_float_repr;

/// A Python value built by one of the three readers.
#[derive(Debug, Clone, PartialEq)]
pub enum PyVal {
    None,
    Bool(bool),
    /// Decimal digits with an optional `-`; Python's ints have no bound.
    Int(String),
    Float(f64),
    Str(String),
    /// `repr()` of a `date`, `datetime` or `time` (TOML and YAML dates).
    Repr(String),
    List(Vec<PyVal>),
    /// Insertion order; keys are values too (YAML can have `1:` as a key).
    Dict(Vec<(PyVal, PyVal)>),
}

impl PyVal {
    pub fn get(&self, key: &str) -> Option<&PyVal> {
        match self {
            PyVal::Dict(items) => {
                items.iter().find(|(k, _)| matches!(k, PyVal::Str(s) if s == key)).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            PyVal::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            PyVal::None => false,
            PyVal::Bool(b) => *b,
            PyVal::Int(digits) => digits.trim_start_matches('-').chars().any(|c| c != '0'),
            PyVal::Float(f) => *f != 0.0,
            PyVal::Str(s) => !s.is_empty(),
            PyVal::Repr(_) => true,
            PyVal::List(items) => !items.is_empty(),
            PyVal::Dict(items) => !items.is_empty(),
        }
    }

    /// Whether `value in some_frozenset` raises `TypeError` (lists and dicts are unhashable).
    pub fn unhashable(&self) -> bool {
        matches!(self, PyVal::List(_) | PyVal::Dict(_))
    }

    /// `repr(value)`.
    pub fn repr(&self) -> String {
        match self {
            PyVal::None => "None".to_owned(),
            PyVal::Bool(true) => "True".to_owned(),
            PyVal::Bool(false) => "False".to_owned(),
            PyVal::Int(digits) => digits.clone(),
            PyVal::Float(f) => float_repr(*f),
            PyVal::Str(s) => pystr::repr(s),
            PyVal::Repr(r) => r.clone(),
            PyVal::List(items) => {
                format!("[{}]", items.iter().map(PyVal::repr).collect::<Vec<_>>().join(", "))
            }
            PyVal::Dict(items) => format!(
                "{{{}}}",
                items
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.repr(), v.repr()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// `str(value)`: the text itself for a string, `repr` otherwise.
    pub fn str(&self) -> String {
        match self {
            PyVal::Str(s) => s.clone(),
            other => other.repr(),
        }
    }

    /// A key that is equal exactly when Python's `==` (and hash) make two set members one:
    /// `1`, `1.0` and `True` are the same member. NaN is never equal to another NaN.
    pub fn set_key(&self, nan_counter: &mut usize) -> String {
        match self {
            PyVal::None => "n".to_owned(),
            PyVal::Bool(b) => format!("#{}", u8::from(*b)),
            PyVal::Int(digits) => format!("#{}", normalise_int(digits)),
            PyVal::Float(f) if f.is_nan() => {
                *nan_counter += 1;
                format!("nan{nan_counter}")
            }
            PyVal::Float(f) if f.fract() == 0.0 && f.abs() < 1e300 => format!("#{f:.0}"),
            PyVal::Float(f) => format!("f{f}"),
            PyVal::Str(s) => format!("s{s}"),
            PyVal::Repr(r) => format!("r{r}"),
            PyVal::List(_) | PyVal::Dict(_) => format!("u{}", self.repr()),
        }
    }
}

fn normalise_int(digits: &str) -> String {
    let (neg, body) = digits.strip_prefix('-').map_or((false, digits), |b| (true, b));
    let body = body.trim_start_matches('0');
    match (neg, body.is_empty()) {
        (_, true) => "0".to_owned(),
        (true, false) => format!("-{body}"),
        (false, false) => body.to_owned(),
    }
}

/// `repr(float)`.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        "nan".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "inf".to_owned() } else { "-inf".to_owned() }
    } else {
        py_float_repr(f)
    }
}

// --- from the readers ---------------------------------------------------------------------------

/// What `yaml.safe_load` gave.
pub fn from_yaml(value: &PyValue) -> PyVal {
    match value {
        PyValue::None => PyVal::None,
        PyValue::Bool(b) => PyVal::Bool(*b),
        PyValue::Int(digits) => PyVal::Int(digits.clone()),
        PyValue::Float(f) => PyVal::Float(*f),
        PyValue::Str(s) => PyVal::Str(s.clone()),
        PyValue::Date(d) => PyVal::Repr(date_repr(d)),
        PyValue::DateTime(d) => PyVal::Repr(format!("datetime.datetime({d})")),
        PyValue::List(items) => PyVal::List(items.iter().map(from_yaml).collect()),
        PyValue::Dict(items) => {
            PyVal::Dict(items.iter().map(|(k, v)| (from_yaml(k), from_yaml(v))).collect())
        }
    }
}

/// `datetime.date(2026, 12, 18)` from `2026-12-18`.
fn date_repr(iso: &str) -> String {
    let parts: Vec<String> = iso
        .split('-')
        .map(|p| p.trim_start_matches('0').to_owned())
        .map(|p| if p.is_empty() { "0".to_owned() } else { p })
        .collect();
    format!("datetime.date({})", parts.join(", "))
}

/// What `tomllib.loads` gave.
pub fn from_toml(value: &toml::Value) -> PyVal {
    match value {
        toml::Value::String(s) => PyVal::Str(s.clone()),
        toml::Value::Integer(i) => PyVal::Int(i.to_string()),
        toml::Value::Float(f) => PyVal::Float(*f),
        toml::Value::Boolean(b) => PyVal::Bool(*b),
        toml::Value::Datetime(d) => PyVal::Repr(toml_datetime_repr(d)),
        toml::Value::Array(items) => PyVal::List(items.iter().map(from_toml).collect()),
        toml::Value::Table(t) => {
            PyVal::Dict(t.iter().map(|(k, v)| (PyVal::Str(k.clone()), from_toml(v))).collect())
        }
    }
}

fn toml_datetime_repr(d: &toml::value::Datetime) -> String {
    let date = d.date.map(|d| format!("{}, {}, {}", d.year, d.month, d.day));
    let time = d.time.map(|t| {
        let mut parts = vec![t.hour.to_string(), t.minute.to_string()];
        let (second, nano) = (t.second.unwrap_or(0), t.nanosecond.unwrap_or(0));
        if second != 0 || nano != 0 {
            parts.push(second.to_string());
        }
        if nano != 0 {
            parts.push((nano / 1000).to_string());
        }
        parts.join(", ")
    });
    let tz = d.offset.map(|o| {
        let minutes = match o {
            toml::value::Offset::Z => 0,
            toml::value::Offset::Custom { minutes } => i64::from(minutes),
        };
        if minutes == 0 {
            "tzinfo=datetime.timezone.utc".to_owned()
        } else if minutes > 0 {
            format!("tzinfo=datetime.timezone(datetime.timedelta(seconds={}))", minutes * 60)
        } else {
            format!("tzinfo=datetime.timezone(datetime.timedelta(days=-1, seconds={}))", 86400 + minutes * 60)
        }
    });
    match (date, time) {
        (Some(date), None) => format!("datetime.date({date})"),
        (None, Some(time)) => format!("datetime.time({time})"),
        (Some(date), Some(time)) => match tz {
            Some(tz) => format!("datetime.datetime({date}, {time}, {tz})"),
            None => format!("datetime.datetime({date}, {time})"),
        },
        (None, None) => "None".to_owned(),
    }
}

// --- json.loads -----------------------------------------------------------------------------------

/// `json.loads(text)` as the standard library reads it: `NaN`, `Infinity` and `-Infinity` are
/// numbers, integers have no bound, a repeated key keeps its first place and takes the last value.
/// The error is only "not JSON" with a position, not Python's wording.
pub fn json_loads(text: &str) -> Result<PyVal, String> {
    let mut p = Json { s: text.as_bytes(), i: 0 };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(format!("Extra data: char {}", p.i));
    }
    Ok(v)
}

struct Json<'a> {
    s: &'a [u8],
    i: usize,
}

impl Json<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what}: char {}", self.i))
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.s[self.i..].starts_with(lit.as_bytes()) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<PyVal, String> {
        if depth > 900 {
            return self.err("too deep");
        }
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let mut items: Vec<(PyVal, PyVal)> = Vec::new();
                self.ws();
                if self.eat("}") {
                    return Ok(PyVal::Dict(items));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return self.err("Expecting property name enclosed in double quotes");
                    }
                    let key = self.string()?;
                    self.ws();
                    if !self.eat(":") {
                        return self.err("Expecting ':' delimiter");
                    }
                    self.ws();
                    let v = self.value(depth + 1)?;
                    if let Some(slot) =
                        items.iter_mut().find(|(k, _)| matches!(k, PyVal::Str(s) if *s == key))
                    {
                        slot.1 = v;
                    } else {
                        items.push((PyVal::Str(key), v));
                    }
                    self.ws();
                    if self.eat("}") {
                        return Ok(PyVal::Dict(items));
                    }
                    if !self.eat(",") {
                        return self.err("Expecting ',' delimiter");
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.eat("]") {
                    return Ok(PyVal::List(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat("]") {
                        return Ok(PyVal::List(items));
                    }
                    if !self.eat(",") {
                        return self.err("Expecting ',' delimiter");
                    }
                }
            }
            Some(b'"') => Ok(PyVal::Str(self.string()?)),
            Some(_) if self.eat("null") => Ok(PyVal::None),
            Some(_) if self.eat("true") => Ok(PyVal::Bool(true)),
            Some(_) if self.eat("false") => Ok(PyVal::Bool(false)),
            Some(_) if self.eat("NaN") => Ok(PyVal::Float(f64::NAN)),
            Some(_) if self.eat("Infinity") => Ok(PyVal::Float(f64::INFINITY)),
            Some(_) if self.eat("-Infinity") => Ok(PyVal::Float(f64::NEG_INFINITY)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.err("Expecting value"),
        }
    }

    fn number(&mut self) -> Result<PyVal, String> {
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        match self.s.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.s.get(self.i), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => {
                self.i = start;
                return self.err("Expecting value");
            }
        }
        let mut float = false;
        if self.s.get(self.i) == Some(&b'.') && matches!(self.s.get(self.i + 1), Some(b'0'..=b'9')) {
            float = true;
            self.i += 1;
            while matches!(self.s.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let save = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if matches!(self.s.get(self.i), Some(b'0'..=b'9')) {
                float = true;
                while matches!(self.s.get(self.i), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            } else {
                self.i = save;
            }
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("0");
        if float {
            Ok(PyVal::Float(text.parse().unwrap_or(f64::NAN)))
        } else {
            Ok(PyVal::Int(normalise_int(text)))
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let Some(chunk) = self.s.get(self.i..self.i + 4) else { return self.err("Invalid \\uXXXX escape") };
        let text =
            std::str::from_utf8(chunk).map_err(|_| format!("Invalid \\uXXXX escape: char {}", self.i))?;
        let v =
            u32::from_str_radix(text, 16).map_err(|_| format!("Invalid \\uXXXX escape: char {}", self.i))?;
        self.i += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(&b) = self.s.get(self.i) else { return self.err("Unterminated string starting at") };
            match b {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("Unterminated string starting at");
                    };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let code =
                                if (0xd800..0xdc00).contains(&hi) && self.s[self.i..].starts_with(b"\\u") {
                                    let save = self.i;
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if (0xdc00..0xe000).contains(&lo) {
                                        0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                    } else {
                                        self.i = save;
                                        hi
                                    }
                                } else {
                                    hi
                                };
                            // A lone surrogate is a str Python can hold and Rust can't; it stands in.
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return self.err("Invalid \\escape"),
                    }
                }
                0..=0x1f => return self.err("Invalid control character at"),
                _ => {
                    let rest = std::str::from_utf8(&self.s[self.i..]).unwrap_or("");
                    let c = rest.chars().next().unwrap_or('\u{fffd}');
                    out.push(c);
                    self.i += c.len_utf8().max(1);
                }
            }
        }
    }
}

// --- int() and date.fromisoformat --------------------------------------------------------------

/// `int(text)` for a base-10 string: surrounding whitespace, a sign, Unicode digits and single
/// underscores between digits. `None` where Python raises `ValueError`.
pub fn py_int(text: &str) -> Option<i128> {
    let t = pystr::strip(text);
    let (neg, body) = match t.chars().next() {
        Some('-') => (true, &t[1..]),
        Some('+') => (false, &t[1..]),
        _ => (false, t),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let mut value: i128 = 0;
    for c in body.chars() {
        if c == '_' {
            continue;
        }
        let d = pystr::digit_value(c)?;
        value = value.checked_mul(10)?.checked_add(i128::from(d))?;
    }
    Some(if neg { -value } else { value })
}

/// Whether `datetime.date.fromisoformat(text)` accepts `text`, as CPython 3.12's C code reads it:
/// 7, 8 or 10 UTF-8 bytes, `YYYY-MM-DD`, `YYYYMMDD`, `YYYY-Www[-D]` or `YYYYWww[D]`, read from the
/// start without checking that nothing follows.
pub fn is_iso_date(text: &str) -> bool {
    let s = text.as_bytes();
    if !matches!(s.len(), 7 | 8 | 10) {
        return false;
    }
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let digits = |from: usize, n: usize| -> Option<i64> {
        let mut v = 0i64;
        for i in from..from + n {
            let b = at(i);
            if !b.is_ascii_digit() {
                return None;
            }
            v = v * 10 + i64::from(b - b'0');
        }
        Some(v)
    };
    let Some(year) = digits(0, 4) else { return false };
    let sep = at(4) == b'-';
    let mut p = 4 + usize::from(sep);
    if at(p) == b'W' {
        p += 1;
        let Some(week) = digits(p, 2) else { return false };
        p += 2;
        let day = if p < s.len() {
            if sep {
                if at(p) != b'-' {
                    return false;
                }
                p += 1;
            }
            let Some(d) = digits(p, 1) else { return false };
            d
        } else {
            1
        };
        return iso_week_date_ok(year, week, day);
    }
    let Some(month) = digits(p, 2) else { return false };
    p += 2;
    if sep {
        if at(p) != b'-' {
            return false;
        }
        p += 1;
    }
    let Some(day) = digits(p, 2) else { return false };
    ymd_ok(year, month, day)
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        _ => 28,
    }
}

fn ymd_ok(y: i64, m: i64, d: i64) -> bool {
    (1..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)
}

/// Days before year `y` (proleptic Gregorian), as CPython's `days_before_year`.
fn days_before_year(y: i64) -> i64 {
    let y = y - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
}

fn ymd_to_ord(y: i64, m: i64, d: i64) -> i64 {
    let before_month: i64 = (1..m).map(|mm| days_in_month(y, mm)).sum();
    days_before_year(y) + before_month + d
}

fn ord_to_year(ord: i64) -> i64 {
    // Good enough for ordinals near the 1–9999 range: find the year whose first day is <= ord.
    let mut y = (ord / 366).max(-1);
    while days_before_year(y + 1) < ord {
        y += 1;
    }
    y
}

fn iso_week_date_ok(year: i64, week: i64, day: i64) -> bool {
    if week <= 0 || week >= 53 {
        let mut out_of_range = true;
        if week == 53 {
            let first_weekday = (ymd_to_ord(year, 1, 1) + 6) % 7;
            if first_weekday == 3 || (first_weekday == 2 && is_leap(year)) {
                out_of_range = false;
            }
        }
        if out_of_range {
            return false;
        }
    }
    if !(1..=7).contains(&day) {
        return false;
    }
    // Monday of ISO week 1, then the offset; the date must be a valid `date`.
    let first = ymd_to_ord(year, 1, 1);
    let first_weekday = (first + 6) % 7;
    let mut week1_monday = first - first_weekday;
    if first_weekday > 3 {
        week1_monday += 7;
    }
    let ord = week1_monday + (week - 1) * 7 + day - 1;
    let y = ord_to_year(ord);
    (1..=9999).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates_read_as_cpython_reads_them() {
        for ok in [
            "2026-12-18",
            "20261218",
            "2026-W51",
            "2026W515",
            "2026-W51-5",
            "20261218ab",
            "2026W515ab",
            "2020-W53",
        ] {
            assert!(is_iso_date(ok), "{ok}");
        }
        for bad in [
            "18/12/2026",
            "2026-12-1x",
            "2026-12",
            "2026-12-18T10:00:00",
            "2026-02-30",
            "2026-W54",
            "2026-W00",
            "None",
            "2021-W53",
            "0000-01-01",
        ] {
            assert!(!is_iso_date(bad), "{bad}");
        }
    }

    #[test]
    fn json_numbers_keep_python_types() {
        assert_eq!(json_loads("[1, 1.0, 1e2, NaN]").map(|v| v.repr()), Ok("[1, 1.0, 100.0, nan]".to_owned()));
        assert_eq!(json_loads(r#"{"a": 1, "a": 2}"#).map(|v| v.repr()), Ok("{'a': 2}".to_owned()));
        assert!(json_loads("{nope").is_err());
    }

    #[test]
    fn int_reads_as_python() {
        assert_eq!(py_int(" 1_0 "), Some(10));
        assert_eq!(py_int("١٢"), Some(12));
        assert_eq!(py_int("1__0"), None);
        assert_eq!(py_int("x"), None);
    }
}
