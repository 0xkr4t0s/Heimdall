//! FollowTheMoney's property types and how each cleans a value (03 §1).
//!
//! [`PropertyType::clean`] is `registry.<type>.clean(text)` of the `followthemoney` library: the
//! value in the form the graph stores, or `None` when the type can't hold it.

use std::fmt;

/// The type of a property, which decides how its values are cleaned and compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PropertyType {
    Url,
    Name,
    Email,
    Ip,
    Address,
    Date,
    Phone,
    Country,
    Language,
    Mimetype,
    Checksum,
    Identifier,
    Entity,
    Topic,
    Gender,
    Json,
    Text,
    Html,
    String,
    Number,
}

impl PropertyType {
    pub const ALL: [Self; 20] = [
        Self::Url,
        Self::Name,
        Self::Email,
        Self::Ip,
        Self::Address,
        Self::Date,
        Self::Phone,
        Self::Country,
        Self::Language,
        Self::Mimetype,
        Self::Checksum,
        Self::Identifier,
        Self::Entity,
        Self::Topic,
        Self::Gender,
        Self::Json,
        Self::Text,
        Self::Html,
        Self::String,
        Self::Number,
    ];

    /// The name the schema files and the `statement.prop_type` column use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Name => "name",
            Self::Email => "email",
            Self::Ip => "ip",
            Self::Address => "address",
            Self::Date => "date",
            Self::Phone => "phone",
            Self::Country => "country",
            Self::Language => "language",
            Self::Mimetype => "mimetype",
            Self::Checksum => "checksum",
            Self::Identifier => "identifier",
            Self::Entity => "entity",
            Self::Topic => "topic",
            Self::Gender => "gender",
            Self::Json => "json",
            Self::Text => "text",
            Self::Html => "html",
            Self::String => "string",
            Self::Number => "number",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// Whether values of this type say something about two entities being the same.
    pub fn matchable(self) -> bool {
        matches!(
            self,
            Self::Url
                | Self::Name
                | Self::Email
                | Self::Ip
                | Self::Address
                | Self::Date
                | Self::Phone
                | Self::Country
                | Self::Checksum
                | Self::Identifier
                | Self::Entity
        )
    }

    /// The longest value the type expects, in characters.
    pub fn max_length(self) -> usize {
        match self {
            Self::Url => 4096,
            Self::Name => 384,
            Self::Email | Self::Address | Self::Mimetype | Self::Json | Self::Number => 250,
            Self::Ip | Self::Phone | Self::Identifier | Self::Topic => 64,
            Self::Date => 32,
            Self::Country | Self::Language | Self::Gender => 16,
            Self::Checksum => 40,
            Self::Entity => 200,
            Self::Text | Self::Html => 65000,
            Self::String => 1024,
        }
    }
}

impl fmt::Display for PropertyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

// ---------- cleaning ----------

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::data::{ENUMS, LANGUAGES};
use crate::pyip::PyIp;
use crate::pystr::{self, is_space};
use crate::{idna, phone, pyurl, territory};

fn regex(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => panic!("a pattern written in this crate doesn't compile: {err}"),
    }
}

impl PropertyType {
    /// `registry.<type>.clean(text)`: the stored form of a value, or `None` when the value is
    /// empty or the type can't hold it. Entity references are checked for their shape only.
    pub fn clean(self, text: &str) -> Option<String> {
        if self == Self::Entity {
            // An id is only stripped, never rewritten.
            let id = pystr::strip(text);
            return is_entity_id(id).then(|| id.to_owned());
        }
        let text = sanitize_text(text)?;
        match self {
            Self::Name => clean_name(&text),
            Self::Address => clean_address(&text),
            Self::Country => territory::clean_country(&text),
            Self::Date => clean_date(&text),
            Self::Email => clean_email(&text),
            Self::Entity => None,
            Self::Gender => {
                let code = pystr::strip(&pystr::lower(&text)).to_owned();
                let code = ENUMS.gender_lookup.get(&code).cloned().unwrap_or(code);
                ENUMS.genders.contains(&code).then_some(code)
            }
            Self::Topic => {
                let code = pystr::strip(&pystr::lower(&text)).to_owned();
                ENUMS.topics.contains_key(&code).then_some(code)
            }
            Self::Ip => PyIp::parse(&text).map(|ip| ip.compressed()),
            Self::Language => clean_language(&text),
            Self::Mimetype => clean_mimetype(&text),
            Self::Phone => phone::parse_valid(&text, None).map(|number| number.e164()),
            Self::Url => pyurl::clean_url(&text),
            Self::Checksum
            | Self::Identifier
            | Self::Json
            | Self::Text
            | Self::Html
            | Self::String
            | Self::Number => Some(text),
        }
    }
}

/// `followthemoney.util.sanitize_text`: NFC, without the characters `normality` calls unsafe
/// (controls and zero-width characters go, the odd spaces become a plain space), stripped.
pub fn sanitize_text(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.nfc() {
        match c as u32 {
            0x2000..=0x200a | 0x2028 | 0x2029 | 0x0a00 | 0x1680 | 0x202f | 0x205f | 0x3000 => out.push(' '),
            0x00..=0x08
            | 0x0b
            | 0x0c
            | 0x0e..=0x1f
            | 0x7f..=0x9f
            | 0x200b..=0x200f
            | 0x061c
            | 0x2060..=0x2064 => {}
            0x00ad | 0xfeff => {}
            _ => out.push(c),
        }
    }
    let out = pystr::strip(&out);
    (!out.is_empty()).then(|| out.to_owned())
}

/// `normality.squash_spaces`: zero-width characters removed, every run of whitespace one space.
pub(crate) fn squash_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        match c as u32 {
            0x200b..=0x200d | 0xfeff | 0x00ad | 0x2060..=0x2064 => {}
            0x0a00 => pending_space = true,
            _ if is_space(c) => pending_space = true,
            _ => {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push(c);
            }
        }
    }
    out
}

fn clean_name(text: &str) -> Option<String> {
    // normality.strip_quotes: one pair of quotes around a single line.
    let is_quote = |c: char| c == '"' || c == '\'';
    let mut chars = text.chars();
    let inner = match (chars.next(), chars.next_back()) {
        (Some(first), Some(last)) if is_quote(first) && is_quote(last) && !chars.as_str().contains('\n') => {
            chars.as_str()
        }
        _ => text,
    };
    let name = squash_spaces(inner);
    (!name.is_empty()).then_some(name)
}

static ADDRESS_BREAKS: LazyLock<Regex> = LazyLock::new(|| regex(r"\r\n|\n|<BR/>|<BR>|\t|ESQ\.,|ESQ,|;"));
static ADDRESS_COMMATA: LazyLock<Regex> = LazyLock::new(|| regex(r",[\s\x1c-\x1f]?[,.]"));

fn clean_address(text: &str) -> Option<String> {
    let address = ADDRESS_BREAKS.replace_all(text, ", ");
    let address = ADDRESS_COMMATA.replace_all(&address, ", ");
    let address = squash_spaces(&address);
    (!address.is_empty()).then_some(address)
}

fn is_entity_id(text: &str) -> bool {
    let inner = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    let (Some(first), Some(last)) = (text.chars().next(), text.chars().next_back()) else { return false };
    first.is_ascii_alphanumeric() && last.is_ascii_alphanumeric() && text.chars().all(inner)
}

/// `rigour.langs.iso_639_alpha3`, kept to the languages FollowTheMoney accepts.
fn clean_language(text: &str) -> Option<String> {
    fn alpha3(code: &str) -> Option<String> {
        let norm = pystr::strip(&pystr::casefold(code)).to_owned();
        if norm.is_empty() {
            return None;
        }
        let has_separator = norm.contains(['-', '_']);
        match LANGUAGES.synonyms.get(&norm) {
            Some(resolved) => return Some(resolved.clone()),
            None if !has_separator => return Some(norm),
            None => {}
        }
        let separator = if norm.contains('-') { '-' } else { '_' };
        alpha3(norm.split(separator).next()?)
    }
    alpha3(text).filter(|code| LANGUAGES.languages.contains(code))
}

/// `rigour.mime.normalize_mimetype` for a value with exactly one `/`: type and subtype in lower
/// case, parameters dropped, known misspellings replaced. The fallback type itself
/// (`application/octet-stream`) is not a value.
fn clean_mimetype(text: &str) -> Option<String> {
    // Python's header parser refuses a value that spans lines.
    if text.matches('/').count() != 1 || text.contains(['\n', '\r']) {
        return None;
    }
    let content_type = pystr::lower(pystr::strip(text.split(';').next()?));
    // Python's message parser answers text/plain when the part before the parameters isn't a type.
    let content_type =
        if content_type.matches('/').count() == 1 { content_type.as_str() } else { "text/plain" };
    let (family, subtype) = content_type.split_once('/')?;
    let (family, subtype) = (pystr::strip(family), pystr::strip(subtype));
    if family.is_empty() || subtype.is_empty() {
        return None;
    }
    let name = format!("{family}/{subtype}");
    let normalized = ENUMS.mime_replace.get(&name).cloned().unwrap_or(name);
    (normalized != ENUMS.mime_default).then_some(normalized)
}

/// `EmailType.clean_text`: the local part as given, the domain lower-cased and in its Unicode
/// (IDNA-decoded) form.
fn clean_email(text: &str) -> Option<String> {
    let email = pystr::strip(text);
    let email = email.strip_prefix("mailto:").unwrap_or(email);
    let (local, domain) = email.rsplit_once('@')?;
    // Python's `$` also matches before one final newline, so one is let through on either side.
    let checked = local.strip_suffix('\n').unwrap_or(local);
    let local_ok = (1..=64).contains(&pystr::len(checked))
        && !checked.chars().any(|c| "<>()[],;:?@\"".contains(c) || is_space(c));
    if !local_ok {
        return None;
    }
    let domain = pystr::lower(domain.trim_end_matches('.'));
    let ascii = idna::encode(&domain).ok()?;
    // Labels of letters, digits and hyphens that don't end with one, the first not starting with
    // one either, and a last label of at least two characters.
    let allowed =
        |label: &str| label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let labels: Vec<&str> = ascii.strip_suffix('\n').unwrap_or(&ascii).split('.').collect();
    let (last, rest) = labels.split_last()?;
    let label_ok = |label: &&str| (1..=63).contains(&label.len()) && allowed(label) && !label.ends_with('-');
    if rest.is_empty()
        || ascii.starts_with('-')
        || !rest.iter().all(label_ok)
        || last.len() < 2
        || !allowed(last)
    {
        return None;
    }
    let domain = idna::decode(&ascii).ok()?;
    Some(format!("{local}@{domain}"))
}

// ---------- dates (prefixdate) ----------

/// The characters up to `at` in `text` form a digit run of one or two, followed by a word
/// boundary when `boundary` is set. Returns the value and the new position.
fn digits(chars: &[char], at: usize, min: usize, max: usize, boundary: bool) -> Option<(u32, usize)> {
    let mut end = at;
    while end < chars.len() && end - at < max && pystr::is_decimal(chars[end]) {
        end += 1;
    }
    if end - at < min {
        return None;
    }
    if boundary && chars.get(end).is_some_and(|&c| pystr::is_word(c)) {
        return None; // a shorter run would end before a digit, which is no boundary either
    }
    let mut value = 0;
    for &c in &chars[at..end] {
        value = value * 10 + pystr::decimal_value(c)?;
    }
    Some((value, end))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// `prefixdate.parse(text).text`: an ISO 8601 prefix as precise as the input (`2021`, `2021-02`,
/// ... `2021-02-16T21:48:52`), in UTC when the input carried an offset. `None` when the text
/// doesn't start with a date.
fn clean_date(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = chars.iter().take_while(|&&c| is_space(c)).count();
    // Each part is optional and only read when the part before it was.
    if !matches!(chars.get(at), Some('1' | '2')) {
        return None;
    }
    let (year, next) = digits(&chars, at, 4, 4, true)?;
    at = next;
    let mut parts: [Option<u32>; 5] = [None; 5]; // month, day, hour, minute, second
    let mut offset: Option<i64> = None;
    'parts: {
        if chars.get(at) != Some(&'-') {
            break 'parts;
        }
        let Some((month, next)) = digits(&chars, at + 1, 1, 2, true) else { break 'parts };
        (parts[0], at) = (Some(month), next);
        if chars.get(at) != Some(&'-') {
            break 'parts;
        }
        let Some((day, next)) = digits(&chars, at + 1, 1, 2, false) else { break 'parts };
        (parts[1], at) = (Some(day), next);
        if !matches!(chars.get(at), Some('T' | ' ')) {
            break 'parts;
        }
        let Some((hour, next)) = digits(&chars, at + 1, 1, 2, true) else { break 'parts };
        (parts[2], at) = (Some(hour), next);
        if chars.get(at) != Some(&':') {
            break 'parts;
        }
        let Some((minute, next)) = digits(&chars, at + 1, 1, 2, true) else { break 'parts };
        (parts[3], at) = (Some(minute), next);
        if chars.get(at) != Some(&':') {
            break 'parts;
        }
        let Some((second, next)) = digits(&chars, at + 1, 1, 2, true) else { break 'parts };
        (parts[4], at) = (Some(second), next);
        // A fraction of four to six digits is skipped; any other length ends the match.
        if chars.get(at) == Some(&'.') {
            let mut end = at + 1;
            while end < chars.len() && pystr::is_decimal(chars[end]) {
                end += 1;
            }
            let count = end - at - 1;
            if (4..=6).contains(&count) && !chars.get(end).is_some_and(|&c| pystr::is_word(c)) {
                at = end;
            }
        }
        // An offset counts only with both hours and minutes; `Z` and `+02` leave the time as it is.
        let sign = match chars.get(at) {
            Some('-') => -1,
            Some('+') => 1,
            _ => break 'parts,
        };
        let Some((tz_hour, next)) = digits(&chars, at + 1, 2, 2, false) else { break 'parts };
        let next = if chars.get(next) == Some(&':') { next + 1 } else { next };
        let Some((tz_minute, _)) = digits(&chars, next, 2, 2, true) else { break 'parts };
        let seconds = sign * (i64::from(tz_hour) * 3600 + i64::from(tz_minute) * 60);
        if seconds.abs() < 86_400 {
            offset = Some(seconds);
        }
    }

    // A part that is missing or below its lowest value cuts the precision before it.
    let lowest = [1, 1, 0, 0, 0];
    let cut = [4, 7, 10, 13, 16];
    let mut precision = 19;
    let mut values = [0i64; 5];
    for i in 0..5 {
        match parts[i] {
            Some(value) if value >= lowest[i] => values[i] = i64::from(value),
            _ => {
                precision = precision.min(cut[i]);
                values[i] = i64::from(lowest[i]);
            }
        }
    }
    let [month, day, hour, minute, second] = values;
    let mut year = i64::from(year);
    if month > 12 || day > days_in_month(year, month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let (mut month, mut day, mut hour, mut minute, mut second) = (month, day, hour, minute, second);
    if let Some(offset) = offset.filter(|&o| o != 0) {
        let total = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
        (year, month, day) = civil_from_days(total.div_euclid(86_400));
        let rest = total.rem_euclid(86_400);
        (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
    }
    let iso = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
    Some(iso[..precision].to_owned())
}
