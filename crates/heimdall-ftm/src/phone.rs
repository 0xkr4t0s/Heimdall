//! The part of libphonenumber Heimdall uses, ported from the Python `phonenumbers` package on its
//! own metadata: parsing a number as written (with a region for national notation), the "possible"
//! and "valid" checks, the region and type of a number, and its formats.
//!
//! The functions keep the library's names and order so the two can be read side by side.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use regex::{Captures, Regex, RegexBuilder};

use crate::data::{PHONES, PhoneDesc, PhoneFormat, PhoneRegion};
use crate::pystr;

const MIN_LENGTH_FOR_NSN: usize = 2;
const MAX_LENGTH_FOR_NSN: usize = 17;
const MAX_INPUT_STRING_LENGTH: usize = 250;
const NON_GEO_REGION: &str = "001";
const PLUS_CHARS: [char; 2] = ['+', '\u{ff0b}'];

/// A parsed number: the calling code and the national number as its digits (leading zeros kept).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number {
    country_code: u32,
    national: String,
    extension: Option<String>,
}

/// What a number is used for, as its country's numbering plan has it (`PhoneNumberType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NumberType {
    FixedLine,
    Mobile,
    /// The plan doesn't tell the two apart, as in the United States.
    FixedLineOrMobile,
    TollFree,
    PremiumRate,
    SharedCost,
    Voip,
    PersonalNumber,
    Pager,
    /// A company-wide number (universal access number).
    Uan,
    Voicemail,
}

/// Why a number can't be dialled as it is (`is_possible_number_with_reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LengthProblem {
    TooShort,
    TooLong,
    /// Between the shortest and the longest, but no number of the plan has it.
    Invalid,
    /// Only diallable within its area: the area code is missing.
    LocalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    International,
    National,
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
    /// `re.search`.
    Anywhere,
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
            Anchor::Anywhere => pattern.to_owned(),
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
        && metadata.types.values().any(|desc| is_number_matching_desc(number, desc))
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

/// A `\1` template filled in from a match, as `re.sub` does.
fn expand(template: &str, found: &Captures<'_>, out: &mut String) {
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let group = chars.next().and_then(|d| d.to_digit(10)).unwrap_or(0) as usize;
                out.push_str(found.get(group).map_or("", |m| m.as_str()));
            }
            _ => out.push(c),
        }
    }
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
            expand(rule, &found, &mut transformed);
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

/// The regions with a numbering plan, as upper-case ISO 3166 codes (and `AC`, `TA`, `XK`).
pub fn is_region(region: &str) -> bool {
    region_metadata(region).is_some()
}

/// `phonenumbers.parse(number, region)`. `region` is an upper-case region code; without a
/// supported one the number has to start with `+`.
pub fn parse(number: &str, region: Option<&str>) -> Option<Number> {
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
    let found = EXTENSION.captures(&national_number);
    let (national_number, extension) = match found.as_ref().and_then(|found| Some((found, found.get(0)?))) {
        Some((found, whole)) if is_viable_phone_number(&national_number[..whole.start()]) => {
            let digits = found.iter().skip(1).flatten().next().map(|m| m.as_str().to_owned());
            (&national_number[..whole.start()], digits.filter(|digits| !digits.is_empty()))
        }
        _ => (national_number.as_str(), None),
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
    Ok(Number { country_code, national: normalized, extension })
}

/// The template the library writes the number with: the first one for its leading digits whose
/// pattern it matches.
fn format_for(formats: &'static [PhoneFormat], national: &str) -> Option<&'static PhoneFormat> {
    formats.iter().find(|PhoneFormat(pattern, _, leading, _)| {
        leading.as_deref().is_none_or(|leading| metadata_pattern(leading, Anchor::Start).is_match(national))
            && metadata_pattern(pattern, Anchor::Full).is_match(national)
    })
}

impl Number {
    /// The country calling code, without `+`.
    pub fn country_code(&self) -> u32 {
        self.country_code
    }

    /// The national number as digits, without the prefix dialled before it at home.
    pub fn national_number(&self) -> &str {
        &self.national
    }

    pub fn extension(&self) -> Option<&str> {
        self.extension.as_deref()
    }

    /// The regions that share the calling code, the main one first; none for a calling code that
    /// belongs to no country (`+800`).
    pub fn regions_of_country_code(&self) -> impl Iterator<Item = &'static str> {
        regions_for(self.country_code)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|r| *r != NON_GEO_REGION)
    }

    /// The plan of the calling code's main region, which also holds the formats of the others.
    fn main_metadata(&self) -> Option<&'static PhoneRegion> {
        let region = regions_for(self.country_code)?.first()?;
        metadata_for_region_or_calling_code(self.country_code, region)
    }

    /// Whether the length fits the calling code's main region, and if not, why
    /// (`phonenumbers.is_possible_number_with_reason`).
    pub fn length_problem(&self) -> Option<LengthProblem> {
        match self.main_metadata().map_or(Length::Invalid, |m| test_number_length(&self.national, m)) {
            Length::Possible => None,
            Length::PossibleLocalOnly => Some(LengthProblem::LocalOnly),
            Length::TooShort => Some(LengthProblem::TooShort),
            Length::TooLong => Some(LengthProblem::TooLong),
            Length::Invalid => Some(LengthProblem::Invalid),
        }
    }

    /// `phonenumbers.is_possible_number`: the length fits the calling code's main region.
    pub fn is_possible(&self) -> bool {
        matches!(self.length_problem(), None | Some(LengthProblem::LocalOnly))
    }

    /// `phonenumbers.region_code_for_number`: [`NON_GEO_REGION`] for a number of no country.
    fn region_code(&self) -> Option<&'static str> {
        let regions = regions_for(self.country_code)?;
        if let [only] = regions.as_slice() {
            return Some(only);
        }
        let of_region = |region: &&String| {
            let Some(metadata) = region_metadata(region) else { return false };
            match metadata.leading_digits.as_deref() {
                Some(leading) => metadata_pattern(leading, Anchor::Start).is_match(&self.national),
                None => has_number_type(&self.national, metadata),
            }
        };
        regions.iter().find(of_region).map(String::as_str)
    }

    /// The region the number belongs to. None for a number of no country, and for one whose calling
    /// code several regions share and none of them has.
    pub fn region(&self) -> Option<&'static str> {
        self.region_code().filter(|region| *region != NON_GEO_REGION)
    }

    /// `phonenumbers.is_valid_number`: the number matches a number type of the region it belongs to.
    pub fn is_valid(&self) -> bool {
        let Some(region) = self.region_code() else { return false };
        metadata_for_region_or_calling_code(self.country_code, region).is_some_and(|metadata| {
            (region == NON_GEO_REGION || metadata.country_code == self.country_code)
                && has_number_type(&self.national, metadata)
        })
    }

    /// `phonenumbers.number_type`: None for a number that isn't valid.
    pub fn number_type(&self) -> Option<NumberType> {
        let metadata = metadata_for_region_or_calling_code(self.country_code, self.region_code()?)?;
        if !general(metadata).is_some_and(|desc| is_number_matching_desc(&self.national, desc)) {
            return None;
        }
        let is = |name: &str| {
            metadata.types.get(name).is_some_and(|desc| is_number_matching_desc(&self.national, desc))
        };
        let special = [
            ("premium_rate", NumberType::PremiumRate),
            ("toll_free", NumberType::TollFree),
            ("shared_cost", NumberType::SharedCost),
            ("voip", NumberType::Voip),
            ("personal_number", NumberType::PersonalNumber),
            ("pager", NumberType::Pager),
            ("uan", NumberType::Uan),
            ("voicemail", NumberType::Voicemail),
        ];
        if let Some((_, found)) = special.into_iter().find(|(name, _)| is(name)) {
            return Some(found);
        }
        match (is("fixed_line"), metadata.same_mobile_and_fixed_line || is("mobile")) {
            (true, true) => Some(NumberType::FixedLineOrMobile),
            (true, false) => Some(NumberType::FixedLine),
            (false, true) if !metadata.same_mobile_and_fixed_line => Some(NumberType::Mobile),
            (false, _) => None,
        }
    }

    /// The national number spaced as the library writes it (`_format_nsn`).
    fn format_national_number(&self, style: Style) -> String {
        let Some(metadata) = self.main_metadata() else { return self.national.clone() };
        let formats = if style == Style::National || metadata.intl_formats.is_empty() {
            &metadata.formats
        } else {
            &metadata.intl_formats
        };
        let Some(PhoneFormat(pattern, template, _, prefix_rule)) = format_for(formats, &self.national) else {
            return self.national.clone();
        };
        let mut template = template.clone();
        // The rule says how the first group is written after the national prefix: `0\1`, `(\1)`.
        if let (Style::National, Some(rule), Some(at)) = (style, prefix_rule, template.find('\\')) {
            let group = template[at..].chars().take(2).collect::<String>();
            template.replace_range(at..at + group.len(), &rule.replace("\\1", &group));
        }
        metadata_pattern(pattern, Anchor::Anywhere)
            .replace_all(&self.national, |found: &Captures<'_>| {
                let mut out = String::new();
                expand(&template, found, &mut out);
                out
            })
            .into_owned()
    }

    /// As written for readers abroad, `+44 20 7946 0018`, without the extension.
    pub fn international(&self) -> String {
        format!("+{} {}", self.country_code, self.format_national_number(Style::International))
    }

    /// As written and dialled in its own country, `020 7946 0018`, without the extension.
    pub fn national(&self) -> String {
        self.format_national_number(Style::National)
    }

    /// `+<calling code><national number>`.
    pub fn e164(&self) -> String {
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
            for desc in metadata.general.iter().chain(metadata.types.values()) {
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
            for PhoneFormat(pattern, _, leading, _) in metadata.formats.iter().chain(&metadata.intl_formats) {
                metadata_pattern(pattern, Anchor::Full);
                leading.as_deref().map(|leading| metadata_pattern(leading, Anchor::Start));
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
