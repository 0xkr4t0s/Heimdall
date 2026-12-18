//! Request parameters read and checked the way the Python API's framework (FastAPI, Starlette and
//! pydantic) reads and checks them, with the same error locations and messages, so a client sees the
//! same 422 from either backend.
//!
//! A handler takes [`QueryParams`], [`PathParams`] and the request headers, reads each parameter
//! through one [`Validator`] in the order FastAPI checks them (path, query, header, then body), and
//! calls [`Validator::finish`]: every error is reported at once in one 422 problem. Values read from
//! a validator that has errors are placeholders and must not be used, which `finish()?` ensures.
//!
//! ```ignore
//! let mut v = Validator::new();
//! let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
//! let cursor = v.opt_string(query.param("cursor"), StrRule::any());
//! v.finish()?;
//! ```

use std::cmp::Ordering::{self, Equal, Greater, Less};
use std::collections::HashMap;
use std::convert::Infallible;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use heimdall_core::canonical::py_float_repr;

use crate::problem::{FieldError, LocPart, Problem};

pub const FIELD_REQUIRED: &str = "Field required";
pub const INT_PARSING: &str = "Input should be a valid integer, unable to parse string as an integer";
pub const FLOAT_PARSING: &str = "Input should be a valid number, unable to parse string as a number";
pub const BOOL_PARSING: &str = "Input should be a valid boolean, unable to interpret input";

// --- where a parameter comes from -----------------------------------------------------------------

/// The query string as Starlette reads it: `&`-separated pairs, `+` as a space, percent escapes
/// decoded as UTF-8 with bad sequences replaced, blank values kept. The raw bytes are read as
/// Latin-1, as Starlette does, so a byte that wasn't escaped becomes the character of that code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryParams {
    pairs: Vec<(String, String)>,
}

impl QueryParams {
    pub fn parse(raw: &[u8]) -> Self {
        let text: String = raw.iter().map(|&b| char::from(b)).collect();
        Self { pairs: parse_qsl(&text) }
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }

    /// The last value of `name`, as a scalar parameter reads it.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in order, as a list parameter reads them.
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn param<'a>(&'a self, name: &'a str) -> Param<'a> {
        Param { source: "query", name, raw: self.get(name) }
    }

    pub fn params<'a>(&'a self, name: &'a str) -> ListParam<'a> {
        ListParam { source: "query", name, raw: self.get_all(name) }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for QueryParams {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self::parse(parts.uri.query().unwrap_or("").as_bytes()))
    }
}

/// `urllib.parse.parse_qsl(text, keep_blank_values=True)`.
pub fn parse_qsl(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|piece| !piece.is_empty())
        .map(|piece| {
            let (name, value) = piece.split_once('=').unwrap_or((piece, ""));
            (unquote_plus(name), unquote_plus(value))
        })
        .collect()
}

/// `urllib.parse.unquote(text.replace("+", " "))`.
fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}

/// `urllib.parse.unquote(text)`, as the Python server also decodes a request path before routing:
/// only runs of ASCII are unescaped, each decoded as UTF-8 with bad sequences replaced by U+FFFD;
/// other characters pass through.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut ascii = String::new();
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii.push(ch);
        } else {
            out.push_str(&unquote_ascii(&ascii));
            ascii.clear();
            out.push(ch);
        }
    }
    out.push_str(&unquote_ascii(&ascii));
    out
}

fn unquote_ascii(run: &str) -> String {
    let bytes = run.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            raw.push(h << 4 | l);
            i += 3;
        } else {
            raw.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|d| d as u8)
}

/// The path parameters of the matched route, percent-decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathParams(HashMap<String, String>);

impl PathParams {
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        Self(pairs.into_iter().collect())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn param<'a>(&'a self, name: &'a str) -> Param<'a> {
        Param { source: "path", name, raw: self.get(name) }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for PathParams {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let raw =
            RawPathParams::from_request_parts(parts, state).await.map_err(|_| crate::problem::not_found())?;
        Ok(Self(raw.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()))
    }
}

/// A header parameter: the first value of `name`, read as Latin-1, as Starlette reads headers. The
/// error location names the header as the route spells it (`Last-Event-ID`).
pub fn header_param<'a>(headers: &'a HeaderMap, name: &'a str, buf: &'a mut Option<String>) -> Param<'a> {
    *buf = headers.get(name).map(|v| v.as_bytes().iter().map(|&b| char::from(b)).collect());
    Param { source: "header", name, raw: buf.as_deref() }
}

/// One parameter value, or its absence, and where it comes from.
#[derive(Debug, Clone, Copy)]
pub struct Param<'a> {
    pub source: &'static str,
    pub name: &'a str,
    pub raw: Option<&'a str>,
}

impl Param<'_> {
    fn loc(&self) -> Vec<LocPart> {
        vec![LocPart::from(self.source), LocPart::from(self.name)]
    }
}

/// A repeated query parameter.
#[derive(Debug, Clone)]
pub struct ListParam<'a> {
    pub source: &'static str,
    pub name: &'a str,
    pub raw: Vec<&'a str>,
}

// --- scalars as pydantic reads them from text -----------------------------------------------------

/// An integer read from text. Python's integers have no size limit; one outside `i64` is kept only as
/// its sign, which is enough to fail any bound the way Python fails it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyInt {
    Fits(i64),
    TooLarge,
    TooSmall,
}

/// pydantic's integer from a string (lax mode), as pydantic-core 2.46 reads it (`str_as_int`): a JSON
/// integer as it is, else the string cleaned (surrounding whitespace, a leading `+`, leading zeros, a
/// fraction of zeros like `5.0`, single underscores between digits) and read as a JSON integer
/// again.
pub fn parse_int(text: &str) -> Option<PyInt> {
    json_int(text).or_else(|| json_int(&clean_int_str(text)?))
}

/// `-?(0|[1-9][0-9]*)` and nothing else, as jiter reads an integer.
fn json_int(s: &str) -> Option<PyInt> {
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let b = digits.as_bytes();
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) || (b[0] == b'0' && b.len() > 1) {
        return None;
    }
    Some(match s.parse::<i64>() {
        Ok(v) => PyInt::Fits(v),
        Err(_) if negative => PyInt::TooSmall,
        Err(_) => PyInt::TooLarge,
    })
}

/// pydantic-core's `clean_int_str`; `None` when cleaning changes nothing or the string can't be an
/// integer.
fn clean_int_str(text: &str) -> Option<String> {
    let len_before = text.len();
    let mut s = text.trim();
    if let Some(suffix) = s.strip_prefix('+') {
        if suffix.starts_with('-') {
            return None;
        }
        s = suffix;
    }
    let mut negative = false;
    if let Some(suffix) = s.strip_prefix('-') {
        if suffix.starts_with('-') || suffix.starts_with('+') {
            return None;
        }
        negative = true;
        s = suffix;
    }
    s = strip_leading_zeros(s)?;
    if let Some(i) = s.find('.') {
        let decimals = &s[i + 1..];
        if !decimals.is_empty() && decimals.chars().all(|c| c == '0') {
            s = &s[..i];
        }
    }
    let sign = if negative { "-" } else { "" };
    if let Some(stripped) = strip_underscores(s) {
        return Some(format!("{sign}{stripped}"));
    }
    if len_before == s.len() {
        return None;
    }
    Some(format!("{sign}{s}"))
}

/// pydantic-core's `strip_leading_zeros`: one zero is kept for `000` and `00.0`, underscores among
/// the zeros go too.
fn strip_leading_zeros(s: &str) -> Option<&str> {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, '0')) => {}
        Some((_, c)) if c.is_ascii_digit() || c == '-' => return Some(s),
        _ => return None,
    }
    for (i, c) in chars {
        match c {
            '0' | '_' => {}
            '1'..='9' | '-' => return Some(&s[i..]),
            '.' => return Some(&s[i - 1..]),
            _ => return None,
        }
    }
    Some(&s[s.len() - 1..])
}

/// pydantic-core's `strip_underscores`: `None` without underscores, or with one at either end, or
/// two in a row.
fn strip_underscores(s: &str) -> Option<String> {
    if s.starts_with('_') || s.ends_with('_') || !s.contains('_') || s.contains("__") {
        return None;
    }
    Some(s.replace('_', ""))
}

/// pydantic's float from a string (lax mode), as pydantic-core 2.46 reads it (`str_as_float`):
/// Rust's float syntax after trimming whitespace (`1.`, `.5`, `1e3`, `inf`, `nan`), else the
/// untrimmed string without its underscores.
pub fn parse_float(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().or_else(|| strip_underscores(text)?.parse::<f64>().ok())
}

/// pydantic's boolean from a string: the words it knows, in any case, and nothing else.
pub fn parse_bool(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        _ => None,
    }
}

// --- rules ----------------------------------------------------------------------------------------

/// A number in a bound, written in messages as pydantic writes it (`1`, `0.5`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn as_f64(self) -> f64 {
        match self {
            Self::Int(v) => v as f64,
            Self::Float(v) => v,
        }
    }

    fn text(self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Float(v) => py_float_repr(v),
        }
    }
}

impl From<i64> for Num {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for Num {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}

/// `ge`, `gt`, `le` and `lt` of `Query(...)` or `Field(...)`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bounds {
    pub ge: Option<Num>,
    pub gt: Option<Num>,
    pub le: Option<Num>,
    pub lt: Option<Num>,
}

impl Bounds {
    /// The message for `value`, if it is out of bounds. pydantic checks `le`, `lt`, `ge`, then `gt`
    /// and reports the first that fails.
    fn check(&self, value: f64) -> Option<String> {
        if let Some(b) = self.le
            && !holds(value, b, &[Less, Equal])
        {
            return Some(format!("Input should be less than or equal to {}", b.text()));
        }
        if let Some(b) = self.lt
            && !holds(value, b, &[Less])
        {
            return Some(format!("Input should be less than {}", b.text()));
        }
        if let Some(b) = self.ge
            && !holds(value, b, &[Greater, Equal])
        {
            return Some(format!("Input should be greater than or equal to {}", b.text()));
        }
        if let Some(b) = self.gt
            && !holds(value, b, &[Greater])
        {
            return Some(format!("Input should be greater than {}", b.text()));
        }
        None
    }

    fn check_int(&self, value: PyInt) -> Option<String> {
        match value {
            PyInt::Fits(v) => self.check(v as f64).or_else(|| self.check_exact(v)),
            PyInt::TooLarge => self.check(f64::INFINITY),
            PyInt::TooSmall => self.check(f64::NEG_INFINITY),
        }
    }

    /// Integer bounds compared exactly, where an `f64` would round.
    fn check_exact(&self, v: i64) -> Option<String> {
        let int = |n: Option<Num>| match n {
            Some(Num::Int(b)) => Some(b),
            _ => None,
        };
        if let Some(b) = int(self.le)
            && v > b
        {
            return Some(format!("Input should be less than or equal to {b}"));
        }
        if let Some(b) = int(self.lt)
            && v >= b
        {
            return Some(format!("Input should be less than {b}"));
        }
        if let Some(b) = int(self.ge)
            && v < b
        {
            return Some(format!("Input should be greater than or equal to {b}"));
        }
        if let Some(b) = int(self.gt)
            && v <= b
        {
            return Some(format!("Input should be greater than {b}"));
        }
        None
    }
}

/// Whether `value` compares to the bound as one of `allowed`; NaN compares as nothing, so it fails
/// every bound, as in Python.
fn holds(value: f64, bound: Num, allowed: &[Ordering]) -> bool {
    value.partial_cmp(&bound.as_f64()).is_some_and(|o| allowed.contains(&o))
}

macro_rules! bound_setters {
    () => {
        pub fn ge(mut self, v: impl Into<Num>) -> Self {
            self.bounds.ge = Some(v.into());
            self
        }
        pub fn gt(mut self, v: impl Into<Num>) -> Self {
            self.bounds.gt = Some(v.into());
            self
        }
        pub fn le(mut self, v: impl Into<Num>) -> Self {
            self.bounds.le = Some(v.into());
            self
        }
        pub fn lt(mut self, v: impl Into<Num>) -> Self {
            self.bounds.lt = Some(v.into());
            self
        }
    };
}

/// An integer parameter: required, or with a default used when it is absent (defaults aren't
/// checked, as in FastAPI).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IntRule {
    pub default: Option<i64>,
    pub bounds: Bounds,
}

impl IntRule {
    pub fn required() -> Self {
        <Self as Default>::default()
    }

    pub fn with_default(value: i64) -> Self {
        Self { default: Some(value), ..Self::required() }
    }

    bound_setters!();

    /// The message for `text`, or the value.
    pub fn check(&self, text: &str) -> Result<i64, String> {
        let value = parse_int(text).ok_or_else(|| INT_PARSING.to_owned())?;
        if let Some(msg) = self.bounds.check_int(value) {
            return Err(msg);
        }
        match value {
            PyInt::Fits(v) => Ok(v),
            // Python would carry on with the huge number; nothing downstream can use one.
            PyInt::TooLarge | PyInt::TooSmall => Err(INT_PARSING.to_owned()),
        }
    }
}

/// A float parameter.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FloatRule {
    pub default: Option<f64>,
    pub bounds: Bounds,
}

impl FloatRule {
    pub fn required() -> Self {
        <Self as Default>::default()
    }

    pub fn with_default(value: f64) -> Self {
        Self { default: Some(value), ..Self::required() }
    }

    bound_setters!();

    pub fn check(&self, text: &str) -> Result<f64, String> {
        let value = parse_float(text).ok_or_else(|| FLOAT_PARSING.to_owned())?;
        self.check_value(value)
    }

    pub fn check_value(&self, value: f64) -> Result<f64, String> {
        self.bounds.check(value).map_or(Ok(value), Err)
    }
}

/// A string parameter, with `min_length` and `max_length` counted in characters as Python counts
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrRule {
    pub default: Option<String>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
}

impl StrRule {
    pub fn required() -> Self {
        <Self as Default>::default()
    }

    /// Any string, for an optional parameter whose absence is `None`.
    pub fn any() -> Self {
        <Self as Default>::default()
    }

    pub fn with_default(value: impl Into<String>) -> Self {
        Self { default: Some(value.into()), ..<Self as Default>::default() }
    }

    pub fn min_length(mut self, n: usize) -> Self {
        self.min_length = Some(n);
        self
    }

    pub fn max_length(mut self, n: usize) -> Self {
        self.max_length = Some(n);
        self
    }

    pub fn check(&self, text: &str) -> Result<(), String> {
        let plural = |n: usize| if n == 1 { "character" } else { "characters" };
        let len = text.chars().count();
        if let Some(n) = self.min_length
            && len < n
        {
            return Err(format!("String should have at least {n} {}", plural(n)));
        }
        if let Some(n) = self.max_length
            && len > n
        {
            return Err(format!("String should have at most {n} {}", plural(n)));
        }
        Ok(())
    }
}

/// The message for a value outside a `Literal[...]`: `Input should be 'a', 'b' or 'c'`.
pub fn literal_message(choices: &[&str]) -> String {
    let quoted: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
    match quoted.split_last() {
        None => "Input should be".to_owned(),
        Some((last, [])) => format!("Input should be {last}"),
        Some((last, rest)) => format!("Input should be {} or {last}", rest.join(", ")),
    }
}

// --- the validator --------------------------------------------------------------------------------

/// Collects the errors of one request; [`Validator::finish`] turns them into one 422.
#[derive(Debug, Default)]
pub struct Validator {
    errors: Vec<FieldError>,
}

impl Validator {
    pub fn new() -> Self {
        <Self as Default>::default()
    }

    pub fn errors(&self) -> &[FieldError] {
        &self.errors
    }

    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Record an error at `loc`.
    pub fn error(&mut self, loc: Vec<LocPart>, msg: impl Into<String>) {
        self.errors.push(FieldError { loc, msg: msg.into() });
    }

    /// `Ok` if nothing failed, else the 422 problem with every error.
    pub fn finish(self) -> Result<(), Problem> {
        if self.errors.is_empty() { Ok(()) } else { Err(Problem::invalid(self.errors)) }
    }

    fn missing(&mut self, p: &Param<'_>) {
        self.error(p.loc(), FIELD_REQUIRED);
    }

    /// An integer parameter; `0` when it failed or is missing without a default.
    pub fn int(&mut self, p: Param<'_>, rule: IntRule) -> i64 {
        match (p.raw, rule.default) {
            (None, Some(d)) => d,
            (None, None) => {
                self.missing(&p);
                0
            }
            (Some(text), _) => self.record(&p, rule.check(text)).unwrap_or(0),
        }
    }

    /// An optional integer parameter (`int | None = None`).
    pub fn opt_int(&mut self, p: Param<'_>, rule: IntRule) -> Option<i64> {
        p.raw.and_then(|text| self.record(&p, rule.check(text)))
    }

    pub fn float(&mut self, p: Param<'_>, rule: FloatRule) -> f64 {
        match (p.raw, rule.default) {
            (None, Some(d)) => d,
            (None, None) => {
                self.missing(&p);
                0.0
            }
            (Some(text), _) => self.record(&p, rule.check(text)).unwrap_or(0.0),
        }
    }

    pub fn opt_float(&mut self, p: Param<'_>, rule: FloatRule) -> Option<f64> {
        p.raw.and_then(|text| self.record(&p, rule.check(text)))
    }

    /// A boolean parameter; `default` when absent, required when `None`.
    pub fn bool(&mut self, p: Param<'_>, default: Option<bool>) -> bool {
        match (p.raw, default) {
            (None, Some(d)) => d,
            (None, None) => {
                self.missing(&p);
                false
            }
            (Some(text), _) => {
                let parsed = parse_bool(text).ok_or_else(|| BOOL_PARSING.to_owned());
                self.record(&p, parsed).unwrap_or(false)
            }
        }
    }

    pub fn opt_bool(&mut self, p: Param<'_>) -> Option<bool> {
        p.raw.and_then(|text| self.record(&p, parse_bool(text).ok_or_else(|| BOOL_PARSING.to_owned())))
    }

    /// A string parameter; empty when it failed or is missing without a default.
    pub fn string(&mut self, p: Param<'_>, rule: StrRule) -> String {
        match (p.raw, &rule.default) {
            (None, Some(d)) => d.clone(),
            (None, None) => {
                self.missing(&p);
                String::new()
            }
            (Some(text), _) => {
                self.record(&p, rule.check(text).map(|()| text.to_owned())).unwrap_or_default()
            }
        }
    }

    pub fn opt_string(&mut self, p: Param<'_>, rule: StrRule) -> Option<String> {
        p.raw.and_then(|text| self.record(&p, rule.check(text).map(|()| text.to_owned())))
    }

    /// A `Literal[...]` parameter: one of `choices`, or `default` when absent (required if `None`).
    pub fn choice(&mut self, p: Param<'_>, choices: &[&str], default: Option<&str>) -> String {
        match (p.raw, default) {
            (None, Some(d)) => d.to_owned(),
            (None, None) => {
                self.missing(&p);
                String::new()
            }
            (Some(text), _) => self.record(&p, check_choice(text, choices)).unwrap_or_default(),
        }
    }

    pub fn opt_choice(&mut self, p: Param<'_>, choices: &[&str]) -> Option<String> {
        p.raw.and_then(|text| self.record(&p, check_choice(text, choices)))
    }

    /// An optional list parameter of `Literal[...]` values (`list[...] | None = None`): `None` when
    /// absent; each bad value is an error at its index.
    pub fn opt_choices(&mut self, p: ListParam<'_>, choices: &[&str]) -> Option<Vec<String>> {
        if p.raw.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(p.raw.len());
        for (i, text) in p.raw.iter().enumerate() {
            match check_choice(text, choices) {
                Ok(v) => out.push(v),
                Err(msg) => self.error(vec![p.source.into(), p.name.into(), i.into()], msg),
            }
        }
        Some(out)
    }

    /// An optional list parameter of strings: `None` when absent.
    pub fn opt_strings(&mut self, p: ListParam<'_>) -> Option<Vec<String>> {
        (!p.raw.is_empty()).then(|| p.raw.iter().map(|s| (*s).to_owned()).collect())
    }

    /// Check a value already read (a body field) against a rule's message, at `loc`.
    pub fn check<T>(&mut self, loc: &[&str], result: Result<T, String>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(msg) => {
                self.error(loc.iter().map(|s| LocPart::from(*s)).collect(), msg);
                None
            }
        }
    }

    fn record<T>(&mut self, p: &Param<'_>, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(msg) => {
                self.error(p.loc(), msg);
                None
            }
        }
    }

    pub(crate) fn push_all(&mut self, errors: Vec<FieldError>) {
        self.errors.extend(errors);
    }
}

fn check_choice(text: &str, choices: &[&str]) -> Result<String, String> {
    if choices.contains(&text) { Ok(text.to_owned()) } else { Err(literal_message(choices)) }
}
