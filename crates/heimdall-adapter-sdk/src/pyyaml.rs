//! `yaml.safe_load` as PyYAML 6 does it, for `selectors.yaml` (04 §5.2): YAML 1.1 plain scalars
//! (`yes` and `on` are booleans, `0o` is not octal but `017` is, `1:30` is 90, dates are dates),
//! read from the events of a YAML parser. The lock file's hash is taken over these values, so they
//! must be the ones Python sees.
//!
//! Not supported, and refused: explicit tags (`!!str`), `=` (PyYAML's value key, which `safe_load`
//! itself refuses) and more than one document.

use std::collections::HashMap;
use std::sync::LazyLock;

use granit_parser::{Event, Parser, ScalarStyle};
use regex::Regex;

/// A Python value as `safe_load` builds it.
#[derive(Debug, Clone, PartialEq)]
pub enum PyValue {
    None,
    Bool(bool),
    /// Decimal digits with an optional `-`: Python's ints have no bound.
    Int(String),
    Float(f64),
    Str(String),
    /// `datetime.date`: `str()` of it, `YYYY-MM-DD`.
    Date(String),
    /// `datetime.datetime`: `str()` of it.
    DateTime(String),
    List(Vec<PyValue>),
    /// A dict, in insertion order (a repeated key keeps its first place and takes the last value).
    Dict(Vec<(PyValue, PyValue)>),
}

impl PyValue {
    /// The value of a string key of a dict.
    pub fn get(&self, key: &str) -> Option<&PyValue> {
        match self {
            PyValue::Dict(items) => {
                items.iter().find(|(k, _)| matches!(k, PyValue::Str(s) if s == key)).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

/// Why a document didn't load.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct YamlError(pub String);

fn err(message: impl Into<String>) -> YamlError {
    YamlError(message.into())
}

/// `yaml.safe_load(text)`. An empty document is `None`.
pub fn safe_load(text: &str) -> Result<PyValue, YamlError> {
    let mut builder = Builder::default();
    let mut documents = 0;
    for item in Parser::new_from_str(text) {
        let (event, _span) = item.map_err(|e| err(e.to_string()))?;
        match event {
            Event::DocumentStart { .. } => {
                documents += 1;
                if documents > 1 {
                    return Err(err("expected a single document in the stream"));
                }
            }
            Event::Scalar { value, style, anchor_id, tag, .. } => {
                if tag.is_some() {
                    return Err(err("explicit YAML tags are not supported"));
                }
                let plain = matches!(style, ScalarStyle::Plain { .. });
                let node = if plain {
                    resolve_plain(&value)?
                } else {
                    Node::Value(PyValue::Str(value.into_owned()))
                };
                builder.push(node, anchor_id)?;
            }
            Event::SequenceStart { anchor_id, tag, .. } => {
                if tag.is_some() {
                    return Err(err("explicit YAML tags are not supported"));
                }
                builder.stack.push(Frame { anchor_id, items: Vec::new(), mapping: false });
            }
            Event::MappingStart { anchor_id, tag, .. } => {
                if tag.is_some() {
                    return Err(err("explicit YAML tags are not supported"));
                }
                builder.stack.push(Frame { anchor_id, items: Vec::new(), mapping: true });
            }
            Event::SequenceEnd { .. } | Event::MappingEnd { .. } => {
                let frame = builder.stack.pop().ok_or_else(|| err("unbalanced YAML events"))?;
                let value =
                    if frame.mapping { build_mapping(frame.items)? } else { build_sequence(frame.items)? };
                builder.push(Node::Value(value), frame.anchor_id)?;
            }
            Event::Alias { anchor_id, .. } => {
                let node =
                    builder.anchors.get(&anchor_id).cloned().ok_or_else(|| err("found undefined alias"))?;
                builder.push(node, 0)?;
            }
            _ => {}
        }
    }
    Ok(builder.root.unwrap_or(PyValue::None))
}

/// A node before it lands in its parent: a value, or the merge key `<<`.
#[derive(Debug, Clone)]
enum Node {
    Value(PyValue),
    Merge,
}

struct Frame {
    anchor_id: usize,
    items: Vec<Node>,
    mapping: bool,
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    anchors: HashMap<usize, Node>,
    root: Option<PyValue>,
}

impl Builder {
    fn push(&mut self, node: Node, anchor_id: usize) -> Result<(), YamlError> {
        if anchor_id != 0 {
            self.anchors.insert(anchor_id, node.clone());
        }
        match self.stack.last_mut() {
            Some(frame) => frame.items.push(node),
            None => self.root = Some(value_of(node)?),
        }
        Ok(())
    }
}

/// `<<` anywhere but as a mapping key is refused: PyYAML tags it as a merge, which only a
/// mapping's keys can construct.
fn value_of(node: Node) -> Result<PyValue, YamlError> {
    match node {
        Node::Value(v) => Ok(v),
        Node::Merge => Err(err("could not determine a constructor for the tag 'tag:yaml.org,2002:merge'")),
    }
}

fn build_sequence(items: Vec<Node>) -> Result<PyValue, YamlError> {
    Ok(PyValue::List(items.into_iter().map(value_of).collect::<Result<_, _>>()?))
}

fn insert(dict: &mut Vec<(PyValue, PyValue)>, key: PyValue, value: PyValue) -> Result<(), YamlError> {
    if matches!(key, PyValue::List(_) | PyValue::Dict(_)) {
        return Err(err("found unhashable key"));
    }
    match dict.iter_mut().find(|(k, _)| py_key_eq(k, &key)) {
        Some(entry) => entry.1 = value,
        None => dict.push((key, value)),
    }
    Ok(())
}

/// Dict key equality as Python's: `1 == 1.0 == True`.
fn py_key_eq(a: &PyValue, b: &PyValue) -> bool {
    fn number(v: &PyValue) -> Option<f64> {
        match v {
            PyValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            PyValue::Int(i) => i.parse::<f64>().ok(),
            PyValue::Float(f) => Some(*f),
            _ => None,
        }
    }
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// SafeConstructor's mapping: `<<` keys merge the mapping (or mappings) they name; keys written in
/// the mapping itself win over merged ones.
fn build_mapping(items: Vec<Node>) -> Result<PyValue, YamlError> {
    let mut merged: Vec<(PyValue, PyValue)> = Vec::new();
    let mut own: Vec<(PyValue, PyValue)> = Vec::new();
    let mut iter = items.into_iter();
    while let Some(key) = iter.next() {
        let value = iter.next().ok_or_else(|| err("mapping without a value"))?;
        match key {
            Node::Merge => match value_of(value)? {
                PyValue::Dict(entries) => merged.extend(entries),
                PyValue::List(maps) => {
                    // Later mappings of the list are overridden by earlier ones.
                    let mut collected: Vec<(PyValue, PyValue)> = Vec::new();
                    for map in maps.into_iter().rev() {
                        match map {
                            PyValue::Dict(entries) => collected.extend(entries),
                            _ => return Err(err("expected a mapping for merging")),
                        }
                    }
                    merged.extend(collected);
                }
                _ => return Err(err("expected a mapping or list of mappings for merging")),
            },
            Node::Value(k) => own.push((k, value_of(value)?)),
        }
    }
    let mut dict = Vec::new();
    for (k, v) in merged.into_iter().chain(own) {
        insert(&mut dict, k, v)?;
    }
    Ok(PyValue::Dict(dict))
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| {
            #[allow(clippy::unwrap_used)] // a constant pattern
            Regex::new($re).unwrap()
        });
    };
}

pattern!(BOOL, r"^(?:yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$");
pattern!(
    FLOAT,
    r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$"
);
pattern!(
    INT,
    r"^(?:[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$"
);
pattern!(NULL, r"^(?:~|null|Null|NULL|)$");
pattern!(
    TIMESTAMP,
    r"^(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[ \t]+)[0-9][0-9]?:[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?)$"
);
pattern!(
    TIMESTAMP_PARTS,
    r"^(?P<year>[0-9][0-9][0-9][0-9])-(?P<month>[0-9][0-9]?)-(?P<day>[0-9][0-9]?)(?:(?:[Tt]|[ \t]+)(?P<hour>[0-9][0-9]?):(?P<minute>[0-9][0-9]):(?P<second>[0-9][0-9])(?:\.(?P<fraction>[0-9]*))?(?:[ \t]*(?P<tz>Z|(?P<tz_sign>[-+])(?P<tz_hour>[0-9][0-9]?)(?::(?P<tz_minute>[0-9][0-9]))?))?)?$"
);

/// The resolver: which tag a plain scalar gets, keyed by its first character as PyYAML does.
/// Python's `$` also matches before a final newline, which a plain scalar never ends with.
fn resolve_plain(text: &str) -> Result<Node, YamlError> {
    let first = text.chars().next();
    let starts = |set: &str| first.is_some_and(|c| set.contains(c));
    if starts("yYnNtTfFoO") && BOOL.is_match(text) {
        return Ok(Node::Value(PyValue::Bool(matches!(
            text.to_ascii_lowercase().as_str(),
            "yes" | "true" | "on"
        ))));
    }
    if starts("-+0123456789.") && FLOAT.is_match(text) {
        return Ok(Node::Value(PyValue::Float(construct_float(text)?)));
    }
    if starts("-+0123456789") && INT.is_match(text) {
        return Ok(Node::Value(PyValue::Int(construct_int(text)?)));
    }
    if first == Some('<') && text == "<<" {
        return Ok(Node::Merge);
    }
    if (first.is_none() || starts("~nN")) && NULL.is_match(text) {
        return Ok(Node::Value(PyValue::None));
    }
    if starts("0123456789") && TIMESTAMP.is_match(text) {
        return construct_timestamp(text).map(Node::Value);
    }
    if text == "=" {
        return Err(err("could not determine a constructor for the tag 'tag:yaml.org,2002:value'"));
    }
    Ok(Node::Value(PyValue::Str(text.to_owned())))
}

/// Decimal digits of `digits` read in `base`, with arbitrary size.
fn to_decimal(digits: &str, base: u32) -> Result<String, YamlError> {
    // Little-endian base-10^9 limbs.
    let mut limbs: Vec<u64> = vec![0];
    for c in digits.chars() {
        let d = u64::from(
            c.to_digit(base).ok_or_else(|| err(format!("invalid literal for int() with base {base}")))?,
        );
        let mut carry = d;
        for limb in &mut limbs {
            let v = *limb * u64::from(base) + carry;
            *limb = v % 1_000_000_000;
            carry = v / 1_000_000_000;
        }
        while carry > 0 {
            limbs.push(carry % 1_000_000_000);
            carry /= 1_000_000_000;
        }
    }
    if digits.is_empty() {
        return Err(err(format!("invalid literal for int() with base {base}: ''")));
    }
    let mut out = String::new();
    for (i, limb) in limbs.iter().rev().enumerate() {
        if i == 0 {
            out.push_str(&limb.to_string());
        } else {
            out.push_str(&format!("{limb:09}"));
        }
    }
    Ok(out)
}

fn add_decimal(a: &str, b: &str) -> String {
    let (a, b): (Vec<u8>, Vec<u8>) = (a.bytes().rev().collect(), b.bytes().rev().collect());
    let mut out = Vec::new();
    let mut carry = 0u8;
    for i in 0..a.len().max(b.len()) {
        let s = a.get(i).map_or(0, |d| d - b'0') + b.get(i).map_or(0, |d| d - b'0') + carry;
        out.push(b'0' + s % 10);
        carry = s / 10;
    }
    if carry > 0 {
        out.push(b'0' + carry);
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn mul_decimal_small(a: &str, m: u32) -> String {
    let mut out = Vec::new();
    let mut carry = 0u32;
    for d in a.bytes().rev() {
        let v = u32::from(d - b'0') * m + carry;
        out.push(b'0' + (v % 10) as u8);
        carry = v / 10;
    }
    while carry > 0 {
        out.push(b'0' + (carry % 10) as u8);
        carry /= 10;
    }
    out.reverse();
    let text = String::from_utf8(out).unwrap_or_default();
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() }
}

/// `construct_yaml_int`.
fn construct_int(text: &str) -> Result<String, YamlError> {
    let value: String = text.chars().filter(|c| *c != '_').collect();
    let (negative, value) = match value.strip_prefix('-') {
        Some(rest) => (true, rest.to_owned()),
        None => (false, value.strip_prefix('+').unwrap_or(&value).to_owned()),
    };
    let magnitude = if value == "0" {
        "0".to_owned()
    } else if let Some(bin) = value.strip_prefix("0b") {
        to_decimal(bin, 2)?
    } else if let Some(hex) = value.strip_prefix("0x") {
        to_decimal(hex, 16)?
    } else if value.starts_with('0') {
        to_decimal(&value, 8)?
    } else if value.contains(':') {
        let mut total = "0".to_owned();
        let mut base = "1".to_owned();
        for part in value.split(':').rev() {
            let digit = to_decimal(part, 10)?;
            let mut product = "0".to_owned();
            // digit * base, digit is below 60 except the leading part.
            for (i, d) in digit.bytes().rev().enumerate() {
                let mut term = mul_decimal_small(&base, u32::from(d - b'0'));
                if term != "0" {
                    term.push_str(&"0".repeat(i));
                }
                product = add_decimal(&product, &term);
            }
            total = add_decimal(&total, &product);
            base = mul_decimal_small(&base, 60);
        }
        total
    } else {
        to_decimal(&value, 10)?
    };
    let magnitude = magnitude.trim_start_matches('0');
    let magnitude = if magnitude.is_empty() { "0" } else { magnitude };
    Ok(if negative && magnitude != "0" { format!("-{magnitude}") } else { magnitude.to_owned() })
}

/// `construct_yaml_float`.
fn construct_float(text: &str) -> Result<f64, YamlError> {
    let value: String = text.chars().filter(|c| *c != '_').collect::<String>().to_lowercase();
    let (sign, value) = match value.strip_prefix('-') {
        Some(rest) => (-1.0, rest.to_owned()),
        None => (1.0, value.strip_prefix('+').unwrap_or(&value).to_owned()),
    };
    if value == ".inf" {
        return Ok(sign * f64::INFINITY);
    }
    if value == ".nan" {
        return Ok(f64::NAN);
    }
    let parse = |s: &str| {
        crate::pyfloat::parse(s).ok_or_else(|| err(format!("could not convert string to float: {s:?}")))
    };
    if value.contains(':') {
        let mut total = 0.0;
        let mut base = 1.0;
        for part in value.split(':').rev() {
            total += parse(part)? * base;
            base *= 60.0;
        }
        return Ok(sign * total);
    }
    Ok(sign * parse(&value)?)
}

/// `construct_yaml_timestamp`: a date, or a datetime written as `str()` writes it.
fn construct_timestamp(text: &str) -> Result<PyValue, YamlError> {
    let caps = TIMESTAMP_PARTS.captures(text).ok_or_else(|| err("bad timestamp"))?;
    let num = |name: &str| caps.name(name).map(|m| m.as_str().parse::<i64>().unwrap_or(0));
    let (year, month, day) = (num("year").unwrap_or(0), num("month").unwrap_or(0), num("day").unwrap_or(0));
    let month_enum = u8::try_from(month).ok().and_then(|m| time::Month::try_from(m).ok());
    let valid = (1..=9999).contains(&year)
        && month_enum.is_some_and(|m| {
            u8::try_from(day).is_ok_and(|d| d >= 1 && d <= time::util::days_in_month(m, year as i32))
        });
    if !valid {
        return Err(err("day is out of range for month"));
    }
    let date = format!("{year:04}-{month:02}-{day:02}");
    let Some(hour) = num("hour") else {
        return Ok(PyValue::Date(date));
    };
    let (minute, second) = (num("minute").unwrap_or(0), num("second").unwrap_or(0));
    if hour > 23 || minute > 59 || second > 59 {
        return Err(err("hour, minute or second out of range"));
    }
    let mut out = format!("{date} {hour:02}:{minute:02}:{second:02}");
    if let Some(fraction) = caps.name("fraction") {
        let mut digits: String = fraction.as_str().chars().take(6).collect();
        while digits.len() < 6 {
            digits.push('0');
        }
        if digits != "000000" {
            out.push('.');
            out.push_str(&digits);
        }
    }
    if let Some(sign) = caps.name("tz_sign") {
        // timedelta(hours=h, minutes=m): minutes past 59 carry into the hours.
        let total = num("tz_hour").unwrap_or(0) * 60 + num("tz_minute").unwrap_or(0);
        let (h, m) = (total / 60, total % 60);
        if total >= 24 * 60 {
            return Err(err(
                "offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24)",
            ));
        }
        // timezone(-0) prints as +00:00.
        let sign = if h == 0 && m == 0 { "+" } else { sign.as_str() };
        out.push_str(&format!("{sign}{h:02}:{m:02}"));
    } else if caps.name("tz").is_some() {
        out.push_str("+00:00");
    }
    Ok(PyValue::DateTime(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> PyValue {
        safe_load(text).unwrap()
    }

    #[test]
    fn yaml_1_1_plain_scalars() {
        let v = load(
            "a: yes\nb: 'yes'\nc: 017\nd: 1:30\ne: 0x1F\nf: 1e5\ng: 1.5e+3\nh: ~\ni: 2026-10-04\nj: .inf\nk: 0o7\n",
        );
        assert_eq!(v.get("a"), Some(&PyValue::Bool(true)));
        assert_eq!(v.get("b"), Some(&PyValue::Str("yes".into())));
        assert_eq!(v.get("c"), Some(&PyValue::Int("15".into())));
        assert_eq!(v.get("d"), Some(&PyValue::Int("90".into())));
        assert_eq!(v.get("e"), Some(&PyValue::Int("31".into())));
        assert_eq!(v.get("f"), Some(&PyValue::Str("1e5".into())));
        assert_eq!(v.get("g"), Some(&PyValue::Float(1500.0)));
        assert_eq!(v.get("h"), Some(&PyValue::None));
        assert_eq!(v.get("i"), Some(&PyValue::Date("2026-10-04".into())));
        assert_eq!(v.get("j"), Some(&PyValue::Float(f64::INFINITY)));
        assert_eq!(v.get("k"), Some(&PyValue::Str("0o7".into())));
    }

    #[test]
    fn timestamps_print_as_python_prints_them() {
        let v =
            load("a: 2001-12-14t21:59:43.10-05:00\nb: 2001-12-14 21:59:43 Z\nc: 2002-12-14 01:02:03.000\n");
        assert_eq!(v.get("a"), Some(&PyValue::DateTime("2001-12-14 21:59:43.100000-05:00".into())));
        assert_eq!(v.get("b"), Some(&PyValue::DateTime("2001-12-14 21:59:43+00:00".into())));
        assert_eq!(v.get("c"), Some(&PyValue::DateTime("2002-12-14 01:02:03".into())));
        assert!(safe_load("a: 2026-02-30").is_err());
    }

    #[test]
    fn big_ints_anchors_and_merges() {
        let v = load("n: 123456789012345678901234567890\nbase: &b {x: 1, y: 2}\nm:\n  <<: *b\n  y: 3\n");
        assert_eq!(v.get("n"), Some(&PyValue::Int("123456789012345678901234567890".into())));
        let m = v.get("m").unwrap();
        assert_eq!(m.get("x"), Some(&PyValue::Int("1".into())));
        assert_eq!(m.get("y"), Some(&PyValue::Int("3".into())));
        assert_eq!(load("190:20:30"), PyValue::Int("685230".into()));
        assert!(safe_load("a: !!str 1").is_err());
        assert!(safe_load("a: 1\n---\nb: 2\n").is_err());
        assert_eq!(load(""), PyValue::None);
    }
}
