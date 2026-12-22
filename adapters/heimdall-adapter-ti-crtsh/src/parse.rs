//! Pure functions: crt.sh answers → CT entries, subdomains and certificate fingerprints (04 §3
//! rule 2). Port of `backend/heimdall/adapters/ti_crtsh/parse.py`.
//!
//! crt.sh's JSON (`/?q=<identity>&output=json`) lists one object per CT entry: `id` (the crt.sh
//! certificate ID), `issuer_name`, `common_name`, `name_value` (the identities, one per line: SANs and
//! sometimes e-mail addresses), `serial_number`, `not_before`, `not_after` and `entry_timestamp`, all
//! times in UTC without a zone. It carries no fingerprint, so the adapter downloads the certificates it
//! keeps (`/?d=<id>`, PEM) and hashes their DER bytes here.

use std::collections::{BTreeSet, HashMap};

use heimdall_adapter_sdk::pystr;
use heimdall_core::canonical::sha256_hex;
use heimdall_ftm::normalize;
use heimdall_geoint_types::{PyDateTime, lax};
use serde::Serialize;
use serde_json::Value;
use time::{PrimitiveDateTime, UtcOffset};

use heimdall_adapter_sdk::pyjson::{self, PyJson};

/// The CT poison extension (RFC 6962 §3.1, OID 1.3.6.1.4.1.11129.2.4.3), DER-encoded: only a
/// precertificate carries it, and its SHA-256 never matches the certificate served over TLS.
pub const CT_POISON: [u8; 12] = [0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0xd6, 0x79, 0x02, 0x04, 0x03];

const PEM_BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
const PEM_END: &[u8] = b"-----END CERTIFICATE-----";

/// A time as crt.sh gives it: UTC without a zone (a zone, if one ever appears, is folded into UTC).
pub type Naive = PrimitiveDateTime;

/// A naive time as pydantic writes it in JSON (microseconds only when not zero).
fn py_json_time(at: &Naive) -> String {
    PyDateTime { local: *at, offset: None }.to_string()
}

fn ser_time<S: serde::Serializer>(at: &Option<Naive>, s: S) -> Result<S::Ok, S::Error> {
    match at {
        Some(at) => s.serialize_str(&py_json_time(at)),
        None => s.serialize_none(),
    }
}

/// `datetime.min`, which the reference sorts a missing time as.
const MIN: Naive = time::macros::datetime!(0001-01-01 0:00);

fn or_min(at: Option<Naive>) -> Naive {
    at.unwrap_or(MIN)
}

/// Why something could not be read (the reference's `ParseError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One CT entry as crt.sh lists it (precertificate or certificate; `deduplicate=Y` keeps one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtEntry {
    pub id: i64,
    pub issuer_name: Option<String>,
    pub common_name: Option<String>,
    pub name_value: Option<String>,
    pub serial_number: Option<String>,
    pub not_before: Option<Naive>,
    pub not_after: Option<Naive>,
    pub entry_timestamp: Option<Naive>,
}

/// `str.splitlines()`: the line boundaries Python knows, `\r\n` as one.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if boundary {
            out.push(&text[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' && chars.peek().map(|&(_, n)| n) == Some('\n') {
                chars.next();
                next += 1;
            }
            start = next;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

impl CtEntry {
    /// Every identity on the certificate as listed, common name first, without repeats.
    pub fn identities(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let raw = std::iter::once(self.common_name.as_deref().unwrap_or(""))
            .chain(splitlines(self.name_value.as_deref().unwrap_or("")));
        for value in raw {
            let value = pystr::strip(value);
            if !value.is_empty() && !out.iter().any(|v| v == value) {
                out.push(value.to_owned());
            }
        }
        out
    }

    /// `CtEntry.model_validate(item)`: the first error's message, as `errors()[0]['msg']` gives it.
    pub fn from_json(item: &PyJson) -> Result<Self, String> {
        let PyJson::Dict(_) = item else {
            return Err("Input should be a valid dictionary or instance of CtEntry".to_owned());
        };
        let id = match item.get("id") {
            None => return Err("Field required".to_owned()),
            Some(v) => read_int(v)?,
        };
        Ok(Self {
            id,
            issuer_name: opt(item, "issuer_name", read_str)?,
            common_name: opt(item, "common_name", read_str)?,
            name_value: opt(item, "name_value", read_str)?,
            serial_number: opt(item, "serial_number", read_str)?,
            not_before: opt(item, "not_before", read_time)?,
            not_after: opt(item, "not_after", read_time)?,
            entry_timestamp: opt(item, "entry_timestamp", read_time)?,
        })
    }
}

fn opt<T>(
    item: &PyJson,
    name: &str,
    read: impl FnOnce(&PyJson) -> Result<T, String>,
) -> Result<Option<T>, String> {
    match item.get(name) {
        None | Some(PyJson::Null) => Ok(None),
        Some(v) => read(v).map(Some),
    }
}

/// A Python value from `json.loads` as the JSON value the lax readers take. A float that is not
/// finite has no JSON form: `None` for it.
fn scalar(v: &PyJson) -> Option<Value> {
    Some(match v {
        PyJson::Null => Value::Null,
        PyJson::Bool(b) => Value::Bool(*b),
        PyJson::Int(digits) => match (digits.parse::<i64>(), digits.parse::<u64>()) {
            (Ok(i), _) => Value::from(i),
            (_, Ok(u)) => Value::from(u),
            _ => Value::from(digits.parse::<f64>().ok()?),
        },
        PyJson::Float(f) => Value::from(serde_json::Number::from_f64(*f)?),
        PyJson::Str(s) => Value::String(s.to_string()),
        PyJson::List(_) => Value::Array(Vec::new()),
        PyJson::Dict(_) => Value::Object(serde_json::Map::new()),
    })
}

fn read_int(v: &PyJson) -> Result<i64, String> {
    match v {
        PyJson::Float(f) if !f.is_finite() => Err("Input should be a finite number".to_owned()),
        PyJson::Int(digits) if digits.parse::<i64>().is_err() => {
            // Python's ints have no bound; this port's crt.sh IDs are `i64`.
            Err("Input should be a valid integer, the number is too large here".to_owned())
        }
        other => lax::int(&scalar(other).unwrap_or(Value::Null)),
    }
}

fn read_str(v: &PyJson) -> Result<String, String> {
    match v {
        PyJson::Str(s) => Ok(s.to_string()),
        _ => Err("Input should be a valid string".to_owned()),
    }
}

fn read_time(v: &PyJson) -> Result<Naive, String> {
    let parsed = match v {
        PyJson::Str(s) => parse_time_text(s)?,
        PyJson::Int(digits) => match digits.parse::<i64>() {
            Ok(ts) => from_speedate(speedate::DateTime::from_timestamp_with_config(ts, 0, &TIME_CONFIG))?,
            // Python's ints have no bound: beyond an i64 is far beyond year 9999.
            Err(_) => return Err(timestamp_error(speedate::ParseError::DateTooLarge)),
        },
        PyJson::Float(f) if f.is_nan() => {
            return Err("Input should be a valid datetime, NaN values not permitted".to_owned());
        }
        PyJson::Float(f) => from_speedate(speedate::DateTime::from_float_with_config(*f, &TIME_CONFIG))?,
        _ => return Err("Input should be a valid datetime".to_owned()),
    };
    // The reference's `_utc_naive`: a zone is folded into UTC and dropped.
    Ok(match parsed.offset {
        None => parsed.local,
        Some(offset) => {
            // Python raises OverflowError (no `ParseError`) when UTC falls outside years 1 to 9999.
            let utc = parsed
                .local
                .assume_offset(offset)
                .checked_to_offset(UtcOffset::UTC)
                .filter(|utc| (1..=9999).contains(&utc.year()))
                .ok_or_else(|| "date value out of range".to_owned())?;
            PrimitiveDateTime::new(utc.date(), utc.time())
        }
    })
}

/// pydantic's settings for speedate: timestamps in seconds or milliseconds by size, extra fraction
/// digits cut, a timestamp read as UTC.
const TIME_CONFIG: speedate::DateTimeConfig = speedate::DateTimeConfig {
    timestamp_unit: speedate::TimestampUnit::Infer,
    time_config: speedate::TimeConfig {
        microseconds_precision_overflow_behavior: speedate::MicrosecondsPrecisionOverflowBehavior::Truncate,
        unix_timestamp_offset: Some(0),
    },
};

fn timestamp_error(err: speedate::ParseError) -> String {
    use strum::EnumMessage as _;
    format!("Input should be a valid datetime, {}", err.get_documentation().unwrap_or_default())
}

fn from_speedate(parsed: Result<speedate::DateTime, speedate::ParseError>) -> Result<PyDateTime, String> {
    let dt = parsed.map_err(timestamp_error)?;
    to_py(dt.date, (dt.time.hour, dt.time.minute, dt.time.second, dt.time.microsecond), dt.time.tz_offset)
}

fn to_py(
    date: speedate::Date,
    (hour, minute, second, micro): (u8, u8, u8, u32),
    offset: Option<i32>,
) -> Result<PyDateTime, String> {
    let invalid = || "Input should be a valid datetime".to_owned();
    let month = time::Month::try_from(date.month).map_err(|_| invalid())?;
    let day = time::Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())?;
    let at = time::Time::from_hms_micro(hour, minute, second, micro).map_err(|_| invalid())?;
    let offset = offset.map(UtcOffset::from_whole_seconds).transpose().map_err(|_| invalid())?;
    Ok(PyDateTime { local: PrimitiveDateTime::new(day, at), offset })
}

/// A `datetime` field read from text as pydantic reads it in lax mode: speedate's datetime (a Unix
/// timestamp in a number string included), else a bare date at midnight, else the date parser's
/// error ("Input should be a valid datetime or date, …").
fn parse_time_text(text: &str) -> Result<PyDateTime, String> {
    use strum::EnumMessage as _;
    let bytes = text.as_bytes();
    match speedate::DateTime::parse_bytes_with_config(bytes, &TIME_CONFIG) {
        Ok(dt) => to_py(
            dt.date,
            (dt.time.hour, dt.time.minute, dt.time.second, dt.time.microsecond),
            dt.time.tz_offset,
        ),
        Err(_) => match speedate::Date::parse_bytes_with_config(bytes, &speedate::DateConfig::default()) {
            Ok(d) => to_py(d, (0, 0, 0, 0), None),
            Err(err) => Err(format!(
                "Input should be a valid datetime or date, {}",
                err.get_documentation().unwrap_or_default()
            )),
        },
    }
}

/// A name under the queried domain that CT certificates were issued for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CtSubdomain {
    /// Normalised (03 §3), without a wildcard label.
    pub name: String,
    /// Some certificate covers `*.<name>`.
    pub wildcard: bool,
    /// CT entries naming it.
    pub certificates: i64,
    #[serde(serialize_with = "ser_time")]
    pub earliest_not_before: Option<Naive>,
    #[serde(serialize_with = "ser_time")]
    pub latest_not_after: Option<Naive>,
}

/// A downloaded certificate: the CT entry plus the SHA-256 of its DER bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CtCertificate {
    pub crtsh_id: i64,
    pub sha256: String,
    pub serial: Option<String>,
    pub issuer: Option<String>,
    /// The common name crt.sh lists.
    pub subject: Option<String>,
    pub names: Vec<String>,
    #[serde(serialize_with = "ser_time")]
    pub not_before: Option<Naive>,
    #[serde(serialize_with = "ser_time")]
    pub not_after: Option<Naive>,
    #[serde(serialize_with = "ser_time")]
    pub entry_timestamp: Option<Naive>,
    /// A precertificate's fingerprint is not the certificate's; kept out of the graph.
    pub precertificate: bool,
    /// The PEM as downloaded.
    pub evidence_sha256: String,
}

/// A certificate as crt.sh lists it, not downloaded: what a monitor compares (TI-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CtListing {
    pub crtsh_id: i64,
    /// Its page on crt.sh.
    pub url: String,
    pub issuer: Option<String>,
    /// With the issuer, what identifies the certificate: a precertificate has the same two, while the
    /// crt.sh ID is another one.
    pub serial: Option<String>,
    /// The common name crt.sh lists.
    pub subject: Option<String>,
    pub names: Vec<String>,
    #[serde(serialize_with = "ser_time")]
    pub not_before: Option<Naive>,
    #[serde(serialize_with = "ser_time")]
    pub not_after: Option<Naive>,
    /// When a CT log took it.
    #[serde(serialize_with = "ser_time")]
    pub entry_timestamp: Option<Naive>,
    /// The answer that lists it.
    pub evidence_sha256: String,
}

/// The `limit` entries logged last (then by crt.sh ID).
pub fn last_logged(entries: &[CtEntry], limit: usize) -> Vec<&CtEntry> {
    let mut sorted: Vec<&CtEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse((or_min(e.entry_timestamp), e.id)));
    sorted.truncate(limit);
    sorted
}

/// crt.sh's JSON list, one entry per crt.sh ID (first wins). `ParseError` for anything else, e.g.
/// the HTML error page crt.sh serves with status 200 when a query times out on its side.
pub fn parse_entries(raw: &[u8]) -> Result<Vec<CtEntry>, ParseError> {
    let data = pyjson::loads(raw).map_err(|e| ParseError(format!("crt.sh did not answer with JSON: {e}")))?;
    let PyJson::List(items) = data else {
        return Err(ParseError("crt.sh answered with JSON that is not a list".to_owned()));
    };
    let mut out: Vec<CtEntry> = Vec::new();
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    for item in &items {
        let entry =
            CtEntry::from_json(item).map_err(|msg| ParseError(format!("unexpected crt.sh entry: {msg}")))?;
        if seen.insert(entry.id) {
            out.push(entry);
        }
    }
    Ok(out)
}

/// (normalised domain, was a wildcard) for a DNS identity; `None` for anything else (e-mail
/// addresses, IP addresses, junk).
pub fn host_name(identity: &str) -> Option<(String, bool)> {
    let lowered = pystr::strip(identity).to_lowercase();
    let wildcard = lowered.starts_with("*.");
    let value = if wildcard { &lowered[2..] } else { lowered.as_str() };
    if value.contains('@') || value.contains('*') || !value.contains('.') {
        return None;
    }
    let name = normalize::domain(value).ok()?;
    let last = name.rsplit('.').next().unwrap_or("");
    // `str.isdigit()`: an IPv4 address in a SAN. The name is ASCII after IDNA.
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((name, wildcard))
}

/// The fewest characters of a [`word`]: fewer would match a good part of all certificates.
pub const MIN_WORD: usize = 3;

/// The start of a name, asked for as `acme%` or `acme*`: `acme%`, or `None` when it isn't one.
/// crt.sh's index finds a word only from its start, so `%acme%` can't be asked.
pub fn word(text: &str) -> Option<String> {
    let lowered = pystr::strip(text).to_lowercase();
    let start = lowered.strip_suffix(['%', '*'])?;
    let fits = start.len() >= MIN_WORD
        && start.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !start.contains("..")
        && start.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
    fits.then(|| format!("{start}%"))
}

/// Whether `name` is `root` or under it; for a [`word`], whether a label of it starts there.
pub fn in_scope(name: &str, root: &str) -> bool {
    match root.strip_suffix('%') {
        Some(start) => name.starts_with(start) || name.contains(&format!(".{start}")),
        None => name == root || name.strip_suffix(root).is_some_and(|head| head.ends_with('.')),
    }
}

/// The entry's DNS names at or under `root`, normalised, wildcards folded onto their parent.
pub fn scoped_names(entry: &CtEntry, root: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for identity in entry.identities() {
        if let Some((name, _)) = host_name(&identity)
            && in_scope(&name, root)
            && !out.contains(&name)
        {
            out.push(name);
        }
    }
    out
}

/// Every name at or under `root` the entries list, newest validity first, then by name.
pub fn subdomains(entries: &[CtEntry], root: &str) -> Vec<CtSubdomain> {
    let mut seen: Vec<CtSubdomain> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        let mut counted: BTreeSet<String> = BTreeSet::new();
        for identity in entry.identities() {
            let Some((name, wildcard)) = host_name(&identity) else { continue };
            if !in_scope(&name, root) {
                continue;
            }
            let at = *index.entry(name.clone()).or_insert_with(|| {
                seen.push(CtSubdomain {
                    name: name.clone(),
                    wildcard: false,
                    certificates: 0,
                    earliest_not_before: None,
                    latest_not_after: None,
                });
                seen.len() - 1
            });
            let sub = &mut seen[at];
            sub.wildcard = sub.wildcard || wildcard;
            if !counted.insert(name) {
                continue;
            }
            sub.certificates += 1;
            if let Some(nb) = entry.not_before {
                sub.earliest_not_before = Some(sub.earliest_not_before.map_or(nb, |e| e.min(nb)));
            }
            if let Some(na) = entry.not_after {
                sub.latest_not_after = Some(sub.latest_not_after.map_or(na, |l| l.max(na)));
            }
        }
    }
    seen.sort_by(|a, b| a.name.cmp(&b.name));
    // Stable, so names stay sorted among equal times (Python's `reverse=True` keeps that too).
    seen.sort_by_key(|s| std::cmp::Reverse(or_min(s.latest_not_after)));
    seen
}

/// The `limit` most recently issued entries (by `not_before`, then crt.sh ID).
pub fn newest(entries: &[CtEntry], limit: usize) -> Vec<CtEntry> {
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|e| std::cmp::Reverse((or_min(e.not_before), e.id)));
    sorted.truncate(limit);
    sorted
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// The DER bytes of a certificate crt.sh served as PEM (or as DER). `ParseError` otherwise.
pub fn der_of(raw: &[u8]) -> Result<Vec<u8>, ParseError> {
    // `-----BEGIN CERTIFICATE-----(.+?)-----END CERTIFICATE-----` (DOTALL): the first BEGIN, then the
    // first END at least one byte after it. Without such an END after the first BEGIN, none follows a
    // later one either.
    let body = find(raw, PEM_BEGIN, 0).and_then(|begin| {
        let from = begin + PEM_BEGIN.len();
        find(raw, PEM_END, from + 1).map(|end| &raw[from..end])
    });
    let Some(body) = body else {
        if raw.first() == Some(&0x30) {
            return Ok(raw.to_vec()); // an ASN.1 SEQUENCE: already DER
        }
        return Err(ParseError("crt.sh did not answer with a certificate".to_owned()));
    };
    // `bytes.split()` then join: ASCII whitespace dropped.
    let compact: Vec<u8> = body.iter().copied().filter(|b| !b" \t\n\r\x0b\x0c".contains(b)).collect();
    let der = b64decode_strict(&compact).map_err(|e| ParseError(format!("bad PEM from crt.sh: {e}")))?;
    if der.first() != Some(&0x30) {
        return Err(ParseError("bad PEM from crt.sh: not a DER certificate".to_owned()));
    }
    Ok(der)
}

/// `base64.b64decode(s, validate=True)` on Python 3.12: `binascii.a2b_base64(s, strict_mode=True)`.
pub fn b64decode_strict(s: &[u8]) -> Result<Vec<u8>, String> {
    fn sextet(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    if s.first() == Some(&b'=') {
        return Err("Leading padding not allowed".to_owned());
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut quad, mut left, mut pads, mut padding) = (0u8, 0u8, 0usize, false);
    for (i, &c) in s.iter().enumerate() {
        if c == b'=' {
            padding = true;
            if quad == 0 {
                // CPython 3.12.14+ (the image runs 3.12.15); 3.12.13 and older skip this pad.
                return Err("Excess padding not allowed".to_owned());
            }
            if quad >= 2 {
                pads += 1;
                if usize::from(quad) + pads >= 4 {
                    if i + 1 < s.len() {
                        return Err("Excess data after padding".to_owned());
                    }
                    return Ok(out);
                }
            }
            continue;
        }
        let Some(v) = sextet(c) else {
            return Err("Only base64 data is allowed".to_owned());
        };
        if padding {
            return Err("Discontinuous padding not allowed".to_owned());
        }
        pads = 0;
        match quad {
            0 => {
                left = v;
                quad = 1;
            }
            1 => {
                out.push((left << 2) | (v >> 4));
                left = v & 0x0f;
                quad = 2;
            }
            2 => {
                out.push((left << 4) | (v >> 2));
                left = v & 0x03;
                quad = 3;
            }
            _ => {
                out.push((left << 6) | v);
                quad = 0;
            }
        }
    }
    match quad {
        0 => Ok(out),
        1 => {
            let n = s.iter().filter(|&&c| c != b'=').count();
            Err(format!(
                "Invalid base64-encoded string: number of data characters ({n}) cannot be 1 more than a multiple of 4"
            ))
        }
        _ => Err("Incorrect padding".to_owned()),
    }
}

pub fn is_precertificate(der: &[u8]) -> bool {
    find(der, &CT_POISON, 0).is_some()
}

pub fn fingerprint(der: &[u8]) -> String {
    sha256_hex(der)
}

/// crt.sh times (UTC, no zone) as FtM dates, to the second.
pub fn ftm_time(value: Option<Naive>) -> Option<String> {
    value.map(|at| py_json_time(&at.replace_microsecond(0).unwrap_or(at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_strict_as_python() {
        assert_eq!(b64decode_strict(b"QQ==").unwrap(), b"A");
        assert_eq!(b64decode_strict(b"QUJD==").unwrap_err(), "Excess padding not allowed");
        assert_eq!(b64decode_strict(b"QUI=").unwrap(), b"AB");
        assert_eq!(b64decode_strict(b"QQ").unwrap_err(), "Incorrect padding");
        assert_eq!(b64decode_strict(b"QQ=").unwrap_err(), "Incorrect padding");
        assert_eq!(b64decode_strict(b"QUI==").unwrap_err(), "Excess data after padding");
        assert_eq!(b64decode_strict(b"=QQ=").unwrap_err(), "Leading padding not allowed");
        assert_eq!(b64decode_strict(b"QUJD=").unwrap_err(), "Excess padding not allowed");
        assert_eq!(b64decode_strict(b"QUJD=QUJD").unwrap_err(), "Excess padding not allowed");
        assert_eq!(b64decode_strict(b"QUJDRA=QQ").unwrap_err(), "Discontinuous padding not allowed");
        assert!(b64decode_strict(b"QUJDR").unwrap_err().contains("(5) cannot be 1 more"));
    }

    #[test]
    fn splitlines_as_python() {
        assert_eq!(splitlines("a\r\nb\rc\n\nd\u{2028}e\n"), ["a", "b", "c", "", "d", "e"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
    }
}
