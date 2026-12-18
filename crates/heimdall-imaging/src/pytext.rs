//! The few Python string behaviours the ported messages and parsers depend on.

/// Python's `str.isspace` for one character: Unicode White_Space plus the ASCII separators
/// U+001C..U+001F, which Python counts and Rust doesn't.
pub(crate) fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Whether Python's `repr` escapes the character. Exact for controls, separators, spaces and the
/// common format characters; private-use and unassigned code points are printed as they are.
fn py_unprintable(c: char) -> bool {
    c.is_control()
        || (py_isspace(c) && c != ' ')
        || matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{180e}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}')
        || matches!(c, '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

/// Python's `repr(str)`: single quotes unless the text holds a single quote and no double quote.
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if py_unprintable(c) => {
                let n = u32::from(c);
                if n <= 0xff {
                    out.push_str(&format!("\\x{n:02x}"));
                } else if n <= 0xffff {
                    out.push_str(&format!("\\u{n:04x}"));
                } else {
                    out.push_str(&format!("\\U{n:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `float(text)` for a decimal string: surrounding whitespace is ignored and single
/// underscores between digits are allowed; `inf` and `nan` in any case. `None` where Python raises.
pub(crate) fn py_float(text: &str) -> Option<f64> {
    let text = text.trim_matches(py_isspace);
    if text.contains('_') {
        let chars: Vec<char> = text.chars().collect();
        let between_digits = |i: usize| {
            i > 0 && i + 1 < chars.len() && chars[i - 1].is_ascii_digit() && chars[i + 1].is_ascii_digit()
        };
        if chars.iter().enumerate().any(|(i, &c)| c == '_' && !between_digits(i)) {
            return None;
        }
        return text.replace('_', "").parse().ok();
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_matches_python() {
        assert_eq!(py_repr("crop C3"), "'crop C3'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("it's \"x\""), "'it\\'s \"x\"'");
        assert_eq!(py_repr("a\\b\n"), "'a\\\\b\\n'");
        assert_eq!(py_repr("\u{0}\u{7f}\u{a0}\u{ad}é"), "'\\x00\\x7f\\xa0\\xadé'");
        assert_eq!(py_repr("\u{200b}\u{1F600}"), "'\\u200b\u{1F600}'");
    }

    #[test]
    fn float_matches_python() {
        assert_eq!(py_float(" 1.5\n"), Some(1.5));
        assert_eq!(py_float("1_000.2_5"), Some(1000.25));
        assert_eq!(py_float("-INF"), Some(f64::NEG_INFINITY));
        assert!(py_float("nan").is_some_and(f64::is_nan));
        for bad in ["", "_1", "1_", "1__0", "1_.5", "1._5", "a", "1e", "0x10"] {
            assert_eq!(py_float(bad), None, "{bad}");
        }
    }
}
