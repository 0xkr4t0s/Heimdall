//! The WARC of a capture (05 §2.5): `write_warc` of `capture_page/parse.py` and the part of warcio
//! 1.7.5 it runs (`WARCWriter(gzip=True, warc_version="1.1")`, `StatusAndHeaders`), record for
//! record and header for header. Each record is its own gzip member, as warcio writes them.
//!
//! The record ids and the warcinfo record's date come from a [`WarcEnv`], so tests can fix them.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use flate2::{Compression, GzBuilder};
use heimdall_adapter_sdk::pystr::{repr, strip};
use regex::Regex;
use sha1::{Digest, Sha1};
use time::OffsetDateTime;

use crate::parse::{Exchange, Headers, iso};
use crate::pyurl::{UrlValueError, quote, split};

/// Playwright hands over decoded bodies, so the headers that describe the wire encoding no longer
/// apply to the stored payload; the WARC gets a Content-Length for what it actually holds.
const WIRE_HEADERS: [&str; 3] = ["content-encoding", "transfer-encoding", "content-length"];
/// Session material of the research profile never goes into evidence (05 §2.7).
const SESSION_HEADERS: [&str; 3] = ["cookie", "authorization", "proxy-authorization"];

/// What a finished WARC holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WarcStats {
    pub records: u64,
    pub responses: u64,
    /// Over the size cap; listed so a reader knows the WARC is partial.
    pub bodies_left_out: u64,
    pub hosts: BTreeSet<String>,
}

/// Why no WARC was written: the `OSError` or `ValueError` the reference catches (it then falls back
/// to MHTML). [`WarcError::message`] is `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarcError {
    /// `OSError`: `[Errno N] text` and, where Python names it, the file.
    Os { errno: i32, text: String, file: Option<String> },
    /// `ValueError` (a URL `urlsplit` refuses, a header line that isn't ASCII after encoding).
    Value(String),
}

impl WarcError {
    pub fn message(&self) -> String {
        match self {
            WarcError::Os { errno, text, file: Some(file) } => {
                format!("[Errno {errno}] {text}: {}", repr(file))
            }
            WarcError::Os { errno, text, file: None } => format!("[Errno {errno}] {text}"),
            WarcError::Value(message) => message.clone(),
        }
    }

    fn os(e: &std::io::Error, file: Option<&Path>) -> Self {
        let shown = e.to_string();
        let text = shown.split(" (os error ").next().unwrap_or(&shown).to_owned();
        WarcError::Os {
            errno: e.raw_os_error().unwrap_or(0),
            text,
            file: file.map(|p| p.to_string_lossy().into_owned()),
        }
    }
}

impl From<UrlValueError> for WarcError {
    fn from(_: UrlValueError) -> Self {
        WarcError::Value(UrlValueError::MESSAGE.to_owned())
    }
}

/// Where a WARC's record ids and its own date come from.
#[derive(Clone)]
pub struct WarcEnv {
    /// `datetime.now(timezone.utc)`.
    pub now: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
    /// `uuid.uuid4()` as text.
    pub uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Default for WarcEnv {
    fn default() -> Self {
        Self { now: Arc::new(OffsetDateTime::now_utc), uuid: Arc::new(uuid4) }
    }
}

/// `str(uuid.uuid4())`.
pub fn uuid4() -> String {
    let random: u128 = rand::random();
    let n = (random & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{n:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// warcio's `StatusAndHeaders`: a first line (protocol, then status line) and headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusAndHeaders {
    pub protocol: String,
    pub statusline: String,
    pub headers: Headers,
}

impl StatusAndHeaders {
    /// `get_header`: the first header of that name, whatever its case.
    pub fn get_header(&self, name: &str) -> Option<&str> {
        let name = name.to_lowercase();
        self.headers.iter().find(|(k, _)| k.to_lowercase() == name).map(|(_, v)| v.as_str())
    }

    /// `to_str()`.
    pub fn to_str(&self) -> String {
        let mut out = self.protocol.clone();
        if !out.is_empty() && !self.statusline.is_empty() {
            out.push(' ');
        }
        out.push_str(&self.statusline);
        if !out.is_empty() {
            out.push_str("\r\n");
        }
        for (name, value) in &self.headers {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str("\r\n");
        }
        out
    }

    /// `to_ascii_bytes()`: the block as ASCII; header values that aren't are percent-encoded first
    /// (RFC 8187). A block that still isn't ASCII is Python's `UnicodeEncodeError`.
    pub fn to_ascii_bytes(&mut self) -> Result<Vec<u8>, WarcError> {
        if !self.to_str().is_ascii() {
            self.percent_encode_non_ascii_headers();
        }
        let text = self.to_str();
        if !text.is_ascii() {
            return Err(WarcError::Value(ascii_encode_error(&text)));
        }
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b"\r\n");
        Ok(bytes)
    }

    fn percent_encode_non_ascii_headers(&mut self) {
        static ENCODE_HEADER_RX: LazyLock<Regex> = LazyLock::new(|| {
            #[allow(clippy::unwrap_used)] // a constant pattern
            Regex::new(r#"=["']?([^;"]+)["']?"#).unwrap()
        });
        for (_, value) in &mut self.headers {
            if value.is_ascii() {
                continue;
            }
            // A single-valued header (no `;`) is encoded whole; otherwise each `name="value"`.
            let encoded = if value.contains(';') {
                let replaced = ENCODE_HEADER_RX
                    .replace_all(value, |m: &regex::Captures<'_>| format!("*=UTF-8''{}", quote(&m[1], "/")))
                    .into_owned();
                if replaced == *value { quote(value, "/") } else { replaced }
            } else {
                quote(value, "/")
            };
            *value = encoded;
        }
    }
}

/// `str(UnicodeEncodeError)` of `text.encode("ascii")`.
fn ascii_encode_error(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = chars.iter().position(|c| !c.is_ascii()).unwrap_or(0);
    let run = chars[start..].iter().take_while(|c| !c.is_ascii()).count();
    if run > 1 {
        return format!(
            "'ascii' codec can't encode characters in position {start}-{}: ordinal not in range(128)",
            start + run - 1
        );
    }
    let cp = chars.get(start).map_or(0, |c| u32::from(*c));
    let shown = match cp {
        0..=0xff => format!("\\x{cp:02x}"),
        0x100..=0xffff => format!("\\u{cp:04x}"),
        _ => format!("\\U{cp:08x}"),
    };
    format!("'ascii' codec can't encode character '{shown}' in position {start}: ordinal not in range(128)")
}

/// The HTTP response block of an exchange, as the WARC stores it.
pub fn warc_response_headers(ex: &Exchange) -> StatusAndHeaders {
    let mut headers: Headers = ex
        .response_headers
        .iter()
        .filter(|(k, _)| !WIRE_HEADERS.contains(&k.to_lowercase().as_str()))
        .cloned()
        .collect();
    headers.push(("Content-Length".to_owned(), ex.body.as_ref().map_or(0, Vec::len).to_string()));
    let status = format!("{} {}", ex.status, ex.status_text);
    StatusAndHeaders { protocol: "HTTP/1.1".to_owned(), statusline: strip(&status).to_owned(), headers }
}

/// The HTTP request block of an exchange, without the profile's session headers.
pub fn warc_request_headers(ex: &Exchange) -> Result<StatusAndHeaders, UrlValueError> {
    let parts = split(&ex.url)?;
    let mut target = if parts.path.is_empty() { "/".to_owned() } else { parts.path.clone() };
    if !parts.query.is_empty() {
        target.push('?');
        target.push_str(&parts.query);
    }
    let mut headers: Headers = ex
        .request_headers
        .iter()
        .filter(|(k, _)| !k.starts_with(':') && !SESSION_HEADERS.contains(&k.to_lowercase().as_str()))
        .cloned()
        .collect();
    if !headers.iter().any(|(k, _)| k.to_lowercase() == "host") {
        headers.insert(0, ("Host".to_owned(), parts.netloc.clone()));
    }
    // `StatusAndHeaders(line, headers, is_http_request=True)` splits the verb off the line.
    let line = format!("{} {target} HTTP/1.1", ex.method);
    let (protocol, statusline) = line.split_once(' ').unwrap_or((&line, ""));
    Ok(StatusAndHeaders { protocol: protocol.to_owned(), statusline: statusline.to_owned(), headers })
}

/// warcio's `Digester('sha1')` as text: `sha1:` and the digest in base32.
fn sha1_base32(parts: &[&[u8]]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut hasher = Sha1::new();
    for part in parts {
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut out = String::from("sha1:");
    for chunk in digest.chunks(5) {
        let n = chunk.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
        for i in (0..8).rev() {
            #[allow(clippy::cast_possible_truncation)] // five bits
            out.push(char::from(ALPHABET[((n >> (i * 5)) & 31) as usize]));
        }
    }
    out
}

/// One record as warcio writes it: the WARC header block, the HTTP block if any, the payload and
/// two empty lines, in a gzip member of its own (`zlib.compressobj(9, DEFLATED, MAX_WBITS + 16)`).
fn record_bytes(
    mut warc_headers: Headers,
    content_type: &str,
    http: Option<&[u8]>,
    payload: &[u8],
) -> Vec<u8> {
    let http = http.unwrap_or_default();
    // warcinfo records carry no payload digest.
    if !http.is_empty() {
        warc_headers.push(("WARC-Payload-Digest".to_owned(), sha1_base32(&[payload])));
    }
    warc_headers.push(("WARC-Block-Digest".to_owned(), sha1_base32(&[http, payload])));
    warc_headers.push(("Content-Type".to_owned(), content_type.to_owned()));
    warc_headers.push(("Content-Length".to_owned(), (http.len() + payload.len()).to_string()));
    let head = StatusAndHeaders {
        protocol: "WARC/1.1".to_owned(),
        statusline: String::new(),
        headers: warc_headers,
    };
    let mut out = head.to_str().into_bytes();
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(http);
    out.extend_from_slice(payload);
    out.extend_from_slice(b"\r\n\r\n");
    out
}

fn gzip_member(record: &[u8]) -> std::io::Result<Vec<u8>> {
    // zlib's gzip header: no name, no time, "Unix".
    let mut encoder = GzBuilder::new().operating_system(3).write(Vec::new(), Compression::best());
    encoder.write_all(record)?;
    encoder.finish()
}

/// `datetime.now(timezone.utc).replace(tzinfo=None).isoformat() + "Z"`: WARC 1.1 dates carry
/// microseconds, which `isoformat` leaves out when they are zero.
fn warc_now(at: OffsetDateTime) -> String {
    let text = heimdall_core::timeutil::py_isoformat(at.to_offset(time::UtcOffset::UTC));
    format!("{}Z", text.trim_end_matches("+00:00"))
}

/// The records of a WARC, uncompressed, in order: what [`write_warc`] writes, one gzip member each.
pub fn warc_records(
    file_name: &str,
    exchanges: &[Exchange],
    info: &[(&str, String)],
    env: &WarcEnv,
) -> Result<(Vec<Vec<u8>>, WarcStats), WarcError> {
    let mut stats = WarcStats::default();
    let mut records = Vec::with_capacity(1 + 2 * exchanges.len());
    let record_id = || format!("<urn:uuid:{}>", (env.uuid)());

    let mut headers: Headers =
        vec![("WARC-Type".to_owned(), "warcinfo".to_owned()), ("WARC-Record-ID".to_owned(), record_id())];
    if !file_name.is_empty() {
        headers.push(("WARC-Filename".to_owned(), file_name.to_owned()));
    }
    headers.push(("WARC-Date".to_owned(), warc_now((env.now)())));
    let mut fields = String::new();
    for (name, value) in info.iter().filter(|(_, value)| !value.is_empty()) {
        fields.push_str(&format!("{name}: {value}\r\n"));
    }
    records.push(record_bytes(headers, "application/warc-fields", None, fields.as_bytes()));
    stats.records += 1;

    for ex in exchanges {
        let parts = split(&ex.url)?;
        if !matches!(parts.scheme.as_str(), "http" | "https") {
            continue;
        }
        if ex.body.is_none() && !(300..400).contains(&ex.status) {
            stats.bodies_left_out += 1;
        }
        let date = ("WARC-Date".to_owned(), iso(ex.seen_at));
        let response_id = record_id();
        let response_head = vec![
            date.clone(),
            ("WARC-Type".to_owned(), "response".to_owned()),
            ("WARC-Record-ID".to_owned(), response_id.clone()),
            ("WARC-Target-URI".to_owned(), ex.url.clone()),
        ];
        let mut request_http = warc_request_headers(ex)?;
        let request_head = vec![
            date,
            ("WARC-Concurrent-To".to_owned(), response_id),
            ("WARC-Type".to_owned(), "request".to_owned()),
            ("WARC-Record-ID".to_owned(), record_id()),
            ("WARC-Target-URI".to_owned(), ex.url.clone()),
        ];
        let response_block = warc_response_headers(ex).to_ascii_bytes()?;
        records.push(record_bytes(
            response_head,
            "application/http; msgtype=response",
            Some(&response_block),
            ex.body.as_deref().unwrap_or_default(),
        ));
        let request_block = request_http.to_ascii_bytes()?;
        records.push(record_bytes(
            request_head,
            "application/http; msgtype=request",
            Some(&request_block),
            ex.post_data.as_deref().unwrap_or_default(),
        ));
        stats.records += 2;
        stats.responses += 1;
        stats.hosts.insert(parts.hostname().unwrap_or_default());
    }
    Ok((records, stats))
}

/// A gzipped WARC 1.1 file: a warcinfo record, then a response and a request record per exchange
/// (05 §2.5). Only http(s) exchanges are written.
pub fn write_warc(
    path: &Path,
    exchanges: &[Exchange],
    info: &[(&str, String)],
    env: &WarcEnv,
) -> Result<WarcStats, WarcError> {
    // The reference opens the file before it builds a record, and has written the records before
    // the one that fails.
    let mut file = std::fs::File::create(path).map_err(|e| WarcError::os(&e, Some(path)))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (records, stats) = warc_records(&name, exchanges, info, env)?;
    for record in records {
        let member = gzip_member(&record).map_err(|e| WarcError::os(&e, None))?;
        file.write_all(&member).map_err(|e| WarcError::os(&e, None))?;
    }
    file.flush().map_err(|e| WarcError::os(&e, None))?;
    Ok(stats)
}
