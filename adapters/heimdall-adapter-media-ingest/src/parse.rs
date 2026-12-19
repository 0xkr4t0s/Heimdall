//! Pure functions (04 §3 rule 2): yt-dlp's output into results, port of
//! `backend/heimdall/adapters/media_ingest/parse.py`. No I/O.

use std::sync::LazyLock;

use heimdall_adapter_sdk::{AdapterError, pyfloat, pystr};
use regex::Regex;
use serde::Serialize;
use serde_json::Number;
use time::{Date, Month, OffsetDateTime};

use heimdall_adapter_sdk::pyjson::{self, DumpOptions, PyJson};

pub const PROGRESS_PREFIX: &str = "HDPROGRESS";
/// Passed to yt-dlp's `--progress-template`; [`parse_progress`] reads it back.
pub const PROGRESS_TEMPLATE: &str = "download:HDPROGRESS %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s";
pub const MEDIA_STEM: &str = "media";
pub const INFO_SUFFIX: &str = ".info.json";
const SCRATCH_SUFFIXES: [&str; 4] = [".part", ".ytdl", ".temp", ".tmp"];

/// The origins an evidence item can have (`MediaItem.origin`).
pub const ORIGINS: [&str; 5] = ["upload", "download", "capture", "api", "derived"];

/// One ingested media file, ready for keyframes, metadata or reverse search. Fields in the
/// reference model's order, written as `model_dump(mode="json")` writes them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MediaItem {
    pub media_sha256: String,
    pub mime: String,
    pub size: u64,
    /// `video`, `image` or `audio`.
    pub kind: String,
    /// The media's evidence origin, one of [`ORIGINS`].
    pub origin: String,
    /// What the operator gave.
    pub source_url: Option<String>,
    /// The platform's canonical page for the media.
    pub webpage_url: Option<String>,
    /// yt-dlp's info JSON, or the HTTP descriptor of a direct download.
    pub metadata_sha256: Option<String>,
    /// yt-dlp's extractor key (`Twitter`, `Dailymotion`); `direct` for a plain link.
    pub platform: Option<String>,
    pub platform_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub uploader: Option<String>,
    pub uploader_id: Option<String>,
    pub uploader_url: Option<String>,
    pub channel: Option<String>,
    pub channel_id: Option<String>,
    /// `YYYY-MM-DD`.
    pub upload_date: Option<String>,
    /// Upload time (UTC) as pydantic writes it: `2023-12-07T18:09:33Z`, microseconds when not zero.
    pub timestamp: Option<String>,
    /// NaN and infinities are written `null` (Rust's JSON has no other way to hold them).
    pub duration_s: Option<f64>,
    pub width: Option<Number>,
    pub height: Option<Number>,
    pub fps: Option<f64>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub view_count: Option<Number>,
    pub like_count: Option<Number>,
    pub comment_count: Option<Number>,
    pub repost_count: Option<Number>,
    pub tags: Vec<String>,
    pub thumbnail_url: Option<String>,
    /// `yt-dlp 2026.08.19`.
    pub tool: Option<String>,
}

/// `media_kind(mime)`: the major type when it is `video`, `image` or `audio`.
pub fn media_kind(mime: &str) -> Option<&'static str> {
    let major = mime.split('/').next().unwrap_or("").to_lowercase();
    match major.as_str() {
        "video" => Some("video"),
        "image" => Some("image"),
        "audio" => Some("audio"),
        _ => None,
    }
}

/// `canonical_json(info).encode()` (`json.dumps(sort_keys=True, separators=(",", ":"),
/// ensure_ascii=False)`), the evidence copy of the info JSON; `Err` holds the exception's class and
/// text where encoding a lone surrogate raises `UnicodeEncodeError`.
pub fn canonical_bytes(value: &PyJson) -> Result<Vec<u8>, (&'static str, String)> {
    if value.has_lone_surrogate() {
        return Err((
            "UnicodeEncodeError",
            "'utf-8' codec can't encode character: surrogates not allowed".to_owned(),
        ));
    }
    let options = DumpOptions {
        sort_keys: true,
        ensure_ascii: false,
        separators: Some((",", ":")),
        ..DumpOptions::default()
    };
    Ok(pyjson::dumps(value, &options).into_bytes())
}

/// A Python exception the reference doesn't catch: the run ends as an internal error. The job
/// runner records a panic the same way.
pub fn uncaught(exception: &str, message: &str) -> ! {
    panic!("{exception}: {message}")
}

/// `int(float(p))` for one progress field: None where Python raises `ValueError` (`NA`, `nan`); the
/// whole number, as a float holding it exactly, otherwise. An infinity raises `OverflowError`,
/// which the reference doesn't catch.
fn progress_number(text: &str) -> Option<f64> {
    let f = pyfloat::parse(text)?;
    if f.is_nan() {
        return None;
    }
    if f.is_infinite() {
        uncaught("OverflowError", "cannot convert float infinity to integer");
    }
    Some(f.trunc() + 0.0)
}

/// `str.split()` with no argument.
fn py_split(text: &str) -> Vec<&str> {
    text.split(pystr::is_space).filter(|p| !p.is_empty()).collect()
}

/// `HDPROGRESS <downloaded> <total> <estimate>` → (downloaded, total or estimate). The numbers are
/// whole; they are floats so that Python's unbounded ints divide and print alike.
pub fn parse_progress(line: &str) -> Option<(f64, Option<f64>)> {
    let parts = py_split(pystr::strip(line));
    if parts.len() != 4 || parts[0] != PROGRESS_PREFIX {
        return None;
    }
    let downloaded = progress_number(parts[1]);
    let total = progress_number(parts[2]);
    let estimate = progress_number(parts[3]);
    let downloaded = downloaded?;
    let total = match total {
        Some(t) if t != 0.0 => Some(t),
        _ => estimate,
    };
    Some((downloaded, total))
}

/// `pick_media_file(names)`: the finished media file among yt-dlp's outputs, None if it wrote none,
/// `ParseError` when it left unmerged formats.
pub fn pick_media_file(names: &[String]) -> Result<Option<String>, AdapterError> {
    let prefix = format!("{MEDIA_STEM}.");
    let mut candidates: Vec<&String> = names
        .iter()
        .filter(|n| {
            n.starts_with(&prefix)
                && !n.ends_with(INFO_SUFFIX)
                && !SCRATCH_SUFFIXES.iter().any(|s| n.ends_with(s))
        })
        .collect();
    candidates.sort();
    if candidates.len() > 1 {
        let joined: Vec<&str> = candidates.iter().map(|s| s.as_str()).collect();
        return Err(AdapterError::parse_error(format!(
            "yt-dlp left {} files instead of one: {}",
            candidates.len(),
            joined.join(", ")
        )));
    }
    Ok(candidates.first().map(|s| (*s).clone()))
}

/// `scrub_info(info)`: drops every `cookies` key, at any depth (06 §7).
pub fn scrub_info(info: &PyJson) -> PyJson {
    match info {
        PyJson::Dict(items) => PyJson::Dict(
            items.iter().filter(|(k, _)| *k != "cookies").map(|(k, v)| (k.clone(), scrub_info(v))).collect(),
        ),
        PyJson::List(items) => PyJson::List(items.iter().map(scrub_info).collect()),
        other => other.clone(),
    }
}

fn info_str(info: &PyJson, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(PyJson::Str(s)) = info.get(k) {
            let stripped = pystr::strip(s);
            if !stripped.is_empty() {
                return Some(stripped.to_owned());
            }
        }
    }
    None
}

/// A whole number as JSON: exact within 64 bits; beyond, the nearest float (Python keeps every
/// digit; Rust's JSON values can't).
fn json_int_from_digits(digits: &str) -> Number {
    if let Ok(i) = digits.parse::<i64>() {
        return Number::from(i);
    }
    if let Ok(u) = digits.parse::<u64>() {
        return Number::from(u);
    }
    digits.parse::<f64>().ok().and_then(Number::from_f64).unwrap_or_else(|| Number::from(0))
}

fn json_int_from_whole(f: f64) -> Number {
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f) {
        return Number::from(f as i64);
    }
    if (0.0..18_446_744_073_709_551_616.0).contains(&f) {
        return Number::from(f as u64);
    }
    Number::from_f64(f).unwrap_or_else(|| Number::from(0))
}

/// `_int(v)`: ints and floats (not bools) as `int(v)`. `int(nan)` and `int(inf)` raise, uncaught.
fn info_int(v: Option<&PyJson>) -> Option<Number> {
    match v? {
        PyJson::Int(digits) => Some(json_int_from_digits(digits)),
        PyJson::Float(f) if f.is_nan() => uncaught("ValueError", "cannot convert float NaN to integer"),
        PyJson::Float(f) if f.is_infinite() => {
            uncaught("OverflowError", "cannot convert float infinity to integer")
        }
        PyJson::Float(f) => Some(json_int_from_whole(f.trunc())),
        _ => None,
    }
}

/// `_float(v)`. `float(int)` of an int past the float range raises, uncaught.
fn info_float(v: Option<&PyJson>) -> Option<f64> {
    match v? {
        PyJson::Int(digits) => {
            let f: f64 = digits.parse().unwrap_or(f64::INFINITY);
            if f.is_infinite() {
                uncaught("OverflowError", "int too large to convert to float");
            }
            Some(f)
        }
        PyJson::Float(f) => Some(*f),
        _ => None,
    }
}

/// `_upload_date(v)`: eight digits (any Unicode decimal digits, as `\d` and `int()` read them) that
/// make a valid date.
fn upload_date(v: Option<&PyJson>) -> Option<String> {
    let Some(PyJson::Str(s)) = v else { return None };
    let chars: Vec<char> = s.chars().collect();
    if chars.len() != 8 {
        return None;
    }
    let digits: Vec<u32> = chars.iter().map(|c| pystr::digit_value(*c)).collect::<Option<_>>()?;
    let num = |range: std::ops::Range<usize>| digits[range].iter().fold(0u32, |acc, d| acc * 10 + d);
    let (year, month, day) = (num(0..4), num(4..6), num(6..8));
    if year < 1 {
        return None;
    }
    let month = Month::try_from(u8::try_from(month).ok()?).ok()?;
    let date = Date::from_calendar_date(i32::try_from(year).ok()?, month, u8::try_from(day).ok()?).ok()?;
    Some(format!("{:04}-{:02}-{:02}", date.year(), u8::from(date.month()), date.day()))
}

/// The first and last second `datetime` can hold (years 1 to 9999).
const MIN_SECONDS: i64 = -62_135_596_800;
const MAX_SECONDS: i64 = 253_402_300_799;

/// `datetime.fromtimestamp(n, tz=UTC)` written as pydantic writes it, or None where Python raises
/// (`OverflowError`, `OSError`, `ValueError`). The fraction is rounded to microseconds half to
/// even, as CPython rounds it.
pub fn timestamp_text(n: f64) -> Option<String> {
    if !n.is_finite() {
        return None;
    }
    let mut whole = n.trunc();
    let mut micros = ((n - whole) * 1e6).round_ties_even();
    if micros >= 1e6 {
        micros -= 1e6;
        whole += 1.0;
    } else if micros < 0.0 {
        micros += 1e6;
        whole -= 1.0;
    }
    if !(MIN_SECONDS as f64..=MAX_SECONDS as f64).contains(&whole) {
        return None;
    }
    let dt = OffsetDateTime::from_unix_timestamp(whole as i64).ok()?;
    let micros = micros as u32;
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    Some(if micros == 0 { format!("{base}Z") } else { format!("{base}.{micros:06}Z") })
}

fn timestamp(v: Option<&PyJson>) -> Option<String> {
    match v? {
        PyJson::Int(_) | PyJson::Float(_) => timestamp_text(info_float(v)?),
        _ => None,
    }
}

/// What `item_from_info` is given besides the info JSON.
#[derive(Debug, Clone, Default)]
pub struct Downloaded<'a> {
    pub media_sha256: &'a str,
    pub mime: &'a str,
    pub size: u64,
    pub source_url: &'a str,
    pub metadata_sha256: Option<&'a str>,
    pub tool: Option<&'a str>,
}

/// `item_from_info`: yt-dlp's info JSON (MV-008: uploader, upload date, title, description, …)
/// into a [`MediaItem`]. A download that isn't media is `ParseError`.
pub fn item_from_info(info: &PyJson, d: &Downloaded<'_>) -> Result<MediaItem, AdapterError> {
    let Some(kind) = media_kind(d.mime) else {
        return Err(AdapterError::parse_error(format!("yt-dlp downloaded {}, not a media file", d.mime)));
    };
    let get = |k: &str| info.get(k);
    let s = |keys: &[&str]| info_str(info, keys);
    let tags = match get("tags") {
        Some(PyJson::List(items)) => items
            .iter()
            .filter_map(|t| match t {
                PyJson::Str(s) => Some(s.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    // Python evaluates the keyword arguments in this order; the first that raises wins.
    let webpage_url = s(&["webpage_url", "original_url"]);
    let platform = s(&["extractor_key", "extractor"]);
    let platform_id = s(&["id"]);
    let title = s(&["title", "fulltitle"]);
    let description = s(&["description"]);
    let uploader = s(&["uploader", "creator"]);
    let uploader_id = s(&["uploader_id"]);
    let uploader_url = s(&["uploader_url", "channel_url"]);
    let channel = s(&["channel"]);
    let channel_id = s(&["channel_id"]);
    let upload_date = upload_date(get("upload_date"));
    let timestamp = timestamp(get("timestamp"));
    let duration_s = info_float(get("duration"));
    let width = info_int(get("width"));
    let height = info_int(get("height"));
    let fps = info_float(get("fps"));
    let vcodec = s(&["vcodec"]);
    let acodec = s(&["acodec"]);
    let view_count = info_int(get("view_count"));
    let like_count = info_int(get("like_count"));
    let comment_count = info_int(get("comment_count"));
    let repost_count = info_int(get("repost_count"));
    Ok(MediaItem {
        media_sha256: d.media_sha256.to_owned(),
        mime: d.mime.to_owned(),
        size: d.size,
        kind: kind.to_owned(),
        origin: "download".to_owned(),
        source_url: Some(d.source_url.to_owned()),
        webpage_url,
        metadata_sha256: d.metadata_sha256.map(str::to_owned),
        platform,
        platform_id,
        title,
        description,
        uploader,
        uploader_id,
        uploader_url,
        channel,
        channel_id,
        upload_date,
        timestamp,
        duration_s,
        width,
        height,
        fps,
        vcodec,
        acodec,
        view_count,
        like_count,
        comment_count,
        repost_count,
        tags,
        thumbnail_url: s(&["thumbnail"]),
        tool: d.tool.map(str::to_owned),
    })
}

/// What [`classify_error`] makes of a yt-dlp failure.
#[derive(Debug, Clone, PartialEq)]
pub enum Classified {
    /// No extractor matched: try the URL as a direct image link (the reference's `Unsupported`).
    Unsupported(String),
    Error(AdapterError),
}

impl Classified {
    /// The error raised when the fallback doesn't apply. `Unsupported` is an `AdapterError` in the
    /// reference whose class the runner doesn't know; it can't come from where this is used (a URL
    /// pydantic accepted holds no space), so it is `SourceUnavailable` here.
    pub fn into_error(self) -> AdapterError {
        match self {
            Classified::Unsupported(m) => AdapterError::source_unavailable(m),
            Classified::Error(e) => e,
        }
    }
}

type Make = fn(String) -> Classified;

/// Checked in order against the last `ERROR` line (lower-cased). Patterns from real yt-dlp output
/// in `tests/fixtures/2026-10-03_ytdlp_errors.json`.
static ERROR_RULES: LazyLock<Vec<(Regex, Make)>> = LazyLock::new(|| {
    let rules: [(&str, Make); 7] = [
        (r"unsupported url", Classified::Unsupported),
        (r"http error 429|too many requests|rate.?limit", |m| {
            Classified::Error(AdapterError::rate_limited(m, None))
        }),
        (
            r"not a bot|captcha|sign in|log(?:ged)?[- ]?in|private video|members[- ]only|confirm your age|age[- ]restricted|not available in your country|geo.?restrict|http error 40[13]",
            |m| Classified::Error(AdapterError::blocked(m)),
        ),
        (r"http error 404|http error 410|not found|video unavailable|has been removed|does not exist", |m| {
            Classified::Error(AdapterError::invalid_input(m))
        }),
        (r"larger than max-filesize", |m| Classified::Error(AdapterError::invalid_input(m))),
        (r"unable to extract|unable to parse|no video formats found|jsondecodeerror", |m| {
            Classified::Error(AdapterError::parse_error(m))
        }),
        (
            r"timed out|unable to download|connection|name resolution|network is unreachable|http error 5\d\d|proxy",
            |m| Classified::Error(AdapterError::source_unavailable(m)),
        ),
    ];
    rules
        .into_iter()
        .map(|(p, make)| {
            #[allow(clippy::unwrap_used)] // constant patterns
            (Regex::new(p).unwrap(), make)
        })
        .collect()
});

/// `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            out.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `classify_error(stderr)`: yt-dlp's stderr into a typed adapter error (04 §3 rule 3). Unknown
/// failures are `SourceUnavailable`.
pub fn classify_error(stderr: &str) -> Classified {
    let errors: Vec<&str> = splitlines(stderr).into_iter().filter(|l| l.starts_with("ERROR:")).collect();
    let line = match errors.last() {
        Some(l) => (*l).to_owned(),
        None => splitlines(pystr::strip(stderr))
            .last()
            .map_or_else(|| "yt-dlp failed without output".to_owned(), |l| (*l).to_owned()),
    };
    let rest = line.strip_prefix("ERROR:").unwrap_or(&line);
    let message = pystr::prefix(pystr::strip(&pystr::collapse_space(rest)), 500).to_owned();
    let lowered = message.to_lowercase();
    for (pattern, make) in ERROR_RULES.iter() {
        if pattern.is_match(&lowered) {
            return make(message);
        }
    }
    Classified::Error(AdapterError::source_unavailable(message))
}

/// `no_file_error(stdout)`: yt-dlp exited 0 but wrote no media file.
pub fn no_file_error(stdout: &str) -> AdapterError {
    for line in splitlines(stdout) {
        if line.contains("larger than max-filesize") {
            let text = line.replace("[download]", "");
            return AdapterError::invalid_input(pystr::prefix(pystr::strip(&text), 500));
        }
    }
    AdapterError::parse_error("yt-dlp finished without writing a media file")
}

/// `redact(text, secret)`: the proxy URL (it may carry credentials) out of tool output.
pub fn redact(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, "<proxy>"),
        _ => text.to_owned(),
    }
}

static UNSAFE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"[^A-Za-z0-9._-]+").unwrap()
});

/// `_original_name(info, media_name)`: `<extractor>-<id>.<ext>`, made safe for a file name.
pub fn original_name(info: &PyJson, media_name: &str) -> String {
    let ext = media_name.rsplit('.').next().unwrap_or(media_name);
    let parts: Vec<String> = ["extractor_key", "id"]
        .iter()
        .map(|k| match info.get(k) {
            Some(v) if v.truthy() => v.py_str(),
            _ => String::new(),
        })
        .filter(|p| !p.is_empty())
        .collect();
    let stem = UNSAFE_NAME.replace_all(&parts.join("-"), "_").into_owned();
    let stem = if stem.is_empty() { MEDIA_STEM.to_owned() } else { stem };
    format!("{}.{ext}", pystr::prefix(&stem, 120))
}

/// `_basename(url)`: the last path segment of a URL, made safe for a file name.
pub fn basename(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url).trim_end_matches('/');
    let name = path.rsplit('/').next().unwrap_or(path);
    let safe = UNSAFE_NAME.replace_all(name, "_");
    let safe = pystr::prefix(&safe, 120);
    if safe.is_empty() { "image".to_owned() } else { safe.to_owned() }
}

/// `_mb(n)`: `f"{n / 1_048_576:.1f} MB"`.
pub fn mb(n: f64) -> String {
    format!("{:.1} MB", n / 1_048_576.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_as_python() {
        assert_eq!(splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(splitlines("a\x1cb\u{2028}"), vec!["a", "b"]);
        assert!(splitlines("").is_empty());
        assert_eq!(splitlines("\n"), vec![""]);
    }

    #[test]
    fn timestamps_as_pydantic_writes_them() {
        assert_eq!(timestamp_text(1_701_972_573.0).as_deref(), Some("2023-12-07T18:09:33Z"));
        assert_eq!(timestamp_text(1.5).as_deref(), Some("1970-01-01T00:00:01.500000Z"));
        assert_eq!(timestamp_text(-0.5).as_deref(), Some("1969-12-31T23:59:59.500000Z"));
        assert_eq!(timestamp_text(1e20), None);
    }
}
