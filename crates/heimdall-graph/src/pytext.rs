//! The few Python `str` behaviours the graph's messages and orderings carry: `strip()`, `repr()`,
//! `text[:n]` and `casefold()`. `heimdall-ftm` holds exact versions of these but keeps them
//! private, so they are repeated here (casefold without its table: see [`casefold`]).

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// `str.isspace()` for one character.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text[:count]`: the first `count` characters.
pub fn prefix(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// `str.casefold()`, as lower case of upper case, which equals the Unicode case folding for every
/// character but three groups, handled first: Cherokee letters fold to upper case, dotless `ı`
/// stays itself, and capital `ẞ` folds to `ss`. Used only to order cross-case matches by caption.
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{13a0}'..='\u{13f5}' | '\u{13f8}'..='\u{13fd}' | '\u{ab70}'..='\u{abbf}' => {
                out.extend(c.to_uppercase())
            }
            '\u{131}' => out.push(c),
            '\u{1e9e}' => out.push_str("ss"),
            _ => out.push_str(&c.to_uppercase().collect::<String>().to_lowercase()),
        }
    }
    out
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

/// `repr(text)`.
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

/// `repr()` of a list of integers: `[1, 2]`.
pub fn repr_ints(items: &[i64]) -> String {
    format!("[{}]", items.iter().map(i64::to_string).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_text() {
        assert_eq!(strip("\u{1c} a\u{a0}\u{1f}"), "a");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("a'b\"c\n\u{7f}\u{a0}é☃\u{200b}"), "'a\\'b\"c\\n\\x7f\\xa0é☃\\u200b'");
        assert_eq!(prefix("äbc", 2), "äb");
        assert_eq!(casefold("Straße ΣΑΣ ﬀ"), "strasse σασ ff");
        assert_eq!(casefold("\u{131}\u{1e9e}\u{13a0}\u{ab70}\u{13f8}"), "\u{131}ss\u{13a0}\u{13a0}\u{13f0}");
        assert_eq!(repr_ints(&[3, 10]), "[3, 10]");
        assert_eq!(repr_ints(&[]), "[]");
    }
}
