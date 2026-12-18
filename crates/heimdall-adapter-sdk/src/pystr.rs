//! Python's text rules where the kits depend on them: what `str.isspace()` and the `\s` of a `re`
//! pattern count as whitespace, `str.strip()`, and the value of a Unicode digit that `\d` and
//! `int()` accept.

use std::sync::LazyLock;

use regex::Regex;

/// Python's whitespace: Rust's (the Unicode `White_Space` property) plus the four ASCII separators
/// `\x1c`–`\x1f`, which `str.isspace()` and `re`'s `\s` also count.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// The `\s` of a Python `re` pattern on `str`, for use inside a Rust regex.
pub const SPACE_CLASS: &str = r"[\s\x1c-\x1f]";

/// `str.strip()` with no argument.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `str.strip(chars)`.
pub fn strip_chars<'a>(text: &'a str, chars: &str) -> &'a str {
    text.trim_matches(|c| chars.contains(c))
}

/// `re.sub(r"\s+", " ", text)`.
pub fn collapse_space(text: &str) -> String {
    static SPACES: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(&format!("{SPACE_CLASS}+")).unwrap()
    });
    SPACES.replace_all(text, " ").into_owned()
}

/// `text[:n]`: the first `n` characters (Python counts code points).
pub fn prefix(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// `len(text)`.
pub fn len(text: &str) -> usize {
    text.chars().count()
}

static DIGIT: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"^\d$").unwrap()
});

/// The value of a character in Unicode's decimal digits (`Nd`, Python's `\d`), as `int()` reads it.
/// Every `Nd` block is a run of whole 0–9 sequences, so the value is the character's place in its
/// run, counted modulo 10.
pub fn digit_value(c: char) -> Option<u32> {
    if let Some(d) = c.to_digit(10) {
        return Some(d);
    }
    let mut buf = [0u8; 4];
    if !DIGIT.is_match(c.encode_utf8(&mut buf)) {
        return None;
    }
    let mut before = 0u32;
    let mut cp = u32::from(c);
    while let Some(prev) = cp.checked_sub(1).and_then(char::from_u32) {
        if !DIGIT.is_match(prev.encode_utf8(&mut buf)) {
            break;
        }
        before += 1;
        cp -= 1;
    }
    Some(before % 10)
}

/// `int(text)` for a run of `\d` characters, or None when it doesn't fit in a `u64` (Python's ints
/// have no bound).
pub fn parse_digits(text: &str) -> Option<u64> {
    let mut value: u64 = 0;
    for c in text.chars() {
        value = value.checked_mul(10)?.checked_add(u64::from(digit_value(c)?))?;
    }
    Some(value)
}

fn is_printable(c: char) -> bool {
    use unicode_properties::{GeneralCategory as G, UnicodeGeneralCategory};
    c == ' '
        || !matches!(
            c.general_category(),
            G::Control
                | G::Format
                | G::Surrogate
                | G::PrivateUse
                | G::Unassigned
                | G::LineSeparator
                | G::ParagraphSeparator
                | G::SpaceSeparator
        )
}

/// `repr(text)`: the quoting Python shows a string with, which messages carry.
pub fn repr(text: &str) -> String {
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
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_ascii() || is_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_whitespace_includes_the_ascii_separators() {
        assert_eq!(strip("\x1c a \u{3000}"), "a");
        assert_eq!(collapse_space("a\x1f\n b"), "a b");
        assert!(!is_space('\u{200b}'));
    }

    #[test]
    fn unicode_digits_read_as_int_reads_them() {
        assert_eq!(parse_digits("474"), Some(474));
        assert_eq!(parse_digits("\u{0663}\u{0660}"), Some(30)); // Arabic-Indic 3 0
        assert_eq!(parse_digits("\u{1D7D9}"), Some(1)); // mathematical double-struck 1
        assert_eq!(parse_digits("\u{1D7E1}"), Some(9));
        assert_eq!(parse_digits("\u{1D7E2}"), Some(0)); // the next run starts at 0
        assert_eq!(parse_digits("x"), None);
        assert_eq!(parse_digits("99999999999999999999999"), None);
    }

    #[test]
    fn prefix_counts_characters() {
        assert_eq!(prefix("héllo", 2), "hé");
        assert_eq!(prefix("ab", 5), "ab");
    }
}
