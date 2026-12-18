//! Shared by the reverse-image engine adapters (04 §5.3–5.4, MV-003): port of
//! `adapters/revimg_kit.py`. Every engine takes the same input (an image evidence item of the case,
//! e.g. a keyframe) and emits `RevImgHit` results.

use std::sync::LazyLock;

use heimdall_core::AdapterError;
use heimdall_core::evidence::EvidenceFile;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
}
