//! Pure helpers for capture_page (04 §3 rule 2): the bundle's JSON files and the archive services'
//! answers. Port of `capture_page/parse.py` without the WARC (that is [`crate::warc`]). No I/O.

use heimdall_adapter_sdk::pyfloat;
use heimdall_adapter_sdk::pyjson::{DumpOptions, PyJson, dumps};
use heimdall_adapter_sdk::pystr::{digit_value, is_space};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::pyurl::{UrlValueError, split};

/// Header name and value, in the order the browser gave them.
pub type Headers = Vec<(String, String)>;

/// One request/response pair seen by the browser while the page loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    pub url: String,
    pub method: String,
    pub request_headers: Headers,
    pub status: u16,
    pub status_text: String,
    pub response_headers: Headers,
    /// None: not available (redirects) or left out (size cap).
    pub body: Option<Vec<u8>>,
    pub seen_at: OffsetDateTime,
    pub post_data: Option<Vec<u8>>,
}

/// An exception the reference lets through (it ends the run as `InternalError`, or becomes the
/// text of a failed archive submission): its class name and `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncaught {
    pub exception: &'static str,
    pub message: String,
}

impl Uncaught {
    pub fn new(exception: &'static str, message: impl Into<String>) -> Self {
        Self { exception, message: message.into() }
    }

    /// `f"{type(exc).__name__}: {exc}"`.
    pub fn text(&self) -> String {
        format!("{}: {}", self.exception, self.message)
    }

    /// Ends the run as the reference's uncaught exception does: a panic the runner records as
    /// `InternalError`, with [`Uncaught::text`].
    pub fn raise(&self) -> ! {
        panic!("{}", self.text())
    }
}

impl From<UrlValueError> for Uncaught {
    fn from(_: UrlValueError) -> Self {
        Uncaught::new("ValueError", UrlValueError::MESSAGE)
    }
}

/// `dt.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")`. glibc's `%Y` doesn't pad the year.
pub fn iso(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    civil(at.year().into(), u8::from(at.month()).into(), at.day().into(), at.hour(), at.minute(), at.second())
}

fn civil(year: i64, month: u32, day: u32, hour: u8, minute: u8, second: u8) -> String {
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 1..=12 and 1..=31
    (year, month as u32, day as u32)
}

/// `_iso(datetime.fromtimestamp(float(epoch), UTC))`.
fn epoch_text(epoch: f64) -> Result<String, Uncaught> {
    if epoch.is_nan() {
        return Err(Uncaught::new("ValueError", "cannot convert float NaN to integer"));
    }
    if epoch.is_infinite() {
        return Err(Uncaught::new("OverflowError", "cannot convert float infinity to integer"));
    }
    // CPython rounds to the nearest microsecond (ties to even), then splits seconds off.
    let (mut seconds, frac) = (epoch.trunc(), epoch.fract());
    let mut micros = (frac * 1e6).round_ties_even();
    if micros >= 1e6 {
        seconds += 1.0;
        micros -= 1e6;
    } else if micros < 0.0 {
        seconds -= 1.0;
    }
    let _ = micros;
    if seconds.abs() > 6.7e16 {
        return Err(Uncaught::new("OverflowError", "timestamp out of range for platform time_t"));
    }
    #[allow(clippy::cast_possible_truncation)] // bounded above
    let seconds = seconds as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    if !(1..=9999).contains(&year) {
        return Err(Uncaught::new("ValueError", format!("year {year} is out of range")));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // below 86400
    let (hour, minute, second) = ((rest / 3600) as u8, (rest % 3600 / 60) as u8, (rest % 60) as u8);
    Ok(civil(year, month, day, hour, minute, second))
}

/// A JSON value as the Python object `json` would hand over.
pub fn to_py(value: &Value) -> PyJson {
    match value {
        Value::Null => PyJson::Null,
        Value::Bool(b) => PyJson::Bool(*b),
        Value::Number(n) if n.is_f64() => PyJson::Float(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => PyJson::Int(n.to_string()),
        Value::String(s) => PyJson::str(s.as_str()),
        Value::Array(items) => PyJson::List(items.iter().map(to_py).collect()),
        Value::Object(map) => PyJson::Dict(map.iter().map(|(k, v)| (k.as_str().into(), to_py(v))).collect()),
    }
}

/// A `dict` literal: keys with their values, in order.
pub fn dict<const N: usize>(pairs: [(&str, PyJson); N]) -> PyJson {
    PyJson::Dict(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

/// `str | None`.
pub fn opt_str(text: Option<&str>) -> PyJson {
    text.map_or(PyJson::Null, PyJson::str)
}

/// An `int`.
pub fn int(n: impl Into<i128>) -> PyJson {
    PyJson::Int(n.into().to_string())
}

/// Playwright's `security_details()` → issuer, subject, protocol and validity as RFC 3339.
pub fn tls_summary(details: Option<&Map<String, Value>>) -> Result<Option<PyJson>, Uncaught> {
    let Some(details) = details.filter(|d| !d.is_empty()) else { return Ok(None) };
    let when = |key: &str| -> Result<PyJson, Uncaught> {
        let epoch = match details.get(key) {
            None | Some(Value::Null) => return Ok(PyJson::Null),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            Some(Value::Bool(b)) => f64::from(u8::from(*b)),
            Some(Value::String(s)) => pyfloat::parse(s).ok_or_else(|| {
                let shown = heimdall_adapter_sdk::pystr::repr(s);
                Uncaught::new("ValueError", format!("could not convert string to float: {shown}"))
            })?,
            Some(other) => {
                let kind = if other.is_array() { "list" } else { "dict" };
                return Err(Uncaught::new(
                    "TypeError",
                    format!("float() argument must be a string or a real number, not '{kind}'"),
                ));
            }
        };
        epoch_text(epoch).map(PyJson::str)
    };
    let get = |key: &str| details.get(key).map_or(PyJson::Null, to_py);
    // The reference reads `valid_from` before `valid_to`; the first to fail is the one raised.
    let (valid_from, valid_to) = (when("validFrom")?, when("validTo")?);
    Ok(Some(dict([
        ("protocol", get("protocol")),
        ("issuer", get("issuer")),
        ("subject_name", get("subjectName")),
        ("valid_from", valid_from),
        ("valid_to", valid_to),
    ])))
}

/// Stable, readable JSON for bundle files (sorted keys, so equal content hashes equally):
/// `json.dumps(doc, sort_keys=True, indent=2, ensure_ascii=False) + "\n"`.
pub fn to_json(doc: &PyJson) -> Vec<u8> {
    let options = DumpOptions { indent: Some(2), sort_keys: true, ensure_ascii: false, separators: None };
    let mut text = dumps(doc, &options);
    text.push('\n');
    text.into_bytes()
}

// ---- Internet Archive, Save Page Now ----

/// A finished archive copy: its URL and when the service says it was taken (RFC 3339).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub url: String,
    pub archived_at: Option<String>,
}

/// One field of `strptime`'s pattern for `%Y%m%d%H%M%S`: how many characters each alternative
/// takes at the start of `rest`, in the pattern's order.
fn field_matches(field: usize, rest: &[char]) -> Vec<usize> {
    let any = |i: usize| rest.get(i).is_some_and(|c| digit_value(*c).is_some());
    let is = |i: usize, set: &str| rest.get(i).is_some_and(|c| set.contains(*c));
    let mut out = Vec::new();
    match field {
        // (?P<Y>\d\d\d\d)
        0 => {
            if (0..4).all(any) {
                out.push(4);
            }
        }
        // (?P<m>1[0-2]|0[1-9]|[1-9])
        1 => {
            if is(0, "1") && is(1, "012") {
                out.push(2);
            }
            if is(0, "0") && is(1, "123456789") {
                out.push(2);
            }
            if is(0, "123456789") {
                out.push(1);
            }
        }
        // (?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])
        2 => {
            if is(0, "3") && is(1, "01") {
                out.push(2);
            }
            if is(0, "12") && any(1) {
                out.push(2);
            }
            if is(0, "0") && is(1, "123456789") {
                out.push(2);
            }
            if is(0, "123456789") {
                out.push(1);
            }
            if is(0, " ") && is(1, "123456789") {
                out.push(2);
            }
        }
        // (?P<H>2[0-3]|[0-1]\d|\d)
        3 => {
            if is(0, "2") && is(1, "0123") {
                out.push(2);
            }
            if is(0, "01") && any(1) {
                out.push(2);
            }
            if any(0) {
                out.push(1);
            }
        }
        // (?P<M>[0-5]\d|\d)
        4 => {
            if is(0, "012345") && any(1) {
                out.push(2);
            }
            if any(0) {
                out.push(1);
            }
        }
        // (?P<S>6[0-1]|[0-5]\d|\d)
        _ => {
            if is(0, "6") && is(1, "01") {
                out.push(2);
            }
            if is(0, "012345") && any(1) {
                out.push(2);
            }
            if any(0) {
                out.push(1);
            }
        }
    }
    out
}

/// The first way the six fields match at the start of `text`, as a backtracking regex finds it.
fn strptime_match(text: &[char], field: usize, at: usize, taken: &mut Vec<(usize, usize)>) -> bool {
    if field == 6 {
        return true;
    }
    for len in field_matches(field, &text[at..]) {
        taken.push((at, len));
        if strptime_match(text, field + 1, at + len, taken) {
            return true;
        }
        taken.pop();
    }
    false
}

/// `int(text)` for a matched field: digits of any script, a leading space allowed.
fn field_value(text: &[char]) -> u32 {
    text.iter().filter_map(|c| digit_value(*c)).fold(0, |n, d| n * 10 + d)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        _ => 31,
    }
}

/// `_iso(datetime.strptime(ts, "%Y%m%d%H%M%S").replace(tzinfo=UTC))`, None where `strptime`
/// raises `ValueError`.
pub fn wayback_time(ts: &str) -> Option<String> {
    let text: Vec<char> = ts.chars().collect();
    let mut taken = Vec::with_capacity(6);
    if !strptime_match(&text, 0, 0, &mut taken) {
        return None;
    }
    let end = taken.last().map_or(0, |(at, len)| at + len);
    if end != text.len() {
        return None; // "unconverted data remains"
    }
    let v: Vec<u32> = taken.iter().map(|(at, len)| field_value(&text[*at..at + len])).collect();
    let (year, month, day, hour, minute, second) = (v[0], v[1], v[2], v[3], v[4], v[5]);
    if year == 0 || day > days_in_month(year, month) || second > 59 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)] // each below 100
    Some(civil(year.into(), month, day, hour as u8, minute as u8, second as u8))
}

/// `urlsplit(url).path + _query(url)`.
fn path_and_query(url: &str) -> Result<String, UrlValueError> {
    let parts = split(url)?;
    Ok(if parts.query.is_empty() { parts.path } else { format!("{}?{}", parts.path, parts.query) })
}

/// `re.search(r"/web/(\d{14})[a-z_]*/(.+)$", text)`: the timestamp and what follows it.
fn wayback_match(text: &str) -> Option<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let prefix: Vec<char> = "/web/".chars().collect();
    for start in 0..chars.len() {
        if !chars[start..].starts_with(&prefix) {
            continue;
        }
        let digits = start + prefix.len();
        if chars.len() < digits + 14 || !chars[digits..digits + 14].iter().all(|c| digit_value(*c).is_some())
        {
            continue;
        }
        let mut at = digits + 14;
        while chars.get(at).is_some_and(|c| c.is_ascii_lowercase() || *c == '_') {
            at += 1;
        }
        if chars.get(at) != Some(&'/') {
            continue;
        }
        // `(.+)$`: at least one character, none of them a newline except one that ends the text.
        let mut rest = &chars[at + 1..];
        if rest.last() == Some(&'\n') {
            rest = &rest[..rest.len() - 1];
        }
        if rest.is_empty() || rest.contains(&'\n') {
            continue;
        }
        return Some((chars[digits..digits + 14].iter().collect(), rest.iter().collect()));
    }
    None
}

/// `base_url.rstrip('/')`.
pub fn rstrip_slash(text: &str) -> &str {
    text.trim_end_matches('/')
}

/// `/web/<14 digits>/<url>` (absolute or relative) → the snapshot and its time.
pub fn wayback_snapshot(url_or_path: &str, base_url: &str) -> Result<Option<Snapshot>, UrlValueError> {
    let Some((ts, rest)) = wayback_match(&path_and_query(url_or_path)?) else { return Ok(None) };
    Ok(Some(Snapshot {
        url: format!("{}/web/{ts}/{rest}", rstrip_slash(base_url)),
        archived_at: wayback_time(&ts),
    }))
}

/// What Save Page Now answered to `GET /save/<url>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpnSubmit {
    /// A snapshot: a redirect to it, or its `Content-Location`.
    Snapshot(Snapshot),
    /// A job id to poll (the SPN2 status page).
    Job(String),
    /// Neither.
    Nothing,
}

/// `re.search(r"""watchJob\(\s*["'](spn2-[0-9a-f]+)["']""", body)`.
fn spn_job(body: &str) -> Option<String> {
    let mut from = 0;
    while let Some(found) = body[from..].find("watchJob(") {
        let after = &body[from + found + "watchJob(".len()..];
        let rest = after.trim_start_matches(is_space);
        if let Some(quoted) = rest.strip_prefix(['"', '\''])
            && let Some(id) = quoted.strip_prefix("spn2-")
        {
            let hex = id.bytes().take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')).count();
            if hex > 0 && id[hex..].starts_with(['"', '\'']) {
                return Some(format!("spn2-{}", &id[..hex]));
            }
        }
        from += found + 1;
    }
    None
}

/// Save Page Now's answer to `GET /save/<url>`. `content_location` is the response's
/// `Content-Location` header, if it has one.
pub fn parse_spn_submit(
    final_url: &str,
    content_location: Option<&str>,
    body: &str,
    base_url: &str,
) -> Result<SpnSubmit, UrlValueError> {
    let mut found = wayback_snapshot(final_url, base_url)?;
    if found.is_none()
        && let Some(location) = content_location.filter(|l| !l.is_empty())
    {
        found = wayback_snapshot(location, base_url)?;
    }
    Ok(match found {
        Some(snapshot) => SpnSubmit::Snapshot(snapshot),
        None => spn_job(body).map_or(SpnSubmit::Nothing, SpnSubmit::Job),
    })
}

/// What `GET /save/status/<job_id>` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpnStatus {
    Snapshot(Snapshot),
    Pending,
    /// An error, or an answer that is neither.
    Failed,
}

/// `GET /save/status/<job_id>`: a snapshot once done, pending while running, failed otherwise.
/// `doc` is the answer when it is a JSON object, an empty object otherwise.
pub fn parse_spn_status(doc: &PyJson, base_url: &str) -> SpnStatus {
    let is = |text: &str| matches!(doc.get("status"), Some(PyJson::Str(s)) if *s == text);
    if is("pending") {
        return SpnStatus::Pending;
    }
    let truthy = |key: &str| doc.get(key).filter(|v| v.truthy());
    if is("success")
        && let (Some(timestamp), Some(original)) = (truthy("timestamp"), truthy("original_url"))
    {
        let ts = timestamp.py_str();
        return SpnStatus::Snapshot(Snapshot {
            url: format!("{}/web/{ts}/{}", rstrip_slash(base_url), original.py_str()),
            archived_at: wayback_time(&ts),
        });
    }
    SpnStatus::Failed
}

// ---- archive.today ----

/// The service answers on several mirror domains and may redirect between them.
const ARCHIVE_TODAY_HOSTS: [&str; 7] = ["today", "ph", "is", "li", "md", "vn", "fo"];

/// `re.match(r"^/[A-Za-z0-9]{4,12}$", path)`.
fn snapshot_path(path: &str) -> bool {
    let path = path.strip_suffix('\n').unwrap_or(path);
    path.strip_prefix('/')
        .is_some_and(|id| (4..=12).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// True for a finished snapshot page (`https://archive.ph/AbCd1`), not the submit or work-in-
/// progress pages (`/submit/`, `/wip/AbCd1`).
pub fn archive_today_snapshot(url: &str, base_url: &str) -> Result<bool, UrlValueError> {
    let parts = split(url)?;
    let host = parts.hostname().unwrap_or_default();
    // `urlsplit(base_url).hostname` is read only when the first test needs it, and so is its error.
    let same_service = Some(&host) == split(base_url)?.hostname().as_ref()
        || host
            .strip_suffix('\n')
            .unwrap_or(&host)
            .strip_prefix("archive.")
            .is_some_and(|tld| ARCHIVE_TODAY_HOSTS.contains(&tld));
    Ok(same_service && snapshot_path(&parts.path))
}

/// `(text.splitlines() or [""])[0]`: up to the first line boundary `str.splitlines` knows.
pub fn first_line(text: &str) -> &str {
    let end = text
        .find(['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'])
        .unwrap_or(text.len());
    &text[..end]
}

/// `str(value).rstrip("/")` for a config value.
pub fn base_url(value: &Value) -> String {
    rstrip_slash(&py_str(value)).to_owned()
}

/// `str(value)` for a JSON value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => to_py(other).py_str(),
    }
}
