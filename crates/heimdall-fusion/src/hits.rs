//! The reverse-image-search hit every engine adapter stores (04 §5.4) and fusion reads (MV-004/005):
//! port of `fusion/hits.py`.
//!
//! Engines store hits as run results (`jobs.run_result`, kind `RevImgHit`); fusion reads them back
//! with [`RevImgHit::validate`], which accepts what `RevImgHit.model_validate` accepts (pydantic's
//! lax Python mode) and gives the values it would hold. A stored hit that no longer validates is
//! skipped by the caller, as `promote.job_hits` does.

use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::lax;
use serde::Serialize;
use serde_json::{Map, Value};

/// The run result kind of reverse-search hits.
pub const HIT_KIND: &str = "RevImgHit";

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;

/// `MatchType`.
pub const MATCH_TYPES: [&str; 4] = ["exact", "visually_similar", "entity", "unknown"];

/// `RevImgHit`, its fields in the model's order (the order pydantic dumps them in).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevImgHit {
    /// `google_lens`, `yandex`, `bing`, `tineye`…
    pub engine: String,
    /// Which query image (an evidence item of the case).
    pub frame_sha256: String,
    /// Position in that engine's results, 1 or more.
    pub rank: i64,
    /// `HttpUrl`, as pydantic writes it (`str(url)`).
    pub page_url: String,
    /// Filled from the page URL by `RevImgHit.make` (03 §3); read back as stored.
    pub canonical_url: String,
    pub page_title: Option<String>,
    pub site_name: Option<String>,
    /// The matching image itself.
    pub image_url: Option<String>,
    pub thumb_url: Option<String>,
    /// Unused by fusion, which reads the pHash of the case's copy (ADR-0021).
    pub thumb_phash: Option<String>,
    /// One of [`MATCH_TYPES`].
    pub match_type: String,
    /// E.g. TinEye's crawl date.
    pub first_seen: Option<PyDateTime>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Engine-specific hints; `evidence_sha256` names the captured page the hit was parsed from.
    pub extra: Map<String, Value>,
}

/// Why a stored payload isn't a hit: the first field pydantic would complain about.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct InvalidHit {
    pub field: String,
    pub message: String,
}

fn invalid(field: &str, message: impl Into<String>) -> InvalidHit {
    InvalidHit { field: field.to_owned(), message: message.into() }
}

impl RevImgHit {
    /// Reads a stored payload as `RevImgHit.model_validate` does.
    pub fn validate(payload: &Value) -> Result<Self, InvalidHit> {
        let Value::Object(fields) = payload else {
            return Err(invalid("", "Input should be a valid dictionary or instance of RevImgHit"));
        };
        let get = |name: &str| fields.get(name);
        let required = |name: &str| get(name).ok_or_else(|| invalid(name, "Field required"));
        Ok(Self {
            engine: string(required("engine")?, "engine")?,
            frame_sha256: string(required("frame_sha256")?, "frame_sha256")?,
            rank: {
                let rank = lax::int(required("rank")?).map_err(|m| invalid("rank", m))?;
                if rank < 1 {
                    return Err(invalid("rank", "Input should be greater than or equal to 1"));
                }
                rank
            },
            page_url: http_url(required("page_url")?, "page_url")?,
            canonical_url: string(required("canonical_url")?, "canonical_url")?,
            page_title: optional(get("page_title"), "page_title", string)?,
            site_name: optional(get("site_name"), "site_name", string)?,
            image_url: optional(get("image_url"), "image_url", http_url)?,
            thumb_url: optional(get("thumb_url"), "thumb_url", http_url)?,
            thumb_phash: optional(get("thumb_phash"), "thumb_phash", string)?,
            match_type: match get("match_type") {
                None => "unknown".to_owned(),
                Some(Value::String(s)) if MATCH_TYPES.contains(&s.as_str()) => s.clone(),
                Some(_) => {
                    return Err(invalid(
                        "match_type",
                        "Input should be 'exact', 'visually_similar', 'entity' or 'unknown'",
                    ));
                }
            },
            first_seen: optional(get("first_seen"), "first_seen", |v, f| {
                PyDateTime::from_value(v).map_err(|m| invalid(f, m))
            })?,
            width: optional(get("width"), "width", |v, f| lax::int(v).map_err(|m| invalid(f, m)))?,
            height: optional(get("height"), "height", |v, f| lax::int(v).map_err(|m| invalid(f, m)))?,
            extra: match get("extra") {
                None => Map::new(),
                Some(Value::Object(map)) => map.clone(),
                Some(_) => return Err(invalid("extra", "Input should be a valid dictionary")),
            },
        })
    }

    /// `extra["evidence_sha256"]` when it is a string.
    pub fn evidence_sha256(&self) -> Option<&str> {
        self.extra.get("evidence_sha256").and_then(Value::as_str)
    }
}

fn string(value: &Value, field: &str) -> Result<String, InvalidHit> {
    match value {
        Value::String(s) => Ok(s.clone()),
        _ => Err(invalid(field, "Input should be a valid string")),
    }
}

fn optional<T>(
    value: Option<&Value>,
    field: &str,
    read: impl Fn(&Value, &str) -> Result<T, InvalidHit>,
) -> Result<Option<T>, InvalidHit> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => read(v, field).map(Some),
    }
}

/// An `HttpUrl` field as pydantic-core reads it: at most [`URL_MAX_LENGTH`] bytes of input, parsed
/// by the WHATWG parser of the `url` crate (the one pydantic-core uses), scheme `http` or `https`;
/// the value is the serialised URL.
pub fn http_url(value: &Value, field: &str) -> Result<String, InvalidHit> {
    let Value::String(text) = value else {
        return Err(invalid(field, "URL input should be a string or URL"));
    };
    if text.len() > URL_MAX_LENGTH {
        return Err(invalid(field, format!("URL should have at most {URL_MAX_LENGTH} characters")));
    }
    let parsed =
        url::Url::parse(text).map_err(|e| invalid(field, format!("Input should be a valid URL, {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid(field, "URL scheme should be 'http' or 'https'"));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(invalid(field, "Input should be a valid URL, empty host"));
    }
    Ok(keep_caret_in_path(text, &parsed))
}

/// pydantic-core 2.46 bundles a `url` release from before the WHATWG URL standard added `^` to the
/// path percent-encode set, so a literal `^` in the path stays `^` there; the `url` crate of this
/// workspace writes `%5E`. The path is taken from a second parse where each literal `^` is a
/// marker character, then the marker's encoding is turned back into `^`. `^` can only be in the
/// userinfo, path, query or fragment of a URL that parsed, and only the path's handling changed.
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
