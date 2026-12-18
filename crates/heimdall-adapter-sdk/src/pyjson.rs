//! `json.dumps(value, sort_keys=True, default=str)` over the values `yaml.safe_load` makes, for the
//! selectors lock hash: `", "` and `": "` separators, ASCII only (`\uXXXX`, surrogate pairs past
//! the BMP), floats as `repr` writes them, `Infinity` and `NaN`, dates through `str()`.
//!
//! Keys are sorted as Python sorts them, then written as strings: all strings, or all numbers
//! (`int`, `float`, `bool`, written `1`, `1.5`, `true`), or a single `None` (`null`). Keys Python
//! can't sort (a string beside a number) or can't write (dates) are refused.

use std::cmp::Ordering;

use heimdall_core::canonical::py_float_repr;

use crate::pyyaml::PyValue;

/// The text `json.dumps` writes, or why it can't.
pub fn dumps_sorted(value: &PyValue) -> Result<String, String> {
    let mut out = String::new();
    write(value, &mut out)?;
    Ok(out)
}

fn write(value: &PyValue, out: &mut String) -> Result<(), String> {
    match value {
        PyValue::None => out.push_str("null"),
        PyValue::Bool(true) => out.push_str("true"),
        PyValue::Bool(false) => out.push_str("false"),
        PyValue::Int(digits) => out.push_str(digits),
        PyValue::Float(f) if f.is_nan() => out.push_str("NaN"),
        PyValue::Float(f) if f.is_infinite() => out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" }),
        PyValue::Float(f) => out.push_str(&py_float_repr(*f)),
        PyValue::Str(s) | PyValue::Date(s) | PyValue::DateTime(s) => string(s, out),
        PyValue::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write(item, out)?;
            }
            out.push(']');
        }
        PyValue::Dict(items) => {
            let mut entries = Vec::with_capacity(items.len());
            for (k, v) in items {
                entries.push((key_kind(k, items.len())?, k, v));
            }
            let strings = entries.iter().any(|e| e.0 == KeyKind::Str);
            let numbers = entries.iter().any(|e| e.0 == KeyKind::Number);
            if strings && numbers {
                return Err("'<' not supported between instances of 'int' and 'str'".to_owned());
            }
            entries.sort_by(|a, b| key_cmp(a.1, b.1));
            let entries: Vec<(String, &PyValue)> =
                entries.into_iter().map(|(_, k, v)| (key_text(k), v)).collect();
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                string(&k, out);
                out.push_str(": ");
                write(v, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Str,
    Number,
    None,
}

fn key_kind(key: &PyValue, len: usize) -> Result<KeyKind, String> {
    match key {
        PyValue::Str(_) => Ok(KeyKind::Str),
        PyValue::Int(_) | PyValue::Float(_) | PyValue::Bool(_) => Ok(KeyKind::Number),
        // `None` sorts only against nothing.
        PyValue::None if len == 1 => Ok(KeyKind::None),
        PyValue::None => Err("'<' not supported between instances of 'NoneType'".to_owned()),
        _ => Err("keys must be str, int, float, bool or None".to_owned()),
    }
}

/// Python's `<` between two keys of one kind (strings by code point, which is UTF-8 byte order).
fn key_cmp(a: &PyValue, b: &PyValue) -> Ordering {
    match (a, b) {
        (PyValue::Str(x), PyValue::Str(y)) => x.cmp(y),
        (PyValue::Int(x), PyValue::Int(y)) => int_cmp(x, y),
        _ => number(a).partial_cmp(&number(b)).unwrap_or(Ordering::Equal),
    }
}

fn number(v: &PyValue) -> f64 {
    match v {
        PyValue::Bool(b) => f64::from(u8::from(*b)),
        PyValue::Int(i) => i.parse().unwrap_or(0.0),
        PyValue::Float(f) => *f,
        _ => 0.0,
    }
}

/// Two decimal ints of any size.
fn int_cmp(a: &str, b: &str) -> Ordering {
    let (neg_a, da) = a.strip_prefix('-').map_or((false, a), |d| (true, d));
    let (neg_b, db) = b.strip_prefix('-').map_or((false, b), |d| (true, d));
    let magnitude = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
    match (neg_a, neg_b) {
        (false, false) => magnitude,
        (true, true) => magnitude.reverse(),
        (false, true) => {
            if da.trim_start_matches('0').is_empty() && db.trim_start_matches('0').is_empty() {
                Ordering::Equal
            } else {
                Ordering::Greater
            }
        }
        (true, false) => {
            if da.trim_start_matches('0').is_empty() && db.trim_start_matches('0').is_empty() {
                Ordering::Equal
            } else {
                Ordering::Less
            }
        }
    }
}

/// A key as `json.dumps` writes it.
fn key_text(key: &PyValue) -> String {
    match key {
        PyValue::Str(s) => s.clone(),
        PyValue::Int(i) => i.clone(),
        PyValue::Bool(b) => b.to_string(),
        PyValue::Float(f) if f.is_nan() => "NaN".to_owned(),
        PyValue::Float(f) if f.is_infinite() => if *f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned(),
        PyValue::Float(f) => py_float_repr(*f),
        _ => "null".to_owned(),
    }
}

/// A JSON string with `ensure_ascii=True`.
fn string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if !(' '..='~').contains(&c) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_json_dumps_writes() {
        let v = PyValue::Dict(vec![
            (PyValue::Str("b".into()), PyValue::List(vec![PyValue::Int("1".into()), PyValue::Float(0.5)])),
            (PyValue::Str("a".into()), PyValue::Str("é😀\u{7f}\"".into())),
            (PyValue::Str("c".into()), PyValue::Date("2026-10-04".into())),
        ]);
        assert_eq!(
            dumps_sorted(&v).unwrap(),
            r#"{"a": "\u00e9\ud83d\ude00\u007f\"", "b": [1, 0.5], "c": "2026-10-04"}"#
        );
        let int = |i: &str| PyValue::Int(i.into());
        let numbers = PyValue::Dict(vec![
            (int("10"), PyValue::None),
            (int("-2"), PyValue::None),
            (PyValue::Float(2.5), PyValue::None),
        ]);
        assert_eq!(dumps_sorted(&numbers).unwrap(), r#"{"-2": null, "2.5": null, "10": null}"#);
        assert!(
            dumps_sorted(&PyValue::Dict(vec![
                (int("1"), PyValue::None),
                (PyValue::Str("a".into()), PyValue::None)
            ]))
            .is_err()
        );
        assert!(
            dumps_sorted(&PyValue::Dict(vec![(PyValue::Date("2026-10-04".into()), PyValue::None)])).is_err()
        );
    }
}
