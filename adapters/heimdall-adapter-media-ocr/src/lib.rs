//! `media_ocr` (M1.3, MV-016, EVD-008, card A8): text in an image of the case, e.g. a keyframe,
//! with Tesseract. Port of `backend/heimdall/adapters/media_ocr/`.
//!
//! Small images are enlarged first (Tesseract reads letters of ~20 px or more best), and the EXIF
//! orientation is applied, so line boxes match the image as a browser shows it. Lines Tesseract is
//! unsure of are dropped. The text is captured as derived evidence of the image (`transform` =
//! tool, version, languages and parameters), and an `OcrText` result carries it with each line's
//! box and confidence. Tesseract runs through the SDK's tool kit with the egress tool environment;
//! it reads a local file and nothing else.

pub mod parse;
pub mod prepare;
pub mod resample;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::tool_kit::{ToolOptions, run_tool, run_tool_lines, tool_version};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, Health, InputError, RunContext, RunSummary,
    emit_result, pystr, tool_env,
};
use heimdall_core::canonical::py_float_repr;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use parse::{
    LANGS_PATTERN, OcrLine, Word, lines_of, mean_confidence, parse_languages, parse_tsv, scale_for,
    split_languages, tesseract_argv, text_of,
};
pub use prepare::{Prepared, prepare};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_ocr's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaOcr {
    MediaOcr
}

/// How long `tesseract --version` may take (the reference's `tool_version` default).
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

const SHA_PATTERN: &str = r"^[0-9a-f]{64}$";

/// The job input (`OcrInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrInput {
    /// An image or keyframe in this case.
    pub image_sha256: String,
    /// Tesseract language codes joined by `+`; None for the configured default.
    pub languages: Option<String>,
}

impl OcrInput {
    pub fn new(image_sha256: &str) -> Self {
        Self { image_sha256: image_sha256.to_owned(), languages: None }
    }

    pub fn with_languages(mut self, languages: &str) -> Self {
        self.languages = Some(languages.to_owned());
        self
    }
}

/// A string field checked against a pattern as pydantic checks it (the Rust `regex` engine:
/// `$` is the end of the text).
fn read_pattern(value: &Value, pattern: &str) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    #[allow(clippy::unwrap_used)] // two constant patterns
    if Regex::new(pattern).unwrap().is_match(text) {
        Ok(text.clone())
    } else {
        Err(format!("String should match pattern '{pattern}'"))
    }
}

impl AdapterInput for OcrInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of OcrInput",
            )]);
        };
        let mut errors = Vec::new();
        let image_sha256 = match object.get("image_sha256") {
            None => {
                errors.push(InputError::at("image_sha256", "Field required"));
                String::new()
            }
            Some(value) => read_pattern(value, SHA_PATTERN).unwrap_or_else(|msg| {
                errors.push(InputError::at("image_sha256", msg));
                String::new()
            }),
        };
        let languages = match object.get("languages") {
            None | Some(Value::Null) => None,
            Some(value) => read_pattern(value, LANGS_PATTERN).map_or_else(
                |msg| {
                    errors.push(InputError::at("languages", msg));
                    None
                },
                Some,
            ),
        };
        if errors.is_empty() { Ok(OcrInput { image_sha256, languages }) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`: `languages` filled in with its default.
    fn dump(&self) -> Option<Value> {
        Some(json!({"image_sha256": self.image_sha256, "languages": self.languages}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "image_sha256": {
                    "description": "An image or keyframe in this case",
                    "pattern": SHA_PATTERN,
                    "title": "Image",
                    "type": "string",
                },
                "languages": {
                    "anyOf": [{"pattern": LANGS_PATTERN, "type": "string"}, {"type": "null"}],
                    "default": null,
                    "description": "Tesseract language codes joined by +, e.g. eng+rus+ara (the default)",
                    "title": "Languages",
                },
            },
            "required": ["image_sha256"],
            "title": "OcrInput",
            "type": "object",
        })
    }
}

/// The result (`OcrText`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrText {
    pub image_sha256: String,
    /// The text as derived evidence; None when no text was found.
    pub text_sha256: Option<String>,
    pub text: String,
    pub languages: Vec<String>,
    pub lines: Vec<OcrLine>,
    pub mean_confidence: Option<f64>,
}

// ---------- the tool's version and languages, cached per worker process (NFR-012) ----------

/// Keyed by the configured binary (the reference keeps one value per process; one worker has one
/// configuration, so this is the same there and lets tests use several binaries).
static VERSIONS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static INSTALLED: LazyLock<Mutex<HashMap<String, BTreeSet<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Forgets the cached version and languages (the reference's `MediaOcr._version = None` and
/// `MediaOcr._installed = None`), e.g. between test cases.
pub fn forget_tool_cache() {
    lock(&VERSIONS).clear();
    lock(&INSTALLED).clear();
}

// ---------- config values as the reference reads them ----------

/// `ctx.config[name]`; a missing key is the reference's uncaught `KeyError`.
fn cfg<'a>(config: &'a Map<String, Value>, name: &str) -> &'a Value {
    match config.get(name) {
        Some(value) => value,
        None => panic!("KeyError: {}", pystr::repr(name)),
    }
}

/// `str(value)` for a config value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => py_float_repr(f),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// `int(value)` for a config value; what Python refuses is its uncaught error.
fn py_int(value: &Value) -> i64 {
    match value {
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i,
            (None, Some(f)) if f.is_finite() && f.abs() < 9.2e18 => f.trunc() as i64,
            _ => panic!("OverflowError: int too large for this port: {n}"),
        },
        Value::String(text) => parse::py_int(text).unwrap_or_else(|| {
            panic!("ValueError: invalid literal for int() with base 10: {}", pystr::repr(text))
        }),
        other => panic!("TypeError: int() argument must be a string or a number, not {other}"),
    }
}

/// `float(value)` for a config value; what Python refuses is its uncaught error.
fn py_float(value: &Value) -> f64 {
    match value {
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => parse::py_float(text).unwrap_or_else(|| {
            panic!("ValueError: could not convert string to float: {}", pystr::repr(text))
        }),
        other => panic!("TypeError: float() argument must be a string or a real number, not {other}"),
    }
}

/// `Path.resolve()`: absolute, symlinks resolved as far as the path exists.
fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => resolve(parent).join(name),
        _ => std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
    }
}

/// `text[-n:]`: the last `n` characters.
fn last_chars(text: &str, n: usize) -> &str {
    let count = text.chars().count();
    match text.char_indices().nth(count.saturating_sub(n)) {
        Some((at, _)) => &text[at..],
        None => text,
    }
}

fn cancelled_summary(version: &str) -> RunSummary {
    RunSummary {
        message: "cancelled".to_owned(),
        results: 0,
        evidence: 0,
        tool_version: Some(version.to_owned()),
    }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaOcr;

impl MediaOcr {
    /// e.g. "tesseract 5.3.0", cached per worker process (NFR-012).
    pub async fn tool_version(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        let bin = py_str(cfg(ctx.config(), "tesseract_bin"));
        if let Some(version) = lock(&VERSIONS).get(&bin) {
            return Ok(version.clone());
        }
        let scratch = ctx.scratch_dir()?;
        let env = tool_env(ctx.egress(), &scratch.to_string_lossy(), &BTreeMap::new());
        let version = tool_version(&[bin.clone(), "--version".to_owned()], &env, VERSION_TIMEOUT).await?;
        lock(&VERSIONS).insert(bin, version.clone());
        Ok(version)
    }

    /// The languages `tesseract --list-langs` names; cached unless the listing was empty or cut
    /// short by a cancel.
    pub async fn installed_languages(&self, ctx: &dyn RunContext) -> Result<BTreeSet<String>, AdapterError> {
        let bin = py_str(cfg(ctx.config(), "tesseract_bin"));
        if let Some(installed) = lock(&INSTALLED).get(&bin) {
            return Ok(installed.clone());
        }
        let scratch = ctx.scratch_dir()?;
        let options = ToolOptions {
            env: tool_env(ctx.egress(), &scratch.to_string_lossy(), &BTreeMap::new()),
            cwd: None,
        };
        let lines = Mutex::new(Vec::new());
        let run = run_tool_lines(ctx, &[bin.clone(), "--list-langs".to_owned()], &options, |line| {
            lock(&lines).push(line);
            async { Ok(()) }
        })
        .await?;
        let installed = parse_languages(&lock(&lines).join("\n"));
        if !run.cancelled && !installed.is_empty() {
            lock(&INSTALLED).insert(bin, installed.clone());
        }
        Ok(installed)
    }
}

#[async_trait]
impl Adapter for MediaOcr {
    type Input = OcrInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: OcrInput) -> Result<RunSummary, AdapterError> {
        let config = ctx.config();
        let languages = match &input.languages {
            Some(languages) => languages.clone(),
            None => py_str(cfg(config, "languages")),
        };
        let psm = py_int(cfg(config, "psm"));
        let min_conf = py_float(cfg(config, "min_confidence"));
        let sha = input.image_sha256.as_str();
        let short = pystr::prefix(sha, 12);
        let Some(image) = ctx.read_evidence(sha).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        let mime = image.reference.mime.clone();
        if !mime.starts_with("image/") {
            return Err(AdapterError::invalid_input(format!("evidence {short}… is {mime}, not an image")));
        }
        let wanted = split_languages(&languages).map_err(AdapterError::invalid_input)?;
        let version = self.tool_version(ctx).await?;
        if ctx.cancelled().is_set() {
            return Ok(cancelled_summary(&version));
        }
        let installed = self.installed_languages(ctx).await?;
        let missing: Vec<&str> =
            wanted.iter().filter(|l| !installed.contains(*l)).map(String::as_str).collect();
        if !missing.is_empty() {
            let installed: Vec<&str> = installed.iter().map(String::as_str).collect();
            return Err(AdapterError::invalid_input(format!(
                "no Tesseract data for {}; installed: {}",
                missing.join(", "),
                installed.join(", ")
            )));
        }

        ctx.progress(5.0, "Preparing the image").await?;
        let scratch = ctx.scratch_dir()?;
        let (min_side, max_scale) = (py_int(cfg(config, "min_side")), py_int(cfg(config, "max_scale")));
        let (path, prep_scratch) = (image.path.clone(), scratch.clone());
        let Prepared { path: source, scale } =
            tokio::task::spawn_blocking(move || prepare(&path, &mime, &prep_scratch, min_side, max_scale))
                .await
                .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))?;
        if ctx.cancelled().is_set() {
            return Ok(cancelled_summary(&version));
        }

        ctx.progress(15.0, &format!("Reading text ({languages})")).await?;
        let out_base = scratch.join("ocr");
        let extra = BTreeMap::from([("OMP_THREAD_LIMIT".to_owned(), "1".to_owned())]);
        let options = ToolOptions {
            env: tool_env(ctx.egress(), &scratch.to_string_lossy(), &extra),
            cwd: Some(scratch),
        };
        let argv = tesseract_argv(
            &py_str(cfg(config, "tesseract_bin")),
            &resolve(&source).to_string_lossy(),
            &resolve(&out_base).to_string_lossy(),
            &languages,
            psm,
        );
        let run = run_tool(ctx, &argv, &options).await?;
        if run.cancelled {
            return Ok(cancelled_summary(&version));
        }
        let tsv = out_base.with_extension("tsv");
        if run.returncode != 0 || !tsv.exists() {
            let tail = last_chars(pystr::strip(&run.stderr_tail), 300);
            return Err(AdapterError::parse_error(format!("tesseract failed: {tail}")));
        }
        let raw =
            std::fs::read(&tsv).map_err(|e| AdapterError::parse_error(format!("tesseract output: {e}")))?;
        let words = parse_tsv(&String::from_utf8_lossy(&raw));
        let lines = lines_of(&words, scale as f64, min_conf);
        let text = text_of(&lines);
        let mean = mean_confidence(&lines);

        let mut text_sha256 = None;
        if !text.is_empty() {
            ctx.progress(90.0, "Keeping the text as evidence").await?;
            let transform = json!({
                "op": "ocr",
                "tool": "tesseract",
                "tool_version": version,
                "params": {"languages": languages, "psm": psm, "min_confidence": min_conf, "scale": scale},
                "mean_confidence": mean,
            });
            let Value::Object(transform) = transform else { unreachable!("a JSON object") };
            let reference = ctx
                .capture(
                    CaptureData::Bytes(format!("{text}\n").into_bytes()),
                    CaptureOptions {
                        mime: Some("text/plain".to_owned()),
                        derived_from: Some(sha.to_owned()),
                        original_name: Some(format!("{short}.ocr.txt")),
                        transform: Some(transform),
                        ..CaptureOptions::default()
                    },
                )
                .await?;
            text_sha256 = Some(reference.sha256.to_string());
        }
        let found = match mean {
            Some(mean) if !lines.is_empty() => {
                format!("{} lines of text (mean confidence {})", lines.len(), py_float_repr(mean))
            }
            _ => "no text found".to_owned(),
        };
        let evidence = i64::from(text_sha256.is_some());
        emit_result(
            ctx,
            &OcrText {
                image_sha256: sha.to_owned(),
                text_sha256,
                text,
                languages: wanted,
                lines,
                mean_confidence: mean,
            },
        )
        .await?;
        ctx.progress(100.0, "Done").await?;
        Ok(RunSummary { message: found, results: 1, evidence, tool_version: Some(version) })
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        let checked = async {
            let version = self.tool_version(ctx).await?;
            let langs = self.installed_languages(ctx).await?;
            let shown: Vec<&str> = langs.iter().map(String::as_str).filter(|l| *l != "osd").collect();
            Ok::<_, AdapterError>(format!("{version} ({})", shown.join("+")))
        };
        match checked.await {
            Ok(detail) => Health { ok: true, detail: Some(detail) },
            // The reference catches SourceUnavailable, Timeout and OSError, the errors these raise.
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}
