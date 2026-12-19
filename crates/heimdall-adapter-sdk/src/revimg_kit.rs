//! Shared by the reverse-image engine adapters (04 §5.3–5.4, MV-003): port of
//! `adapters/revimg_kit.py`. Every engine takes the same input (an image evidence item of the case,
//! e.g. a keyframe) and emits [`RevImgHit`] results, built with [`RevImgHit::make`] (the hit model
//! lives in `heimdall-fusion` in the reference; adapters can't depend on fusion, so the emitting
//! half is here).

use std::sync::LazyLock;

use heimdall_core::AdapterError;
use heimdall_core::evidence::EvidenceFile;
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::adapter::{AdapterInput, InputError, LocPart};
use crate::context::RunContext;
use crate::pystr::{self, SPACE_CLASS};

/// The image types engines accept for upload.
pub const UPLOADABLE: [&str; 5] = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/bmp"];

const SHA256_PATTERN: &str = "^[0-9a-f]{64}$";

/// `RevImgInput`: the image to search for and how many hits to keep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevImgInput {
    /// SHA-256 of an image in this case's evidence (an upload or a keyframe).
    pub image_sha256: String,
    /// 1 to 200, default 50.
    pub max_results: i64,
}

impl AdapterInput for RevImgInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of RevImgInput",
            )]);
        };
        static SHA: LazyLock<Regex> = LazyLock::new(|| {
            #[allow(clippy::unwrap_used)] // a constant pattern
            Regex::new(SHA256_PATTERN).unwrap()
        });
        let mut errors = Vec::new();
        let image_sha256 = match object.get("image_sha256") {
            None => {
                errors.push(InputError::at("image_sha256", "Field required"));
                None
            }
            Some(Value::String(s)) if SHA.is_match(s) => Some(s.clone()),
            Some(Value::String(_)) => {
                errors.push(InputError::at(
                    "image_sha256",
                    format!("String should match pattern '{SHA256_PATTERN}'"),
                ));
                None
            }
            Some(_) => {
                errors.push(InputError::at("image_sha256", "Input should be a valid string"));
                None
            }
        };
        let max_results = match object.get("max_results") {
            None => Some(50),
            Some(v) => match lax::int(v) {
                Ok(n) if n < 1 => {
                    errors.push(InputError::at("max_results", "Input should be greater than or equal to 1"));
                    None
                }
                Ok(n) if n > 200 => {
                    errors.push(InputError::at("max_results", "Input should be less than or equal to 200"));
                    None
                }
                Ok(n) => Some(n),
                Err(msg) => {
                    errors.push(InputError::new(vec![LocPart::from("max_results")], msg));
                    None
                }
            },
        };
        match (image_sha256, max_results) {
            (Some(image_sha256), Some(max_results)) if errors.is_empty() => {
                Ok(Self { image_sha256, max_results })
            }
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "image_sha256": {
                    "description": "SHA-256 of an image in this case's evidence (an upload or a keyframe)",
                    "pattern": SHA256_PATTERN,
                    "title": "Image",
                    "type": "string"
                },
                "max_results": {
                    "default": 50,
                    "maximum": 200,
                    "minimum": 1,
                    "title": "Max results",
                    "type": "integer"
                }
            },
            "required": ["image_sha256"],
            "title": "RevImgInput",
            "type": "object"
        })
    }
}

/// `query_image`: the image to search for, as a file the browser can upload. Only images of this
/// case qualify; anything else is `InvalidInput` before any request.
pub async fn query_image(ctx: &dyn RunContext, input: &RevImgInput) -> Result<EvidenceFile, AdapterError> {
    let short = pystr::prefix(&input.image_sha256, 12);
    let Some(item) = ctx.read_evidence(&input.image_sha256).await? else {
        return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
    };
    if !UPLOADABLE.contains(&item.reference.mime.as_str()) {
        return Err(AdapterError::invalid_input(format!(
            "evidence {short}… is {}, not an image engines accept",
            item.reference.mime
        )));
    }
    Ok(item)
}

/// `parse_size`: width and height from text like `474x877` (with `x`, `X` or `×`), digits in any
/// script as Python's `\d` and `int()` read them. Python's ints have no bound; a number past
/// `u64` here reads as none.
pub fn parse_size(text: Option<&str>) -> (Option<u64>, Option<u64>) {
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(&format!(r"(\d+){SPACE_CLASS}*[\u{{00d7}}xX]{SPACE_CLASS}*(\d+)")).unwrap()
    });
    let Some(caps) = SIZE.captures(text.unwrap_or("")) else {
        return (None, None);
    };
    let read = |i: usize| caps.get(i).and_then(|m| pystr::parse_digits(m.as_str()));
    match (read(1), read(2)) {
        (Some(w), Some(h)) => (Some(w), Some(h)),
        _ => (None, None),
    }
}

// ---------- RevImgHit ----------

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;
const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

/// `heimdall.fusion.hits.RevImgHit` as an engine adapter emits it (04 §5.4): its fields in the
/// model's order, holding what `model_dump(mode="json")` writes. The type keeps the reference
/// model's name, so its run result kind is `RevImgHit`. Build one with [`RevImgHit::make`];
/// `heimdall-fusion` reads stored hits back with its own validator.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevImgHit {
    pub engine: String,
    pub frame_sha256: String,
    pub rank: i64,
    /// `str(HttpUrl)`.
    pub page_url: String,
    pub canonical_url: String,
    pub page_title: Option<String>,
    pub site_name: Option<String>,
    pub image_url: Option<String>,
    pub thumb_url: Option<String>,
    pub thumb_phash: Option<String>,
    pub match_type: String,
    pub first_seen: Option<PyDateTime>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub extra: Map<String, Value>,
}

/// The keyword arguments engine adapters pass to `RevImgHit.make`. Unset fields take the model's
/// defaults (`match_type` `unknown`, `extra` empty).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HitFields {
    pub engine: String,
    pub frame_sha256: String,
    pub rank: i64,
    pub page_url: String,
    pub page_title: Option<String>,
    pub site_name: Option<String>,
    pub image_url: Option<String>,
    pub thumb_url: Option<String>,
    /// `None` is the model's default, `unknown`.
    pub match_type: Option<String>,
    pub first_seen: Option<PyDateTime>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub extra: Map<String, Value>,
}

/// One line of a pydantic `ValidationError` from `RevImgHit.make`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitLineError {
    pub field: &'static str,
    /// pydantic's error type, e.g. `url_parsing`.
    pub kind: &'static str,
    pub msg: String,
    /// The string input, as given.
    pub input: String,
}

/// Why `RevImgHit.make` raised.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MakeHitError {
    /// `canonical_url` ran into `urlsplit`'s `ValueError` (it runs before validation).
    #[error("ValueError: {0}")]
    ValueError(String),
    /// pydantic refused the fields.
    #[error("ValidationError: {}", render_validation(.0))]
    Validation(Vec<HitLineError>),
}

impl MakeHitError {
    /// `pydantic.ValidationError`, the one engines catch to skip a row.
    pub fn is_validation(&self) -> bool {
        matches!(self, Self::Validation(_))
    }

    /// `str(exc)`, without the exception's type name.
    pub fn message(&self) -> String {
        match self {
            Self::ValueError(m) => m.clone(),
            Self::Validation(lines) => render_validation(lines),
        }
    }
}

impl RevImgHit {
    /// `RevImgHit.make(**fields)`: fills `canonical_url` from the page URL (03 §3), then validates
    /// as `model_validate` does. Only the URL fields and `rank` can fail for typed fields.
    pub fn make(fields: HitFields) -> Result<Self, MakeHitError> {
        // `canonical_url(str(page_url))` runs first; its `urlsplit` raises on e.g. a bad IPv6 host.
        let raw = crate::pystr::strip(&fields.page_url);
        if let Err(e) = crate::pyurl::urljoin(raw, raw) {
            return Err(MakeHitError::ValueError(e));
        }
        let canonical_url = heimdall_ftm::normalize::canonical_url(&fields.page_url);
        let mut errors = Vec::new();
        if fields.rank < 1 {
            errors.push(HitLineError {
                field: "rank",
                kind: "greater_than_equal",
                msg: "Input should be greater than or equal to 1".to_owned(),
                input: fields.rank.to_string(),
            });
        }
        let mut url = |field: &'static str, value: &str| match http_url(value) {
            Ok(u) => Some(u),
            Err((kind, msg)) => {
                errors.push(HitLineError { field, kind, msg, input: value.to_owned() });
                None
            }
        };
        let page_url = url("page_url", &fields.page_url);
        let image_url = fields.image_url.as_deref().map(|v| url("image_url", v));
        let thumb_url = fields.thumb_url.as_deref().map(|v| url("thumb_url", v));
        if !errors.is_empty() {
            return Err(MakeHitError::Validation(errors));
        }
        Ok(Self {
            engine: fields.engine,
            frame_sha256: fields.frame_sha256,
            rank: fields.rank,
            page_url: page_url.unwrap_or_default(),
            canonical_url,
            page_title: fields.page_title,
            site_name: fields.site_name,
            image_url: image_url.flatten(),
            thumb_url: thumb_url.flatten(),
            thumb_phash: None,
            match_type: fields.match_type.unwrap_or_else(|| "unknown".to_owned()),
            first_seen: fields.first_seen,
            width: fields.width,
            height: fields.height,
            extra: fields.extra,
        })
    }
}

/// `str(ValidationError)` for `RevImgHit`.
fn render_validation(lines: &[HitLineError]) -> String {
    let n = lines.len();
    let mut out = format!("{n} validation error{} for RevImgHit", if n == 1 { "" } else { "s" });
    for e in lines {
        let (input, input_type) = if e.field == "rank" {
            (e.input.clone(), "int")
        } else {
            (truncate_repr(&pystr::repr(&e.input)), "str")
        };
        out.push_str(&format!(
            "\n{}\n  {} [type={}, input_value={input}, input_type={input_type}]\n    For further information visit {PYDANTIC_DOCS}{}",
            e.field, e.msg, e.kind, e.kind
        ));
    }
    out
}

/// pydantic-core's `truncate_large_string(repr, 50)`: past 50 bytes, the first 25 and the last 24
/// bytes around `...`, each end moved to a character boundary (the start down, the end up).
fn truncate_repr(text: &str) -> String {
    const MAX: usize = 50;
    if text.len() <= MAX {
        return text.to_owned();
    }
    let mut start = MAX / 2;
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = text.len() - MAX / 2 + 1;
    while !text.is_char_boundary(end) {
        end += 1;
    }
    format!("{}...{}", &text[..start], &text[end..])
}

/// An `HttpUrl` field as pydantic-core reads a string: at most [`URL_MAX_LENGTH`] bytes, parsed by
/// the WHATWG parser of the `url` crate (the one pydantic-core uses), scheme `http` or `https`, a
/// host. The value is the serialised URL; the error is pydantic's (type, message). Same rules as
/// `heimdall_fusion::hits::http_url`, which adapters can't depend on.
pub fn http_url(text: &str) -> Result<String, (&'static str, String)> {
    if text.len() > URL_MAX_LENGTH {
        return Err(("url_too_long", format!("URL should have at most {URL_MAX_LENGTH} characters")));
    }
    let parsed =
        url::Url::parse(text).map_err(|e| ("url_parsing", format!("Input should be a valid URL, {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(("url_scheme", "URL scheme should be 'http' or 'https'".to_owned()));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(("url_parsing", "Input should be a valid URL, empty host".to_owned()));
    }
    Ok(keep_caret_in_path(text, &parsed))
}

/// pydantic-core 2.46 bundles a `url` release from before the WHATWG URL standard added `^` to the
/// path percent-encode set, so a literal `^` in the path stays `^`; the `url` crate of this
/// workspace writes `%5E`. Port of the same emulation in `heimdall_fusion::hits`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_with_any_multiplication_sign() {
        assert_eq!(parse_size(Some("474x877")), (Some(474), Some(877)));
        assert_eq!(parse_size(Some("1 079 × 1 438")), (Some(79), Some(1)));
        assert_eq!(parse_size(Some("size 12 X 3")), (Some(12), Some(3)));
        assert_eq!(parse_size(None), (None, None));
        assert_eq!(parse_size(Some("no size")), (None, None));
    }

    #[test]
    fn the_input_is_checked_as_pydantic_checks_it() {
        let sha = "a".repeat(64);
        let ok = RevImgInput::validate(&json!({"image_sha256": sha, "max_results": "7"})).unwrap();
        assert_eq!(ok.max_results, 7);
        let errs = RevImgInput::validate(&json!({"image_sha256": "A", "max_results": 0})).unwrap_err();
        assert_eq!(errs.len(), 2);
        assert_eq!(errs[1].msg, "Input should be greater than or equal to 1");
    }

    fn fields(page_url: &str) -> HitFields {
        HitFields {
            engine: "e".into(),
            frame_sha256: "f".into(),
            rank: 1,
            page_url: page_url.into(),
            ..HitFields::default()
        }
    }

    // Expected texts from `RevImgHit.make` on pydantic 2.13.5.
    #[test]
    fn hits_are_made_and_dumped_as_the_reference_does() {
        let at = PyDateTime::parse("2024-01-02T00:00:00Z").unwrap();
        let hit = RevImgHit::make(HitFields {
            first_seen: Some(at),
            width: Some(3),
            ..fields("https://Ex.com/a^b/?utm_source=x&b=1")
        })
        .unwrap();
        assert_eq!(
            serde_json::to_string(&hit).unwrap(),
            r#"{"engine":"e","frame_sha256":"f","rank":1,"page_url":"https://ex.com/a^b/?utm_source=x&b=1","canonical_url":"https://ex.com/a^b?b=1","page_title":null,"site_name":null,"image_url":null,"thumb_url":null,"thumb_phash":null,"match_type":"unknown","first_seen":"2024-01-02T00:00:00Z","width":3,"height":null,"extra":{}}"#
        );
        assert_eq!(crate::context::result_kind::<RevImgHit>(), "RevImgHit");
    }

    #[test]
    fn bad_hits_raise_what_the_reference_raises() {
        let err = RevImgHit::make(HitFields { rank: 0, ..fields("http://") }).unwrap_err();
        assert!(err.is_validation());
        assert_eq!(
            err.to_string(),
            "ValidationError: 2 validation errors for RevImgHit\nrank\n  Input should be greater than or equal to 1 [type=greater_than_equal, input_value=0, input_type=int]\n    For further information visit https://errors.pydantic.dev/2.13/v/greater_than_equal\npage_url\n  Input should be a valid URL, empty host [type=url_parsing, input_value='http://', input_type=str]\n    For further information visit https://errors.pydantic.dev/2.13/v/url_parsing"
        );
        let err = RevImgHit::make(HitFields {
            image_url: Some("ftp://x".into()),
            thumb_url: Some("https://exa mple.com/".into()),
            ..fields("http://a/b")
        })
        .unwrap_err();
        assert_eq!(
            err.message(),
            "2 validation errors for RevImgHit\nimage_url\n  URL scheme should be 'http' or 'https' [type=url_scheme, input_value='ftp://x', input_type=str]\n    For further information visit https://errors.pydantic.dev/2.13/v/url_scheme\nthumb_url\n  Input should be a valid URL, invalid international domain name [type=url_parsing, input_value='https://exa mple.com/', input_type=str]\n    For further information visit https://errors.pydantic.dev/2.13/v/url_parsing"
        );
        let err = RevImgHit::make(fields("http://[abc/")).unwrap_err();
        assert_eq!(err, MakeHitError::ValueError("Invalid IPv6 URL".into()));
    }
}
