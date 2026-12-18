//! The bits of Python's text handling the reference relies on: `str.strip()` (Python also strips
//! `\x1c`..`\x1f`), `repr()` of a string, `re.match` with a pattern ending in `$` (which also
//! matches before one final newline), and `int()` of the Unicode decimal digits `\d` matches.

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

/// The text `re.match(pattern + "$")` sees: `text` itself, or `text` without one final `\n`, the
/// first that `full` (anchored at both ends) matches.
pub fn match_dollar<'a>(full: &regex::Regex, text: &'a str) -> Option<regex::Captures<'a>> {
    full.captures(text).or_else(|| text.strip_suffix('\n').and_then(|t| full.captures(t)))
}

/// `int()` of a run of Unicode decimal digits (what `\d` matches in a `str` pattern). Unicode
/// encodes each script's digits as ten consecutive code points from 0 to 9, so a digit's value is
/// its distance from the start of its run, modulo 10.
pub fn py_int_digits(text: &str) -> Option<u64> {
    let mut value: u64 = 0;
    for c in text.chars() {
        let d = digit_value(c)?;
        value = value.checked_mul(10)?.checked_add(u64::from(d))?;
    }
    Some(value)
}

fn digit_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    if c.general_category() != GeneralCategory::DecimalNumber {
        return None;
    }
    let mut start = c as u32;
    while let Some(prev) = start.checked_sub(1).and_then(char::from_u32) {
        if prev.general_category() != GeneralCategory::DecimalNumber {
            break;
        }
        start -= 1;
    }
    Some((c as u32 - start) % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_text_rules() {
        assert_eq!(py_strip("\x1c a \u{a0}"), "a");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a\nb\x00"), "'a\\nb\\x00'");
        assert_eq!(py_int_digits("\u{663}\u{660}"), Some(30));
        assert_eq!(py_int_digits("\u{1d7d9}"), Some(1));
        assert_eq!(py_int_digits("1a"), None);
        let re = regex::Regex::new(r"^(a+)$").unwrap_or_else(|_| unreachable!());
        assert!(match_dollar(&re, "aa\n").is_some());
        assert!(match_dollar(&re, "aa\n\n").is_none());
    }
}
