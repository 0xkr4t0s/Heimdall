//! The tables under `data/`, written by `scripts/rust_parity/ftm_data.py` from the Python libraries
//! this crate replaces. They are compiled in and read once, on first use.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;
use serde::de::DeserializeOwned;

fn load<T: DeserializeOwned>(name: &str, text: &str) -> T {
    match serde_json::from_str(text) {
        Ok(value) => value,
        // The files are part of the crate and a unit test reads each one.
        Err(err) => panic!("data/{name} does not match its type: {err}"),
    }
}

/// Inclusive code point runs, sorted.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub(crate) struct Ranges(Vec<(u32, u32)>);

impl Ranges {
    pub(crate) fn contains(&self, c: char) -> bool {
        let cp = c as u32;
        self.0
            .binary_search_by(|&(first, last)| {
                if cp < first {
                    std::cmp::Ordering::Greater
                } else if cp > last {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
}

fn char_map<'de, D: serde::Deserializer<'de>>(de: D) -> Result<HashMap<char, String>, D::Error> {
    let pairs: Vec<(u32, String)> = Vec::deserialize(de)?;
    Ok(pairs.into_iter().filter_map(|(cp, text)| Some((char::from_u32(cp)?, text))).collect())
}

#[derive(Debug, Deserialize)]
pub(crate) struct UnicodeTables {
    #[serde(deserialize_with = "char_map")]
    pub casefold: HashMap<char, String>,
    pub digit_extra: Ranges,
    pub idna_map_to_nothing: Ranges,
    #[serde(deserialize_with = "char_map")]
    pub idna_casefold: HashMap<char, String>,
    pub idna_prohibited: Ranges,
    pub idna_rand_al: Ranges,
    pub idna_l: Ranges,
    pub idna_unassigned: Ranges,
}

pub(crate) static UNICODE: LazyLock<UnicodeTables> =
    LazyLock::new(|| load("unicode.json", include_str!("../data/unicode.json")));

#[derive(Debug, Deserialize)]
pub(crate) struct Territories {
    pub codes: HashMap<String, String>,
    pub names: HashMap<String, String>,
    pub names_untransliterated: HashMap<String, String>,
    /// Latin for each letter (with its marks) of the other scripts that get transliterated.
    pub latinize: HashMap<String, String>,
    /// Territory code to the country code FollowTheMoney files it under, if any.
    pub territories: HashMap<String, Option<String>>,
    pub countries: HashMap<String, String>,
    pub skip_characters: String,
}

pub(crate) static TERRITORIES: LazyLock<Territories> =
    LazyLock::new(|| load("territories.json", include_str!("../data/territories.json")));

#[derive(Debug, Deserialize)]
pub(crate) struct Languages {
    pub languages: HashSet<String>,
    pub synonyms: HashMap<String, String>,
}

pub(crate) static LANGUAGES: LazyLock<Languages> =
    LazyLock::new(|| load("languages.json", include_str!("../data/languages.json")));

#[derive(Debug, Deserialize)]
pub(crate) struct Enums {
    pub topics: HashMap<String, String>,
    pub genders: HashSet<String>,
    pub gender_lookup: HashMap<String, String>,
    pub mime_replace: HashMap<String, String>,
    pub mime_default: String,
}

pub(crate) static ENUMS: LazyLock<Enums> =
    LazyLock::new(|| load("enums.json", include_str!("../data/enums.json")));

/// A number pattern with the lengths it allows: `[pattern, lengths, local-only lengths]`.
#[derive(Debug, Deserialize)]
pub(crate) struct PhoneDesc(pub String, pub Vec<i32>, pub Vec<i32>);

/// How numbers of a pattern are written: `[pattern, template, leading digits, national prefix rule]`.
#[derive(Debug, Deserialize)]
pub(crate) struct PhoneFormat(pub String, pub String, pub Option<String>, pub Option<String>);

#[derive(Debug, Deserialize)]
pub(crate) struct PhoneRegion {
    pub country_code: u32,
    pub general: Option<PhoneDesc>,
    /// By number type (`fixed_line`, `mobile`, ...); a type the region doesn't have is left out.
    pub types: HashMap<String, PhoneDesc>,
    pub formats: Vec<PhoneFormat>,
    /// Where the international format differs from the national one.
    #[serde(default)]
    pub intl_formats: Vec<PhoneFormat>,
    #[serde(default)]
    pub same_mobile_and_fixed_line: bool,
    pub international_prefix: Option<String>,
    pub national_prefix_for_parsing: Option<String>,
    pub national_prefix_transform_rule: Option<String>,
    pub leading_digits: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Phones {
    /// The parser's viable-number and extension patterns, as the Python library compiles them
    /// (case-insensitively), and what each of their letters matches under Python's rules.
    pub valid_number: String,
    pub extension: String,
    pub ignore_case: HashMap<char, String>,
    pub regions: HashMap<String, PhoneRegion>,
    pub nongeo: HashMap<String, PhoneRegion>,
    pub country_code_to_regions: HashMap<String, Vec<String>>,
}

pub(crate) static PHONES: LazyLock<Phones> =
    LazyLock::new(|| load("phone.json", include_str!("../data/phone.json")));

#[derive(Debug, Deserialize)]
pub(crate) struct Transliteration {
    pub chars: HashMap<char, String>,
    pub hangul_lead: Vec<String>,
    pub hangul_vowel: Vec<String>,
    pub hangul_tail: Vec<String>,
}

pub(crate) static TRANSLITERATION: LazyLock<Transliteration> =
    LazyLock::new(|| load("transliteration.json", include_str!("../data/transliteration.json")));

#[derive(Debug, Deserialize)]
pub(crate) struct PublicSuffixes {
    pub icann: HashSet<String>,
    pub private: HashSet<String>,
    pub max_labels: usize,
    pub max_labels_icann: usize,
}

pub(crate) static PUBLIC_SUFFIXES: LazyLock<PublicSuffixes> =
    LazyLock::new(|| load("public_suffixes.json", include_str!("../data/public_suffixes.json")));

/// The library versions the tables were read from.
pub static VERSIONS: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| load("versions.json", include_str!("../data/versions.json")));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_loads() {
        assert!(UNICODE.casefold.len() > 1000);
        assert!(TERRITORIES.codes.contains_key("gb"));
        assert!(LANGUAGES.languages.contains("eng"));
        assert!(ENUMS.topics.contains_key("role.pep"));
        assert!(PHONES.regions.contains_key("GB"));
        assert!(TRANSLITERATION.chars.contains_key(&'é'));
        assert!(PUBLIC_SUFFIXES.icann.contains("co.uk"));
        assert_eq!(VERSIONS["followthemoney"], "4.11.0");
    }

    #[test]
    fn ranges_find_their_ends() {
        let ranges = Ranges(vec![(10, 12), (20, 20)]);
        for (cp, inside) in [(9, false), (10, true), (12, true), (13, false), (20, true), (21, false)] {
            assert_eq!(ranges.contains(char::from_u32(cp).unwrap()), inside, "{cp}");
        }
    }
}
