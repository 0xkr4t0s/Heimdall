//! `media_ingest` (M1.1, MV-008, card A10): bring a video or image into a case, ready for the media
//! pipeline. Port of `backend/heimdall/adapters/media_ingest/`.
//!
//! Two inputs:
//! - `url`: yt-dlp downloads the best available media with its platform metadata. Both the media
//!   file and yt-dlp's info JSON become evidence (05 §1, origin `download`). A URL no extractor
//!   supports is fetched once as a direct image link through `ctx.http`.
//! - `evidence_sha256`: an uploaded file already in the case; it is checked and described, nothing
//!   is fetched.
//!
//! yt-dlp runs through the SDK's tool kit (04 §6) with a scrubbed environment and the run's egress
//! proxy, in its own process group, killed on cancellation.

pub mod parse;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, Health};
use heimdall_adapter_sdk::http::request_error_kind;
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, HttpError, InputError, RunContext,
    RunSummary, check_public_url, emit_result, pystr, tool_env,
};
use heimdall_core::canonical::{canonical_json, py_float_repr};
use heimdall_core::timeutil::{py_isoformat, utcnow};
use serde_json::{Map, Value, json};

use heimdall_adapter_sdk::pyjson;
pub use heimdall_adapter_sdk::pyjson::PyJson;
pub use parse::{
    Classified, Downloaded, INFO_SUFFIX, MEDIA_STEM, MediaItem, PROGRESS_TEMPLATE, classify_error,
    item_from_info, media_kind, no_file_error, parse_progress, pick_media_file, redact, scrub_info,
};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_ingest's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaIngest {
    MediaIngest::default()
}

/// The command when `ytdlp_bin` is empty: the pinned yt-dlp of the tools image (`tools/py/yt-dlp`),
/// linked into `/usr/local/bin`.
pub const YTDLP: &str = "yt-dlp";

/// Headers of a direct download kept in its descriptor, in this order.
const DIRECT_HEADERS: [&str; 6] =
    ["content-type", "content-length", "last-modified", "etag", "date", "server"];

const MB: i128 = 1024 * 1024;

// ---------- the input ----------

/// pydantic's `HttpUrl` limit, counted in bytes of the input.
pub const URL_MAX_LENGTH: usize = 2083;

/// The job input (`IngestInput`): exactly one of the two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestInput {
    /// As pydantic's `HttpUrl` writes it (`str(url)`).
    pub url: Option<String>,
    /// An evidence item of the case.
    pub evidence_sha256: Option<String>,
}

impl IngestInput {
    pub fn url(url: &str) -> Self {
        Self { url: Some(url.to_owned()), evidence_sha256: None }
    }

    pub fn evidence(sha256: &str) -> Self {
        Self { url: None, evidence_sha256: Some(sha256.to_owned()) }
    }
}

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

fn read_sha256(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    // pydantic-core's regex: `$` is the end of the text, not before a final newline.
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        Ok(text.clone())
    } else {
        Err("String should match pattern '^[0-9a-f]{64}$'".to_owned())
    }
}

impl AdapterInput for IngestInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of IngestInput",
            )]);
        };
        let mut errors = Vec::new();
        let mut field = |name: &str, read: fn(&Value) -> Result<String, String>| match object.get(name) {
            None | Some(Value::Null) => None,
            Some(v) => read(v).map_err(|msg| errors.push(InputError::at(name, msg))).ok(),
        };
        let url = field("url", http_url);
        let evidence_sha256 = field("evidence_sha256", read_sha256);
        if !errors.is_empty() {
            return Err(errors);
        }
        if url.is_none() == evidence_sha256.is_none() {
            return Err(vec![InputError::new(
                Vec::new(),
                "Value error, give exactly one of url or evidence_sha256",
            )]);
        }
        Ok(IngestInput { url, evidence_sha256 })
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({"url": self.url, "evidence_sha256": self.evidence_sha256}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "url": {
                    "anyOf": [
                        {"format": "uri", "maxLength": 2083, "minLength": 1, "type": "string"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "title": "Url",
                },
                "evidence_sha256": {
                    "anyOf": [{"pattern": "^[0-9a-f]{64}$", "type": "string"}, {"type": "null"}],
                    "default": null,
                    "title": "Evidence Sha256",
                },
            },
            "title": "IngestInput",
            "type": "object",
        })
    }
}

// ---------- config, read as the reference reads it ----------

/// `str(value)` of a config value.
fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            (_, _, Some(f)) => py_float_repr(f),
            _ => n.to_string(),
        },
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `int(value)` of a config value. Where Python raises, the run ends uncaught.
fn py_int(value: &Value) -> i128 {
    match value {
        Value::Bool(b) => i128::from(*b),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i128::from(i),
            (_, Some(u), _) => i128::from(u),
            (_, _, Some(f)) if f.is_finite() => f.trunc() as i128,
            _ => parse::uncaught("OverflowError", "cannot convert float infinity to integer"),
        },
        Value::String(s) => {
            let text = pystr::strip(s);
            let (negative, digits) = match text.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, text.strip_prefix('+').unwrap_or(text)),
            };
            let clean: String = digits.chars().filter(|c| *c != '_').collect();
            let ok = !clean.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__");
            match pystr::parse_digits(&clean).filter(|_| ok) {
                Some(v) => {
                    let v = i128::from(v);
                    if negative { -v } else { v }
                }
                None => parse::uncaught(
                    "ValueError",
                    &format!("invalid literal for int() with base 10: {}", pystr::repr(s)),
                ),
            }
        }
        Value::Null => parse::uncaught(
            "TypeError",
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'",
        ),
        _ => parse::uncaught(
            "TypeError",
            "int() argument must be a string, a bytes-like object or a real number",
        ),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn cfg<'a>(config: &'a Map<String, Value>, key: &str, default: &'a Value) -> &'a Value {
    config.get(key).unwrap_or(default)
}

/// `_ytdlp_cmd(config)`: `ytdlp_bin` when set, else the tools image's `yt-dlp`.
pub fn ytdlp_cmd(config: &Map<String, Value>) -> Vec<String> {
    match config.get("ytdlp_bin") {
        Some(custom) if truthy(custom) => vec![py_str(custom)],
        _ => vec![YTDLP.to_owned()],
    }
}

/// `shutil.which("ffmpeg") is not None`, on this process's `PATH`.
fn have_ffmpeg() -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".to_owned());
    path.split(':').any(|dir| {
        std::fs::metadata(Path::new(dir).join("ffmpeg"))
            .is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
    })
}

/// `_argv`: yt-dlp's command line for one download into `workdir`. `ffmpeg` says whether ffmpeg is
/// on the worker's `PATH` (merging formats needs it).
pub fn argv(
    config: &Map<String, Value>,
    proxy: Option<&str>,
    url: &str,
    workdir: &Path,
    ffmpeg: bool,
) -> (Vec<String>, bool) {
    let mut fmt = py_str(cfg(config, "format", &json!("bv*+ba/b")));
    let mut no_ffmpeg = false;
    if fmt.contains('+') && !ffmpeg {
        no_ffmpeg = true;
        fmt = "b".to_owned();
    }
    let mut out = ytdlp_cmd(config);
    out.extend(
        [
            "--ignore-config",
            "--no-playlist",
            "--no-cache-dir",
            "--no-mtime",
            "--color",
            "never",
            "--newline",
            "--progress",
            "--progress-template",
            PROGRESS_TEMPLATE,
            "--write-info-json",
            "--socket-timeout",
        ]
        .map(str::to_owned),
    );
    out.push(py_str(cfg(config, "socket_timeout_s", &json!(30))));
    out.push("--retries".to_owned());
    out.push(py_str(cfg(config, "retries", &json!(3))));
    out.push("--max-filesize".to_owned());
    out.push(format!("{}M", py_int(cfg(config, "max_filesize_mb", &json!(4096)))));
    out.push("--proxy".to_owned());
    // "" forces a direct connection, never an ambient proxy.
    out.push(proxy.unwrap_or("").to_owned());
    out.extend(["-f".to_owned(), fmt, "-P".to_owned(), workdir.to_string_lossy().into_owned()]);
    out.extend(["-o".to_owned(), format!("{MEDIA_STEM}.%(ext)s"), "--".to_owned(), url.to_owned()]);
    (out, no_ffmpeg)
}

/// `_env(ctx)`: the tool environment of the run's route, `HOME` in the scratch directory.
fn env(ctx: &dyn RunContext) -> Result<BTreeMap<String, String>, AdapterError> {
    let home = ctx.scratch_dir()?;
    Ok(tool_env(ctx.egress(), &home.to_string_lossy(), &BTreeMap::new()))
}

// ---------- the adapter ----------

/// The adapter. It keeps yt-dlp's version once it has asked (04 §3 rule 7: once per worker
/// process, as the catalogue holds one instance).
#[derive(Debug, Default)]
pub struct MediaIngest {
    version: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn capture_opts(mime: Option<&str>, source_url: &str, original_name: &str) -> CaptureOptions {
    CaptureOptions {
        mime: mime.map(str::to_owned),
        source_url: Some(source_url.to_owned()),
        origin: Some("download".to_owned()),
        original_name: Some(original_name.to_owned()),
        ..CaptureOptions::default()
    }
}

/// An I/O failure the reference doesn't catch (`OSError`): the run ends as an internal error.
fn os_error(what: &str, e: &std::io::Error) -> ! {
    parse::uncaught("OSError", &format!("{what}: {e}"))
}

impl MediaIngest {
    /// `tool_version`: `yt-dlp --version`, kept once it answered.
    pub async fn tool_version(&self, ctx: &dyn RunContext) -> Result<String, AdapterError> {
        if let Some(v) = lock(&self.version).clone() {
            return Ok(v);
        }
        let mut argv = ytdlp_cmd(ctx.config());
        argv.push("--version".to_owned());
        let version =
            tool_kit::tool_version(&argv, &env(ctx)?, Duration::from_secs(30)).await.map_err(|e| {
                if e.class == ErrorClass::Timeout {
                    AdapterError::timeout("yt-dlp --version did not answer")
                } else {
                    AdapterError::source_unavailable("yt-dlp is not installed or does not start")
                }
            })?;
        *lock(&self.version) = Some(version.clone());
        Ok(version)
    }

    async fn uploaded(&self, ctx: &dyn RunContext, sha256: &str) -> Result<RunSummary, AdapterError> {
        let Some(item) = ctx.read_evidence(sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {sha256} in this case")));
        };
        let mime = item.reference.mime.clone();
        let kind = match media_kind(&mime) {
            Some(k) if k != "audio" => k,
            _ => {
                return Err(AdapterError::invalid_input(format!("evidence is {mime}, not a video or image")));
            }
        };
        if !parse::ORIGINS.contains(&item.origin.as_str()) {
            // pydantic refuses the result model: a ValidationError the reference doesn't catch.
            parse::uncaught(
                "ValidationError",
                &format!("1 validation error for MediaItem\norigin: {}", item.origin),
            );
        }
        let result = MediaItem {
            media_sha256: item.reference.sha256.as_str().to_owned(),
            mime,
            size: item.reference.size,
            kind: kind.to_owned(),
            origin: item.origin.clone(),
            source_url: item.source_url.clone(),
            title: item.original_name.clone(),
            ..MediaItem::default()
        };
        emit_result(ctx, &result).await?;
        let message = format!("{kind} ready");
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary { message, results: 1, ..RunSummary::default() })
    }

    async fn download(&self, ctx: &dyn RunContext, url: &str) -> Result<RunSummary, Classified> {
        let version = self.tool_version(ctx).await.map_err(Classified::Error)?;
        let workdir = ctx.scratch_dir().map_err(Classified::Error)?.join("ytdlp");
        if let Err(e) = tokio::fs::create_dir_all(&workdir).await {
            os_error("mkdir", &e);
        }
        ctx.progress(1.0, "resolving media").await.map_err(Classified::Error)?;
        let proxy = ctx.egress().proxy.clone();
        let (argv, no_ffmpeg) = argv(ctx.config(), proxy.as_deref(), url, &workdir, have_ffmpeg());
        if no_ffmpeg {
            ctx.log().warning(
                "media_ingest.no_ffmpeg",
                &[("detail", json!("merging disabled; single-file formats only"))],
            );
        }
        let options = ToolOptions { env: env(ctx).map_err(Classified::Error)?, cwd: Some(workdir.clone()) };
        let mut tail: VecDeque<String> = VecDeque::new();
        let mut last_pct = -1.0_f64;
        let run = tool_kit::run_tool_lines(ctx, &argv, &options, |line| {
            let mut report = None;
            match parse_progress(&line) {
                None => {
                    if tail.len() == 50 {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
                // `elif progress[1]:` a total of 0 is falsy too.
                Some((done, Some(total))) if total != 0.0 => {
                    let pct = 2.0 + 88.0 * (done / total).min(1.0);
                    if pct - last_pct >= 2.0 {
                        last_pct = pct;
                        report =
                            Some((pct, format!("downloading {} of {}", parse::mb(done), parse::mb(total))));
                    }
                }
                Some(_) => {}
            }
            async move {
                if let Some((pct, msg)) = report {
                    ctx.progress(pct, &msg).await?;
                }
                Ok(())
            }
        })
        .await
        .map_err(Classified::Error)?;
        if run.cancelled {
            return Ok(RunSummary {
                message: "cancelled".to_owned(),
                tool_version: Some(version),
                ..RunSummary::default()
            });
        }
        let stdout = tail.into_iter().collect::<Vec<_>>().join("\n");
        let stderr = redact(&run.stderr_tail, proxy.as_deref());
        let stdout = redact(&stdout, proxy.as_deref());
        if run.returncode != 0 {
            return Err(classify_error(&stderr));
        }
        let names = list_dir(&workdir).await;
        let Some(media_name) = pick_media_file(&names).map_err(Classified::Error)? else {
            // yt-dlp skips an oversized file with exit code 0 and a notice on stdout.
            return Err(if stderr.contains("ERROR:") {
                classify_error(&stderr)
            } else {
                Classified::Error(no_file_error(&stdout))
            });
        };
        let info_path = workdir.join(format!("{MEDIA_STEM}{INFO_SUFFIX}"));
        if !tokio::fs::metadata(&info_path).await.is_ok_and(|m| m.is_file()) {
            return Err(Classified::Error(AdapterError::parse_error("yt-dlp did not write its info JSON")));
        }
        let raw = match tokio::fs::read(&info_path).await {
            Ok(raw) => raw,
            Err(e) => os_error("read", &e),
        };
        let info = match pyjson::loads(&raw) {
            Ok(v) => scrub_info(&v),
            Err(e) => parse::uncaught(e.exception(), &e.to_string()),
        };
        if !matches!(info, PyJson::Dict(_)) {
            return Err(Classified::Error(AdapterError::parse_error("yt-dlp info JSON is not an object")));
        }
        ctx.progress(92.0, "storing evidence").await.map_err(Classified::Error)?;
        let webpage_url = match info.get("webpage_url") {
            Some(v) if v.truthy() => v.py_str(),
            _ => url.to_owned(),
        };
        let media_ref = ctx
            .capture(
                CaptureData::Path(workdir.join(&media_name)),
                capture_opts(None, &webpage_url, &parse::original_name(&info, &media_name)),
            )
            .await
            .map_err(Classified::Error)?;
        let info_bytes = match parse::canonical_bytes(&info) {
            Ok(b) => b,
            Err((exception, message)) => parse::uncaught(exception, &message),
        };
        let meta_ref = ctx
            .capture(
                CaptureData::Bytes(info_bytes),
                capture_opts(Some("application/json"), &webpage_url, &format!("{MEDIA_STEM}{INFO_SUFFIX}")),
            )
            .await
            .map_err(Classified::Error)?;
        let tool = format!("yt-dlp {version}");
        let item = item_from_info(
            &info,
            &Downloaded {
                media_sha256: meta_sha(&media_ref),
                mime: &media_ref.mime,
                size: media_ref.size,
                source_url: url,
                metadata_sha256: Some(meta_sha(&meta_ref)),
                tool: Some(&tool),
            },
        )
        .map_err(Classified::Error)?;
        emit_result(ctx, &item).await.map_err(Classified::Error)?;
        let platform = item.platform.clone().unwrap_or_else(|| "source".to_owned());
        ctx.progress(100.0, &format!("downloaded {} from {platform}", item.kind))
            .await
            .map_err(Classified::Error)?;
        Ok(RunSummary {
            message: format!("{platform}: {}", item.title.clone().unwrap_or(media_name)),
            results: 1,
            evidence: 2,
            tool_version: Some(tool),
        })
    }

    /// `_direct`: the fallback for URLs yt-dlp has no extractor for, accepted only as a direct image.
    async fn direct(&self, ctx: &dyn RunContext, url: &str) -> Result<RunSummary, AdapterError> {
        let limit = py_int(cfg(ctx.config(), "max_image_mb", &json!(100))).saturating_mul(MB);
        let target = ctx.scratch_dir()?.join("direct.bin");
        let mut resp = match ctx.http()?.get(url).send().await {
            Ok(r) => r,
            Err(HttpError::Rate(e)) => return Err(e),
            Err(HttpError::Request(e)) => parse::uncaught(request_error_kind(&e), &e.to_string()),
        };
        let status = resp.status().as_u16();
        if status == 429 {
            return Err(classify_error(&format!("ERROR: HTTP Error 429 fetching {url}")).into_error());
        }
        if status >= 400 {
            return Err(classify_error(&format!("ERROR: HTTP Error {status} fetching {url}")).into_error());
        }
        let headers = header_values(resp.headers());
        let ctype_raw = headers.get("content-type").cloned().unwrap_or_default();
        let ctype = pystr::strip(ctype_raw.split(';').next().unwrap_or("")).to_lowercase();
        if !ctype.starts_with("image/") {
            let shown = if ctype.is_empty() { "no type" } else { ctype.as_str() };
            return Err(AdapterError::invalid_input(format!(
                "unsupported URL: no extractor matched and it serves {shown}"
            )));
        }
        let final_url = resp.url().to_string();
        let mut file = match tokio::fs::File::create(&target).await {
            Ok(f) => f,
            Err(e) => os_error("open", &e),
        };
        let mut size: i128 = 0;
        loop {
            let chunk = match resp.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => parse::uncaught(request_error_kind(&e), &e.to_string()),
            };
            if chunk.is_empty() {
                continue;
            }
            size += chunk.len() as i128;
            if size > limit {
                return Err(AdapterError::invalid_input(format!(
                    "image is larger than {} MB",
                    limit.div_euclid(MB)
                )));
            }
            if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await {
                os_error("write", &e);
            }
            if ctx.cancelled().is_set() {
                return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
            }
        }
        if let Err(e) = tokio::io::AsyncWriteExt::flush(&mut file).await {
            os_error("write", &e);
        }
        drop(file);
        let kept: Map<String, Value> = DIRECT_HEADERS
            .iter()
            .filter_map(|k| headers.get(*k).map(|v| ((*k).to_owned(), Value::String(v.clone()))))
            .collect();
        let descriptor = json!({
            "url": url,
            "final_url": final_url,
            "method": "GET",
            "status": status,
            "fetched_at": py_isoformat(utcnow()),
            "egress_route": ctx.egress().label,
            "headers": kept,
        });
        let media_ref = ctx
            .capture(CaptureData::Path(target), capture_opts(None, &final_url, &parse::basename(&final_url)))
            .await?;
        let kind = media_kind(&media_ref.mime);
        if kind != Some("image") {
            return Err(AdapterError::invalid_input(format!(
                "the URL served {}, not an image",
                media_ref.mime
            )));
        }
        let meta_ref = ctx
            .capture(
                CaptureData::Bytes(canonical_json(&descriptor).into_bytes()),
                capture_opts(Some("application/json"), &final_url, "request.json"),
            )
            .await?;
        let item = MediaItem {
            media_sha256: meta_sha(&media_ref).to_owned(),
            mime: media_ref.mime.clone(),
            size: media_ref.size,
            kind: "image".to_owned(),
            origin: "download".to_owned(),
            source_url: Some(url.to_owned()),
            webpage_url: Some(final_url.clone()),
            metadata_sha256: Some(meta_sha(&meta_ref).to_owned()),
            platform: Some("direct".to_owned()),
            ..MediaItem::default()
        };
        emit_result(ctx, &item).await?;
        ctx.progress(100.0, "downloaded image").await?;
        Ok(RunSummary {
            message: format!("image from {final_url}"),
            results: 1,
            evidence: 2,
            tool_version: None,
        })
    }
}

fn meta_sha(r: &heimdall_core::evidence::EvidenceRef) -> &str {
    r.sha256.as_str()
}

/// httpx's `resp.headers`: names lower-cased, repeated headers joined with `, `, values decoded as
/// UTF-8 or else Latin-1.
fn header_values(headers: &heimdall_adapter_sdk::reqwest::header::HeaderMap) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for name in headers.keys() {
        let values: Vec<String> = headers
            .get_all(name)
            .iter()
            .map(|v| match std::str::from_utf8(v.as_bytes()) {
                Ok(s) => s.to_owned(),
                Err(_) => v.as_bytes().iter().map(|b| char::from(*b)).collect(),
            })
            .collect();
        out.insert(name.as_str().to_owned(), values.join(", "));
    }
    out
}

async fn list_dir(dir: &PathBuf) -> Vec<String> {
    let mut out = Vec::new();
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(e) => e,
        Err(e) => os_error("listdir", &e),
    };
    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => out.push(entry.file_name().to_string_lossy().into_owned()),
            Ok(None) => break,
            Err(e) => os_error("listdir", &e),
        }
    }
    out
}

#[async_trait]
impl Adapter for MediaIngest {
    type Input = IngestInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: IngestInput) -> Result<RunSummary, AdapterError> {
        if let Some(sha256) = &input.evidence_sha256 {
            return self.uploaded(ctx, sha256).await;
        }
        let Some(url) = input.url else {
            return Err(AdapterError::invalid_input("give exactly one of url or evidence_sha256"));
        };
        check_public_url(&url)?;
        // One token per download; yt-dlp's own requests bypass ctx.http.
        ctx.rate().acquire().await?;
        match self.download(ctx, &url).await {
            Ok(summary) => Ok(summary),
            Err(Classified::Error(e)) => Err(e),
            Err(Classified::Unsupported(_)) => {
                ctx.log().info("media_ingest.direct_fallback", &[]);
                self.direct(ctx, &url).await
            }
        }
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        match self.tool_version(ctx).await {
            Ok(v) => Health { ok: true, detail: Some(format!("yt-dlp {v}")) },
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}
