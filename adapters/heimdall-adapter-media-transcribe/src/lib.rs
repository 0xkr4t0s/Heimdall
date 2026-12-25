//! `media_transcribe` (M2.8, AI-005, EVD-008, card A11): speech in audio or video of the case,
//! transcribed locally. Port of `backend/heimdall/adapters/media_transcribe/`.
//!
//! ffmpeg decodes the first audio track to 16 kHz mono WAV in scratch, and `heimdall-transcribe`
//! (faster-whisper, ADR-0018; `tools/py/transcribe/`, card R24) transcribes it in its own process
//! on a model baked into the image; nothing leaves the host. Silence is skipped (VAD). The
//! transcript is captured as WebVTT derived evidence of the media (`transform` = tool, version,
//! model and parameters), and a `Transcript` result carries its timed segments. Whisper can also
//! translate the speech into English (`task`).
//!
//! For a language with a model of its own ([`models`], AI-019), that model writes the transcript if it
//! is on this machine, and otherwise the result offers it. [`language`] is the adapter that downloads
//! it.

pub mod language;
pub mod models;
pub mod parse;

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, Health, InputError, RunContext, RunSummary,
    emit_result, pystr, tool_env,
};
use heimdall_core::evidence::EvidenceFile;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

pub use models::{LanguageModel, MODELS, ModelFile, Offer, STORE};
pub use parse::{
    Crash, EngineError, EngineOptions, Info, Line, LineError, Probe, ProbeError, Segment, clock, decode_argv,
    engine_argv, out_time_s, parse_line, parse_probe, probe_argv, text_of, timestamp, to_vtt,
};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// The transcription CLI the tools image puts on `PATH` (card R24).
pub const ENGINE: &str = "heimdall-transcribe";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_transcribe's adapter.toml is valid")
});

#[allow(clippy::unwrap_used)] // a constant pattern
static SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());

/// How long `heimdall-transcribe --version` may take (the reference's default).
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// What the catalogue holds.
pub fn adapter() -> MediaTranscribe {
    MediaTranscribe::default()
}

/// `transcribe`, or `translate`: English text of any language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Task {
    Transcribe,
    Translate,
}

impl Task {
    pub fn as_str(self) -> &'static str {
        match self {
            Task::Transcribe => "transcribe",
            Task::Translate => "translate",
        }
    }
}

/// The job input (`TranscribeInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct TranscribeInput {
    /// Audio or a video evidence item of this case (64 lowercase hex digits).
    pub media_sha256: String,
    /// A Whisper language code (`en`, `ru`, `ar`, ...); detected when None.
    pub language: Option<String>,
    pub task: Task,
}

impl TranscribeInput {
    /// An input with this media, the language detected, transcribed.
    pub fn new(media_sha256: &str) -> Self {
        Self { media_sha256: media_sha256.to_owned(), language: None, task: Task::Transcribe }
    }
}

impl AdapterInput for TranscribeInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of TranscribeInput",
            )]);
        };
        let mut errors = Vec::new();
        let media_sha256 = match object.get("media_sha256") {
            None => {
                errors.push(InputError::at("media_sha256", "Field required"));
                String::new()
            }
            Some(Value::String(text)) if SHA256.is_match(text) => text.clone(),
            Some(Value::String(_)) => {
                errors.push(InputError::at("media_sha256", "String should match pattern '^[0-9a-f]{64}$'"));
                String::new()
            }
            Some(_) => {
                errors.push(InputError::at("media_sha256", "Input should be a valid string"));
                String::new()
            }
        };
        let language = match object.get("language") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if parse::is_language(text) => Some(text.clone()),
            Some(Value::String(_)) => {
                errors.push(InputError::at("language", "String should match pattern '^[a-z]{2,3}$'"));
                None
            }
            Some(_) => {
                errors.push(InputError::at("language", "Input should be a valid string"));
                None
            }
        };
        let task = match object.get("task") {
            None => Task::Transcribe,
            Some(Value::String(t)) if t == "transcribe" => Task::Transcribe,
            Some(Value::String(t)) if t == "translate" => Task::Translate,
            Some(_) => {
                errors.push(InputError::at("task", "Input should be 'transcribe' or 'translate'"));
                Task::Transcribe
            }
        };
        if errors.is_empty() { Ok(TranscribeInput { media_sha256, language, task }) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "media_sha256": self.media_sha256,
            "language": self.language,
            "task": self.task.as_str(),
        }))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "media_sha256": {
                    "description": "Audio or a video in this case",
                    "pattern": "^[0-9a-f]{64}$",
                    "title": "Audio or video",
                    "type": "string",
                },
                "language": {
                    "anyOf": [{"pattern": "^[a-z]{2,3}$", "type": "string"}, {"type": "null"}],
                    "default": null,
                    "description": "Whisper language code, e.g. en, ru, ar; detected when empty",
                    "title": "Language",
                },
                "task": {
                    "default": "transcribe",
                    "description": "translate: English text of any language",
                    "enum": ["transcribe", "translate"],
                    "title": "Task",
                    "type": "string",
                },
            },
            "required": ["media_sha256"],
            "title": "TranscribeInput",
            "type": "object",
        })
    }
}

/// The adapter's result type (`Transcript`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transcript {
    pub media_sha256: String,
    /// The WebVTT as derived evidence; None when no speech was found.
    pub transcript_sha256: Option<String>,
    pub task: Task,
    /// The spoken language, detected or as given; None without an audio track.
    pub language: Option<String>,
    pub language_probability: Option<f64>,
    pub duration_s: Option<f64>,
    pub model: String,
    pub text: String,
    pub segments: Vec<Segment>,
    /// For a language with a model of its own: whether it wrote this transcript, or isn't on this
    /// machine, in which case there is no transcript.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_model: Option<OwnModel>,
    /// The likeliest languages, when none got [`SURE`] of the detection: the operator is asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub likely_languages: Vec<Likely>,
    /// The languages with a model of their own, wherever the operator has a choice to make.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub language_models: Vec<Offer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnModel {
    Used,
    Missing,
}

/// A language the speech may be in.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Likely {
    pub language: String,
    pub probability: f64,
}

/// A detected language with a smaller share than this may well be another one. Of 68 Bengali
/// recordings, 11 of the 13 taken for another language were below it (ADR-0077).
pub const SURE: f64 = 0.5;

// ---------- Python's conversions of config values ----------

/// What the reference raises outside its typed errors (a `ValueError`, `TypeError`, `KeyError`,
/// `OverflowError`, `AttributeError`). The Python runner records the run as crashed; this port fails
/// it as `ParseError` with a text naming the exception.
fn crash(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(what.to_string())
}

impl From<Crash> for AdapterError {
    fn from(c: Crash) -> Self {
        crash(c.0)
    }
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

/// `int(value)` (an `i64` here; Python's ints have no bound).
fn py_int(value: &Value) -> Result<i64, AdapterError> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_nan() {
                return Err(crash("ValueError: cannot convert float NaN to integer"));
            }
            #[allow(clippy::cast_precision_loss)] // the bounds of i64 as floats, exactly ±2^63
            if f.is_finite() && f.trunc() >= i64::MIN as f64 && f.trunc() < i64::MAX as f64 {
                #[allow(clippy::cast_possible_truncation)] // checked: whole and in range
                return Ok(f.trunc() as i64);
            }
            Err(crash("OverflowError: the number is beyond 64 bits"))
        }
        Value::String(text) => parse::int_digits(text)
            .ok_or_else(|| {
                crash(format!("ValueError: invalid literal for int() with base 10: {}", pystr::repr(text)))
            })?
            .parse::<i64>()
            .map_err(|_| crash("OverflowError: the number is beyond 64 bits")),
        other => Err(crash(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `str(value)` for a config value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) if n.is_f64() => parse::float_str(n.as_f64().unwrap_or(f64::NAN)),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", pystr::repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(n) => n.to_string(),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::String(text) => pystr::repr(text),
        other => py_str(other),
    }
}

/// The reference's `_flag`: config booleans arrive as TOML booleans or, from the environment, as
/// strings.
fn flag(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            matches!(pystr::strip(text).to_lowercase().as_str(), "1" | "true" | "yes" | "on")
        }
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `text.strip()[-n:]`.
fn strip_tail(text: &str, n: usize) -> &str {
    let text = pystr::strip(text);
    let count = text.chars().count();
    let skip = count.saturating_sub(n);
    text.char_indices().nth(skip).map_or("", |(i, _)| &text[i..])
}

/// `str(PurePosixPath(a) / b)`: a `b` from the root replaces `a`; empty and `.` parts and repeated
/// slashes go, `..` stays, and exactly two leading slashes are kept.
pub fn py_path_join(a: &str, b: &str) -> String {
    let joined = if b.starts_with('/') || a.is_empty() {
        b.to_owned()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    };
    let root = if joined.starts_with("//") && !joined.starts_with("///") {
        "//"
    } else if joined.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = joined.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if root.is_empty() && parts.is_empty() {
        return ".".to_owned();
    }
    format!("{root}{}", parts.join("/"))
}

/// `PurePosixPath(path).name`: the last part, or empty.
fn path_name(path: &str) -> &str {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return "";
    }
    trimmed.rsplit('/').next().unwrap_or("")
}

/// The digest of a file so far, and its length.
fn digest_of(path: &std::path::Path) -> std::io::Result<(Sha256, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut len = 0;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok((digest, len));
        }
        digest.update(&buf[..n]);
        len += n as u64;
    }
}

fn file_sha256(path: &std::path::Path) -> std::io::Result<String> {
    Ok(hex::encode(digest_of(path)?.0.finalize()))
}

/// The run's parameters, read from the config as the reference reads them (before anything else).
struct Params {
    compute_type: String,
    threads: i64,
    beam_size: i64,
    vad: bool,
}

fn cancelled(version: &str) -> RunSummary {
    RunSummary {
        message: "cancelled".to_owned(),
        results: 0,
        evidence: 0,
        tool_version: Some(version.to_owned()),
    }
}

/// Python's `min(1.0, share)`: the first unless the second is smaller (NaN isn't).
fn at_most_one(share: f64) -> f64 {
    if share < 1.0 { share } else { 1.0 }
}

/// Python's truth value of a float.
fn truthy(f: f64) -> bool {
    f != 0.0
}

/// The adapter. The engine's version and the model's digest are kept per adapter value, as the
/// reference keeps them per worker process (the catalogue holds one adapter per process).
#[derive(Debug, Clone)]
pub struct MediaTranscribe {
    engine: String,
    version: Arc<OnceCell<String>>,
    model_sha256: Arc<Mutex<HashMap<String, String>>>,
    models: &'static [LanguageModel],
}

impl Default for MediaTranscribe {
    fn default() -> Self {
        Self {
            engine: ENGINE.to_owned(),
            version: Arc::default(),
            model_sha256: Arc::default(),
            models: MODELS,
        }
    }
}

impl MediaTranscribe {
    /// The same adapter starting another transcription program (a test's stand-in engine).
    #[must_use]
    pub fn with_engine(mut self, engine: impl Into<String>) -> Self {
        self.engine = engine.into();
        self
    }

    /// The same adapter knowing other language models (a test's small ones).
    #[must_use]
    pub fn with_models(mut self, models: &'static [LanguageModel]) -> Self {
        self.models = models;
        self
    }

    /// The recording, checked to be one.
    async fn media(&self, ctx: &dyn RunContext, sha256: &str) -> Result<EvidenceFile, AdapterError> {
        let short = &sha256[..12];
        let Some(media) = ctx.read_evidence(sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        let mime = &media.reference.mime;
        if !(mime.starts_with("audio/") || mime.starts_with("video/")) {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… is {mime}, not audio or video"
            )));
        }
        Ok(media)
    }

    /// The model directory, `models_dir`/`model`; `SourceUnavailable` without its `model.bin`.
    pub fn model_dir(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        let path = py_path_join(&py_str(config(ctx, "models_dir")?), &py_str(config(ctx, "model")?));
        if !std::path::Path::new(&py_path_join(&path, "model.bin")).is_file() {
            return Err(AdapterError::source_unavailable(format!(
                "no Whisper model at {path}; it is baked into the image, or set \
                 HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODELS_DIR (10-runbook)"
            )));
        }
        Ok(path)
    }

    /// SHA-256 of the model weights, for the transcript's transform (NFR-012); kept per model
    /// directory.
    pub async fn model_sha256(&self, model_dir: &str) -> Result<String, AdapterError> {
        if let Some(sha) = self.model_sha256.lock().map_err(|_| crash("poisoned"))?.get(model_dir) {
            return Ok(sha.clone());
        }
        let weights = PathBuf::from(py_path_join(model_dir, "model.bin"));
        let sha = tokio::task::spawn_blocking(move || file_sha256(&weights))
            .await
            .map_err(|e| crash(format!("model digest: {e}")))?
            .map_err(|e| crash(format!("OSError: {e}")))?;
        self.model_sha256.lock().map_err(|_| crash("poisoned"))?.insert(model_dir.to_owned(), sha.clone());
        Ok(sha)
    }

    /// e.g. `faster-whisper 1.2.1 (ctranslate2 4.8.2)` (NFR-012), asked once.
    pub async fn tool_version(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        self.version
            .get_or_try_init(|| async {
                let scratch = ctx.scratch_dir()?;
                let env = tool_env(ctx.egress(), &scratch.to_string_lossy(), &BTreeMap::new());
                tool_kit::tool_version(&[self.engine.clone(), "--version".to_owned()], &env, VERSION_TIMEOUT)
                    .await
            })
            .await
            .cloned()
    }

    fn empty(input: &TranscribeInput, model: &str, duration: Option<f64>) -> Transcript {
        Transcript {
            media_sha256: input.media_sha256.clone(),
            transcript_sha256: None,
            task: input.task,
            language: None,
            language_probability: None,
            duration_s: duration,
            model: model.to_owned(),
            text: String::new(),
            segments: Vec::new(),
            own_model: None,
            likely_languages: Vec::new(),
            language_models: Vec::new(),
        }
    }

    /// The run. Its progress starts at `from`, which is what a download before it took.
    #[allow(clippy::too_many_lines)] // the reference's run, step by step
    async fn transcribe(
        &self,
        ctx: &dyn RunContext,
        input: TranscribeInput,
        from: f64,
    ) -> Result<RunSummary, AdapterError> {
        let pct = |own: f64| if from > 0.0 { from + own * (100.0 - from) / 100.0 } else { own };
        let model_name = py_str(config(ctx, "model")?);
        let params = Params {
            compute_type: py_str(config(ctx, "compute_type")?),
            threads: py_int(config(ctx, "threads")?)?,
            beam_size: py_int(config(ctx, "beam_size")?)?,
            vad: flag(config(ctx, "vad")?),
        };
        let short = &input.media_sha256[..12];
        let media = self.media(ctx, &input.media_sha256).await?;
        let model_dir = self.model_dir(ctx)?;
        let version = self.tool_version(ctx).await?;
        let model_sha = self.model_sha256(&model_dir).await?;
        if ctx.cancelled().is_set() {
            return Ok(cancelled(&version));
        }

        let scratch = ctx.scratch_dir()?;
        let home = scratch.to_string_lossy().into_owned();
        let options = ToolOptions { env: tool_env(ctx.egress(), &home, &BTreeMap::new()), cwd: None };
        let media_path = media.path.to_string_lossy().into_owned();

        let mut probe_lines: Vec<String> = Vec::new();
        let probe_args = probe_argv(&py_str(config(ctx, "ffprobe_bin")?), &media_path);
        let probe = tool_kit::run_tool_lines(ctx, &probe_args, &options, |line| {
            probe_lines.push(line);
            async { Ok(()) }
        })
        .await?;
        if probe.cancelled {
            return Ok(cancelled(&version));
        }
        if probe.returncode != 0 {
            return Err(AdapterError::invalid_input(format!(
                "ffprobe can't read this file: {}",
                strip_tail(&probe.stderr_tail, 200)
            )));
        }
        let info = match parse_probe(&probe_lines.join("\n")) {
            Ok(info) => info,
            Err(ProbeError::Value(_)) => return Err(AdapterError::parse_error("unexpected ffprobe output")),
            Err(ProbeError::Crash(c)) => return Err(c.into()),
        };
        if !info.has_audio {
            emit_result(ctx, &Self::empty(&input, &model_name, info.duration_s)).await?;
            return Ok(RunSummary {
                message: "no audio track".to_owned(),
                results: 1,
                evidence: 0,
                tool_version: Some(version),
            });
        }
        let duration = info.duration_s;

        ctx.progress(pct(2.0), "Decoding the audio").await?;
        let wav = scratch.join("audio.wav");
        let decode_args =
            decode_argv(&py_str(config(ctx, "ffmpeg_bin")?), &media_path, &wav.to_string_lossy());
        let decoded = tool_kit::run_tool_lines(ctx, &decode_args, &options, |line| {
            let step = match out_time_s(&line) {
                Err(c) => Some(Err(AdapterError::from(c))),
                Ok(Some(done)) => match duration {
                    Some(total) if truthy(total) => Some(Ok(2.0 + 8.0 * at_most_one(done / total))),
                    _ => None,
                },
                Ok(None) => None,
            };
            async move {
                match step {
                    Some(Ok(done)) => ctx.progress(pct(done), "Decoding the audio").await,
                    Some(Err(e)) => Err(e),
                    None => Ok(()),
                }
            }
        })
        .await?;
        if decoded.cancelled {
            return Ok(cancelled(&version));
        }
        if decoded.returncode != 0 || !wav.exists() {
            return Err(AdapterError::invalid_input(format!(
                "ffmpeg can't decode the audio: {}",
                strip_tail(&decoded.stderr_tail, 300)
            )));
        }

        ctx.progress(pct(10.0), &format!("Transcribing with Whisper {model_name}")).await?;
        let mut segments: Vec<Segment> = Vec::new();
        let mut detected: Option<Info> = None;
        let mut failure: Option<EngineError> = None;
        let wav_abs = std::fs::canonicalize(&wav).map_err(|e| crash(format!("OSError: {e}")))?;
        // Without a store nothing is on this machine, and the operator is offered the download.
        let store = ctx.shared_cache_dir(STORE).ok();
        let own_models = if input.task == Task::Transcribe { self.models } else { &[] };
        let own_dir = |m: &LanguageModel| {
            let store = store.as_deref().filter(|s| m.installed(s))?;
            Some(m.dir(store).to_string_lossy().into_owned())
        };
        let engine_args = engine_argv(
            &self.engine,
            &model_dir,
            &wav_abs.to_string_lossy(),
            &EngineOptions {
                language: input.language.as_deref(),
                task: input.task.as_str(),
                compute_type: &params.compute_type,
                threads: params.threads,
                beam_size: params.beam_size,
                vad: params.vad,
                own_models: own_models.iter().map(|m| (m.language, own_dir(m))).collect(),
            },
        );
        let extra = BTreeMap::from([
            ("HF_HUB_OFFLINE".to_owned(), "1".to_owned()),
            ("HF_HUB_DISABLE_TELEMETRY".to_owned(), "1".to_owned()),
            ("OMP_NUM_THREADS".to_owned(), params.threads.to_string()),
        ]);
        let engine_options =
            ToolOptions { env: tool_env(ctx.egress(), &home, &extra), cwd: Some(scratch.clone()) };
        let result = tool_kit::run_tool_lines(ctx, &engine_args, &engine_options, |line| {
            let step: Option<Result<(f64, String), AdapterError>> = match parse_line(&line) {
                Err(LineError::Engine(e)) => {
                    failure = Some(e);
                    None
                }
                Err(LineError::Skipped(_)) | Ok(Line::Nothing) => None,
                Err(LineError::Crash(c)) => Some(Err(c.into())),
                Ok(Line::Info(item)) => {
                    let msg = format!("Transcribing ({})", item.language);
                    detected = Some(item);
                    Some(Ok((12.0, msg)))
                }
                Ok(Line::Segment(item)) => {
                    let end = item.end_s;
                    segments.push(item);
                    let total = detected.as_ref().map(|d| d.duration_s).filter(|d| truthy(*d)).or(duration);
                    match total {
                        Some(total) if truthy(total) => Some(
                            clock(end)
                                .map(|shown| {
                                    (12.0 + 83.0 * at_most_one(end / total), format!("Transcribed {shown}"))
                                })
                                .map_err(AdapterError::from),
                        ),
                        _ => None,
                    }
                }
            };
            async move {
                match step {
                    Some(Ok((done, msg))) => ctx.progress(pct(done), &msg).await,
                    Some(Err(e)) => Err(e),
                    None => Ok(()),
                }
            }
        })
        .await?;
        if result.cancelled {
            return Ok(cancelled(&version));
        }
        if let Some(failure) = failure {
            return Err(if failure.kind == "language" {
                AdapterError::invalid_input(failure.message)
            } else {
                AdapterError::parse_error(failure.message)
            });
        }
        let detected = match detected {
            Some(d) if result.returncode == 0 => d,
            _ => {
                return Err(AdapterError::parse_error(format!(
                    "Whisper failed: {}",
                    strip_tail(&result.stderr_tail, 300)
                )));
            }
        };

        let language = input.language.clone().unwrap_or_else(|| detected.language.clone());
        let language_probability =
            if input.language.is_some() { None } else { Some(detected.language_probability) };
        let own_model = match detected.own_model.as_deref() {
            Some("used") => Some(OwnModel::Used),
            Some("missing") => Some(OwnModel::Missing),
            _ => None,
        };
        let own = own_models.iter().find(|m| own_model.is_some() && m.language == language);
        let used = own.filter(|_| own_model == Some(OwnModel::Used));
        let model_name = used.map_or(model_name, |m| m.name().to_owned());
        let mut transcript_sha256 = None;
        if !segments.is_empty() {
            ctx.progress(pct(96.0), "Keeping the transcript as evidence").await?;
            let vtt = to_vtt(&segments)?;
            let mut params_json = Map::new();
            params_json.insert("compute_type".into(), json!(params.compute_type));
            params_json.insert("threads".into(), json!(params.threads));
            params_json.insert("beam_size".into(), json!(if used.is_some() { 1 } else { params.beam_size }));
            params_json.insert("vad".into(), json!(params.vad));
            params_json.insert("task".into(), json!(input.task.as_str()));
            params_json.insert("language".into(), json!(input.language));
            let mut transform = Map::new();
            transform.insert("op".into(), json!("transcribe"));
            transform.insert("tool".into(), json!("faster-whisper"));
            transform.insert("tool_version".into(), json!(version));
            transform.insert("model".into(), json!(model_name));
            transform.insert("model_sha256".into(), json!(used.map_or(model_sha.as_str(), |m| m.sha256())));
            if let Some(m) = used {
                transform.insert(
                    "model_source".into(),
                    json!(format!("huggingface.co/{}@{}", m.repo, m.revision)),
                );
            }
            transform.insert("params".into(), Value::Object(params_json));
            transform.insert("language".into(), json!(language));
            transform.insert("language_probability".into(), json!(language_probability));
            let english = if input.task == Task::Translate { "en." } else { "" };
            let options = CaptureOptions {
                mime: Some("text/vtt".to_owned()),
                derived_from: Some(input.media_sha256.clone()),
                original_name: Some(format!("{short}.{english}vtt")),
                transform: Some(transform),
                ..CaptureOptions::default()
            };
            let reference = ctx.capture(CaptureData::Bytes(vtt.into_bytes()), options).await?;
            transcript_sha256 = Some(reference.sha256.to_string());
        }
        let found = if let Some(m) = own.filter(|_| own_model == Some(OwnModel::Missing)) {
            format!(
                "the speech seems to be {}, which needs its own speech model ({})",
                m.title,
                models::size(m.bytes())
            )
        } else if segments.is_empty() {
            "no speech found".to_owned()
        } else {
            format!("{} segments of speech ({language})", segments.len())
        };
        let unsure = language_probability.is_some_and(|p| p < SURE) && !own_models.is_empty();
        let likely_languages = if unsure {
            let likely = detected.candidates.iter();
            likely.map(|(l, p)| Likely { language: l.clone(), probability: *p }).collect()
        } else {
            Vec::new()
        };
        let choice = own_model == Some(OwnModel::Missing) || !likely_languages.is_empty();
        let language_models = if choice { models::offers(own_models, store.as_deref()) } else { Vec::new() };
        let evidence = i64::from(transcript_sha256.is_some());
        let transcript = Transcript {
            media_sha256: input.media_sha256.clone(),
            transcript_sha256,
            task: input.task,
            language: Some(language),
            language_probability,
            duration_s: if truthy(detected.duration_s) { Some(detected.duration_s) } else { duration },
            model: model_name,
            text: text_of(&segments),
            segments,
            own_model,
            likely_languages,
            language_models,
        };
        emit_result(ctx, &transcript).await?;
        ctx.progress(pct(100.0), "Done").await?;
        Ok(RunSummary { message: found, results: 1, evidence, tool_version: Some(version) })
    }
}

#[async_trait]
impl Adapter for MediaTranscribe {
    type Input = TranscribeInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: TranscribeInput) -> Result<RunSummary, AdapterError> {
        self.transcribe(ctx, input, 0.0).await
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        let checked = async {
            let version = self.tool_version(ctx).await?;
            let model = self.model_dir(ctx)?;
            Ok::<_, AdapterError>(format!("{version}, model {}", path_name(&model)))
        };
        match checked.await {
            Ok(detail) => Health { ok: true, detail: Some(detail) },
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "media_transcribe");
    }

    #[test]
    fn paths_join_as_purepath() {
        assert_eq!(py_path_join("/models/whisper", "small"), "/models/whisper/small");
        assert_eq!(py_path_join("/models/", "/abs/m"), "/abs/m");
        assert_eq!(py_path_join("", ""), ".");
        assert_eq!(py_path_join("a/./b//", "./c/"), "a/b/c");
        assert_eq!(py_path_join("//net", "x"), "//net/x");
        assert_eq!(py_path_join("///net", "x"), "/net/x");
        assert_eq!(py_path_join("a", ".."), "a/..");
        assert_eq!(path_name("/models/small"), "small");
        assert_eq!(path_name("/"), "");
    }

    #[test]
    fn python_conversions() {
        assert!(flag(&json!(" YES ")));
        assert!(!flag(&json!("false")));
        assert!(!flag(&json!(0.0)));
        assert!(flag(&json!([0])));
        assert_eq!(py_int(&json!(-2.7)).unwrap(), -2);
        assert_eq!(py_int(&json!(" 1_0 ")).unwrap(), 10);
        assert_eq!(py_str(&json!(2.0)), "2.0");
        assert_eq!(py_str(&json!(["a", 1])), "['a', 1]");
        assert_eq!(strip_tail("  abcdé \n", 3), "cdé");
    }
}
