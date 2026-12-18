//! The few Python and numpy behaviours the solver's output depends on: `round(x, n)`, `str()` of a
//! decoded JSON value, `json.dumps` with its default ASCII escaping, numpy's float sum and `%`.

use heimdall_core::canonical::{canonical_json, py_float_repr};
use serde_json::Value;

/// Python's `round(x, ndigits)`: the double nearest to the decimal rounded half to even. Rust's
/// fixed-precision formatting rounds the exact value half to even too, so the two agree.
pub fn round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

/// Python's float `%` (and numpy's): the result takes the divisor's sign.
pub fn modulo(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 { if (b < 0.0) != (m < 0.0) { m + b } else { m } } else { 0.0_f64.copysign(b) }
}

/// `float(numpy_array.sum())` for a contiguous float64 array: numpy's pairwise summation.
pub fn np_sum(values: &[f64]) -> f64 {
    const BLOCK: usize = 128;
    let n = values.len();
    if n < 8 {
        let mut res = -0.0;
        for v in values {
            res += v;
        }
        res
    } else if n <= BLOCK {
        let mut r = [0.0; 8];
        r.copy_from_slice(&values[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for (j, acc) in r.iter_mut().enumerate() {
                *acc += values[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += values[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        np_sum(&values[..n2]) + np_sum(&values[n2..])
    }
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`: canonical JSON with every
/// non-ASCII character escaped as `\uXXXX` (Python's default `ensure_ascii=True`).
pub fn json_dumps_ascii(value: &Value) -> String {
    let text = canonical_json(value);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut units = [0u16; 2];
            for unit in ch.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// `str(value)` for a value decoded from JSON: a string as it is, anything else as Python's repr.
pub fn str_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                n.as_f64().map_or_else(|| n.to_string(), py_float_repr)
            }
        }
        Value::String(s) => repr_str(s),
        Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Python's `repr()` of a string: single quotes unless the text holds a single quote and no double
/// quote; backslash, the quote, `\t`, `\n`, `\r` and other control characters escaped.
fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if ('\u{80}'..'\u{a0}').contains(&c) => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_is_half_even_on_the_exact_value() {
        assert_eq!(round(0.0078125, 6), 0.007812);
        assert_eq!(round(2.5, 0), 2.0);
        assert_eq!(round(0.25, 1), 0.2);
        assert_eq!(round(1.15, 1), 1.1); // 1.15 is just below 1.15
        assert!(round(-1e-9, 6).is_sign_negative());
        assert_eq!(round(22.565_124_9, 5), 22.56512);
    }

    #[test]
    fn modulo_takes_the_divisor_sign() {
        assert_eq!(modulo(-190.0, 360.0), 170.0);
        assert_eq!(modulo(370.0, 360.0), 10.0);
        assert_eq!(modulo(-0.0, 360.0).to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn sum_is_pairwise() {
        let small = [0.1, 0.2, 0.3];
        assert_eq!(np_sum(&small), 0.1 + 0.2 + 0.3);
        assert!(np_sum(&[]).is_sign_negative());
        let many: Vec<f64> = (0..1000).map(|i| f64::from(i) * 0.1).collect();
        assert!((np_sum(&many) - 49_950.0).abs() < 1e-6);
    }

    #[test]
    fn str_matches_python() {
        assert_eq!(str_of(&json!("teleport")), "teleport");
        assert_eq!(str_of(&json!(7)), "7");
        assert_eq!(str_of(&json!(1.5)), "1.5");
        assert_eq!(str_of(&json!(null)), "None");
        assert_eq!(str_of(&json!(["x", "y'"])), "['x', \"y'\"]");
        assert_eq!(str_of(&json!({"a": 1.5, "b": true})), "{'a': 1.5, 'b': True}");
    }

    #[test]
    fn dumps_escapes_non_ascii() {
        assert_eq!(json_dumps_ascii(&json!({"b": "§", "a": "😀"})), r#"{"a":"\ud83d\ude00","b":"\u00a7"}"#);
    }
}
