//! Canonical JSON for hashing (audit chain, config hashes), byte for byte what the Python backend
//! wrote with `json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`, so a
//! hash made by either side checks out on the other.

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Keys sorted by code point, no spaces, non-ASCII kept as it is, floats as Python prints them.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

/// SHA-256 of the bytes, as lowercase hex.
pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data.as_ref()))
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                out.push_str(&int.to_string());
            } else if let Some(int) = number.as_u64() {
                out.push_str(&int.to_string());
            } else if let Some(float) = number.as_f64() {
                out.push_str(&py_float_repr(float));
            } else {
                // A number outside i64, u64 and f64 (serde_json's arbitrary precision): as written.
                out.push_str(&number.to_string());
            }
        }
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            // Sorted here and not by the map, which keeps insertion order when some crate in the
            // build turns on serde_json's `preserve_order`.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(out, key);
                out.push(':');
                write_value(out, item);
            }
            out.push('}');
        }
    }
}

/// Python's escapes with `ensure_ascii=False`: `"`, `\`, and the control characters below U+0020.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Python's `repr(float)`: the shortest digits that read back as the same number, in plain notation
/// while the exponent is in `-4..16` and as `d.ddde±XX` outside it. A whole number keeps its `.0`.
pub fn py_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value == 0.0 {
        return format!("{sign}0.0");
    }
    let (digits, exponent) = shortest_digits(value.abs());

    if !(-4..16).contains(&exponent) {
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        return format!("{sign}{first}{point}{rest}e{exponent_sign}{:02}", exponent.unsigned_abs());
    }
    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }
    let whole = exponent.unsigned_abs() as usize + 1;
    if digits.len() <= whole {
        let zeros = "0".repeat(whole - digits.len());
        format!("{sign}{digits}{zeros}.0")
    } else {
        format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
    }
}

/// The shortest digits that read back as `value` (positive, finite, not zero) and its decimal
/// exponent: `1.2345678901234568e17` is `("12345678901234568", 17)`.
///
/// Rust's `{:e}` and Python's `repr` agree except on a tie: when the exact value lies halfway
/// between the two nearest candidates (1059438285926254.25), Python keeps the one with an even last
/// digit (`...254.2`) and Rust rounds up (`...254.3`).
fn shortest_digits(value: f64) -> (String, i32) {
    let split = |text: &str| -> (String, i32) {
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text, "0"));
        (mantissa.chars().filter(char::is_ascii_digit).collect(), exponent.parse().unwrap_or(0))
    };
    let (digits, exponent) = split(&format!("{value:e}"));
    let last_is_odd = digits.bytes().last().is_some_and(|digit| (digit - b'0') % 2 == 1);
    if !last_is_odd {
        return (digits, exponent);
    }
    // One digit more, correctly rounded: a tie ends in 5 there, and nothing but zeros follows.
    let count = digits.len();
    let (longer, longer_exponent) = split(&format!("{value:.count$e}"));
    if longer_exponent != exponent || !longer.ends_with('5') {
        return (digits, exponent);
    }
    // A double's exact decimal expansion has at most 767 significant digits.
    let (exact, _) = split(&format!("{value:.800e}"));
    if !exact.starts_with(&longer) || exact[longer.len()..].bytes().any(|digit| digit != b'0') {
        return (digits, exponent);
    }
    // The candidate below is the exact digits cut short; its last digit is the even one.
    let below = &longer[..count];
    let reads_back =
        format!("{}.{}e{exponent}", &below[..1], &below[1..]).parse::<f64>().is_ok_and(|read| read == value);
    if below != digits && reads_back { (below.to_owned(), exponent) } else { (digits, exponent) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn canonical_json_is_stable() {
        let a = canonical_json(&json!({"b": 1, "a": [1, 2]}));
        let b = canonical_json(&json!({"a": [1, 2], "b": 1}));
        assert_eq!(a, b);
        assert_eq!(a, r#"{"a":[1,2],"b":1}"#);
        assert_eq!(sha256_hex(&a), sha256_hex(&b));
    }

    #[test]
    fn floats_print_as_python_prints_them() {
        for (value, text) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-0.0, "-0.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e300, "1.5e+300"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (5e-324, "5e-324"),
            (123456789.123, "123456789.123"),
            (-123.456, "-123.456"),
            // Exactly halfway between two shortest candidates: Python keeps the even digit.
            (1059438285926254.0 + 0.25, "1059438285926254.2"),
            (26363981746409.0 + 0.3125, "26363981746409.312"),
            (1059438285926254.0 + 0.75, "1059438285926254.8"),
            (1.5e-7, "1.5e-07"),
            (2e22, "2e+22"),
        ] {
            assert_eq!(py_float_repr(value), text);
        }
    }

    #[test]
    fn sha256_of_nothing() {
        assert_eq!(sha256_hex(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
