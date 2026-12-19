//! Python's `float(text)`, where a kit reads a number from text a source sent.

/// `float(text)`: surrounding whitespace allowed, underscores between digits, `inf`, `nan` and
/// `infinity` in any case with a sign. None where Python raises `ValueError`.
///
/// The whitespace is Unicode's `White_Space`, not `str.strip()`'s: CPython turns non-ASCII spaces
/// into `' '` and then skips only ASCII whitespace, so `float("\x1c6")` is a `ValueError` although
/// `"\x1c".isspace()`.
pub fn parse(text: &str) -> Option<f64> {
    let text = text.trim_matches(char::is_whitespace);
    let lower = text.to_ascii_lowercase();
    let unsigned = lower.strip_prefix(['+', '-']).unwrap_or(&lower);
    if matches!(unsigned, "inf" | "infinity" | "nan") {
        let negative = lower.starts_with('-');
        return Some(match (unsigned, negative) {
            ("nan", _) => f64::NAN,
            (_, true) => f64::NEG_INFINITY,
            _ => f64::INFINITY,
        });
    }
    // Underscores only between two digits.
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'_' {
            let before = i.checked_sub(1).and_then(|j| bytes.get(j)).is_some_and(u8::is_ascii_digit);
            let after = bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !before || !after {
                return None;
            }
        }
    }
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    let ok = !cleaned.is_empty()
        && cleaned.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
    if !ok {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

/// `f"{value:g}"`: six significant digits, trailing zeros dropped, exponent form below 1e-4 and
/// from 1e6.
pub fn format_g(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf".to_owned() } else { "-inf".to_owned() };
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0".to_owned() } else { "0".to_owned() };
    }
    let sci = format!("{value:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() }
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exp.abs())
    } else {
        let decimals = usize::try_from(5 - exp).unwrap_or(0);
        trim(&format!("{value:.decimals$}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{format_g, parse};

    #[test]
    fn formats_as_g_formats() {
        for (v, want) in [
            (60.0, "60"),
            (1.5, "1.5"),
            (0.1, "0.1"),
            (1e-5, "1e-05"),
            (1234567.0, "1.23457e+06"),
            (0.5, "0.5"),
            (300.0, "300"),
        ] {
            assert_eq!(format_g(v), want);
        }
    }

    #[test]
    fn reads_what_float_reads() {
        assert_eq!(parse(" 120 "), Some(120.0));
        assert_eq!(parse("1_0.5"), Some(10.5));
        assert_eq!(parse("1e3"), Some(1000.0));
        assert_eq!(parse("-Infinity"), Some(f64::NEG_INFINITY));
        assert!(parse("nan").unwrap().is_nan());
        assert_eq!(parse("\u{a0}\u{2028}7\u{85}\u{b}"), Some(7.0));
        for bad in
            ["", "_1", "1_", "1__0", "\u{1c}6", "6\u{1f}", "Wed, 21 Oct 2015 07:28:00 GMT", "0x10", "1.5.2"]
        {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
