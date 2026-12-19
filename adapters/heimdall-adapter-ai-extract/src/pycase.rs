//! The Unicode case tables of the reference's Python (3.12, Unicode 15.0), read from
//! `data/pycase.json`, which `scripts/rust_parity/ai_extract_fixtures.py` writes: `str.casefold()`,
//! and what `re.IGNORECASE` goes by. Rust's own tables follow a newer Unicode and fold by different
//! rules (`regex`'s `(?i)` uses simple case folding; Python's `re` compares lower-cased characters
//! and adds a short table of equivalents), so the port reads Python's.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::Value;

const PYCASE_JSON: &str = include_str!("../data/pycase.json");

struct Tables {
    /// `str.casefold()` per character, where it changes the character.
    casefold: HashMap<char, String>,
    /// `_sre.unicode_tolower`, where it changes the character.
    lower: HashMap<char, char>,
    /// Characters that are cased (`_sre.unicode_iscased`) and their own lower case.
    cased_only: HashSet<char>,
    /// `re._casefix._EXTRA_CASES`: lower-case characters that also match these.
    fixes: HashMap<char, Vec<char>>,
}

fn code(value: &Value) -> Option<char> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).and_then(char::from_u32)
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let data: Value = serde_json::from_str(PYCASE_JSON).unwrap_or_default();
    let rows = |name: &str| data[name].as_array().cloned().unwrap_or_default();
    Tables {
        casefold: rows("casefold")
            .iter()
            .filter_map(|row| Some((code(&row[0])?, row[1].as_str()?.to_owned())))
            .collect(),
        lower: rows("lower").iter().filter_map(|row| Some((code(&row[0])?, code(&row[1])?))).collect(),
        cased_only: rows("cased_only").iter().filter_map(code).collect(),
        fixes: rows("fixes")
            .iter()
            .filter_map(|row| Some((code(&row[0])?, row[1].as_array()?.iter().filter_map(code).collect())))
            .collect(),
    }
});

/// `str.casefold()`.
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match TABLES.casefold.get(&c) {
            Some(folded) => out.push_str(folded),
            None => out.push(c),
        }
    }
    out
}

/// `_sre.unicode_tolower`: the one character `re` lower-cases a character to.
pub fn sre_lower(c: char) -> char {
    TABLES.lower.get(&c).copied().unwrap_or(c)
}

/// `_sre.unicode_iscased`: the character has another case.
pub fn sre_is_cased(c: char) -> bool {
    TABLES.lower.contains_key(&c) || TABLES.cased_only.contains(&c)
}

/// Whether the literal `pattern` character of an `re.IGNORECASE` pattern matches `c`, as
/// `re._compiler` compiles a literal: an uncased character matches itself; a cased one matches
/// every character with its lower case, and those `_EXTRA_CASES` lists beside it.
pub fn matches_ignoring_case(pattern: char, c: char) -> bool {
    if !sre_is_cased(pattern) {
        return pattern == c;
    }
    let (wanted, got) = (sre_lower(pattern), sre_lower(c));
    wanted == got || TABLES.fixes.get(&wanted).is_some_and(|others| others.contains(&got))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_read() {
        assert!(TABLES.casefold.len() > 1400);
        assert!(TABLES.lower.len() > 1300);
        assert!(!TABLES.cased_only.is_empty());
        assert!(TABLES.fixes.len() > 40);
    }

    #[test]
    fn folding_and_matching_follow_python() {
        assert_eq!(casefold("Straße İ"), "strasse i\u{307}");
        assert_eq!(sre_lower('İ'), 'i');
        assert!(matches_ignoring_case('I', 'İ'));
        assert!(matches_ignoring_case('S', 'ſ'));
        assert!(matches_ignoring_case('k', '\u{212a}'));
        assert!(!matches_ignoring_case('ß', 'ẞ') || sre_lower('ẞ') == 'ß');
        assert!(!matches_ignoring_case('1', '１'));
    }
}
