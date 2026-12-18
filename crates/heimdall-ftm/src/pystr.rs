//! Python's `str` methods where they differ from Rust's: what counts as whitespace, case folding,
//! the character classes, and `repr()`. The reference code relies on each of these, so the port
//! does them Python's way instead of the nearest Rust method.

use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::data::UNICODE;

/// `str.isspace()` for one character: Unicode white space plus the four ASCII separators
/// (U+001C to U+001F) that Rust's `char::is_whitespace` leaves out.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `str.split()` with no argument: runs of whitespace separate, and none are kept.
pub fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_space).filter(|part| !part.is_empty())
}

/// `" ".join(text.split())`.
pub fn squash(text: &str) -> String {
    split(text).collect::<Vec<_>>().join(" ")
}

/// `str.casefold()`, from the table of the Python version the fixtures were written with.
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match UNICODE.casefold.get(&c) {
            Some(folded) => out.push_str(folded),
            None => out.push(c),
        }
    }
    out
}

/// `str.lower()`. Rust and Python both apply the full Unicode mapping, final sigma included.
pub fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// `str.upper()`.
pub fn upper(text: &str) -> String {
    text.to_uppercase()
}

pub(crate) fn is_mark(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Mark
}

/// `str.isalnum()` for one character, which is also `\w` in Python's `re` without the underscore:
/// any letter or number category.
pub fn is_alnum(c: char) -> bool {
    matches!(c.general_category_group(), GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number)
}

/// `\w` in Python's `re`.
pub(crate) fn is_word(c: char) -> bool {
    c == '_' || is_alnum(c)
}

/// `\d` in Python's `re`, and what `int()` reads as a digit: any decimal digit (category Nd).
pub(crate) fn is_decimal(c: char) -> bool {
    c.general_category() == GeneralCategory::DecimalNumber
}

/// The value of a decimal digit in any script (`٣` is 3).
pub(crate) fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return c.to_digit(10);
    }
    if !is_decimal(c) {
        return None;
    }
    // Decimal digits come in blocks of ten, zero first; adjacent blocks form one longer run.
    let mut start = c as u32;
    while start > 0 && char::from_u32(start - 1).is_some_and(is_decimal) {
        start -= 1;
    }
    Some(((c as u32) - start) % 10)
}

/// `str.isdigit()` for one character: decimal digits and the other digit forms (superscripts, ...).
pub(crate) fn is_digit(c: char) -> bool {
    is_decimal(c) || UNICODE.digit_extra.contains(c)
}

/// `float(text)`: surrounding whitespace, a sign, digits of any script with single underscores
/// between them, a fraction, an exponent, or `inf`, `infinity` and `nan` in any case.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    // Python first rewrites non-ASCII spaces and digits to ASCII ones; any other non-ASCII
    // character (and DEL, by the way it tests) ends the number.
    let mut ascii = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            _ if (c as u32) < 127 => ascii.push(c),
            _ if text.is_ascii() => ascii.push(c),
            _ if is_space(c) => ascii.push(' '),
            _ => ascii.push(char::from_digit(decimal_value(c)?, 10)?),
        }
    }
    let number = ascii.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    // An underscore has a digit on both sides.
    let bytes = number.as_bytes();
    for (at, _) in number.match_indices('_') {
        let digit = |index: Option<usize>| index.and_then(|i| bytes.get(i)).is_some_and(u8::is_ascii_digit);
        if !digit(at.checked_sub(1)) || !digit(Some(at + 1)) {
            return None;
        }
    }
    let number = number.replace('_', "");
    // Rust reads the same grammar from here on, apart from a bare sign-less "infinity" spelling
    // both accept; an empty string and a lone sign or point fail in both.
    number.parse().ok()
}

/// `str.isprintable()` for one character.
fn is_printable(c: char) -> bool {
    use GeneralCategory as G;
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

/// `repr(text)`: the quoting Python shows a string with, which error messages carry.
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
            c if c.is_ascii() => out.push(c),
            c if is_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// The first `count` characters, as `text[:count]` slices in Python.
pub(crate) fn prefix(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// `len(text)` in Python: code points, not bytes.
pub(crate) fn len(text: &str) -> usize {
    text.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_is_pythons() {
        assert_eq!(strip("\u{1c} a\u{a0}\u{1f}"), "a");
        assert_eq!(split(" a\u{1d}b \t c ").collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(squash("  Jane \u{2003} Doe "), "Jane Doe");
        assert!(!is_space('\u{200b}'));
    }

    #[test]
    fn casefold_is_the_full_folding() {
        assert_eq!(casefold("Straße ΣΑΣ İ"), "strasse σασ i\u{307}");
        assert_eq!(lower("ΣΑΣ"), "σας");
    }

    #[test]
    fn repr_quotes_like_python() {
        assert_eq!(repr("colour"), "'colour'");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("it's \"x\""), "'it\\'s \"x\"'");
        assert_eq!(repr("a\tb\u{0}\u{e9}\u{a0}\u{200b}"), "'a\\tb\\x00é\\xa0\\u200b'");
    }

    #[test]
    fn digits_of_any_script_have_values() {
        assert_eq!(parse_float(" ١٢ "), Some(12.0));
        assert_eq!(parse_float("1_000.5"), Some(1000.5));
        assert_eq!(parse_float("\u{a0}-３e2\n"), Some(-300.0));
        assert_eq!(parse_float("+.5").zip(parse_float("5.")), Some((0.5, 5.0)));
        assert!(
            parse_float("-Infinity").is_some_and(f64::is_infinite)
                && parse_float("NaN").is_some_and(f64::is_nan)
        );
        for bad in ["", " ", "1__0", "_1", "1_", "1_.0", "0x10", "1e", ".", "１²", "\u{1c}1", "1 2"] {
            assert_eq!(parse_float(bad), None, "{bad:?}");
        }
        assert_eq!(decimal_value('٣'), Some(3));
        assert!(is_digit('²') && !is_decimal('²'));
    }
}
