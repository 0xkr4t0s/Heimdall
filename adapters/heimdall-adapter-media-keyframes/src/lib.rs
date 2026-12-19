//! `media_keyframes` (M1.2, MV-002, EVD-008, card A9): keyframes of a case video as derived
//! evidence. Port of `backend/heimdall/adapters/media_keyframes/`.
//!
//! One ffmpeg pass keeps the first frame, every scene cut and a frame each `interval_s` since the
//! last kept one, logging each kept frame's timestamp and scene score. Frames within `max_distance`
//! pHash bits of an earlier kept frame are dropped. Each remaining frame is captured as derived
//! evidence (`derived_from` = the video, `transform` = tool, version, timestamp, reason and
//! parameters), and reported as a `Keyframe` result for the frame picker (MV-001).

pub mod parse;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, Health, InputError, RunContext, RunSummary,
    emit_result, pyfloat, pystr, tool_env,
};
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use heimdall_adapter_sdk::pyjson::{self, PyJson};
pub use parse::{
    Reason, Selected, extract_argv, keep_distinct, out_time_s, parse_frame_log, probe_argv, reason,
};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_keyframes's adapter.toml is valid")
});

#[allow(clippy::unwrap_used)] // a constant pattern
static SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());

/// How long `ffmpeg -version` may take (the reference's default).
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// What the catalogue holds.
pub fn adapter() -> MediaKeyframes {
    MediaKeyframes::default()
}

/// The job input (`KeyframesInput`): the video and optional overrides of the config.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyframesInput {
    /// A video evidence item of this case (64 lowercase hex digits).
    pub video_sha256: String,
    /// More than 0, at most 600.
    pub interval_s: Option<f64>,
    /// Strictly between 0 and 1.
    pub scene_threshold: Option<f64>,
    /// 0 to 32.
    pub max_distance: Option<i64>,
}

impl KeyframesInput {
    /// An input with this video and no overrides.
    pub fn new(video_sha256: &str) -> Self {
        Self {
            video_sha256: video_sha256.to_owned(),
            interval_s: None,
            scene_threshold: None,
            max_distance: None,
        }
    }
}

fn read_sha(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    if !SHA256.is_match(text) {
        return Err("String should match pattern '^[0-9a-f]{64}$'".to_owned());
    }
    Ok(text.clone())
}

fn read_interval(value: &Value) -> Result<Option<f64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let f = lax::float(value)?;
    // pydantic checks `le` before `gt`, so NaN fails the first.
    if f.is_nan() || f > 600.0 {
        return Err("Input should be less than or equal to 600".to_owned());
    }
    if f <= 0.0 {
        return Err("Input should be greater than 0".to_owned());
    }
    Ok(Some(f))
}

fn read_threshold(value: &Value) -> Result<Option<f64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let f = lax::float(value)?;
    if f.is_nan() || f >= 1.0 {
        return Err("Input should be less than 1".to_owned());
    }
    if f <= 0.0 {
        return Err("Input should be greater than 0".to_owned());
    }
    Ok(Some(f))
}

fn read_distance(value: &Value) -> Result<Option<i64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    match lax::int(value)? {
        n if n > 32 => Err("Input should be less than or equal to 32".to_owned()),
        n if n < 0 => Err("Input should be greater than or equal to 0".to_owned()),
        n => Ok(Some(n)),
    }
}

fn field<T: Clone>(
    object: &Map<String, Value>,
    name: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<Option<T>, String>,
) -> Option<T> {
    let value = object.get(name)?;
    read(value).unwrap_or_else(|msg| {
        errors.push(InputError::at(name, msg));
        None
    })
}

impl AdapterInput for KeyframesInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of KeyframesInput",
            )]);
        };
        let mut errors = Vec::new();
        let video_sha256 = match object.get("video_sha256") {
            None => {
                errors.push(InputError::at("video_sha256", "Field required"));
                String::new()
            }
            Some(value) => read_sha(value).unwrap_or_else(|msg| {
                errors.push(InputError::at("video_sha256", msg));
                String::new()
            }),
        };
        let input = KeyframesInput {
            video_sha256,
            interval_s: field(object, "interval_s", &mut errors, read_interval),
            scene_threshold: field(object, "scene_threshold", &mut errors, read_threshold),
            max_distance: field(object, "max_distance", &mut errors, read_distance),
        };
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`: every field, the unset ones as null.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "video_sha256": self.video_sha256,
            "interval_s": self.interval_s,
            "scene_threshold": self.scene_threshold,
            "max_distance": self.max_distance,
        }))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "video_sha256": {
                    "description": "A video in this case",
                    "pattern": "^[0-9a-f]{64}$",
                    "title": "Video",
                    "type": "string",
                },
                "interval_s": {
                    "anyOf": [{"exclusiveMinimum": 0, "maximum": 600, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "title": "Interval (s)",
                },
                "scene_threshold": {
                    "anyOf": [
                        {"exclusiveMaximum": 1, "exclusiveMinimum": 0, "type": "number"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "title": "Scene threshold",
                },
                "max_distance": {
                    "anyOf": [{"maximum": 32, "minimum": 0, "type": "integer"}, {"type": "null"}],
                    "default": null,
                    "title": "Duplicate distance",
                },
            },
            "required": ["video_sha256"],
            "title": "KeyframesInput",
            "type": "object",
        })
    }
}

/// One saved keyframe: the adapter's result type (`Keyframe`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Keyframe {
    /// The frame's evidence item.
    pub sha256: String,
    pub video_sha256: String,
    /// Position in the source video (MV-002).
    pub timestamp_s: f64,
    pub reason: Reason,
    pub scene_score: Option<f64>,
    pub phash: String,
    pub width: u32,
    pub height: u32,
}

// ---------- Python's conversions of config values ----------

/// What the reference raises outside its typed errors (a `ValueError`, `TypeError`, `KeyError`,
/// `AttributeError`, an image Pillow can't open). The Python runner records the run as crashed;
/// this port fails it as `ParseError` with a text naming the exception.
fn crash(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(what.to_string())
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, AdapterError> {
    ctx.config().get(key).ok_or_else(|| crash(format!("KeyError: {}", pystr::repr(key))))
}

/// `float(value)`.
fn py_float(value: &Value) -> Result<f64, AdapterError> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => {
            n.as_f64().ok_or_else(|| crash("OverflowError: int too large to convert to float"))
        }
        Value::String(text) => pyfloat::parse(text).ok_or_else(|| {
            crash(format!("ValueError: could not convert string to float: {}", pystr::repr(text)))
        }),
        other => Err(crash(format!(
            "TypeError: float() argument must be a string or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `int(value)` (an `i64` here; Python's ints have no bound).
fn py_int(value: &Value) -> Result<i64, AdapterError> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_finite() && lax::whole_in_i64(f.trunc()) {
                #[allow(clippy::cast_possible_truncation)] // checked: whole and in range
                return Ok(f.trunc() as i64);
            }
            Err(crash("OverflowError: the number is beyond 64 bits"))
        }
        Value::String(text) => int_of_text(text).ok_or_else(|| {
            crash(format!("ValueError: invalid literal for int() with base 10: {}", pystr::repr(text)))
        }),
        other => Err(crash(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `int(text)`: surrounding whitespace, a sign, Unicode decimal digits, single underscores between
/// digits.
fn int_of_text(text: &str) -> Option<i64> {
    let text = pystr::strip(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: i128 = 0;
    let mut previous_digit = false;
    let mut any = false;
    let chars: Vec<char> = digits.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '_' {
            let next_digit = chars.get(i + 1).is_some_and(|n| pystr::digit_value(*n).is_some());
            if !previous_digit || !next_digit {
                return None;
            }
            previous_digit = false;
            continue;
        }
        let d = pystr::digit_value(*c)?;
        value = value.checked_mul(10)?.checked_add(i128::from(d))?;
        previous_digit = true;
        any = true;
    }
    if !any {
        return None;
    }
    i64::try_from(if negative { -value } else { value }).ok()
}

/// `str(value)` for a config value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) if n.is_f64() => {
            heimdall_core::canonical::py_float_repr(n.as_f64().unwrap_or(f64::NAN))
        }
        other => other.to_string(),
    }
}

/// `f"{x:.0f}"`.
fn f0(x: f64) -> String {
    if x.is_nan() {
        "nan".to_owned()
    } else if x.is_infinite() {
        if x > 0.0 { "inf".to_owned() } else { "-inf".to_owned() }
    } else {
        format!("{x:.0}")
    }
}

/// `text.strip()[-n:]`.
fn strip_tail(text: &str, n: usize) -> &str {
    let text = pystr::strip(text);
    let count = text.chars().count();
    let skip = count.saturating_sub(n);
    text.char_indices().nth(skip).map_or("", |(i, _)| &text[i..])
}

/// `items[:n]` with Python's slice rules (a negative `n` counts from the end).
fn py_head<T>(mut items: Vec<T>, n: i64) -> Vec<T> {
    let len = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let end = if n < 0 { (len + n).max(0) } else { n.min(len) };
    items.truncate(usize::try_from(end).unwrap_or(0));
    items
}

/// Python's truth value of a JSON value; `float(raw)` of a truthy one.
fn duration_of(raw: &PyJson) -> Result<Option<f64>, AdapterError> {
    if !raw.truthy() {
        return Ok(None);
    }
    match raw {
        PyJson::Bool(_) => Ok(Some(1.0)),
        PyJson::Float(f) => Ok(Some(*f)),
        PyJson::Int(digits) => match digits.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(Some(f)),
            _ => Err(crash("OverflowError: int too large to convert to float")),
        },
        PyJson::Str(text) => pyfloat::parse(text).map(Some).ok_or_else(|| {
            crash(format!("ValueError: could not convert string to float: {}", pystr::repr(text)))
        }),
        PyJson::List(_) => {
            Err(crash("TypeError: float() argument must be a string or a real number, not 'list'"))
        }
        PyJson::Dict(_) => {
            Err(crash("TypeError: float() argument must be a string or a real number, not 'dict'"))
        }
        PyJson::Null => Ok(None),
    }
}

/// The width and height of a frame, as Pillow's `Image.open(path).size` gives them.
fn image_size(path: &Path) -> Result<(u32, u32), AdapterError> {
    image::ImageReader::open(path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|e| crash(format!("OSError: {e}")))?
        .into_dimensions()
        .map_err(|e| crash(format!("UnidentifiedImageError: {e}")))
}

/// The adapter. The ffmpeg version is asked once per adapter, as the reference asks it once per
/// worker process (the catalogue holds one adapter per process).
#[derive(Debug, Clone, Default)]
pub struct MediaKeyframes {
    version: Arc<OnceCell<String>>,
}

impl MediaKeyframes {
    /// e.g. `ffmpeg 5.1.6-0+deb12u1` (NFR-012), asked once.
    pub async fn tool_version(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        self.version
            .get_or_try_init(|| async {
                let scratch = ctx.scratch_dir()?;
                let env = tool_env(ctx.egress(), &scratch.to_string_lossy(), &BTreeMap::new());
                let argv = [py_str(config(ctx, "ffmpeg_bin")?), "-version".to_owned()];
                let line = tool_kit::tool_version(&argv, &env, VERSION_TIMEOUT).await?;
                let parts: Vec<&str> = line.split(pystr::is_space).filter(|p| !p.is_empty()).collect();
                Ok(if parts.len() > 2 { format!("ffmpeg {}", parts[2]) } else { line })
            })
            .await
            .cloned()
    }

    async fn duration(
        &self,
        ctx: &dyn RunContext,
        video: &str,
        options: &ToolOptions,
    ) -> Result<Option<f64>, AdapterError> {
        let argv = probe_argv(&py_str(config(ctx, "ffprobe_bin")?), video);
        let run = tool_kit::run_tool(ctx, &argv, options).await?;
        if run.cancelled {
            return Ok(None); // the extraction step sees the cancellation and stops
        }
        if run.returncode != 0 {
            return Err(AdapterError::invalid_input(format!(
                "ffprobe can't read this video: {}",
                strip_tail(&run.stderr_tail, 200)
            )));
        }
        // `except ValueError`: a `RecursionError` is not caught.
        let info = pyjson::loads_str(&run.stdout_tail).map_err(|e| {
            if e.is_value_error() {
                AdapterError::parse_error("unexpected ffprobe output")
            } else {
                crash(format!("{}: {e}", e.exception()))
            }
        })?;
        if !matches!(info, PyJson::Dict(_)) {
            return Err(crash("AttributeError: ffprobe's JSON is not an object"));
        }
        if !info.get("streams").is_some_and(PyJson::truthy) {
            return Err(AdapterError::invalid_input("the file has no video stream"));
        }
        let raw = match info.get("format") {
            None => None,
            Some(format @ PyJson::Dict(_)) => format.get("duration"),
            Some(_) => return Err(crash("AttributeError: ffprobe's format is not an object")),
        };
        raw.map_or(Ok(None), duration_of)
    }
}

#[async_trait]
impl Adapter for MediaKeyframes {
    type Input = KeyframesInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: KeyframesInput) -> Result<RunSummary, AdapterError> {
        let interval = match input.interval_s {
            Some(v) => v,
            None => py_float(config(ctx, "interval_s")?)?,
        };
        let threshold = match input.scene_threshold {
            Some(v) => v,
            None => py_float(config(ctx, "scene_threshold")?)?,
        };
        let max_distance = match input.max_distance {
            Some(v) => v,
            None => py_int(config(ctx, "max_distance")?)?,
        };
        let quality = py_int(config(ctx, "jpeg_quality")?)?;

        let short = &input.video_sha256[..12];
        let Some(video) = ctx.read_evidence(&input.video_sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        if !video.reference.mime.starts_with("video/") {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… is {}, not a video",
                video.reference.mime
            )));
        }
        let scratch = ctx.scratch_dir()?;
        let env = tool_env(ctx.egress(), &scratch.to_string_lossy(), &BTreeMap::new());
        let options = ToolOptions { env, cwd: None };
        let version = self.tool_version(ctx).await?;
        let video_path = video.path.to_string_lossy().into_owned();
        let duration = self.duration(ctx, &video_path, &options).await?;

        let out_dir = scratch.join("frames");
        std::fs::create_dir_all(&out_dir).map_err(|e| crash(format!("OSError: {e}")))?;
        let log = scratch.join("frames.txt");
        ctx.progress(2.0, "Finding scene cuts and interval frames").await?;

        let mut last_pct = 0.0_f64;
        let on_line = |line: String| {
            let mut emit = None;
            if let (Some(done), Some(total)) = (out_time_s(&line), duration)
                && total != 0.0
            {
                let share = done / total;
                // Python's `min(1.0, share)`: the first unless the second is smaller (NaN isn't).
                let pct = 2.0 + 68.0 * if share < 1.0 { share } else { 1.0 };
                if pct - last_pct >= 2.0 {
                    last_pct = pct;
                    emit = Some((pct, format!("Scanned {} of {} s", f0(done), f0(total))));
                }
            }
            async move {
                match emit {
                    Some((pct, msg)) => ctx.progress(pct, &msg).await,
                    None => Ok(()),
                }
            }
        };
        let argv = extract_argv(
            &py_str(config(ctx, "ffmpeg_bin")?),
            &video_path,
            &out_dir.to_string_lossy(),
            &log.to_string_lossy(),
            interval,
            threshold,
            quality,
        );
        let run = tool_kit::run_tool_lines(ctx, &argv, &options, on_line).await?;
        if run.cancelled {
            return Ok(RunSummary {
                message: "cancelled".to_owned(),
                results: 0,
                evidence: 0,
                tool_version: Some(version),
            });
        }
        if run.returncode != 0 {
            return Err(AdapterError::parse_error(format!(
                "ffmpeg failed: {}",
                strip_tail(&run.stderr_tail, 300)
            )));
        }
        let text = if log.exists() {
            std::fs::read_to_string(&log).map_err(|e| crash(format!("UnicodeDecodeError: {e}")))?
        } else {
            String::new()
        };
        let selected = parse_frame_log(&text).map_err(|e| crash(format!("ValueError: {e}")))?;
        if selected.is_empty() {
            return Err(AdapterError::parse_error("ffmpeg kept no frames"));
        }

        ctx.progress(72.0, &format!("De-duplicating {} frames", selected.len())).await?;
        let paths: Vec<PathBuf> =
            selected.iter().map(|f| out_dir.join(format!("frame_{:06}.jpg", f.index))).collect();
        let to_hash = paths.clone();
        let hashes = tokio::task::spawn_blocking(move || {
            to_hash
                .iter()
                .map(|p| heimdall_imaging::phash_path(p).map_err(|e| crash(format!("{e}: {}", p.display()))))
                .collect::<Result<Vec<String>, AdapterError>>()
        })
        .await
        .map_err(|e| crash(format!("phash: {e}")))??;
        let kept = keep_distinct(&hashes, max_distance);
        let max_frames = config(ctx, "max_frames")?;
        let cap = py_int(max_frames)?;
        let capped = i64::try_from(kept.len()).unwrap_or(i64::MAX) > cap;
        let kept = py_head(kept, cap);

        let mut params = Map::new();
        params.insert("interval_s".into(), json!(interval));
        params.insert("scene_threshold".into(), json!(threshold));
        params.insert("max_distance".into(), json!(max_distance));
        params.insert("jpeg_quality".into(), json!(quality));
        for (n, &i) in kept.iter().enumerate() {
            if ctx.cancelled().is_set() {
                break;
            }
            let (frame, path, digest) = (&selected[i], &paths[i], &hashes[i]);
            let why = reason(frame, threshold);
            let (width, height) = image_size(path)?;
            let mut transform = Map::new();
            transform.insert("op".into(), json!("keyframe"));
            transform.insert("tool".into(), json!("ffmpeg"));
            transform.insert("tool_version".into(), json!(version));
            transform.insert("timestamp_s".into(), json!(frame.timestamp_s));
            transform.insert("reason".into(), json!(why.as_str()));
            transform.insert("scene_score".into(), json!(frame.scene_score));
            transform.insert("phash".into(), json!(digest));
            transform.insert("params".into(), Value::Object(params.clone()));
            let options = CaptureOptions {
                mime: Some("image/jpeg".to_owned()),
                derived_from: Some(input.video_sha256.clone()),
                original_name: Some(format!("frame_{:010.3}s.jpg", frame.timestamp_s)),
                transform: Some(transform),
                ..CaptureOptions::default()
            };
            let reference = ctx.capture(path.clone().into(), options).await?;
            let keyframe = Keyframe {
                sha256: reference.sha256.to_string(),
                video_sha256: input.video_sha256.clone(),
                timestamp_s: frame.timestamp_s,
                reason: why,
                scene_score: frame.scene_score,
                phash: digest.clone(),
                width,
                height,
            };
            emit_result(ctx, &keyframe).await?;
            #[allow(clippy::cast_precision_loss)] // at most a few hundred frames
            let pct = 72.0 + (28 * (n + 1)) as f64 / kept.len() as f64;
            ctx.progress(pct, &format!("{} of {} frames saved", n + 1, kept.len())).await?;
        }

        let dropped = selected.len() - kept.len();
        let note = if capped { format!(" (capped at {})", py_str(max_frames)) } else { String::new() };
        let n = i64::try_from(kept.len()).unwrap_or(i64::MAX);
        Ok(RunSummary {
            message: format!(
                "{} keyframes from {} candidates, {dropped} dropped{note}",
                kept.len(),
                selected.len()
            ),
            results: n,
            evidence: n,
            tool_version: Some(version),
        })
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        match self.tool_version(ctx).await {
            Ok(version) => Health { ok: true, detail: Some(version) },
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "media_keyframes");
    }

    #[test]
    fn python_conversions() {
        assert_eq!(int_of_text(" 1_0 "), Some(10));
        assert_eq!(int_of_text("\u{661}"), Some(1));
        assert_eq!(int_of_text("2.0"), None);
        assert_eq!(int_of_text("_1"), None);
        assert_eq!(py_int(&json!(-2.7)).unwrap(), -2);
        assert_eq!(py_str(&json!(2.7)), "2.7");
        assert_eq!(f0(2.5), "2");
        assert_eq!(f0(f64::NAN), "nan");
        assert_eq!(strip_tail("  abcdé \n", 3), "cdé");
        assert_eq!(py_head(vec![1, 2, 3], -1), [1, 2]);
        assert_eq!(py_head(vec![1, 2, 3], -9), Vec::<i32>::new());
        assert_eq!(py_head(vec![1, 2, 3], 9), [1, 2, 3]);
    }
}
