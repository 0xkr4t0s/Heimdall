//! `media_c2pa` (card W1.5, MV-017, EVD-008): the C2PA Content Credentials of an image or video in
//! the case. New in Rust: the Python reference has no such adapter.
//!
//! `heimdall-c2pa` (`tools/c2pa/`) reads and checks the manifest offline, through the SDK's tool kit.
//! Its report is kept as derived evidence of the media item, and one `ContentCredentials` result says
//! who signed, what they claim was done, whether the checks hold, and what that does and doesn't
//! prove. A file without a manifest gives a result too, which says that this proves nothing.

pub mod parse;

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};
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

pub use parse::{Action, Ingredient, Manifest, Problem, Reading, ReportError, Signer, Status};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_c2pa's adapter.toml is valid")
});

/// Bytes of report accepted; the reader itself refuses manifests that unpack to more than 32 MB.
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const PATTERN: &str = "^[0-9a-f]{64}$";

/// What the catalogue holds.
pub fn adapter() -> MediaC2paAdapter {
    MediaC2paAdapter
}

/// The job input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct C2paInput {
    /// An image or video in this case: 64 lowercase hex digits.
    pub media_sha256: String,
}

impl AdapterInput for C2paInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let field = "media_sha256";
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]);
        };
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
            "title": "C2paInput",
            "type": "object",
        })
    }
}

/// The result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentCredentials {
    pub media_sha256: String,
    /// `image` or `video`.
    pub kind: String,
    pub mime: String,
    pub status: Status,
    /// What the status does and does not tell, in plain words.
    pub meaning: String,
    /// Where the manifest is said to be, when it isn't in the file.
    pub remote_url: Option<String>,
    /// The file's own manifest first, then those of the files it was made from.
    pub manifests: Vec<Manifest>,
    /// The checks that failed.
    pub problems: Vec<Problem>,
    /// A manifest says AI made some or all of the picture.
    pub ai_claimed: bool,
    /// The tool, its C2PA library and the date of its trust list.
    pub tool: String,
    /// The sha256 of the whole report, kept as derived evidence; none without a manifest.
    pub evidence: Option<String>,
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaC2paAdapter;

fn config_str(ctx: &dyn RunContext, key: &str) -> String {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The first 12 characters of a digest, for messages.
fn short(sha: &str) -> &str {
    pystr::prefix(sha, 12)
}

/// The tool's arguments after its name. In a transform the paths are left out.
fn arguments(trust_file: &str, mime: &str, path: &str) -> Vec<String> {
    let mut args = Vec::new();
    if !trust_file.is_empty() {
        args.extend(["--trust".to_owned(), trust_file.to_owned()]);
    }
    args.extend(["--mime".to_owned(), mime.to_owned(), path.to_owned()]);
    args
}

fn message(reading: &Reading) -> String {
    let who = reading
        .manifests
        .first()
        .and_then(|m| m.signer.as_ref())
        .and_then(|s| s.name.as_deref().or(s.organization.as_deref()))
        .unwrap_or("an unnamed signer");
    let mut text = match reading.status {
        Status::None => "no Content Credentials (proves nothing)".to_owned(),
        Status::Remote => "Content Credentials kept elsewhere, not fetched".to_owned(),
        Status::Unreadable => "Content Credentials could not be read (proves nothing)".to_owned(),
        Status::Invalid => format!("Content Credentials of {who} failed their checks"),
        Status::Valid => format!("signed by {who}, who is not on the trust list"),
        Status::Trusted => format!("signed by {who}, who is on the trust list"),
    };
    if reading.broken_ingredient {
        text.push_str(", made from a file that failed its checks");
    }
    if reading.ai_claimed {
        text.push_str(", AI use declared");
    }
    text
}

impl MediaC2paAdapter {
    fn env(ctx: &dyn RunContext) -> Result<BTreeMap<String, String>, AdapterError> {
        let home = ctx.scratch_dir()?;
        Ok(tool_env(ctx.egress(), &home.to_string_lossy(), &BTreeMap::new()))
    }

    /// `heimdall-c2pa 1.0.0 (c2pa 0.92.9, trust list 2026-12-22)`.
    async fn version(ctx: &dyn RunContext) -> Result<String, AdapterError> {
        let argv = [config_str(ctx, "c2pa_bin"), "--version".to_owned()];
        tool_version(&argv, &Self::env(ctx)?, VERSION_TIMEOUT).await
    }

    /// The tool's report on the file, or None when the run was cancelled.
    async fn report(ctx: &dyn RunContext, argv: &[String]) -> Result<Option<Value>, AdapterError> {
        let output = Mutex::new(String::new());
        let options = ToolOptions { env: Self::env(ctx)?, cwd: None };
        let result = run_tool_lines(ctx, argv, &options, |line| {
            let mut text = output.lock().unwrap_or_else(PoisonError::into_inner);
            let fits = text.len() + line.len() < MAX_OUTPUT;
            if fits {
                text.push_str(&line);
                text.push('\n');
            }
            async move {
                if fits {
                    Ok(())
                } else {
                    let limit = MAX_OUTPUT >> 20;
                    Err(AdapterError::parse_error(format!("heimdall-c2pa printed more than {limit} MiB")))
                }
            }
        })
        .await?;
        if result.cancelled {
            return Ok(None);
        }
        // Whatever the file holds is an answer with exit 0; anything else is a wrong setup or a crash.
        if result.returncode != 0 {
            let tail = pystr::strip(&result.stderr_tail);
            let last: String = tail.chars().skip(pystr::len(tail).saturating_sub(200)).collect();
            let code = result.returncode;
            return Err(AdapterError::parse_error(format!("heimdall-c2pa failed (exit {code}): {last}")));
        }
        let text = output.into_inner().unwrap_or_else(PoisonError::into_inner);
        serde_json::from_str(&text).map(Some).map_err(|_| unexpected())
    }
}

fn unexpected() -> AdapterError {
    AdapterError::parse_error("unexpected heimdall-c2pa output")
}

#[async_trait]
impl Adapter for MediaC2paAdapter {
    type Input = C2paInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: C2paInput) -> Result<RunSummary, AdapterError> {
        let sha = &input.media_sha256;
        let Some(media) = ctx.read_evidence(sha).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {}… in this case", short(sha))));
        };
        let mime = media.reference.mime.clone();
        let kind = match mime.split('/').next() {
            Some(kind @ ("image" | "video")) => kind.to_owned(),
            _ => {
                let short = short(sha);
                return Err(AdapterError::invalid_input(format!(
                    "evidence {short}… is {mime}, not an image or video"
                )));
            }
        };

        ctx.progress(5.0, "Reading Content Credentials").await?;
        let version = Self::version(ctx).await?;
        let trust_file = config_str(ctx, "trust_file");
        let mut argv = vec![config_str(ctx, "c2pa_bin")];
        argv.extend(arguments(&trust_file, &mime, &media.path.to_string_lossy()));
        let Some(report) = Self::report(ctx, &argv).await? else {
            return Ok(RunSummary {
                message: "cancelled".to_owned(),
                results: 0,
                evidence: 0,
                tool_version: Some(version),
            });
        };
        let reading = parse::read(&report).map_err(|e| match e {
            ReportError::Unsupported => {
                AdapterError::invalid_input(format!("Content Credentials can't be read from {mime} files"))
            }
            ReportError::Malformed => unexpected(),
        })?;

        let mut evidence = None;
        if !reading.manifests.is_empty() {
            ctx.progress(70.0, "Keeping the report as evidence").await?;
            let named = if trust_file.is_empty() { "" } else { "<trust file>" };
            let mut transform = Map::new();
            transform.insert("op".into(), json!("content_credentials"));
            transform.insert("tool".into(), json!("heimdall-c2pa"));
            transform.insert("tool_version".into(), json!(version));
            transform.insert("args".into(), json!(arguments(named, &mime, "<file>")));
            let options = CaptureOptions {
                mime: Some("application/json".to_owned()),
                derived_from: Some(sha.clone()),
                original_name: Some(format!("{}.c2pa.json", short(sha))),
                transform: Some(transform),
                ..CaptureOptions::default()
            };
            let reference = ctx.capture(format!("{report:#}").into_bytes().into(), options).await?;
            evidence = Some(reference.sha256.to_string());
        }

        let summary = RunSummary {
            message: message(&reading),
            results: 1,
            evidence: i64::from(evidence.is_some()),
            tool_version: Some(version.clone()),
        };
        let result = ContentCredentials {
            media_sha256: sha.clone(),
            kind,
            mime,
            status: reading.status,
            meaning: reading.meaning,
            remote_url: reading.remote_url,
            manifests: reading.manifests,
            problems: reading.problems,
            ai_claimed: reading.ai_claimed,
            tool: version,
            evidence,
        };
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, "Done").await?;
        Ok(summary)
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        match Self::version(ctx).await {
            Ok(version) => Health { ok: true, detail: Some(version) },
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}
