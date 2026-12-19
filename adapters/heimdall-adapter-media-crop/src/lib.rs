//! `media_crop` (M1.11, MV-001, card A5): a crop of an image in the case, as derived evidence.
//! Port of `backend/heimdall/adapters/media_crop/`.
//!
//! The operator draws a box on a keyframe or image in the reverse search workspace; this adapter
//! cuts that box out and captures it as lossless PNG evidence (`derived_from` = the source,
//! `transform` = tool, version and box, EVD-008). The box is in the pixels of the image as shown,
//! that is after its EXIF orientation is applied, which is how browsers display it.
//!
//! The reference reads images with Pillow; [`pillow`] opens them as Pillow does (first frame,
//! limits, orientation, mode, transparency, ICC profile) and [`crop`] writes the crop as Pillow's
//! PNG writer does. The README lists where the port differs.

pub mod crop;
pub mod pillow;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, Health};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
};
use heimdall_geoint_types::lax;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use crop::{CropBox, CropError, crop_png};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// What the evidence's `transform` names as the tool: the `image` crate, whose decoders read the
/// source (the reference names Pillow and its version).
pub const TOOL: &str = "image";
/// The `image` crate's version, as pinned in the workspace's `Cargo.toml`.
pub const TOOL_VERSION: &str = "0.25.10";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_crop's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaCrop {
    MediaCrop
}

const SHA256_PATTERN: &str = "^[0-9a-f]{64}$";

/// The job input (`CropInput`): an image of the case and a box on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CropInput {
    pub image_sha256: String,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl CropInput {
    pub fn crop_box(&self) -> CropBox {
        CropBox { x: self.x, y: self.y, width: self.width, height: self.height }
    }
}

fn read_sha(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    if text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(text.clone())
    } else {
        Err(format!("String should match pattern '{SHA256_PATTERN}'"))
    }
}

fn read_at_least(min: i64) -> impl Fn(&Value) -> Result<i64, String> {
    move |value| match lax::int(value)? {
        n if n < min => Err(format!("Input should be greater than or equal to {min}")),
        n => Ok(n),
    }
}

/// Reads one required field; an error goes in `errors`.
fn required<T: Default>(
    object: &Map<String, Value>,
    name: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> T {
    match object.get(name) {
        None => {
            errors.push(InputError::at(name, "Field required"));
            T::default()
        }
        Some(value) => read(value).unwrap_or_else(|msg| {
            errors.push(InputError::at(name, msg));
            T::default()
        }),
    }
}

impl AdapterInput for CropInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CropInput",
            )]);
        };
        let mut errors = Vec::new();
        let input = CropInput {
            image_sha256: required(object, "image_sha256", &mut errors, read_sha),
            x: required(object, "x", &mut errors, read_at_least(0)),
            y: required(object, "y", &mut errors, read_at_least(0)),
            width: required(object, "width", &mut errors, read_at_least(1)),
            height: required(object, "height", &mut errors, read_at_least(1)),
        };
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "image_sha256": {
                    "description": "An image in this case",
                    "pattern": SHA256_PATTERN,
                    "title": "Image",
                    "type": "string",
                },
                "x": {"minimum": 0, "title": "Left (px)", "type": "integer"},
                "y": {"minimum": 0, "title": "Top (px)", "type": "integer"},
                "width": {"minimum": 1, "title": "Width (px)", "type": "integer"},
                "height": {"minimum": 1, "title": "Height (px)", "type": "integer"},
            },
            "required": ["image_sha256", "x", "y", "width", "height"],
            "title": "CropInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

/// The run's result (`Crop`): the crop's evidence item and its box on the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crop {
    pub sha256: String,
    pub source_sha256: String,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Python's `int(value)` for a config value. Anything `int()` refuses is the reference's
/// unexpected exception, as `"<Type>: <message>"`.
pub fn py_int(value: Option<&Value>, key: &str) -> Result<i128, String> {
    let Some(value) = value else {
        return Err(format!("KeyError: '{key}'"));
    };
    match value {
        Value::Bool(b) => Ok(i128::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i128::from(i))
            } else if let Some(u) = n.as_u64() {
                Ok(i128::from(u))
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    Err("ValueError: cannot convert float NaN to integer".to_owned())
                } else if f.is_infinite() {
                    Err("OverflowError: cannot convert float infinity to integer".to_owned())
                } else {
                    // `int()` truncates toward zero; beyond i128 the limits make no difference.
                    #[allow(clippy::cast_possible_truncation)]
                    Ok(f.trunc() as i128)
                }
            }
        }
        Value::String(text) => {
            let stripped = text.trim_matches(|c: char| c.is_whitespace());
            let unsigned = stripped.strip_prefix(['+', '-']).unwrap_or(stripped);
            let digits_ok = !unsigned.is_empty()
                && !unsigned.starts_with('_')
                && !unsigned.ends_with('_')
                && !unsigned.contains("__")
                && unsigned.chars().all(|c| c.is_ascii_digit() || c == '_');
            let parsed = digits_ok.then(|| stripped.replace('_', "").parse::<i128>().ok()).flatten();
            parsed.ok_or_else(|| {
                format!(
                    "ValueError: invalid literal for int() with base 10: {}",
                    heimdall_adapter_sdk::pystr::repr(text)
                )
            })
        }
        Value::Null => Err(int_type_error("NoneType")),
        Value::Array(_) => Err(int_type_error("list")),
        Value::Object(_) => Err(int_type_error("dict")),
    }
}

fn int_type_error(kind: &str) -> String {
    format!("TypeError: int() argument must be a string, a bytes-like object or a real number, not '{kind}'")
}

/// The reference raises an exception it doesn't catch: the runner records it as `InternalError`
/// with this message, which is what a panic in an adapter task stands for (`heimdall-jobs`).
#[allow(clippy::panic)]
fn crash(message: String) -> ! {
    panic!("{message}")
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaCrop;

#[async_trait]
impl Adapter for MediaCrop {
    type Input = CropInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CropInput) -> Result<RunSummary, AdapterError> {
        let short: String = input.image_sha256.chars().take(12).collect();
        let Some(source) = ctx.read_evidence(&input.image_sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        if !source.reference.mime.starts_with("image/") {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… is {}, not an image",
                source.reference.mime
            )));
        }
        ctx.rate().acquire().await?;
        let raw = tokio::fs::read(&source.path)
            .await
            .unwrap_or_else(|err| crash(format!("{}: {err}", io_error_type(&err))));
        let min_side = py_int(ctx.config().get("min_side"), "min_side").unwrap_or_else(|m| crash(m));
        let max_pixels = py_int(ctx.config().get("max_pixels"), "max_pixels").unwrap_or_else(|m| crash(m));
        let cut = input.crop_box();
        let png = tokio::task::spawn_blocking(move || crop_png(&raw, &cut, min_side, max_pixels))
            .await
            .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
        let png = match png {
            Ok(png) => png,
            Err(CropError::Invalid(message)) => return Err(AdapterError::invalid_input(message)),
            Err(CropError::Unexpected(message)) => crash(message),
        };
        let mut transform = Map::new();
        transform.insert("op".to_owned(), json!("crop"));
        transform.insert("tool".to_owned(), json!(TOOL));
        transform.insert("tool_version".to_owned(), json!(TOOL_VERSION));
        transform.insert(
            "box".to_owned(),
            json!({"x": input.x, "y": input.y, "width": input.width, "height": input.height}),
        );
        let options = CaptureOptions {
            mime: Some("image/png".to_owned()),
            derived_from: Some(input.image_sha256.clone()),
            original_name: Some(format!(
                "crop_{}x{}_at_{}_{}.png",
                input.width, input.height, input.x, input.y
            )),
            transform: Some(transform),
            ..CaptureOptions::default()
        };
        let reference = ctx.capture(CaptureData::Bytes(png), options).await?;
        let result = Crop {
            sha256: reference.sha256.to_string(),
            source_sha256: input.image_sha256.clone(),
            x: input.x,
            y: input.y,
            width: input.width,
            height: input.height,
        };
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, &format!("Cropped {}x{}", input.width, input.height)).await?;
        Ok(RunSummary {
            message: format!("cropped {}x{}", input.width, input.height),
            results: 1,
            evidence: 1,
            tool_version: Some(format!("{TOOL} {TOOL_VERSION}")),
        })
    }

    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health {
        Health { ok: true, detail: Some(format!("{TOOL} {TOOL_VERSION}")) }
    }
}

/// The Python exception a failed read of the evidence file would be.
fn io_error_type(err: &std::io::Error) -> &'static str {
    match err.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        _ => "OSError",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "media_crop");
    }

    #[test]
    fn py_int_reads_as_int_does() {
        assert_eq!(py_int(Some(&json!(16)), "k"), Ok(16));
        assert_eq!(py_int(Some(&json!(2.9)), "k"), Ok(2));
        assert_eq!(py_int(Some(&json!(-2.9)), "k"), Ok(-2));
        assert_eq!(py_int(Some(&json!(" 1_000 ")), "k"), Ok(1000));
        assert_eq!(py_int(Some(&json!(true)), "k"), Ok(1));
        assert!(py_int(Some(&json!("2.5")), "k").unwrap_err().starts_with("ValueError: invalid literal"));
        assert_eq!(py_int(None, "min_side"), Err("KeyError: 'min_side'".to_owned()));
    }
}
