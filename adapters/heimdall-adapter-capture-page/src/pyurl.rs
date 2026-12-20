//! The URL helpers of the reference that this crate can't take from a crate it may depend on:
//! pydantic's `HttpUrl` (as `media_thumbs` and `media_ingest` read it), `fusion.fuse.domain_of`
//! (`heimdall-fusion` is above adapters) and `urllib.parse.quote`.

use heimdall_ftm::normalize::registrable_domain;
use heimdall_ftm::pyurl::{SplitResult, UrlSplitError, urlsplit};

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;

/// An `HttpUrl` as pydantic-core reads it: at most [`URL_MAX_LENGTH`] bytes of input, parsed by the
/// WHATWG parser of the `url` crate (the one pydantic-core uses), scheme `http` or `https`, a host.
/// The value is the serialised URL (`str(url)`); the error is pydantic's message. The same rules as
/// `heimdall-fusion`'s `http_url` (an adapter may not depend on it).
pub fn http_url(value: &serde_json::Value) -> Result<String, String> {
    let serde_json::Value::String(text) = value else {
        return Err("URL input should be a string or URL".to_owned());
    };
    if text.len() > URL_MAX_LENGTH {
        return Err(format!("URL should have at most {URL_MAX_LENGTH} characters"));
    }
    if text.is_empty() {
        return Err("Input should be a valid URL, input is empty".to_owned());
    }
    let parsed = url::Url::parse(text).map_err(|e| format!("Input should be a valid URL, {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("URL scheme should be 'http' or 'https'".to_owned());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Input should be a valid URL, empty host".to_owned());
    }
    Ok(keep_caret_in_path(text, &parsed))
}

/// pydantic-core bundles a `url` release from before the WHATWG URL standard added `^` to the path
/// percent-encode set, so a literal `^` in the path stays `^` there; the `url` crate of this
/// workspace writes `%5E`. The path is taken from a second parse where each literal `^` is a marker
/// character, then the marker's encoding is turned back into `^` (as `heimdall-fusion` does).
fn keep_caret_in_path(text: &str, parsed: &url::Url) -> String {
    use url::Position;
    let serialised = parsed.as_str();
    if !text.contains('^') {
        return serialised.to_owned();
    }
    let lower = text.to_lowercase();
    let Some(marker) = ['\u{e000}', '\u{e001}', '\u{e002}', '\u{e003}'].into_iter().find(|m| {
        let encoded: String = m.to_string().bytes().map(|b| format!("%{b:02x}")).collect();
        !text.contains(*m) && !lower.contains(&encoded)
    }) else {
        return serialised.to_owned();
    };
    let encoded: String = marker.to_string().bytes().map(|b| format!("%{b:02X}")).collect();
    let Ok(marked) = url::Url::parse(&text.replace('^', &marker.to_string())) else {
        return serialised.to_owned();
    };
    let path = marked[Position::BeforePath..Position::AfterPath].replace(&encoded, "^");
    format!("{}{path}{}", &parsed[..Position::BeforePath], &parsed[Position::AfterPath..])
}

/// Python's `urlsplit` raised `ValueError`. The reference's message depends on what was wrong with
/// the host; this one names the usual case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlValueError;

impl UrlValueError {
    pub const MESSAGE: &'static str = "Invalid IPv6 URL";
}

impl From<UrlSplitError> for UrlValueError {
    fn from(_: UrlSplitError) -> Self {
        UrlValueError
    }
}

/// `urllib.parse.urlsplit(url)`.
pub fn split(url: &str) -> Result<SplitResult, UrlValueError> {
    Ok(urlsplit(url)?)
}

/// `fusion.fuse.domain_of`: the page's registrable domain, or its host when it has none or can't
/// be normalised; None without a host.
pub fn domain_of(url: &str) -> Result<Option<String>, UrlValueError> {
    let Some(host) = split(url)?.hostname() else { return Ok(None) };
    Ok(Some(match registrable_domain(&host) {
        Ok(Some(domain)) if !domain.is_empty() => domain,
        _ => host,
    }))
}

/// `urllib.parse.quote(text, safe=safe)`: UTF-8 bytes, everything but letters, digits, `_.-~` and
/// the bytes of `safe` as `%XX`.
pub fn quote(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || safe.as_bytes().contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
