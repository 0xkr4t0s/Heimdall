//! pydantic's `HttpUrl`, as `WarmupInput.start_url` reads it. The same rules as `media_ingest`'s
//! and `media_thumbs`' `http_url` (and `heimdall_fusion::hits::http_url`); an adapter crate may
//! depend on neither, so each keeps its copy until the SDK holds one.

use serde_json::Value;

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;

/// An `HttpUrl` field as pydantic-core reads it: at most [`URL_MAX_LENGTH`] bytes of input, parsed
/// by the WHATWG parser of the `url` crate (the one pydantic-core uses), scheme `http` or `https`;
/// the value is the serialised URL. Same rules as `heimdall_fusion::hits::http_url`.
pub fn http_url(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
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

/// pydantic-core 2.46 bundles a `url` release from before the WHATWG URL standard added `^` to the
/// path percent-encode set, so a literal `^` in the path stays `^` there; the `url` crate of this
/// workspace writes `%5E` (see `heimdall_fusion::hits`).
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
