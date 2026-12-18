//! Output as the Python commands wrote it: `json.dumps(..., indent=2, sort_keys=True)`, and `str()`
//! and truthiness of what `json.loads` made.

use heimdall_core::canonical::py_float_repr;
use heimdall_maps::pyjson::PyJson;
use heimdall_maps::pystr::py_repr;
use serde_json::Value;

/// `value` as `json.loads` would have made it, with each object's keys in code point order
/// (`sort_keys=True`). An integer stays an integer; any other number is a float.
pub fn sorted(value: &Value) -> PyJson {
    match value {
        Value::Null => PyJson::Null,
        Value::Bool(b) => PyJson::Bool(*b),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => PyJson::int(i),
            (None, Some(u)) => PyJson::int(u),
            _ => PyJson::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => PyJson::str(s),
        Value::Array(items) => PyJson::List(items.iter().map(sorted).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            // Rust orders strings by their UTF-8 bytes, which is code point order, as Python sorts.
            keys.sort();
            PyJson::Object(
                keys.into_iter().map(|k| (k.encode_utf16().collect(), sorted(&map[k.as_str()]))).collect(),
            )
        }
    }
}

/// `json.dumps(value, indent=2, sort_keys=True)`: ASCII only, `", "` inside a line, `": "`.
pub fn dumps_indented_sorted(value: &Value) -> String {
    sorted(value).dumps(Some(2))
}

/// `bool(value)`.
pub fn truthy(value: &PyJson) -> bool {
    match value {
        PyJson::Null => false,
        PyJson::Bool(b) => *b,
        PyJson::Int(digits) => !digits.trim_start_matches('-').trim_start_matches('0').is_empty(),
        PyJson::Float(f) => *f != 0.0,
        PyJson::Str(units) => !units.is_empty(),
        PyJson::List(items) => !items.is_empty(),
        PyJson::Object(pairs) => !pairs.is_empty(),
    }
}

/// `str(value)`: a string as itself, anything else as `repr()`.
pub fn py_str(value: &PyJson) -> String {
    match value {
        PyJson::Str(units) => String::from_utf16_lossy(units),
        other => repr(other),
    }
}

/// `repr(value)`.
pub fn repr(value: &PyJson) -> String {
    match value {
        PyJson::Null => "None".to_owned(),
        PyJson::Bool(true) => "True".to_owned(),
        PyJson::Bool(false) => "False".to_owned(),
        PyJson::Int(digits) => digits.clone(),
        PyJson::Float(f) if f.is_nan() => "nan".to_owned(),
        PyJson::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
        PyJson::Float(f) => py_float_repr(*f),
        PyJson::Str(units) => py_repr(&String::from_utf16_lossy(units)),
        PyJson::List(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        PyJson::Object(pairs) => format!(
            "{{{}}}",
            pairs
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&String::from_utf16_lossy(k)), repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `f"{value:<width}"` for a string: padded with spaces to `width` characters, never cut.
pub fn ljust(value: &str, width: usize) -> String {
    let len = value.chars().count();
    if len >= width { value.to_owned() } else { format!("{value}{}", " ".repeat(width - len)) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn dumps_as_python_with_indent_and_sorted_keys() {
        let value = json!({"b": [1, 2.5, {}], "a": {"é": "→ \u{1F600}", "z": []}, "c": null, "d": true});
        let expected = "{\n  \"a\": {\n    \"z\": [],\n    \"\\u00e9\": \"\\u2192 \\ud83d\\ude00\"\n  },\n  \"b\": [\n    1,\n    2.5,\n    {}\n  ],\n  \"c\": null,\n  \"d\": true\n}";
        assert_eq!(dumps_indented_sorted(&value), expected);
    }

    #[test]
    fn str_and_truth_as_python() {
        assert_eq!(py_str(&PyJson::str("x")), "x");
        assert_eq!(py_str(&PyJson::List(vec![PyJson::Float(1.0), PyJson::str("a")])), "[1.0, 'a']");
        assert_eq!(py_str(&PyJson::Null), "None");
        assert!(!truthy(&PyJson::int(0)));
        assert!(truthy(&PyJson::int(-3)));
        assert!(!truthy(&PyJson::str("")));
        assert_eq!(ljust("ab", 4), "ab  ");
        assert_eq!(ljust("abcdef", 4), "abcdef");
    }
}
