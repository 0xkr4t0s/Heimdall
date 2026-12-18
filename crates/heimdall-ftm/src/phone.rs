//! The part of libphonenumber the reference code uses, ported from the Python `phonenumbers`
//! package on its own metadata: parsing a number as written (with a region for national
//! notation), the "possible" and "valid" checks, and E.164 output.
//!
//! The functions keep the library's names and order so the two can be read side by side.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use regex::{Regex, RegexBuilder};

use crate::data::{PHONES, PhoneDesc, PhoneRegion};
use crate::pystr;

const MIN_LENGTH_FOR_NSN: usize = 2;
const MAX_LENGTH_FOR_NSN: usize = 17;
const MAX_INPUT_STRING_LENGTH: usize = 250;
const NON_GEO_REGION: &str = "001";
const PLUS_CHARS: [char; 2] = ['+', '\u{ff0b}'];

/// A parsed number: the calling code and the national number as its digits (leading zeros kept).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Number {
    country_code: u32,
    national: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseError {
    InvalidCountryCode,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    Possible,
    PossibleLocalOnly,
    TooShort,
    TooLong,
    Invalid,
}

/// Python's `re.IGNORECASE` for a pattern, spelled out: every letter becomes the set of
/// characters Python matches it with.
fn ignore_case(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            _ => match PHONES.ignore_case.get(&c) {
                Some(same) if in_class => out.push_str(same),
                Some(same) => {
                    out.push('[');
                    out.push_str(same);
                    out.push(']');
                }
                None => out.push(c),
            },
        }
    }
    out
}

fn library_pattern(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(error) => panic!("heimdall-ftm: a phone pattern in data/phone.json does not compile: {error}"),
    }
}

static VALID_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| library_pattern(&format!("^(?:{})$", ignore_case(&PHONES.valid_number))));
static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = PHONES.extension.strip_suffix('$').unwrap_or(&PHONES.extension);
    library_pattern(&format!("(?:{})$", ignore_case(pattern)))
});
static SECOND_NUMBER_START: LazyLock<Regex> = LazyLock::new(|| library_pattern(r"[\\/] *x"));
static PHONE_CONTEXT: LazyLock<Regex> = LazyLock::new(|| {
    let digit = r"(?:\d|[\-\.\(\)]?)";
    let (alpha, alphanum) = ("[A-Za-z]", r"[A-Za-z\d]");
    let domain = format!(r"(?:{alphanum}+(?:\-*{alphanum})*\.)*{alpha}+(?:\-*{alphanum})*\.?");
    library_pattern(&format!(r"^(?:\+{digit}*\d{digit}*|{domain})$"))
});

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Anchor {
    /// `re.fullmatch`.
    Full,
    /// `re.match`.
    Start,
}

/// A metadata pattern, compiled once. The text it meets is ASCII digits by then.
fn metadata_pattern(pattern: &'static str, anchor: Anchor) -> Arc<Regex> {
    type Cache = Mutex<HashMap<(Anchor, &'static str), Arc<Regex>>>;
    static CACHE: LazyLock<Cache> = LazyLock::new(Mutex::default);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(cache.entry((anchor, pattern)).or_insert_with(|| {
        let anchored = match anchor {
            Anchor::Full => format!("^(?:{pattern})$"),
            Anchor::Start => format!("^(?:{pattern})"),
        };
        match RegexBuilder::new(&anchored).unicode(false).build() {
            Ok(regex) => Arc::new(regex),
            Err(error) => {
                panic!("heimdall-ftm: a phone pattern in data/phone.json does not compile: {error}")
            }
        }
    }))
}

fn region_metadata(region: &str) -> Option<&'static PhoneRegion> {
    PHONES.regions.get(region)
}

fn regions_for(country_code: u32) -> Option<&'static Vec<String>> {
    PHONES.country_code_to_regions.get(&country_code.to_string())
}

fn metadata_for_region_or_calling_code(country_code: u32, region: &str) -> Option<&'static PhoneRegion> {
    if region == NON_GEO_REGION {
        PHONES.nongeo.get(&country_code.to_string())
    } else {
        region_metadata(region)
    }
}

fn extract_possible_number(number: &str) -> &str {
    let Some(start) = number.find(|c: char| PLUS_CHARS.contains(&c) || pystr::is_decimal(c)) else {
        return "";
    };
    let number = number[start..].trim_end_matches(|c: char| c != '#' && !pystr::is_alnum(c));
    match SECOND_NUMBER_START.find(number) {
        Some(second) => &number[..second.start()],
        None => number,
    }
}

fn is_viable_phone_number(number: &str) -> bool {
    pystr::len(number) >= MIN_LENGTH_FOR_NSN && VALID_NUMBER.is_match(number)
}

fn keypad(letter: char) -> Option<char> {
    Some(match letter {
        'A'..='C' => '2',
        'D'..='F' => '3',
        'G'..='I' => '4',
        'J'..='L' => '5',
        'M'..='O' => '6',
        'P'..='S' => '7',
        'T'..='V' => '8',
        'W'..='Z' => '9',
        '0'..='9' => letter,
        _ => return None,
    })
}

/// Digits only: letters read off the keypad when there are three or more of them (a vanity
/// number), otherwise dropped, and digits of any script as ASCII.
fn normalize(number: &str) -> String {
    if number.chars().filter(char::is_ascii_alphabetic).count() >= 3 && !number.contains('\n') {
        // `str.upper()` of one character can be several (`ß`), which the keypad then doesn't know.
        return number
            .chars()
            .filter_map(|c| {
                let upper = pystr::upper(c.encode_utf8(&mut [0; 4]));
                let mut upper = upper.chars();
                match (upper.next(), upper.next()) {
                    (Some(one), None) => keypad(one),
                    _ => None,
                }
            })
            .collect();
    }
    number.chars().filter_map(|c| pystr::decimal_value(c).and_then(|d| char::from_digit(d, 10))).collect()
}

fn full_match(number: &str, desc: &'static PhoneDesc) -> bool {
    metadata_pattern(&desc.0, Anchor::Full).is_match(number)
}

fn general(metadata: &'static PhoneRegion) -> Option<&'static PhoneDesc> {
    metadata.general.as_ref()
}

fn matches_general(number: &str, metadata: &'static PhoneRegion) -> bool {
    general(metadata).is_some_and(|desc| full_match(number, desc))
}

fn is_number_matching_desc(number: &str, desc: &'static PhoneDesc) -> bool {
    let length = i32::try_from(number.len()).unwrap_or(i32::MAX);
    (desc.1.is_empty() || desc.1.contains(&length)) && full_match(number, desc)
}

/// Whether the number is of some type (fixed line, mobile, ...) in this region.
fn has_number_type(number: &str, metadata: &'static PhoneRegion) -> bool {
    general(metadata).is_some_and(|desc| is_number_matching_desc(number, desc))
        && metadata.types.iter().any(|desc| is_number_matching_desc(number, desc))
}

fn test_number_length(number: &str, metadata: &'static PhoneRegion) -> Length {
    let Some(PhoneDesc(_, possible, local_only)) = general(metadata) else { return Length::Invalid };
    let length = i32::try_from(number.len()).unwrap_or(i32::MAX);
    if local_only.contains(&length) {
        return Length::PossibleLocalOnly;
    }
    let (Some(&minimum), Some(&maximum)) = (possible.first(), possible.last()) else {
        return Length::Invalid;
    };
    if minimum == length {
        Length::Possible
    } else if minimum > length {
        Length::TooShort
    } else if maximum < length {
        Length::TooLong
    } else if possible[1..].contains(&length) {
        Length::Possible
    } else {
        Length::Invalid
    }
}

fn extract_country_code(number: &str) -> Option<(u32, &str)> {
    if number.is_empty() || number.starts_with('0') {
        return None;
    }
    (1..=number.len().min(3)).find_map(|end| {
        let code: u32 = number.get(..end)?.parse().ok()?;
        regions_for(code).map(|_| (code, &number[end..]))
    })
}

/// The national number with the national prefix (and a carrier code) taken off, when the region
/// has one and what is left still reads as a number of the region.
fn maybe_strip_national_prefix(number: &str, metadata: &'static PhoneRegion) -> String {
    let Some(prefix) = metadata.national_prefix_for_parsing.as_deref().filter(|p| !p.is_empty()) else {
        return number.to_owned();
    };
    if number.is_empty() {
        return String::new();
    }
    let pattern = metadata_pattern(prefix, Anchor::Start);
    let Some(found) = pattern.captures(number) else { return number.to_owned() };
    let viable_original = matches_general(number, metadata);
    let last_group_matched = found.len() > 1 && found.get(found.len() - 1).is_some();
    let rule = metadata.national_prefix_transform_rule.as_deref().filter(|rule| !rule.is_empty());
    let stripped = match rule {
        Some(rule) if last_group_matched => {
            let mut transformed = String::new();
            let mut rule_chars = rule.chars();
            while let Some(c) = rule_chars.next() {
                match c {
                    '\\' => {
                        let group = rule_chars.next().and_then(|d| d.to_digit(10)).unwrap_or(0) as usize;
                        transformed.push_str(found.get(group).map_or("", |m| m.as_str()));
                    }
                    _ => transformed.push(c),
                }
            }
            transformed.push_str(&number[found.get(0).map_or(0, |m| m.end())..]);
            transformed
        }
        _ => number[found.get(0).map_or(0, |m| m.end())..].to_owned(),
    };
    if viable_original && !matches_general(&stripped, metadata) {
        return number.to_owned();
    }
    stripped
}

fn strip_plus(number: &str) -> Option<&str> {
    let rest = number.trim_start_matches(PLUS_CHARS);
    (rest.len() != number.len()).then_some(rest)
}

/// The calling code written in the number (after `+` or the region's international prefix, or
/// the region's own code written without either), with the rest of the number normalized. A
/// number without one answers `(0, "")`.
fn maybe_extract_country_code(
    number: &str,
    metadata: Option<&'static PhoneRegion>,
) -> Result<(u32, String), ParseError> {
    if number.is_empty() {
        return Ok((0, String::new()));
    }
    let (international, full_number) = match strip_plus(number) {
        Some(rest) => (true, normalize(rest)),
        None => {
            let normalized = normalize(number);
            // Without a region the library tries the literal prefix "NonMatch".
            let prefix_end = metadata
                .and_then(|m| m.international_prefix.as_deref())
                .and_then(|idd| metadata_pattern(idd, Anchor::Start).find(&normalized).map(|m| m.end()))
                // A zero after the prefix means it wasn't one: calling codes don't start with 0.
                .filter(|&end| normalized[end..].chars().find(char::is_ascii_digit) != Some('0'));
            match prefix_end {
                Some(end) => (true, normalized[end..].to_owned()),
                None => (false, normalized),
            }
        }
    };
    if international {
        if full_number.len() <= MIN_LENGTH_FOR_NSN {
            return Err(ParseError::Other);
        }
        return match extract_country_code(&full_number) {
            Some((code, rest)) => Ok((code, rest.to_owned())),
            None => Err(ParseError::InvalidCountryCode),
        };
    }
    if let Some(metadata) = metadata {
        let code = metadata.country_code.to_string();
        if let Some(rest) = full_number.strip_prefix(&code) {
            let potential = maybe_strip_national_prefix(rest, metadata);
            if (!matches_general(&full_number, metadata) && matches_general(&potential, metadata))
                || test_number_length(&full_number, metadata) == Length::TooLong
            {
                return Ok((metadata.country_code, potential));
            }
        }
    }
    Ok((0, String::new()))
}

/// RFC 3966 `tel:` text with a `;phone-context=` becomes context plus number; anything else is
/// cut down to where a number could start and end.
fn build_national_number_for_parsing(number: &str) -> Result<String, ParseError> {
    const CONTEXT: &str = ";phone-context=";
    let mut national = match number.find(CONTEXT) {
        None => extract_possible_number(number).to_owned(),
        Some(at) => {
            let context = &number[at + CONTEXT.len()..];
            let context = context.split(';').next().unwrap_or_default();
            if !PHONE_CONTEXT.is_match(context) {
                return Err(ParseError::Other);
            }
            let from = number.find("tel:").map_or(0, |i| i + 4);
            let between = number.get(from..at).unwrap_or_default();
            if context.starts_with('+') { format!("{context}{between}") } else { between.to_owned() }
        }
    };
    if let Some(at) = national.find(";isub=").filter(|&at| at > 0) {
        national.truncate(at);
    }
    Ok(national)
}

/// `phonenumbers.parse(number, region)`. `region` is an upper-case region code; without a
/// supported one the number has to start with `+`.
pub(crate) fn parse(number: &str, region: Option<&str>) -> Option<Number> {
    parse_number(number, region).ok()
}

fn parse_number(number: &str, region: Option<&str>) -> Result<Number, ParseError> {
    if pystr::len(number) > MAX_INPUT_STRING_LENGTH {
        return Err(ParseError::Other);
    }
    let national_number = build_national_number_for_parsing(number)?;
    if !is_viable_phone_number(&national_number) {
        return Err(ParseError::Other);
    }
    let mut metadata = region.and_then(region_metadata);
    if metadata.is_none() && strip_plus(&national_number).is_none() {
        return Err(ParseError::InvalidCountryCode);
    }
    let national_number = match EXTENSION.find(&national_number) {
        Some(extension) if is_viable_phone_number(&national_number[..extension.start()]) => {
            &national_number[..extension.start()]
        }
        _ => national_number.as_str(),
    };
    // `metadata_for_region(region.upper())`: a lower-case region failed the check above, but a
    // number with `+` gets here and then meets the region's metadata.
    if metadata.is_none() {
        metadata = region.and_then(|region| region_metadata(&pystr::upper(region)));
    }

    let (mut country_code, mut normalized) = match maybe_extract_country_code(national_number, metadata) {
        Err(ParseError::InvalidCountryCode) => {
            // "+0044..." and the like: read what follows the plus as if it had none.
            let rest = strip_plus(national_number).ok_or(ParseError::InvalidCountryCode)?;
            let (code, normalized) = maybe_extract_country_code(rest, metadata)?;
            if code == 0 {
                return Err(ParseError::InvalidCountryCode);
            }
            (code, normalized)
        }
        other => other?,
    };
    if country_code != 0 {
        let number_region = regions_for(country_code).and_then(|regions| regions.first());
        if number_region.map(String::as_str) != region {
            metadata =
                number_region.and_then(|region| metadata_for_region_or_calling_code(country_code, region));
        }
    } else {
        normalized.push_str(&normalize(national_number));
        if let Some(metadata) = metadata {
            country_code = metadata.country_code;
        }
    }
    if normalized.len() < MIN_LENGTH_FOR_NSN {
        return Err(ParseError::Other);
    }
    if let Some(metadata) = metadata {
        let potential = maybe_strip_national_prefix(&normalized, metadata);
        if matches!(test_number_length(&potential, metadata), Length::Possible | Length::TooLong) {
            normalized = potential;
        }
    }
    if !(MIN_LENGTH_FOR_NSN..=MAX_LENGTH_FOR_NSN).contains(&normalized.len()) {
        return Err(ParseError::Other);
    }
    Ok(Number { country_code, national: normalized })
}

impl Number {
    /// `phonenumbers.is_possible_number`: the length fits the calling code's main region.
    pub(crate) fn is_possible(&self) -> bool {
        regions_for(self.country_code)
            .and_then(|regions| regions.first())
            .and_then(|region| metadata_for_region_or_calling_code(self.country_code, region))
            .is_some_and(|metadata| {
                matches!(
                    test_number_length(&self.national, metadata),
                    Length::Possible | Length::PossibleLocalOnly
                )
            })
    }

    /// `phonenumbers.is_valid_number`: the number matches a number type of the region it belongs to.
    pub(crate) fn is_valid(&self) -> bool {
        let Some(regions) = regions_for(self.country_code) else { return false };
        let region = match regions.as_slice() {
            [only] => Some(only),
            regions => regions.iter().find(|region| {
                let Some(metadata) = region_metadata(region) else { return false };
                match metadata.leading_digits.as_deref() {
                    Some(leading) => metadata_pattern(leading, Anchor::Start).is_match(&self.national),
                    None => has_number_type(&self.national, metadata),
                }
            }),
        };
        let Some(region) = region else { return false };
        metadata_for_region_or_calling_code(self.country_code, region).is_some_and(|metadata| {
            (region == NON_GEO_REGION || metadata.country_code == self.country_code)
                && has_number_type(&self.national, metadata)
        })
    }

    /// `+<calling code><national number>`.
    pub(crate) fn e164(&self) -> String {
        format!("+{}{}", self.country_code, self.national)
    }
}

/// FollowTheMoney's `_parse_valid`: the number when it parses and is valid.
pub(crate) fn parse_valid(number: &str, region: Option<&str>) -> Option<Number> {
    parse(number, region).filter(Number::is_valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_metadata_pattern_compiles() {
        for metadata in PHONES.regions.values().chain(PHONES.nongeo.values()) {
            for desc in metadata.general.iter().chain(&metadata.types) {
                metadata_pattern(&desc.0, Anchor::Full);
            }
            let prefixes = [
                &metadata.international_prefix,
                &metadata.national_prefix_for_parsing,
                &metadata.leading_digits,
            ];
            for pattern in prefixes.into_iter().flatten() {
                metadata_pattern(pattern, Anchor::Start);
            }
        }
        assert!(VALID_NUMBER.is_match("+44 20 7946 0958") && EXTENSION.is_match("020 7946 0958 ext. 12"));
    }

    #[test]
    fn numbers_parse_as_the_library_parses_them() {
        let e164 = |text, region| parse(text, region).map(|n| n.e164());
        assert_eq!(e164("+44 (0)20 7946 0958", None).as_deref(), Some("+442079460958"));
        assert_eq!(e164("020 7946 0958", Some("GB")).as_deref(), Some("+442079460958"));
        assert_eq!(e164("011 44 20 7946 0958", Some("US")).as_deref(), Some("+442079460958"));
        assert_eq!(e164("1-800-FLOWERS", Some("US")).as_deref(), Some("+18003569377"));
        assert_eq!(e164("020 7946 0958", None), None);
        assert_eq!(e164("tel:7946-0958;phone-context=+4420", None).as_deref(), Some("+442079460958"));
        assert!(parse_valid("+442079460958", None).is_some());
        assert!(parse_valid("+445", None).is_none());
    }
}
