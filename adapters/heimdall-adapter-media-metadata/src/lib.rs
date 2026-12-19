//! `media_metadata` (M1.3, MV-007, EVD-008, card A7): every metadata tag of an image or video in
//! the case. Port of `backend/heimdall/adapters/media_metadata/`.
//!
//! ExifTool reads the file (`-j -G1 -a -n`), and for a video ffprobe adds the container and stream
//! details, both through the SDK's tool kit with the run's tool environment. Each tool's JSON is
//! kept as derived evidence of the media item (`transform` = tool, version, arguments), and one
//! `MediaMetadata` result carries all tags plus the highlights: GPS, device, software, and
//! created/modified timestamps with where their time zone came from.

pub mod parse;
pub mod pyops;

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::tool_kit::{ToolOptions, run_tool_lines, tool_version};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, Health, InputError, RunContext, RunSummary,
    emit_result, pystr, tool_env,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use parse::{
    Device, Dimensions, Gps, Highlights, Role, Timestamp, Zone, clean_exiftool, clean_ffprobe, dimensions,
    exiftool_argv, ffprobe_argv, highlights, parse_datetime, parse_iso6709,
};
pub use pyops::{Json, PyError};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_metadata's adapter.toml is valid")
});

/// Bytes of tool JSON accepted; far above any real file's metadata.
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// `tool_version`'s default wait.
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const PATTERN: &str = "^[0-9a-f]{64}$";

/// What the catalogue holds.
pub fn adapter() -> MediaMetadataAdapter {
    MediaMetadataAdapter
}

/// The job input (`MetadataInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataInput {
    /// An image or video in this case: 64 lowercase hex digits.
    pub media_sha256: String,
}

impl AdapterInput for MetadataInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of MetadataInput",
            )]);
        };
        let field = "media_sha256";
        match object.get(field) {
            None => Err(vec![InputError::at(field, "Field required")]),
            Some(Value::String(s))
                if s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
            {
                Ok(Self { media_sha256: s.clone() })
            }
            Some(Value::String(_)) => {
                Err(vec![InputError::at(field, format!("String should match pattern '{PATTERN}'"))])
            }
            Some(_) => Err(vec![InputError::at(field, "Input should be a valid string")]),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"media_sha256": self.media_sha256}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "media_sha256": {
                    "description": "An image or video in this case",
                    "pattern": PATTERN,
                    "title": "Image or video",
                    "type": "string",
                },
            },
            "required": ["media_sha256"],
            "title": "MetadataInput",
            "type": "object",
        })
    }
}

/// The result (`MediaMetadata`), as `model_dump(mode="json")` writes it. Non-finite floats are
/// written as null (see the README).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MediaMetadata {
    pub media_sha256: String,
    /// `image` or `video`.
    pub kind: String,
    pub mime: String,
    pub gps: Option<Gps>,
    pub device: Option<Device>,
    pub software: Vec<String>,
    pub created: Option<Timestamp>,
    pub modified: Option<Timestamp>,
    pub timestamps: Vec<Timestamp>,
    pub width: Option<Value>,
    pub height: Option<Value>,
    pub duration_s: Option<f64>,
    pub codecs: Vec<String>,
    pub warnings: Vec<String>,
    /// ExifTool, `Group:Tag` to value.
    pub tags: Value,
    /// Format and streams (videos).
    pub ffprobe: Option<Value>,
    /// Tool to the sha256 of its JSON output, kept as derived evidence.
    pub evidence: BTreeMap<String, String>,
}

/// Tool versions, per tool and binary, kept for the worker's life (NFR-012).
static VERSIONS: LazyLock<Mutex<HashMap<(Tool, String), String>>> = LazyLock::new(Mutex::default);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tool {
    ExifTool,
    Ffprobe,
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaMetadataAdapter;

/// An exception the reference doesn't catch ends the run as `InternalError`; the runner records a
/// panic as one, with this message.
fn crash(error: &PyError) -> ! {
    panic!("{error}")
}

fn config_str(ctx: &dyn RunContext, key: &str) -> String {
    match ctx.config().get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn join(versions: &[(&str, String)]) -> String {
    versions.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(", ")
}

/// The first 12 characters of a digest, for messages.
fn short(sha: &str) -> &str {
    pystr::prefix(sha, 12)
}

impl MediaMetadataAdapter {
    fn env(ctx: &dyn RunContext) -> Result<BTreeMap<String, String>, AdapterError> {
        let home = ctx.scratch_dir()?;
        Ok(tool_env(ctx.egress(), &home.to_string_lossy(), &BTreeMap::new()))
    }

    /// `ExifTool 12.76` / `ffprobe 5.1.6-0+deb12u1`.
    async fn version(ctx: &dyn RunContext, tool: Tool) -> Result<String, AdapterError> {
        let bin = config_str(ctx, if tool == Tool::ExifTool { "exiftool_bin" } else { "ffprobe_bin" });
        let key = (tool, bin.clone());
        if let Some(v) = VERSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
            return Ok(v.clone());
        }
        let env = Self::env(ctx)?;
        let version = match tool {
            Tool::ExifTool => {
                let line = tool_version(&[bin, "-ver".to_owned()], &env, VERSION_TIMEOUT).await?;
                format!("ExifTool {}", pystr::strip(&line))
            }
            Tool::Ffprobe => {
                let line = tool_version(&[bin, "-version".to_owned()], &env, VERSION_TIMEOUT).await?;
                let parts: Vec<&str> = line.split(pystr::is_space).filter(|p| !p.is_empty()).collect();
                if parts.len() > 2 { format!("ffprobe {}", parts[2]) } else { line }
            }
        };
        VERSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, version.clone());
        Ok(version)
    }

    /// The tool's whole stdout parsed as JSON, or None when the run was cancelled.
    async fn json(
        ctx: &dyn RunContext,
        argv: &[String],
        env: &BTreeMap<String, String>,
        name: &str,
    ) -> Result<Option<Json>, AdapterError> {
        let lines = Mutex::new(Vec::<String>::new());
        let size = Mutex::new(0usize);
        let options = ToolOptions { env: env.clone(), cwd: None };
        let result = run_tool_lines(ctx, argv, &options, |line| {
            let mut total = size.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *total += pystr::len(&line) + 1;
            if *total <= MAX_OUTPUT {
                lines.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(line);
            }
            async { Ok(()) }
        })
        .await?;
        if result.cancelled {
            return Ok(None);
        }
        if size.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) > MAX_OUTPUT {
            return Err(AdapterError::parse_error(format!(
                "{name} printed more than {} MiB",
                MAX_OUTPUT >> 20
            )));
        }
        let text = lines.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner).join("\n");
        match pyops::loads(&text) {
            // The reference returns None for a cancelled run, so a tool that prints `null` reads as
            // cancelled too (ported as it is; see the README).
            Ok(Json::Null) => Ok(None),
            // ExifTool exits 1 with valid JSON (an "Error" tag) for files it can't parse fully.
            Ok(doc) => Ok(Some(doc)),
            // `except ValueError`: a `RecursionError` is not caught.
            Err(e) if !e.is_value_error() => crash(&PyError::new(e.exception(), e.to_string())),
            Err(_) if result.returncode != 0 => {
                let tail = pystr::strip(&result.stderr_tail);
                let n = pystr::len(tail);
                let last: String = tail.chars().skip(n.saturating_sub(200)).collect();
                Err(AdapterError::invalid_input(format!("{name} can't read this file: {last}")))
            }
            Err(_) => Err(AdapterError::parse_error(format!("unexpected {name} output"))),
        }
    }
}

#[async_trait]
impl Adapter for MediaMetadataAdapter {
    type Input = MetadataInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: MetadataInput) -> Result<RunSummary, AdapterError> {
        let sha = &input.media_sha256;
        let Some(media) = ctx.read_evidence(sha).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {}… in this case", short(sha))));
        };
        let mime = media.reference.mime.clone();
        if !mime.starts_with("image/") && !mime.starts_with("video/") {
            return Err(AdapterError::invalid_input(format!(
                "evidence {}… is {mime}, not an image or video",
                short(sha)
            )));
        }
        let kind = if mime.starts_with("video/") { "video" } else { "image" };
        let env = Self::env(ctx)?;
        let path = media.path.to_string_lossy().into_owned();
        let mut versions: Vec<(&str, String)> = Vec::new();
        let cancelled = |versions: &[(&str, String)]| RunSummary {
            message: "cancelled".to_owned(),
            results: 0,
            evidence: 0,
            tool_version: Some(join(versions)),
        };

        ctx.progress(5.0, "Reading tags with ExifTool").await?;
        versions.push(("exiftool", Self::version(ctx, Tool::ExifTool).await?));
        let argv = exiftool_argv(&config_str(ctx, "exiftool_bin"), &path);
        let Some(raw) = Self::json(ctx, &argv, &env, "ExifTool").await? else {
            return Ok(cancelled(&versions));
        };
        let tags = clean_exiftool(&raw).map_err(AdapterError::parse_error)?;
        let mut outputs = vec![("exiftool", Json::Dict(tags.clone()), exiftool_argv("exiftool", "<file>"))];

        let mut probe: Option<Json> = None;
        if kind == "video" {
            ctx.progress(40.0, "Reading streams with ffprobe").await?;
            versions.push(("ffprobe", Self::version(ctx, Tool::Ffprobe).await?));
            let argv = ffprobe_argv(&config_str(ctx, "ffprobe_bin"), &path);
            let Some(raw) = Self::json(ctx, &argv, &env, "ffprobe").await? else {
                return Ok(cancelled(&versions));
            };
            let doc = Json::Dict(clean_ffprobe(&raw).map_err(AdapterError::parse_error)?);
            outputs.push(("ffprobe", doc.clone(), ffprobe_argv("ffprobe", "<file>")));
            probe = Some(doc);
        }

        ctx.progress(70.0, "Keeping the tool output as evidence").await?;
        let mut evidence = BTreeMap::new();
        for (tool, doc, argv) in outputs {
            // `json.dumps(...).encode()` of a string holding a lone surrogate.
            if doc.has_lone_surrogate() {
                crash(&PyError::new(
                    "UnicodeEncodeError",
                    "'utf-8' codec can't encode character: surrogates not allowed",
                ));
            }
            let version =
                versions.iter().find(|(t, _)| *t == tool).map(|(_, v)| v.clone()).unwrap_or_default();
            let mut transform = Map::new();
            transform.insert("op".into(), json!("metadata"));
            transform.insert("tool".into(), json!(tool));
            transform.insert("tool_version".into(), json!(version));
            transform.insert("args".into(), json!(argv[1..]));
            let options = CaptureOptions {
                mime: Some("application/json".to_owned()),
                derived_from: Some(sha.clone()),
                original_name: Some(format!("{}.{tool}.json", short(sha))),
                transform: Some(transform),
                ..CaptureOptions::default()
            };
            let reference = ctx.capture(pyops::dumps_indent(&doc).into_bytes().into(), options).await?;
            evidence.insert(tool.to_owned(), reference.sha256.to_string());
        }

        let found = highlights(&tags, probe.as_ref()).unwrap_or_else(|e| crash(&e));
        let dims = dimensions(&tags, probe.as_ref()).unwrap_or_else(|e| crash(&e));
        let result = MediaMetadata {
            media_sha256: sha.clone(),
            kind: kind.to_owned(),
            mime,
            gps: found.gps.clone(),
            device: found.device.clone(),
            software: found.software.clone(),
            created: found.created.clone(),
            modified: found.modified.clone(),
            timestamps: found.timestamps.clone(),
            width: dims.width,
            height: dims.height,
            duration_s: dims.duration_s,
            codecs: dims.codecs,
            warnings: found.warnings.clone(),
            tags: pyops::to_value(&Json::Dict(tags.clone())),
            ffprobe: probe.as_ref().map(pyops::to_value),
            evidence: evidence.clone(),
        };
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, "Done").await?;
        let mut notes = vec![format!("{} tags", tags.len())];
        if found.gps.is_some() {
            notes.push("GPS".to_owned());
        }
        if let Some(created) = &found.created {
            notes.push(format!("created {}", created.iso.as_deref().unwrap_or("None")));
        }
        Ok(RunSummary {
            message: notes.join(", "),
            results: 1,
            evidence: i64::try_from(evidence.len()).unwrap_or(i64::MAX),
            tool_version: Some(join(&versions)),
        })
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        let mut versions = Vec::new();
        for tool in [Tool::ExifTool, Tool::Ffprobe] {
            match Self::version(ctx, tool).await {
                Ok(v) => versions.push(v),
                Err(e) => return Health { ok: false, detail: Some(e.message) },
            }
        }
        Health { ok: true, detail: Some(versions.join(", ")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "media_metadata");
    }
}
