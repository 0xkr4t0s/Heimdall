//! Text in the form in which it is compared, so that case, accents, punctuation, spacing and the common
//! ways to encode a value don't hide it.

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// The least a value has to say for itself to be looked for: four letters or digits, or two characters of
/// a script that writes a word in one or two.
pub const MIN_WEIGHT: usize = 4;
/// From this length on, a value is found with its words run together or split otherwise.
const RUN_TOGETHER: usize = 8;
/// The same for a value with a digit in it, such as a number plate.
const CODE: usize = 6;
/// The shortest number compared by its digits alone, and how many of a longer one's last digits count:
/// the rest is the country's or the trunk's prefix, which is written in many ways.
pub const MIN_DIGITS: usize = 7;
const LAST_DIGITS: usize = 8;
/// The shortest stretch that is read as base64 or hexadecimal.
const ENCODED: usize = 8;
/// How many encodings on top of each other are undone.
const DEPTH: usize = 3;

/// A text ready to compare.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plain {
    /// Its words, with a space before and after each: `" jane doe "`.
    words: String,
    /// The same without spaces.
    joined: String,
    /// Its digits, with a `|` between numbers.
    digits: String,
}

/// The character's digit, also in the Arabic and Devanagari forms.
fn digit(c: char) -> Option<char> {
    if c.is_ascii_digit() {
        return Some(c);
    }
    let start = [0x0660, 0x06F0, 0x0966].into_iter().find(|s| (*s..*s + 10).contains(&u32::from(c)))?;
    char::from_digit(u32::from(c) - start, 10)
}

/// Scripts written without spaces between words: each character counts as a word.
fn alone(c: char) -> bool {
    matches!(u32::from(c),
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF // Thai, Lao, Burmese, Khmer
        | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

/// The words of a text, in lower case and without accents.
pub fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    // Compatibility forms first (full-width letters), then lower case, then the accents that brings.
    let plain = text.nfkd().flat_map(char::to_lowercase).nfkd().filter(|c| !is_combining_mark(*c));
    for c in plain {
        if alone(c) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            out.push(c.to_string());
        } else if let Some(d) = digit(c) {
            word.push(d);
        } else if c.is_alphanumeric() {
            match c {
                'ß' => word.push_str("ss"),
                'æ' => word.push_str("ae"),
                'œ' => word.push_str("oe"),
                'ø' => word.push('o'),
                'ł' => word.push('l'),
                'đ' | 'ð' => word.push('d'),
                'ı' => word.push('i'),
                c => word.push(c),
            }
        } else if !invisible(c) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// Characters that take no room, which would otherwise split a word unseen.
pub fn invisible(c: char) -> bool {
    matches!(u32::from(c), 0x00AD | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0xFEFF)
        || (0xE0000..=0xE007F).contains(&u32::from(c))
}

/// How much words say, see [`MIN_WEIGHT`].
pub fn weight<S: AsRef<str>>(words: &[S]) -> usize {
    words.iter().flat_map(|w| w.as_ref().chars()).map(|c| if alone(c) { 2 } else { 1 }).sum()
}

fn digits(text: &str) -> String {
    let mut out = String::new();
    for c in text.nfkc() {
        if let Some(d) = digit(c) {
            out.push(d);
        } else if !(c.is_whitespace() || invisible(c) || "-./()+_–\u{2011}".contains(c))
            && !out.ends_with('|')
        {
            out.push('|');
        }
    }
    out
}

impl Plain {
    pub fn new(text: &str) -> Self {
        Self::of(&words(text), digits(text))
    }

    fn of(words: &[String], digits: String) -> Self {
        let mut spaced = String::from(" ");
        for word in words {
            spaced.push_str(word);
            spaced.push(' ');
        }
        Self { words: spaced, joined: words.concat(), digits }
    }

    /// Whether these words are in it, one after the other.
    pub fn has_words(&self, words: &str) -> bool {
        self.words.contains(words)
    }

    /// Whether `value` is in it, by its words, run together or by its digits.
    pub fn has(&self, value: &Self) -> bool {
        if value.joined.is_empty() {
            return false;
        }
        if self.words.contains(&value.words) {
            return true;
        }
        let long = value.joined.chars().count();
        let code = value.joined.contains(|c: char| c.is_ascii_digit());
        if (long >= RUN_TOGETHER || (code && long >= CODE)) && self.joined.contains(&value.joined) {
            return true;
        }
        value.number().is_some_and(|n| self.digits.split('|').any(|run| run.contains(n)))
    }

    /// The digits it is known by when it is a number, such as a phone's.
    fn number(&self) -> Option<&str> {
        let digits = self.digits.trim_matches('|');
        let count = digits.len();
        if digits.contains('|') || count < MIN_DIGITS || count * 2 < self.joined.chars().count() {
            return None;
        }
        Some(if count > LAST_DIGITS { &digits[count - LAST_DIGITS..] } else { digits })
    }

    /// The words with a space before and after each.
    pub fn as_words(&self) -> &str {
        &self.words
    }

    pub fn weight(&self) -> usize {
        weight(&[self.joined.as_str()])
    }
}

/// The readings of a text: as it is, and what is written in it with `%` signs, in base64 or in hexadecimal,
/// also when it was encoded more than once.
pub fn readings(text: &str) -> Vec<Plain> {
    let mut out = vec![Plain::new(text)];
    let mut texts = vec![text.to_owned()];
    for _ in 0..DEPTH {
        texts = texts.iter().flat_map(|t| decoded(t)).collect();
        out.extend(texts.iter().map(|t| Plain::new(t)));
    }
    out
}

fn decoded(text: &str) -> Vec<String> {
    let mut out: Vec<String> = percent(text).into_iter().collect();
    // `/`, `-`, `+` and `_` can be base64's own, or stand between it and the rest of an address.
    let whole = text.split(|c: char| !(c.is_ascii_alphanumeric() || "+/-_".contains(c)));
    let parts = text.split(|c: char| !c.is_ascii_alphanumeric());
    let long: BTreeSet<&str> = whole.chain(parts).filter(|part| part.len() >= ENCODED).collect();
    for part in long {
        out.extend([hexadecimal(part), base64_text(part)].into_iter().flatten());
    }
    out
}

fn percent(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let hex = |i: usize| bytes.get(i).and_then(|b| char::from(*b).to_digit(16));
    let mut out = Vec::with_capacity(bytes.len());
    let (mut i, mut found) = (0, false);
    while i < bytes.len() {
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or_default());
                found = true;
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    found.then(|| String::from_utf8_lossy(&out).into_owned())
}

/// Bytes that are text somebody could have written.
fn readable(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes).ok().filter(|t| !t.contains(|c: char| c.is_control() && !c.is_whitespace()))
}

fn hexadecimal(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| text.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
    readable((0..text.len()).step_by(2).map(byte).collect::<Option<_>>()?)
}

fn base64_text(text: &str) -> Option<String> {
    let config = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    let web = text.contains(['-', '_']);
    let alphabet = if web { alphabet::URL_SAFE } else { alphabet::STANDARD };
    readable(GeneralPurpose::new(&alphabet, config).decode(text).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(text: &str, value: &str) -> bool {
        readings(text).iter().any(|r| r.has(&Plain::new(value)))
    }

    #[test]
    fn ai013_a_value_is_found_however_it_is_written() {
        for text in [
            "Jane Doe",
            "who is JANE   DOE?",
            "jane.doe",
            "Ｊａｎｅ Ｄｏｅ",
            "Jané Dõe",
            "J\u{200b}ane D\u{ad}oe",
            "https://x.test/?q=Jane%20Doe&n=1",
            "https://x.test/%4a%61%6e%65+%44oe",
            "see SmFuZSBEb2U= there",
            "SmFuZSBEb2U",
            "4a616e6520446f65",
            "https://x.test/?q=Jane%252520Doe",
            "https://x.test/?q=SmFuZSBEb2U%3D",
            "https://x.test/a/SmFuZSBEb2U=?b=1",
            "https://x.test/id_4a616e6520446f65",
        ] {
            assert!(has(text, "Jane Doe"), "{text}");
        }
        assert!(has("müllerstrasse 12", "Müllerstraße 12") && has("MULLERSTRASSE 12", "Müllerstraße 12"));
        assert!(has("J a n e M i l l e r", "Jane Miller") && has("janemiller1980", "Jane Miller"));
        assert!(has("在北京的王伟先生", "王伟") && has("id C01-X00 T47", "C01X00T47"));
    }

    #[test]
    fn ai013_other_words_are_not_the_value() {
        for (text, value) in [
            ("Doe, a deer", "Jane Doe"),
            ("Janet Doering", "Jane Doe"),
            ("Hannover", "Anno"),
            ("Bahnhofstrasse 121", "Bahnhofstrasse 12 a"),
            ("a sign in white", "sig"),
            ("", "Jane Doe"),
        ] {
            assert!(!has(text, value), "{text} / {value}");
        }
        assert!(!has("Jane Doe", "") && !has("Jane Doe", "?!"));
    }

    #[test]
    fn ai013_a_number_is_found_by_its_last_digits() {
        for text in
            ["+49 (0)170 123-4567", "01701234567", "0049.170.1234567", "tel:+491701234567;x", "٠١٧٠١٢٣٤٥٦٧"]
        {
            assert!(has(text, "+49 170 1234567"), "{text}");
        }
        assert!(!has("0170 1234568", "+49 170 1234567") && !has("1234, 5678 and 90", "+49 1234 567890"));
        // Mostly letters: its digits alone say nothing.
        assert!(!has("12345678", "Warehouse at gate 1234 5678"));
    }

    #[test]
    fn ai013_weight_counts_a_character_that_is_a_word_twice() {
        assert_eq!(
            (Plain::new("Anna").weight(), Plain::new("王伟").weight(), Plain::new("Bo").weight()),
            (4, 4, 2)
        );
    }
}
