//! Identifier normalisation (03 §3): the one form each kind of identifier is stored, compared and
//! hashed in. Port of `heimdall.graph.normalize`, rule for rule.

use unicode_normalization::UnicodeNormalization;

use crate::psl::{self, Section};
use crate::pyip::PyIp;
use crate::pystr::{self, is_space, repr, strip};
use crate::pyurl::{self, parse_qsl, urlencode, urlsplit, urlunsplit};
use crate::{idna, phone as phones};

/// The value isn't a valid identifier of the requested kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct NormalizationError(pub String);

type Normalized = Result<String, NormalizationError>;

fn not_a(kind: &str, value: &str) -> NormalizationError {
    NormalizationError(format!("{kind}: {}", repr(value)))
}

/// Query parameters that only track the click, never identify the page (03 §3).
const TRACKING_PARAMS: [&str; 4] = ["fbclid", "gclid", "igshid", "si"];

fn is_tracking(name: &str) -> bool {
    let name = pystr::lower(name);
    name.starts_with("utm_") || TRACKING_PARAMS.contains(&name.as_str())
}

fn default_port(scheme: &str) -> Option<u32> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// Lower-case scheme and host; drop default ports, the fragment and tracking params; sort the
/// query; strip a trailing slash except on the root. Hosts are IDNA-encoded so Unicode and
/// punycode spellings of the same domain agree. Anything that isn't an http(s) URL is returned
/// trimmed but otherwise unchanged, and so is text Python's `urlsplit` refuses (the Python
/// function raises a plain `ValueError` there).
pub fn canonical_url(url: &str) -> String {
    let raw = strip(url);
    let Ok(parts) = urlsplit(raw) else { return raw.to_owned() };
    let (Some(default), Some(hostname)) = (default_port(&parts.scheme), parts.hostname()) else {
        return raw.to_owned();
    };
    let host = hostname.trim_end_matches('.');
    let host = pystr::lower(&idna::encode(host).unwrap_or_else(|_| host.to_owned()));
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    let mut netloc = match parts.port() {
        Ok(Some(port)) if port != default => format!("{host}:{port}"),
        _ => host,
    };
    if let Some(username) = parts.username().filter(|name| !name.is_empty()) {
        netloc = match parts.password().filter(|password| !password.is_empty()) {
            Some(password) => format!("{username}:{password}@{netloc}"),
            None => format!("{username}@{netloc}"),
        };
    }
    let mut query: Vec<(String, String)> =
        parse_qsl(&parts.query).into_iter().filter(|(name, _)| !is_tracking(name)).collect();
    query.sort();
    let path = match parts.path.as_str() {
        "" | "/" => "/",
        path if path.ends_with('/') => match path.trim_end_matches('/') {
            "" => "/",
            trimmed => trimmed,
        },
        path => path,
    };
    urlunsplit(&parts.scheme, &netloc, path, &urlencode(&query), "")
}

/// Trim, Unicode NFC, lower-case. `+tags` and Gmail dots are kept: they're part of the ID.
pub fn email(value: &str) -> Normalized {
    let error = || not_a("not an email address", value);
    let normed = pystr::lower(&strip(value).nfc().collect::<String>());
    let (local, host) = normed.rsplit_once('@').ok_or_else(error)?;
    if local.is_empty() || host.is_empty() || local.contains('@') || normed.chars().any(is_space) {
        return Err(error());
    }
    let host = domain(host).map_err(|_| error())?;
    Ok(format!("{local}@{host}"))
}

/// The matching variant (`emailCanonical`): drop a `+tag`, and for Gmail drop the dots in the
/// local part and fold googlemail.com into gmail.com. Never used for the entity ID.
pub fn email_canonical(value: &str) -> Normalized {
    let address = email(value)?;
    let (local, host) = address.rsplit_once('@').unwrap_or((&address, ""));
    let untagged = match local.split_once('+') {
        Some(("", _)) | None => local,
        Some((name, _)) => name,
    };
    if matches!(host, "gmail.com" | "googlemail.com") {
        return Ok(format!("{}@gmail.com", untagged.replace('.', "")));
    }
    Ok(format!("{untagged}@{host}"))
}

/// `^(?!-)[a-z0-9_-]{1,63}(?<!-)$` as Python's `re.match` reads it: its `$` also matches before a
/// final newline, so a label may end with one.
fn is_label(label: &str) -> bool {
    let label = label.strip_suffix('\n').unwrap_or(label);
    (1..=63).contains(&label.len())
        && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Lower-case, strip a trailing dot, IDNA-encode (the same encoding `canonical_url` uses, so a
/// domain and the host of a URL on it agree).
pub fn domain(value: &str) -> Normalized {
    let error = || not_a("not a domain", value);
    let raw = strip(value).trim_end_matches('.');
    let host = pystr::lower(&idna::encode(raw).map_err(|_| error())?);
    if host.len() > 253 || !host.split('.').all(is_label) {
        return Err(error());
    }
    Ok(host)
}

/// The domain one label below its public suffix (`registrableDomain`), e.g. `example.co.uk` for
/// `www.example.co.uk`. Private suffixes count, so `user.github.io` is its own registrable
/// domain. `None` for a bare public suffix.
pub fn registrable_domain(value: &str) -> Result<Option<String>, NormalizationError> {
    Ok(psl::private_suffix(&domain(value)?, Section::All))
}

/// The domain one label below its ICANN public suffix: what a registry has a record of, e.g.
/// `herokuapp.com` for `myapp.herokuapp.com` and `github.io` itself (private suffixes are
/// ignored, unlike `registrable_domain`). `None` for a bare ICANN suffix.
pub fn icann_registered_domain(value: &str) -> Result<Option<String>, NormalizationError> {
    Ok(psl::private_suffix(&domain(value)?, Section::Icann))
}

/// E.164 via the libphonenumber rules. Without a leading `+` the number needs `region` (ISO 3166
/// alpha-2).
pub fn phone(value: &str, region: Option<&str>) -> Normalized {
    let region = region.filter(|region| !region.is_empty()).map(pystr::upper);
    phones::parse(value, region.as_deref())
        .filter(phones::Number::is_possible)
        .map(|number| number.e164())
        .ok_or_else(|| not_a("not a phone number", value))
}

/// As found, only trimmed (and a leading `@` dropped, which is a mention, not the name).
pub fn username(value: &str) -> Normalized {
    let name = strip(value);
    let name = strip(name.strip_prefix('@').unwrap_or(name));
    if name.is_empty() || name.chars().any(is_space) {
        return Err(not_a("not a username", value));
    }
    Ok(name.to_owned())
}

/// `usernameCanonical`: the username lower-cased. The strong ID is (platform, this).
pub fn username_canonical(value: &str) -> Normalized {
    username(value).map(|name| pystr::lower(&name))
}

/// A service or platform name as the first part of a username's strong ID.
pub fn platform(value: &str) -> Normalized {
    let name = pystr::lower(strip(value));
    if name.is_empty() {
        return Err(NormalizationError("empty platform".to_owned()));
    }
    Ok(name)
}

/// Python's `ipaddress` compressed form; an IPv4-mapped IPv6 address becomes the IPv4 address.
pub fn ip(value: &str) -> Normalized {
    let address = PyIp::parse(strip(value)).ok_or_else(|| not_a("not an IP address", value))?;
    Ok(address.ipv4_mapped().unwrap_or(address).compressed())
}

/// `\d{n}` in full: exactly `count` decimal digits, of any script as Python's `\d` has it.
fn digits(text: &str, count: usize) -> Option<Vec<u32>> {
    let values: Option<Vec<u32>> = text.chars().map(pystr::decimal_value).collect();
    values.filter(|values| values.len() == count)
}

/// Seven digits with a valid check digit (an optional `IMO` prefix is dropped).
pub fn imo(value: &str) -> Normalized {
    let stripped = strip(value);
    // `^imo[\s:.#-]*`, ignoring case as Python does: its `i` also matches `İ` and `ı`.
    let mut chars = stripped.chars();
    let prefixed = matches!(chars.next(), Some('i' | 'I' | '\u{130}' | '\u{131}'))
        && matches!(chars.next(), Some('m' | 'M'))
        && matches!(chars.next(), Some('o' | 'O'));
    let raw = if prefixed {
        chars.as_str().trim_start_matches(|c| is_space(c) || ":.#-".contains(c))
    } else {
        stripped
    };
    let numbers = digits(raw, 7).ok_or_else(|| not_a("not an IMO number", value))?;
    let sum: u32 = numbers[..6].iter().zip((2..=7).rev()).map(|(digit, weight)| digit * weight).sum();
    if sum % 10 != numbers[6] {
        return Err(not_a("IMO check digit fails", value));
    }
    Ok(raw.to_owned())
}

/// Nine digits.
pub fn mmsi(value: &str) -> Normalized {
    let raw = strip(value);
    digits(raw, 9).map(|_| raw.to_owned()).ok_or_else(|| not_a("not an MMSI", value))
}

/// The vessel's strong ID: `imo:<7 digits>` when known, otherwise `mmsi:<9 digits>`.
pub fn vessel(imo_number: Option<&str>, mmsi_number: Option<&str>) -> Normalized {
    if let Some(number) = imo_number.filter(|number| !number.is_empty()) {
        return Ok(format!("imo:{}", imo(number)?));
    }
    if let Some(number) = mmsi_number.filter(|number| !number.is_empty()) {
        return Ok(format!("mmsi:{}", mmsi(number)?));
    }
    Err(NormalizationError("a vessel needs an IMO number or an MMSI".to_owned()))
}

/// ICAO 24-bit address as six lower-case hex digits.
pub fn icao24(value: &str) -> Normalized {
    let raw = pystr::lower(strip(value));
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(not_a("not an ICAO 24-bit address", value));
    }
    Ok(raw)
}

/// ISO 17442: 20 alphanumerics, upper-case, ISO 7064 mod 97-10 check digits.
pub fn lei(value: &str) -> Normalized {
    let raw = pystr::upper(&value.chars().filter(|&c| !is_space(c) && c != '-').collect::<String>());
    let bytes = raw.as_bytes();
    let shaped = bytes.len() == 20
        && bytes[..18].iter().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        && bytes[18..].iter().all(u8::is_ascii_digit);
    if !shaped {
        return Err(not_a("not an LEI", value));
    }
    // The number written by putting each character's base-36 value one after the other, mod 97.
    let remainder = raw
        .chars()
        .filter_map(|c| c.to_digit(36))
        .fold(0, |acc, value| if value < 10 { (acc * 10 + value) % 97 } else { (acc * 100 + value) % 97 });
    if remainder != 1 {
        return Err(not_a("LEI check digits fail", value));
    }
    Ok(raw)
}

/// ISO 3166 alpha-2, optionally with a subdivision (`us-de`), lower-case as FtM stores it.
pub fn jurisdiction(value: &str) -> Normalized {
    let raw = pystr::lower(strip(value)).replace('_', "-");
    let (country, subdivision) = match raw.split_once('-') {
        Some((country, subdivision)) => (country, Some(subdivision)),
        None => (raw.as_str(), None),
    };
    let shaped = country.len() == 2
        && country.bytes().all(|b| b.is_ascii_lowercase())
        && subdivision.is_none_or(|part| {
            (1..=3).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !shaped {
        return Err(not_a("not a jurisdiction code", value));
    }
    Ok(raw)
}

/// Upper-case with spaces, dots, dashes and slashes removed. Leading zeros are significant
/// (Companies House `00445790`).
pub fn registration_number(value: &str) -> Normalized {
    let raw =
        pystr::upper(&value.chars().filter(|&c| !is_space(c) && !"./-".contains(c)).collect::<String>());
    if raw.is_empty() || !raw.chars().all(pystr::is_alnum) {
        return Err(not_a("not a registration number", value));
    }
    Ok(raw)
}

/// The company's strong ID: `lei:<LEI>` when known, otherwise `<jurisdiction>:<number>`.
pub fn company(jurisdiction_code: Option<&str>, number: Option<&str>, lei_code: Option<&str>) -> Normalized {
    let given = |value: Option<&'_ str>| value.filter(|value| !value.is_empty()).map(str::to_owned);
    if let Some(code) = given(lei_code) {
        return Ok(format!("lei:{}", lei(&code)?));
    }
    if let (Some(code), Some(number)) = (given(jurisdiction_code), given(number)) {
        return Ok(format!("{}:{}", jurisdiction(&code)?, registration_number(&number)?));
    }
    Err(NormalizationError("a company needs an LEI or a jurisdiction and registration number".to_owned()))
}

/// A SHA-256 fingerprint as 64 lower-case hex digits (colons and spaces dropped).
pub fn sha256_hex(value: &str) -> Normalized {
    let raw = pystr::lower(&value.chars().filter(|&c| !is_space(c) && c != ':').collect::<String>());
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(not_a("not a SHA-256 hex digest", value));
    }
    Ok(raw)
}

/// A v3 onion address: 56 base32 characters plus `.onion`, lower-case, without scheme or path.
pub fn onion(value: &str) -> Normalized {
    let error = || not_a("not a v3 onion address", value);
    let lowered = pystr::lower(strip(value));
    let host = if lowered.contains("://") {
        // Python's `urlsplit` raises a plain `ValueError` on some brackets; here that is this error.
        pyurl::urlsplit(&lowered).map_err(|_| error())?.hostname().unwrap_or_default()
    } else {
        lowered
    };
    let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
    let [.., address, "onion"] = labels.as_slice() else { return Err(error()) };
    let shaped = address.len() == 56
        && address.ends_with('d')
        && address.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b));
    if !shaped {
        return Err(error());
    }
    Ok(format!("{address}.onion"))
}
