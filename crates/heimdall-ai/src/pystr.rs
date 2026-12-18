//! The bits of Python's text handling the reference relies on: what `str.isspace()` and `strip()`
//! take as whitespace (Rust's `trim` leaves `\x1c`..`\x1f` alone, Python strips them), `repr()` of a
//! string, and `str()` of a JSON value as Python prints the dict or list it was read into.

use heimdall_core::canonical::py_float_repr;
use serde_json::Value;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// `str.isspace()` for one character.
pub fn is_py_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\x0b'
            | '\x0c'
            | '\r'
            | '\x1c'..='\x1f'
            | ' '
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// `str.strip()` with no argument.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// Python's `str.isprintable()` for one character: everything but the "Other" and "Separator"
/// categories, except the ASCII space.
fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    !matches!(
        c.general_category(),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::Surrogate
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
            | GeneralCategory::SpaceSeparator
    )
}

/// `repr()` of a string: single quotes unless the text has one and no double quote.
pub fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// `repr()` of a float.
pub fn py_float(value: f64) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        py_float_repr(value)
    }
}

/// `repr()` of what `json.loads` makes of `value` (dicts with `': '` and `', '`, `True`, `None`).
pub fn py_repr_json(value: &Value) -> String {
    match value {
        Value::String(s) => py_repr(s),
        other => py_str_json(other),
    }
}

/// `str()` of what `json.loads` makes of `value`: a string as itself, anything else as `repr()`.
pub fn py_str_json(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(u)) => u.to_string(),
            _ => py_float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr_json).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> =
                map.iter().map(|(k, v)| format!("{}: {}", py_repr(k), py_repr_json(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Python's `float(text)`: surrounding whitespace allowed, `_` only between digits, `inf`,
/// `infinity` and `nan` in any case with a sign. `None` where Python raises `ValueError`.
pub fn py_float_parse(text: &str) -> Option<f64> {
    let t = py_strip(text);
    if t.is_empty() || !t.is_ascii() {
        return None;
    }
    let bytes = t.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' {
            let before = i.checked_sub(1).and_then(|j| bytes.get(j)).is_some_and(u8::is_ascii_digit);
            let after = bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !before || !after {
                return None;
            }
        }
    }
    let cleaned: String = t.chars().filter(|c| *c != '_').collect();
    let unsigned = cleaned.trim_start_matches(['+', '-']);
    if cleaned.len() - unsigned.len() > 1 {
        return None;
    }
    let lower = unsigned.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        let negative = cleaned.starts_with('-');
        let value = if lower == "nan" { f64::NAN } else { f64::INFINITY };
        return Some(if negative { -value } else { value });
    }
    // What is left must look like a decimal number; Rust's parser takes the same forms.
    if !unsigned.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_parse_as_python_parses_them() {
        assert_eq!(py_float_parse(" 7 "), Some(7.0));
        assert_eq!(py_float_parse("1_5"), Some(15.0));
        assert_eq!(py_float_parse("1__5"), None);
        assert_eq!(py_float_parse("_1"), None);
        assert_eq!(py_float_parse("1e2"), Some(100.0));
        assert_eq!(py_float_parse("-Infinity"), Some(f64::NEG_INFINITY));
        assert_eq!(py_float_parse("soon"), None);
        assert_eq!(py_float_parse("--1"), None);
        assert_eq!(py_float_parse(".5"), Some(0.5));
    }

    #[test]
    fn python_whitespace_is_wider_than_rusts() {
        assert_eq!(py_strip("\x1c\u{85} a \u{3000}"), "a");
        assert_eq!("\x1ca".trim(), "\x1ca");
        assert!(!is_py_space('\u{200b}'));
    }

    #[test]
    fn repr_picks_its_quotes_as_python_does() {
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("both'\""), "'both\\'\"'");
        assert_eq!(py_repr("tab\there\u{7} \u{200b} é 🙂"), "'tab\\there\\x07 \\u200b é 🙂'");
    }

    #[test]
    fn json_values_print_as_python_objects() {
        let v: Value =
            serde_json::from_str(r#"{"a": [1, null, false, "q'"], "b": {"c": 1e-07}}"#).unwrap_or_default();
        assert_eq!(py_str_json(&v), "{'a': [1, None, False, \"q'\"], 'b': {'c': 1e-07}}");
    }
}
