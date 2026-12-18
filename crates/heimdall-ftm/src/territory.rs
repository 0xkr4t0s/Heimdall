//! Countries and territories as FollowTheMoney knows them (rigour's territory list): cleaning a
//! `country` value to its code, and the code list itself.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use unicode_normalization::UnicodeNormalization;
use unicode_script::Script;

use crate::data::TERRITORIES;
use crate::names::{latinizable, text_scripts};
use crate::pystr;
use crate::types::squash_spaces;

/// FollowTheMoney's country codes with their English names: ISO 3166-1 alpha-2 in lower case plus
/// the regional, disputed and historic designations the library accepts (`eu`, `xk`, `yucs`).
pub fn countries() -> BTreeMap<&'static str, &'static str> {
    TERRITORIES.countries.iter().map(|(code, name)| (code.as_str(), name.as_str())).collect()
}

/// Whether every script in the text is one that gets transliterated, and whether any isn't Latin.
fn scripts(text: &str) -> (bool, bool) {
    let scripts = text_scripts(text);
    (scripts.iter().all(|&script| latinizable(script)), scripts.iter().any(|&script| script != Script::Latin))
}

/// `CountryType.clean_text`: the code of the country a code, QID or name stands for. A
/// subdivision answers with its country (`gb-eng` is `gb`).
///
/// Python transliterates names in Cyrillic, Greek, Armenian, Georgian and Hangul with ICU before
/// the lookup. Here a spelling the territory list has is found as it is, and any other is
/// transliterated letter by letter, which is what ICU does for all of them but Greek and Hangul.
pub(crate) fn clean_country(text: &str) -> Option<String> {
    let table = &*TERRITORIES;
    let code = pystr::strip(&pystr::lower(text).replace('_', "-")).to_owned();
    let territory = match table.codes.get(&code) {
        Some(found) => found,
        None => lookup_name(text)?,
    };
    table.territories.get(territory)?.clone()
}

/// Letter by letter what ICU's transliterator does to a whole text. That is the same thing for
/// Cyrillic, Georgian and Armenian; Greek and Hangul letters also depend on their neighbours.
fn latinize(text: &str) -> String {
    static LONGEST: LazyLock<usize> =
        LazyLock::new(|| TERRITORIES.latinize.keys().map(|key| key.len()).max().unwrap_or(0));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'text: while let Some(first) = rest.chars().next() {
        let mut size = rest.len().min(*LONGEST);
        while size > 0 {
            if rest.is_char_boundary(size)
                && let Some(latin) = TERRITORIES.latinize.get(&rest[..size])
            {
                out.push_str(latin);
                rest = &rest[size..];
                continue 'text;
            }
            size -= 1;
        }
        out.push(first);
        rest = &rest[first.len_utf8()..];
    }
    out
}

fn lookup_name(name: &str) -> Option<&'static String> {
    let table = &*TERRITORIES;
    // rigour's normalize_territory_name, up to where it would transliterate.
    let folded = pystr::casefold(&name.nfkd().collect::<String>());
    let mut filtered = String::with_capacity(folded.len());
    for c in folded.chars() {
        if table.skip_characters.contains(c) {
            continue;
        }
        filtered.push(if pystr::is_alnum(c) || pystr::is_mark(c) { c } else { ' ' });
    }
    let (all_latinizable, non_latin) = scripts(&filtered);
    let normalized = if !all_latinizable {
        filtered
    } else {
        if non_latin && let Some(listed) = table.names_untransliterated.get(&filtered) {
            return Some(listed);
        }
        let latin = if non_latin { latinize(&filtered) } else { filtered };
        latin.nfkd().filter(|&c| !pystr::is_mark(c)).collect()
    };
    let normalized = squash_spaces(&normalized.nfkc().collect::<String>());
    table.names.get(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_list_has_the_library_extras() {
        let countries = countries();
        assert_eq!(countries["gb"], "United Kingdom");
        for code in ["eu", "xk", "zz", "yucs"] {
            assert!(countries.contains_key(code), "{code}");
        }
    }

    #[test]
    fn codes_and_names_resolve() {
        for (text, code) in
            [("GB", "gb"), ("Deutschland", "de"), ("gb-eng", "gb"), ("Россия", "ru"), ("中国", "cn")]
        {
            assert_eq!(clean_country(text).as_deref(), Some(code), "{text}");
        }
        // Transliterated before the lookup: not a listed spelling, and scripts mixed.
        assert_eq!(clean_country("Україн").as_deref(), Some("ua"));
        assert_eq!(clean_country("Conгo").as_deref(), Some("cg"));
        assert_eq!(clean_country("Narnia"), None);
    }
}
