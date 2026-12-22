//! Names as the matcher compares them, and the keys candidates are looked up by. Pure.
//!
//! A name becomes a list of [`Word`]s: case folded, without marks or punctuation, in Latin letters
//! where the script has a letter-by-letter transliteration (Cyrillic, Greek, Armenian, Georgian,
//! Hangul). Arabic, Chinese and other scripts stay as they are and only meet a listed name in the
//! same script, which OpenSanctions has for most people listed under one.

use std::collections::BTreeSet;

use heimdall_ftm::names::ascii_form;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Whether a name is a person's or an organisation's: only the latter has legal forms and words
/// such as "trading" that say little.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Person,
    Organisation,
}

/// Company forms, dropped from an organisation's name.
const LEGAL_FORMS: [&str; 62] = [
    "ab",
    "ag",
    "aktiengesellschaft",
    "ao",
    "aps",
    "as",
    "bv",
    "bvba",
    "co",
    "company",
    "corp",
    "corporation",
    "doo",
    "eood",
    "fze",
    "fzc",
    "fzco",
    "gesellschaft",
    "gmbh",
    "gk",
    "inc",
    "incorporated",
    "jsc",
    "kft",
    "kg",
    "kk",
    "lda",
    "limited",
    "llc",
    "llp",
    "lp",
    "ltd",
    "ltda",
    "mbh",
    "nv",
    "oao",
    "ojsc",
    "ooo",
    "oy",
    "oyj",
    "pao",
    "pjsc",
    "plc",
    "pte",
    "pty",
    "pvt",
    "sa",
    "sae",
    "sal",
    "sarl",
    "sas",
    "sasu",
    "se",
    "sl",
    "spa",
    "srl",
    "sro",
    "tov",
    "ooh",
    "ug",
    "zao",
    "zrt",
];

/// Joining words, dropped from an organisation's name.
const JOINING: [&str; 13] =
    ["the", "of", "and", "for", "de", "la", "le", "der", "die", "das", "und", "et", "del"];

/// Words many organisations share: they count for less.
const COMMON: [&str; 40] = [
    "agency",
    "association",
    "bank",
    "business",
    "center",
    "centre",
    "commercial",
    "committee",
    "construction",
    "development",
    "energy",
    "engineering",
    "enterprise",
    "enterprises",
    "establishment",
    "export",
    "factory",
    "foundation",
    "general",
    "global",
    "group",
    "holding",
    "holdings",
    "import",
    "industrial",
    "industries",
    "industry",
    "institute",
    "international",
    "investment",
    "investments",
    "management",
    "ministry",
    "national",
    "organization",
    "production",
    "services",
    "state",
    "trade",
    "trading",
];

/// What a common word weighs against 1 for any other.
const COMMON_WEIGHT: f64 = 0.4;

/// Titles, dropped from a person's name.
const TITLES: [&str; 12] =
    ["mr", "mrs", "ms", "miss", "dr", "prof", "sir", "sheikh", "shaikh", "haji", "hajji", "mullah"];

/// One word of a name.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// In the compared form.
    pub text: String,
    /// What it sounds like, roughly; empty where that says too little.
    pub sound: String,
    pub weight: f64,
}

impl Word {
    pub fn has_digit(&self) -> bool {
        self.text.chars().any(char::is_numeric)
    }
}

/// A name in the compared form. Without words when it has no letters or numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Name {
    /// As it was given.
    pub original: String,
    pub words: Vec<Word>,
    /// The words run together, as spacing varies ("Abd al-Rahman", "Abdalrahman").
    pub joined: String,
}

impl Name {
    pub fn new(original: &str, kind: Kind) -> Self {
        let all = words(original, kind);
        let kept: Vec<&String> = all
            .iter()
            .filter(|w| match kind {
                Kind::Person => !TITLES.contains(&w.as_str()),
                Kind::Organisation => !LEGAL_FORMS.contains(&w.as_str()) && !JOINING.contains(&w.as_str()),
            })
            .collect();
        // A name made only of such words is compared by them.
        let kept = if kept.is_empty() { all.iter().collect() } else { kept };
        let words: Vec<Word> = kept
            .into_iter()
            .map(|text| Word {
                text: text.clone(),
                sound: sound(text),
                weight: if kind == Kind::Organisation && COMMON.contains(&text.as_str()) {
                    COMMON_WEIGHT
                } else {
                    1.0
                },
            })
            .collect();
        let joined = words.iter().map(|w| w.text.as_str()).collect();
        Self { original: original.to_owned(), words, joined }
    }

    /// The keys a stored name is found by. A change here needs a new [`crate::load::LAYOUT`].
    pub fn keys(&self) -> BTreeSet<String> {
        let mut keys: BTreeSet<String> = self.words.iter().flat_map(word_keys).collect();
        if !self.joined.is_empty() {
            keys.insert(self.joined_key());
        }
        keys
    }

    pub fn joined_key(&self) -> String {
        format!("={}", head(&self.joined, 64))
    }
}

/// A word is looked up by its sound (another spelling) and its beginning (a slip further on).
pub fn word_keys(word: &Word) -> Vec<String> {
    let mut keys = vec![format!("^{}", head(&word.text, 3))];
    if word.has_digit() {
        keys = vec![format!("#{}", head(&word.text, 32))];
    } else if !word.sound.is_empty() {
        keys.push(format!("~{}", head(&word.sound, 32)));
    }
    keys
}

fn head(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(at, _)| &text[..at])
}

/// The words of a text in the compared form. The dotted letters of an organisation's name are one
/// word ("O.O.O."), those of a person's are initials.
fn words(text: &str, kind: Kind) -> Vec<String> {
    let mut latin = String::with_capacity(text.len());
    for c in text.to_lowercase().chars() {
        match english_cyrillic(c) {
            Some(english) => latin.push_str(english),
            None => latin.push(c),
        }
    }
    let plain = ascii_form(&latin);
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    // The last word was one letter and a dot, with nothing after it.
    let mut dotted = false;
    let mut end = |word: &mut String, dotted: &mut bool, by_dot: bool| {
        if !word.is_empty() {
            let single = word.chars().count() == 1;
            match out.last_mut() {
                Some(last) if *dotted && single => last.push_str(word),
                _ => out.push(word.clone()),
            }
            *dotted = kind == Kind::Organisation && single && by_dot;
            word.clear();
        } else {
            *dotted = false;
        }
    };
    for c in plain.nfkd().map(arabic) {
        if is_combining_mark(c)
            || matches!(c, '\'' | '"' | '`' | '’' | '‘' | 'ʼ' | 'ʿ' | 'ʾ' | 'ʹ' | 'ʺ' | 'ـ')
        {
            // Accents, vowel marks and apostrophes don't split a word.
        } else if c.is_alphanumeric() {
            word.push(c);
        } else {
            end(&mut word, &mut dotted, c == '.');
        }
    }
    end(&mut word, &mut dotted, false);
    out
}

/// The letters Arabic and Persian write differently, or loosely.
fn arabic(c: char) -> char {
    match c {
        'ى' | 'ی' => 'ي',
        'ک' => 'ك',
        'ة' => 'ه',
        other => other,
    }
}

/// Cyrillic as English writes it, for the letters the transliteration table writes in the
/// scientific way ("Šojgu" for Шойгу): lists and documents in English have "Shoygu".
fn english_cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'ж' => "zh",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ю' => "yu",
        'я' => "ya",
        'є' => "ye",
        'ї' => "yi",
        'й' | 'ы' => "y",
        'ё' | 'э' => "e",
        'ъ' | 'ь' => "",
        _ => return None,
    })
}

/// A word's consonants in classes that spellings of one name keep: `Mohammed`, `Muhammad` and
/// `Mohamed` are all `mkmt`; `Gaddafi`, `Qadhafi` and `Kadafi` all `ktf`. Empty for a word with
/// fewer than two, and for one that isn't in Latin letters.
fn sound(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    if !chars.iter().all(char::is_ascii_lowercase) {
        return String::new();
    }
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let next = chars.get(i + 1).copied();
        let (class, used) = match (chars[i], next) {
            ('s' | 'c' | 'z', Some('h')) | ('t', Some('s' | 'z')) => ('s', 2),
            ('t', Some('c')) if chars.get(i + 2) == Some(&'h') => ('s', 3),
            ('k' | 'g' | 'q', Some('h')) => ('k', 2),
            ('d' | 't', Some('h')) => ('t', 2),
            ('p', Some('h')) => ('f', 2),
            ('b', Some('h')) => ('p', 2),
            ('c', Some('e' | 'i' | 'y')) | ('s' | 'z', _) => ('s', 1),
            ('c' | 'k' | 'g' | 'q', _) => ('k', 1),
            ('x', _) => {
                out.push('k');
                ('s', 1)
            }
            ('d' | 't', _) => ('t', 1),
            ('b' | 'p', _) => ('p', 1),
            ('f' | 'v' | 'w', _) => ('f', 1),
            // A silent h at the end ("Abdullah").
            ('h', None) => (' ', 1),
            ('h', _) => ('k', 1),
            ('a' | 'e' | 'i' | 'o' | 'u', _) if i == 0 => ('a', 1),
            ('j' | 'y', _) if i == 0 => ('y', 1),
            ('a' | 'e' | 'i' | 'o' | 'u' | 'j' | 'y', _) => (' ', 1),
            (other, _) => (other, 1),
        };
        if class != ' ' && !out.ends_with(class) {
            out.push(class);
        }
        i += used;
    }
    if out.len() < 2 { String::new() } else { out }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn plain(name: &str, kind: Kind) -> Vec<String> {
        Name::new(name, kind).words.into_iter().map(|w| w.text).collect()
    }

    #[test]
    fn inv006_names_lose_case_marks_and_punctuation() {
        assert_eq!(plain("  José  MÜLLER-Łukasz ", Kind::Person), ["jose", "muller", "lukasz"]);
        assert_eq!(plain("O'Brien, Séan", Kind::Person), ["obrien", "sean"]);
        // The accent as a character of its own, and full-width letters.
        assert_eq!(plain("Jose\u{301} Ｋｉｍ", Kind::Person), ["jose", "kim"]);
        assert_eq!(plain("Dr. J. K. Doe", Kind::Person), ["j", "k", "doe"]);
        assert_eq!(plain("—", Kind::Person), Vec::<String>::new());
    }

    #[test]
    fn inv006_cyrillic_is_written_as_english_does() {
        assert_eq!(plain("Сергей Щукин", Kind::Person), ["sergey", "shchukin"]);
        assert_eq!(plain("Юлия Жданова", Kind::Person), ["yuliya", "zhdanova"]);
        assert_eq!(plain("Αθηνά", Kind::Person), ["athena"]);
    }

    #[test]
    fn inv006_other_scripts_are_kept() {
        assert_eq!(plain("王小明", Kind::Person), ["王小明"]);
        // Vowel marks and the Persian letter forms don't tell names apart.
        assert_eq!(plain("مُحَمَّد علی", Kind::Person), plain("محمد علي", Kind::Person));
    }

    #[test]
    fn inv006_legal_forms_are_dropped_and_common_words_count_less() {
        assert_eq!(
            plain("The Northwind Trading Company, L.L.C.", Kind::Organisation),
            ["northwind", "trading"]
        );
        assert_eq!(plain("О.О.О. «Ромашка»", Kind::Organisation), ["romashka"]);
        let weights: Vec<f64> =
            Name::new("Northwind Trading", Kind::Organisation).words.iter().map(|w| w.weight).collect();
        assert_eq!(weights, [1.0, COMMON_WEIGHT]);
        // Nothing else to go by.
        assert_eq!(plain("The Company", Kind::Organisation), ["the", "company"]);
        // A person can be called Sal or Le.
        assert_eq!(plain("Sal Le", Kind::Person), ["sal", "le"]);
    }

    #[test]
    fn inv006_spellings_of_a_name_sound_the_same() {
        for spellings in [
            &["mohammed", "muhammad", "mohamed", "mohamad"][..],
            &["gaddafi", "qadhafi", "kadafi", "gadafy"],
            &["yusuf", "youssef", "yousef", "jusuf"],
            &["mikhail", "mihail"],
            &["aleksandr", "alexander", "aleksander"],
            &["abdullah", "abdulla"],
            &["chukov", "shukow"],
        ] {
            let sounds: BTreeSet<String> = spellings.iter().map(|s| sound(s)).collect();
            assert_eq!(sounds.len(), 1, "{spellings:?}: {sounds:?}");
        }
        assert_ne!(sound("ivan"), sound("igor"));
        // Too little to go by, or not Latin.
        assert_eq!(
            (sound("li"), sound("wu"), sound("王小明")),
            (String::new(), String::new(), String::new())
        );
    }

    #[test]
    fn inv006_keys_hold_no_space() {
        for name in ["Abd al-Rahman  Doe", "王 小明", "Factory No. 7", "a\u{a0}b"] {
            for kind in [Kind::Person, Kind::Organisation] {
                let keys = Name::new(name, kind).keys();
                assert!(!keys.is_empty() && keys.iter().all(|k| !k.contains(' ')), "{keys:?}");
            }
        }
        assert!(Name::new("Factory No. 7", Kind::Organisation).keys().contains("#7"));
    }
}
