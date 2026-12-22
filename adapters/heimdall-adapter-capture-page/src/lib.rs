//! `capture_page` (M1.10, card A23): a web page as an evidence bundle (EVD-003), optionally archived
//! (EVD-004); 05 §2.5-2.6. Port of `backend/heimdall/adapters/capture_page/`.
//!
//! Flow: record every response the browser receives → open the URL (a challenge is handed to the
//! operator once) → let lazy content load → screenshot (full page) and rendered HTML → write the WARC
//! (MHTML through CDP if that fails) and headers.json → capture.json, the manifest that lists the
//! others' hashes and identifies the bundle. Then, when asked and the case allows noisy actions,
//! submit the URL to Save Page Now and archive.today; a failure there never fails the capture.
//!
//! The capture lands in the graph (GRAPH-001, M2.13) as a `HyperText` for the captured document and
//! the `HdWebResult` of the requested URL, whose `proof` is that document; both cite the manifest. A
//! page captured from a reverse-search result therefore joins that result's entity (same canonical
//! URL).
//!
//! [`onion`] is the same capture for pages on onion services, over Tor only (W2.16).

pub mod onion;
pub mod parse;
pub mod pyurl;
pub mod warc;

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, DevTools, LoadState, PageResponse, ResponseHandler, Selectors, WaitUntil, first_match,
};
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, EmitOptions};
use heimdall_adapter_sdk::http::request_error_kind;
use heimdall_adapter_sdk::pyfloat::{self, format_g};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::pystr::{prefix, repr};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, HttpError, InputError, RunContext,
    RunSummary, cancelled, check_public_url, emit_result, is_cancelled, reqwest,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_core::timeutil::py_isoformat;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::canonical_url;
use heimdall_geoint_types::lax;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use parse::{
    Exchange, Snapshot, SpnStatus, SpnSubmit, Uncaught, archive_today_snapshot, parse_spn_status,
    parse_spn_submit, tls_summary, to_json, wayback_snapshot, wayback_time,
};
use parse::{base_url, dict, first_line, int, opt_str, py_str, to_py};
pub use pyurl::{domain_of, http_url};
pub use warc::{WarcEnv, WarcError, WarcStats, warc_request_headers, warc_response_headers, write_warc};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The reference's `selectors.yaml` (its lock is checked by the tests).
pub const SELECTORS_YAML: &str = include_str!("../selectors.yaml");

pub const MANIFEST_FORMAT: &str = "heimdall.page_capture/1";
/// For response bodies still arriving when the capture is taken.
pub const BODY_WAIT: Duration = Duration::from_secs(15);
pub const SPN_POLL: Duration = Duration::from_secs(5);
pub const SETTLE_AFTER_HANDOFF: Duration = Duration::from_secs(10);
/// `ctx.needs_human`'s default wait for the operator.
const HANDOFF_TIMEOUT_S: i64 = 600;

const SCROLL_JS: &str = "async ([steps, pauseMs]) => {
  for (let i = 0; i < steps; i++) {
    const before = window.scrollY;
    window.scrollBy(0, window.innerHeight);
    await new Promise((r) => setTimeout(r, pauseMs));
    if (window.scrollY === before) break;
  }
  window.scrollTo(0, 0);
}";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("capture_page's adapter.toml is valid")
});

/// `SEL`: the adapter's selectors.
pub static SEL: LazyLock<Selectors> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    Selectors::from_yaml(SELECTORS_YAML).expect("capture_page's selectors.yaml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> CapturePage {
    CapturePage::default()
}

/// The adapter. Its clock, its WARC ids and the Save Page Now poll interval can be replaced, as
/// the reference's tests patch `utcnow`, `uuid4` and `SPN_POLL_S`.
#[derive(Clone)]
pub struct CapturePage {
    /// `utcnow()`: the manifest's timestamps and when each response was seen.
    pub clock: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
    pub warc: WarcEnv,
    pub spn_poll: Duration,
}

impl Default for CapturePage {
    fn default() -> Self {
        Self {
            clock: Arc::new(heimdall_core::timeutil::utcnow),
            warc: WarcEnv::default(),
            spn_poll: SPN_POLL,
        }
    }
}

impl std::fmt::Debug for CapturePage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturePage").field("spn_poll", &self.spn_poll).finish_non_exhaustive()
    }
}

// ---------- input and results ----------

/// The job input (`CaptureInput`): a public http(s) URL as pydantic's `HttpUrl` writes it, and
/// whether to also submit it to the Internet Archive and archive.today (noisy, 06 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureInput {
    pub url: String,
    pub archive: bool,
}

/// A bool field as pydantic reads it (see `demo_echo`): `lax::boolean` names every number it can't
/// read "unable to interpret input"; pydantic says that only for a number it can read as an integer.
fn read_bool(value: &Value) -> Result<bool, String> {
    if let Value::Number(n) = value {
        let integral = if n.is_f64() {
            let f = n.as_f64().unwrap_or(f64::NAN);
            f.fract() == 0.0 && f > -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0
        } else {
            n.as_i64().is_some()
        };
        if !integral {
            return Err("Input should be a valid boolean".to_owned());
        }
    }
    lax::boolean(value)
}

impl AdapterInput for CaptureInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CaptureInput",
            )]);
        };
        let mut errors = Vec::new();
        let url = match object.get("url") {
            None => {
                errors.push(InputError::at("url", "Field required"));
                String::new()
            }
            Some(value) => match http_url(value) {
                // The reference's validator: internal hosts are refused (06 §8).
                Ok(url) => match check_public_url(&url) {
                    Ok(()) => url,
                    Err(e) => {
                        errors.push(InputError::at("url", format!("Value error, {}", e.message)));
                        String::new()
                    }
                },
                Err(message) => {
                    errors.push(InputError::at("url", message));
                    String::new()
                }
            },
        };
        let archive = match object.get("archive") {
            None => false,
            Some(value) => read_bool(value).unwrap_or_else(|message| {
                errors.push(InputError::at("archive", message));
                false
            }),
        };
        if errors.is_empty() { Ok(CaptureInput { url, archive }) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({"url": self.url, "archive": self.archive}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "url": {"format": "uri", "maxLength": 2083, "minLength": 1, "title": "Url", "type": "string"},
                "archive": {"default": false, "title": "Archive", "type": "boolean"},
            },
            "required": ["url"],
            "title": "CaptureInput",
            "type": "object",
        })
    }
}

/// One captured page. `manifest_sha256` identifies the bundle (05 §2.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageCaptureResult {
    pub requested_url: String,
    pub final_url: String,
    pub title: Option<String>,
    /// HTTP status of the final document.
    pub status: Option<u16>,
    pub manifest_sha256: String,
    /// Bundle file name → sha256.
    pub files: Map<String, Value>,
    /// `warc` or `mhtml`.
    pub archive_format: String,
}

/// The outcome of one third-party archive submission (EVD-004).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSubmission {
    /// `internet_archive` or `archive_today`.
    pub service: String,
    pub manifest_sha256: String,
    /// As pydantic writes a UTC datetime: `2026-10-10T17:10:00.123456Z`.
    pub submitted_at: String,
    pub url: Option<String>,
    pub archived_at: Option<String>,
    pub error: Option<String>,
}

/// A UTC datetime as pydantic's JSON mode writes it.
fn pydantic_utc(at: OffsetDateTime) -> String {
    format!("{}Z", py_isoformat(at).trim_end_matches("+00:00"))
}

// ---------- config ----------

/// `ctx.config[key]`; a missing key is the reference's `KeyError`.
fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, Uncaught> {
    ctx.config().get(key).ok_or_else(|| Uncaught::new("KeyError", repr(key)))
}

/// `float(value)`.
fn py_float(value: &Value) -> Result<f64, Uncaught> {
    let not_real = |kind: &str| {
        Uncaught::new(
            "TypeError",
            format!("float() argument must be a string or a real number, not '{kind}'"),
        )
    };
    match value {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::String(s) => pyfloat::parse(s).ok_or_else(|| {
            Uncaught::new("ValueError", format!("could not convert string to float: {}", repr(s)))
        }),
        Value::Null => Err(not_real("NoneType")),
        Value::Array(_) => Err(not_real("list")),
        Value::Object(_) => Err(not_real("dict")),
    }
}

/// `int(x)` for a float.
fn py_int(x: f64) -> Result<i128, Uncaught> {
    if x.is_nan() {
        return Err(Uncaught::new("ValueError", "cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(Uncaught::new("OverflowError", "cannot convert float infinity to integer"));
    }
    #[allow(clippy::cast_possible_truncation)] // saturates, far beyond any real setting
    Ok(x.trunc() as i128)
}

fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, Uncaught> {
    py_float(config(ctx, key)?)
}

/// A timeout Playwright gets as `seconds * 1000` milliseconds.
fn timeout(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.clamp(0.0, 1e9)).unwrap_or(Duration::ZERO)
}

/// Nanoseconds for a span the reference adds to `time.monotonic()`.
fn nanos(seconds: f64) -> i128 {
    #[allow(clippy::cast_possible_truncation)] // saturates
    let ns = (seconds * 1e9).round() as i128;
    ns
}

/// `time.monotonic()` in nanoseconds since `origin`.
fn monotonic(origin: Instant) -> i128 {
    i128::try_from(origin.elapsed().as_nanos()).unwrap_or(i128::MAX)
}

fn check_cancelled(ctx: &dyn RunContext) -> Result<(), AdapterError> {
    if ctx.cancelled().is_set() { Err(cancelled()) } else { Ok(()) }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------- the recorder ----------

/// Collects request/response pairs from the page's `response` events (05 §2.5: the WARC comes from
/// what the browser fetched). Bodies beyond `max_bytes` in total are left out and counted.
struct Recorder {
    max_bytes: i128,
    clock: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
    state: Mutex<Recorded>,
}

#[derive(Default)]
struct Recorded {
    /// The main frame's latest (non-redirect) document.
    document: Option<Arc<dyn PageResponse>>,
    total: i128,
    exchanges: Vec<Exchange>,
    unfinished: usize,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        for task in &lock(&self.state).tasks {
            task.abort();
        }
    }
}

impl Recorder {
    fn on_response(self: &Arc<Self>, response: Arc<dyn PageResponse>) {
        let redirect = (300..400).contains(&response.status());
        // An error here (a request without a frame) leaves the document as it was.
        if matches!(response.is_main_document(), Ok(true)) && !redirect {
            lock(&self.state).document = Some(Arc::clone(&response));
        }
        let (recorder, seen_at) = (Arc::clone(self), (self.clock)());
        let task = tokio::spawn(async move { recorder.record(response, seen_at).await });
        lock(&self.state).tasks.push(task);
    }

    async fn record(&self, response: Arc<dyn PageResponse>, seen_at: OffsetDateTime) {
        // An error: the page or context went away.
        let Ok(request_headers) = response.request_headers().await else { return };
        let Ok(response_headers) = response.headers().await else { return };
        let status = response.status();
        let mut body = None;
        if !(300..400).contains(&status) {
            body = response.body().await.ok();
        }
        let mut state = lock(&self.state);
        if let Some(bytes) = &body {
            let size = i128::try_from(bytes.len()).unwrap_or(i128::MAX);
            if state.total + size > self.max_bytes {
                body = None;
            } else {
                state.total += size;
            }
        }
        state.exchanges.push(Exchange {
            url: response.url(),
            method: response.method(),
            request_headers,
            status,
            status_text: response.status_text(),
            response_headers,
            body,
            seen_at,
            post_data: response.post_data(),
        });
    }

    /// Waits for bodies still arriving (up to [`BODY_WAIT`]), then stops. Streams that never end
    /// (long polls, media) are cut off and counted as unfinished.
    async fn finish(&self) -> Vec<Exchange> {
        let mut pending: Vec<JoinHandle<()>> =
            std::mem::take(&mut lock(&self.state).tasks).into_iter().filter(|t| !t.is_finished()).collect();
        if !pending.is_empty() {
            let deadline = Instant::now() + BODY_WAIT;
            let mut still = 0;
            for task in &mut pending {
                if tokio::time::timeout_at(deadline, &mut *task).await.is_err() {
                    task.abort();
                    still += 1;
                }
            }
            lock(&self.state).unfinished = still;
        }
        let mut exchanges = std::mem::take(&mut lock(&self.state).exchanges);
        exchanges.sort_by_key(|e| e.seen_at);
        exchanges
    }
}

// ---------- the capture ----------

/// What the first half of a run hands the second.
struct Bundle {
    files: Vec<(String, EvidenceRef)>,
    dom: EvidenceRef,
    final_url: String,
    title: String,
    status: Option<u16>,
    archive_name: String,
    warc: Option<PyJson>,
    browser: PyJson,
    started_at: OffsetDateTime,
    loaded_at: OffsetDateTime,
    captured_at: OffsetDateTime,
}

fn options(mime: &str, source_url: &str, name: &str) -> CaptureOptions {
    CaptureOptions {
        mime: Some(mime.to_owned()),
        source_url: Some(source_url.to_owned()),
        original_name: Some(name.to_owned()),
        ..CaptureOptions::default()
    }
}

/// An uncaught exception of the reference ends the run.
fn raised<T>(result: Result<T, Uncaught>) -> T {
    result.unwrap_or_else(|u| u.raise())
}

#[async_trait]
impl Adapter for CapturePage {
    type Input = CaptureInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn noisy(&self, input: &CaptureInput) -> bool {
        input.archive
    }

    async fn run(&self, ctx: &dyn RunContext, input: CaptureInput) -> Result<RunSummary, AdapterError> {
        self.capture_url(ctx, &META, &input.url, input.archive).await
    }
}

impl CapturePage {
    /// A run for `url`, as the adapter `meta` describes: the bundle, its result and entities, and
    /// with `archive` the submissions.
    async fn capture_url(
        &self,
        ctx: &dyn RunContext,
        meta: &AdapterMeta,
        url: &str,
        archive: bool,
    ) -> Result<RunSummary, AdapterError> {
        let page = ctx.browser()?.page();
        let max_bytes = raised(config_float(ctx, "warc_max_mb").and_then(|mb| py_int(mb * 1024.0 * 1024.0)));
        let recorder =
            Arc::new(Recorder { max_bytes, clock: Arc::clone(&self.clock), state: Mutex::default() });
        let cdp = page.devtools().await?;
        let captured = self.capture(ctx, meta, page, cdp.as_ref(), &recorder, url).await;
        let _ = cdp.detach().await;
        // An uncaught exception of the reference ends the run here, after its `finally` blocks.
        let bundle = match captured {
            Ok(bundle) => bundle,
            Err(Failure::Cancelled) => return Err(cancelled()),
            Err(Failure::Error(e)) => return Err(e),
            Err(Failure::Uncaught(u)) => u.raise(),
        };
        let Bundle { files, final_url, .. } = &bundle;
        let title = Some(bundle.title.as_str()).filter(|t| !t.is_empty());
        let archive_format = if bundle.archive_name.ends_with(".warc.gz") { "warc" } else { "mhtml" };

        let manifest = dict([
            ("format", PyJson::str(MANIFEST_FORMAT)),
            ("requested_url", PyJson::str(url)),
            ("final_url", PyJson::str(final_url.as_str())),
            ("title", opt_str(title)),
            ("status", bundle.status.map_or(PyJson::Null, int)),
            (
                "files",
                PyJson::Dict(
                    files
                        .iter()
                        .map(|(name, r)| {
                            let entry = dict([
                                ("sha256", PyJson::str(r.sha256.as_str())),
                                ("size", int(r.size)),
                                ("mime", PyJson::str(r.mime.as_str())),
                            ]);
                            (name.as_str().into(), entry)
                        })
                        .collect(),
                ),
            ),
            ("archive_format", PyJson::str(archive_format)),
            ("warc", bundle.warc.clone().unwrap_or(PyJson::Null)),
            ("browser", bundle.browser.clone()),
            // The label, never the exit IP (06 §2).
            ("egress_route", PyJson::str(ctx.egress().label.as_str())),
            (
                "adapter",
                dict([
                    ("name", PyJson::str(meta.name.as_str())),
                    ("version", PyJson::str(meta.version.as_str())),
                ]),
            ),
            ("run_id", PyJson::str(ctx.run_id())),
            (
                "timestamps",
                dict([
                    ("started_at", PyJson::str(py_isoformat(bundle.started_at))),
                    ("loaded_at", PyJson::str(py_isoformat(bundle.loaded_at))),
                    ("captured_at", PyJson::str(py_isoformat(bundle.captured_at))),
                ]),
            ),
        ]);
        let manifest_ref = ctx
            .capture(to_json(&manifest).into(), options("application/json", final_url, "capture.json"))
            .await?;
        let manifest_sha = manifest_ref.sha256.as_str().to_owned();
        let result = PageCaptureResult {
            requested_url: url.to_owned(),
            final_url: final_url.clone(),
            title: title.map(str::to_owned),
            status: bundle.status,
            manifest_sha256: manifest_sha.clone(),
            files: files.iter().map(|(name, r)| (name.clone(), json!(r.sha256.as_str()))).collect(),
            archive_format: archive_format.to_owned(),
        };
        emit_result(ctx, &result).await?;
        emit(ctx, url, final_url, title, bundle.captured_at, &bundle.dom, &manifest_ref).await?;
        let evidence = i64::try_from(files.len() + 1).unwrap_or(i64::MAX);
        let mut message = format!("Captured {final_url} ({evidence} files)");
        if !archive {
            ctx.progress(100.0, &message).await?;
            return Ok(RunSummary { message, results: 1, evidence, tool_version: None });
        }

        let mut archived = 0;
        for (pct, service) in [(75.0, "internet_archive"), (90.0, "archive_today")] {
            check_cancelled(ctx)?;
            ctx.progress(pct, &format!("Submitting to {}", service.replace('_', " "))).await?;
            let submitted_at = (self.clock)();
            let submitted = if service == "internet_archive" {
                self.save_page_now(ctx, final_url).await
            } else {
                archive_today(ctx, final_url).await
            };
            let mut submission = ArchiveSubmission {
                service: service.to_owned(),
                manifest_sha256: manifest_sha.clone(),
                submitted_at: pydantic_utc(submitted_at),
                url: None,
                archived_at: None,
                error: None,
            };
            let snap = match submitted {
                Ok(snap) => snap,
                Err(Failure::Cancelled) => return Err(cancelled()),
                // 05 §2.6: an archive failure never fails the capture.
                Err(failure) => {
                    let text = match failure {
                        Failure::Uncaught(u) => u.text(),
                        Failure::Error(e) => e.message,
                        Failure::Cancelled => String::new(),
                    };
                    let error = prefix(first_line(&text), 500).to_owned();
                    ctx.log().warning(
                        "capture.archive_failed",
                        &[("service", json!(service)), ("error", json!(error))],
                    );
                    submission.error = Some(error);
                    emit_result(ctx, &submission).await?;
                    continue;
                }
            };
            let mut entry = Map::new();
            entry.insert("url".to_owned(), json!(snap.url));
            entry.insert("archived_at".to_owned(), json!(snap.archived_at));
            entry.insert("submitted_at".to_owned(), json!(py_isoformat(submitted_at)));
            ctx.record_archive(&manifest_sha, service, entry).await?;
            submission.url = Some(snap.url);
            submission.archived_at = snap.archived_at;
            emit_result(ctx, &submission).await?;
            archived += 1;
        }
        message.push_str(&format!("; archived by {archived} of 2 services"));
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary { message, results: 3, evidence, tool_version: None })
    }

    /// The part of a run the DevTools session stays open for: the page load, the screenshot and
    /// the bundle's files but the manifest.
    async fn capture(
        &self,
        ctx: &dyn RunContext,
        meta: &AdapterMeta,
        page: &dyn BrowserPage,
        cdp: &dyn DevTools,
        recorder: &Arc<Recorder>,
        url: &str,
    ) -> Result<Bundle, Failure> {
        // Every resource from the network, so the WARC holds what this load actually fetched.
        cdp.send("Network.enable", None).await?;
        cdp.send("Network.setCacheDisabled", Some(json!({"cacheDisabled": true}))).await?;
        ctx.rate().acquire().await?;
        ctx.progress(5.0, &format!("Opening {url}")).await?;
        let started_at = (self.clock)();
        let handler: ResponseHandler = {
            let recorder = Arc::clone(recorder);
            Arc::new(move |response| recorder.on_response(response))
        };
        page.on_response(handler).await?;
        let shot = self.load_and_shoot(ctx, page, url).await;
        page.remove_response_listener();
        let (opened, loaded_at, png, html, captured_at, final_url, title) = shot?;
        let exchanges = recorder.finish().await;
        // After a solved challenge the page is a later document than the one goto returned.
        let response = lock(&recorder.state).document.clone().or(opened);
        let headers_doc = headers_doc(url, &page.url(), response.as_deref()).await?;

        ctx.progress(65.0, "Writing the archive file").await?;
        let mut files = Vec::with_capacity(4);
        let shot = ctx.capture(png.into(), options("image/png", &final_url, "screenshot.png")).await?;
        files.push(("screenshot.png".to_owned(), shot));
        let dom =
            ctx.capture(html.into_bytes().into(), options("text/html", &final_url, "page.html")).await?;
        files.push(("page.html".to_owned(), dom.clone()));
        let version = ctx.browser()?.browser_version().map(str::to_owned);
        let user_agent =
            page.evaluate_with("navigator.userAgent", Value::Null).await.ok().map(|v| py_str(&v));
        let browser = dict([
            ("version", opt_str(version.as_deref())),
            (
                "viewport",
                page.viewport_size()
                    .map_or(PyJson::Null, |(w, h)| dict([("width", int(w)), ("height", int(h))])),
            ),
            ("user_agent", opt_str(user_agent.as_deref())),
        ]);
        let (archive_name, archive_ref, stats) =
            self.archive_file(ctx, meta, cdp, exchanges, &final_url, version.as_deref()).await?;
        files.push((archive_name.clone(), archive_ref));
        let headers_ref = ctx
            .capture(to_json(&headers_doc).into(), options("application/json", &final_url, "headers.json"))
            .await?;
        files.push(("headers.json".to_owned(), headers_ref));
        let unfinished = lock(&recorder.state).unfinished;
        let warc = stats.map(|stats| {
            dict([
                ("records", int(stats.records)),
                ("responses", int(stats.responses)),
                ("bodies_left_out", int(stats.bodies_left_out)),
                ("unfinished", int(u64::try_from(unfinished).unwrap_or(u64::MAX))),
                ("hosts", PyJson::List(stats.hosts.iter().map(|h| PyJson::str(h.as_str())).collect())),
            ])
        });
        Ok(Bundle {
            files,
            dom,
            final_url,
            title,
            status: response.map(|r| r.status()),
            archive_name,
            warc,
            browser,
            started_at,
            loaded_at,
            captured_at,
        })
    }

    /// What happens while the recorder listens: the load, the settling, the screenshot and HTML.
    #[allow(clippy::type_complexity)] // one use
    async fn load_and_shoot(
        &self,
        ctx: &dyn RunContext,
        page: &dyn BrowserPage,
        url: &str,
    ) -> Result<
        (Option<Arc<dyn PageResponse>>, OffsetDateTime, Vec<u8>, String, OffsetDateTime, String, String),
        Failure,
    > {
        let load_timeout_s = config_float(ctx, "load_timeout_s")?;
        let opened = open(ctx, page, url, load_timeout_s).await?;
        let loaded_at = (self.clock)();
        ctx.progress(30.0, "Waiting for the page to settle").await?;
        let settle_s = config_float(ctx, "settle_s")?;
        let max_scrolls = config_float(ctx, "max_scrolls").and_then(py_int)?;
        settle(ctx, page, settle_s, max_scrolls).await?;
        check_cancelled(ctx)?;
        ctx.progress(50.0, "Capturing the screenshot and HTML").await?;
        let png = page.screenshot_png().await?;
        let html = page.content().await?;
        let captured_at = (self.clock)();
        let (final_url, title) = (page.url(), page.title().await?);
        Ok((opened, loaded_at, png, html, captured_at, final_url, title))
    }

    /// capture.warc.gz from the recorded exchanges, or capture.mhtml from CDP when that fails.
    async fn archive_file(
        &self,
        ctx: &dyn RunContext,
        meta: &AdapterMeta,
        cdp: &dyn DevTools,
        exchanges: Vec<Exchange>,
        final_url: &str,
        browser_version: Option<&str>,
    ) -> Result<(String, EvidenceRef, Option<WarcStats>), AdapterError> {
        let written = if exchanges.iter().any(|e| e.body.is_some()) {
            let path = ctx.scratch_dir()?.join("capture.warc.gz");
            let info = [
                ("software", format!("heimdall {} {}", meta.name, meta.version)),
                ("browser", browser_version.filter(|v| !v.is_empty()).unwrap_or("chromium").to_owned()),
                ("format", "WARC File Format 1.1".to_owned()),
                ("isPartOf", ctx.run_id().to_owned()),
            ];
            let (env, target) = (self.warc.clone(), path.clone());
            let stats = tokio::task::spawn_blocking(move || write_warc(&target, &exchanges, &info, &env))
                .await
                .unwrap_or_else(|join| std::panic::resume_unwind(join.into_panic()));
            stats.map(|stats| (path, stats))
        } else {
            Err(WarcError::Value("no response bodies were recorded".to_owned()))
        };
        match written {
            Ok((path, stats)) => {
                let name = "capture.warc.gz";
                let reference = ctx
                    .capture(CaptureData::Path(path), options("application/warc", final_url, name))
                    .await?;
                return Ok((name.to_owned(), reference, Some(stats)));
            }
            Err(e) => ctx.log().warning(
                "capture.warc_failed",
                &[("error", json!(prefix(&e.message(), 300))), ("fallback", json!("mhtml"))],
            ),
        }
        let snapshot =
            cdp.send("Page.captureSnapshot", Some(json!({"format": "mhtml"}))).await.map_err(|e| {
                let text = e.message.strip_prefix("TimeoutError: ").or(e.message.strip_prefix("Error: "));
                AdapterError::source_unavailable(format!(
                    "neither a WARC nor an MHTML snapshot could be made: {}",
                    text.unwrap_or(&e.message)
                ))
            })?;
        let data = snapshot.get("data").map(py_str).unwrap_or_default();
        let name = "capture.mhtml";
        let reference =
            ctx.capture(data.into_bytes().into(), options("multipart/related", final_url, name)).await?;
        Ok((name.to_owned(), reference, None))
    }

    /// Internet Archive Save Page Now: `GET /save/<url>`, then poll the job if SPN2 queued it.
    async fn save_page_now(&self, ctx: &dyn RunContext, url: &str) -> Result<Snapshot, Failure> {
        let base = base_url(config(ctx, "spn_url")?);
        let http = ctx.http()?;
        let unreachable = |what: &str, e: HttpError| match e {
            HttpError::Rate(e) => e,
            HttpError::Request(e) => {
                AdapterError::source_unavailable(format!("{what} unreachable: {}", request_error_kind(&e)))
            }
        };
        let resp = http
            .get(&format!("{base}/save/{url}"))
            .timeout(Duration::from_secs(90))
            .send()
            .await
            .map_err(|e| unreachable("Save Page Now", e))?;
        raise_for_status(resp.status().as_u16(), "Save Page Now")?;
        let final_url = resp.url().to_string();
        let location = header_value(resp.headers(), "content-location");
        let body = resp.text().await.map_err(|e| unreachable("Save Page Now", HttpError::Request(e)))?;
        let job =
            match parse_spn_submit(&final_url, location.as_deref(), &body, &base).map_err(Uncaught::from)? {
                SpnSubmit::Snapshot(snapshot) => return Ok(snapshot),
                SpnSubmit::Job(job) => job,
                SpnSubmit::Nothing => {
                    return Err(AdapterError::parse_error(
                        "Save Page Now answered without a snapshot or a job to follow",
                    )
                    .into());
                }
            };
        let origin = Instant::now();
        let deadline = nanos(config_float(ctx, "archive_timeout_s")?);
        while monotonic(origin) < deadline {
            check_cancelled(ctx)?;
            tokio::time::sleep(self.spn_poll).await;
            let status = http
                .get(&format!("{base}/save/status/{job}"))
                .header(
                    reqwest::header::ACCEPT,
                    reqwest::header::HeaderValue::from_static("application/json"),
                )
                .send()
                .await
                .map_err(|e| unreachable("Save Page Now status", e))?;
            raise_for_status(status.status().as_u16(), "Save Page Now status")?;
            let raw = status
                .bytes()
                .await
                .map_err(|e| unreachable("Save Page Now status", HttpError::Request(e)))?;
            let doc = match pyjson::loads(&raw) {
                Ok(doc) => doc,
                Err(e) if e.is_value_error() => {
                    return Err(AdapterError::parse_error("Save Page Now status is not JSON").into());
                }
                Err(e) => return Err(Uncaught::new(e.exception(), e.to_string()).into()),
            };
            let is_dict = matches!(doc, PyJson::Dict(_));
            let empty = PyJson::Dict(Vec::new());
            match parse_spn_status(if is_dict { &doc } else { &empty }, &base) {
                SpnStatus::Snapshot(snapshot) => return Ok(snapshot),
                SpnStatus::Pending => {}
                SpnStatus::Failed => {
                    let message = doc.get("message").filter(|m| m.truthy()).map(PyJson::py_str);
                    return Err(AdapterError::source_unavailable(format!(
                        "Save Page Now failed: {}",
                        message.as_deref().unwrap_or("unknown error")
                    ))
                    .into());
                }
            }
        }
        Err(AdapterError::timeout("Save Page Now did not finish in time").into())
    }
}

/// Why a step gave nothing: the capture (the run then ends with it, once the listener and the
/// DevTools session are let go) or an archive submission (its error is recorded, the run goes on).
enum Failure {
    /// The run was cancelled: the run ends.
    Cancelled,
    /// A typed error: its message is the submission's error.
    Error(AdapterError),
    /// Any other exception of the reference: `Type: message` is the submission's error.
    Uncaught(Uncaught),
}

impl From<AdapterError> for Failure {
    fn from(e: AdapterError) -> Self {
        if is_cancelled(&e) { Failure::Cancelled } else { Failure::Error(e) }
    }
}

impl From<Uncaught> for Failure {
    fn from(u: Uncaught) -> Self {
        Failure::Uncaught(u)
    }
}

/// One header's values as httpx's `headers.items()` gives them: joined with `, `.
fn header_value(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> =
        headers.get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

fn raise_for_status(status: u16, what: &str) -> Result<(), AdapterError> {
    if status == 429 {
        return Err(AdapterError::new(ErrorClass::RateLimited, format!("{what}: HTTP 429")));
    }
    if status >= 400 {
        return Err(AdapterError::source_unavailable(format!("{what}: HTTP {status}")));
    }
    Ok(())
}

/// The captured document and the web result it documents (GRAPH-001, M2.13).
async fn emit(
    ctx: &dyn RunContext,
    requested_url: &str,
    final_url: &str,
    title: Option<&str>,
    captured_at: OffsetDateTime,
    dom: &EvidenceRef,
    manifest: &EvidenceRef,
) -> Result<(), AdapterError> {
    let cite = || EmitOptions { evidence: Some(manifest.clone()), ..EmitOptions::default() };
    let mut page = Props::new();
    page.set("title", title);
    page.set("sourceUrl", [final_url]);
    page.set("retrievedAt", [py_isoformat(captured_at)]);
    page.set("mimeType", ["text/html"]);
    page.set("contentHash", [dom.sha256.as_str()]);
    let page_id = ctx.emit_entity("HyperText", &page, cite()).await?.id;
    let mut result = Props::new();
    result.set("canonicalUrl", [canonical_url(requested_url)]);
    let mut urls = vec![requested_url];
    if final_url != requested_url {
        urls.push(final_url);
    }
    result.set("url", urls);
    result.set("title", title);
    // The key's domain, as promotion does.
    result.set("domain", raised(domain_of(requested_url).map_err(Uncaught::from)));
    result.set("proof", [page_id]);
    ctx.emit_entity("HdWebResult", &result, cite()).await?;
    onion::emit_service(ctx, requested_url, title, cite()).await
}

/// Navigate; a challenge page (Cloudflare, CAPTCHA) goes to the operator once (UI-003).
async fn open(
    ctx: &dyn RunContext,
    page: &dyn BrowserPage,
    url: &str,
    timeout_s: f64,
) -> Result<Option<Arc<dyn PageResponse>>, AdapterError> {
    let response = match page.goto_response(url, WaitUntil::Load, timeout(timeout_s)).await {
        Ok(response) => response,
        Err(e) if e.class == ErrorClass::Timeout => {
            return Err(AdapterError::timeout(format!("{url} did not load within {}s", format_g(timeout_s))));
        }
        Err(e) => {
            let first = first_line(&e.message);
            if first.contains("Download is starting") {
                return Err(AdapterError::invalid_input(
                    "the URL is a file download, not a page (use media_ingest)",
                ));
            }
            return Err(AdapterError::source_unavailable(format!("could not open {url}: {first}")));
        }
    };
    let Some(challenge) = first_match(page, &SEL.challenge).await? else { return Ok(response) };
    ctx.log().info("browser.challenge", &[("url", json!(page.url())), ("selector", json!(challenge))]);
    ctx.needs_human(
        &format!("Challenge on {}. Solve it in the live view, then resume to capture.", page.url()),
        HANDOFF_TIMEOUT_S,
    )
    .await?;
    check_cancelled(ctx)?;
    let deadline = Instant::now() + SETTLE_AFTER_HANDOFF;
    while first_match(page, &SEL.challenge).await?.is_some() {
        if Instant::now() > deadline {
            return Err(AdapterError::new(
                ErrorClass::ChallengeRequired,
                format!("challenge still shown after the hand-off: {challenge}"),
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = page.wait_for_state(LoadState::Load, timeout(timeout_s)).await;
    Ok(response) // the recorder has the document the solved challenge led to
}

/// Let late content arrive: wait for a quiet network, scroll to trigger lazy loading, wait again.
async fn settle(
    ctx: &dyn RunContext,
    page: &dyn BrowserPage,
    settle_s: f64,
    max_scrolls: i128,
) -> Result<(), AdapterError> {
    let _ = page.wait_for_state(LoadState::NetworkIdle, timeout(settle_s)).await;
    check_cancelled(ctx)?;
    let steps = i64::try_from(max_scrolls).unwrap_or(if max_scrolls < 0 { i64::MIN } else { i64::MAX });
    let _ = page.evaluate_with(SCROLL_JS, json!([steps, 250])).await;
    let _ = page.wait_for_state(LoadState::NetworkIdle, timeout(settle_s)).await;
    Ok(())
}

/// headers.json: final URL, redirect chain, response headers and TLS summary (05 §2.5).
async fn headers_doc(
    requested_url: &str,
    final_url: &str,
    response: Option<&dyn PageResponse>,
) -> Result<PyJson, Failure> {
    let Some(response) = response else {
        return Ok(dict([
            ("requested_url", PyJson::str(requested_url)),
            ("final_url", PyJson::str(final_url)),
            ("status", PyJson::Null),
            ("redirect_chain", PyJson::List(Vec::new())),
            ("response_headers", PyJson::List(Vec::new())),
            ("tls", PyJson::Null),
        ]));
    };
    let mut chain = response.redirected_from().await?;
    chain.reverse();
    let chain = chain
        .into_iter()
        .map(|hop| {
            dict([
                ("url", PyJson::str(hop.url)),
                ("status", hop.status.map_or(PyJson::Null, int)),
                ("location", opt_str(hop.location.as_deref())),
            ])
        })
        .collect();
    let tls = match response.security_details().await {
        Ok(details) => tls_summary(details.as_ref())?.unwrap_or(PyJson::Null),
        Err(_) => PyJson::Null,
    };
    let headers = response.headers().await?;
    Ok(dict([
        ("requested_url", PyJson::str(requested_url)),
        ("final_url", PyJson::str(final_url)),
        ("status", int(response.status())),
        ("status_text", PyJson::str(response.status_text())),
        ("redirect_chain", PyJson::List(chain)),
        (
            "response_headers",
            PyJson::List(
                headers
                    .into_iter()
                    .map(|(k, v)| PyJson::List(vec![PyJson::str(k), PyJson::str(v)]))
                    .collect(),
            ),
        ),
        ("tls", tls),
    ]))
}

/// archive.today has no API: submit through the browser and wait for the snapshot page. A CAPTCHA
/// is handed to the operator once.
async fn archive_today(ctx: &dyn RunContext, url: &str) -> Result<Snapshot, Failure> {
    let base = base_url(config(ctx, "archive_today_url")?);
    let page = ctx.browser()?.page();
    ctx.rate().acquire().await?;
    let submit = format!("{base}/submit/?anyway=1&url={}", pyurl::quote(url, ""));
    page.goto_until(&submit, WaitUntil::DomContentLoaded).await?;
    let origin = Instant::now();
    let archive_timeout = |ctx: &dyn RunContext| config_float(ctx, "archive_timeout_s").map(nanos);
    let mut deadline = monotonic(origin) + archive_timeout(ctx)?;
    let mut handed_off = false;
    let mut settle_until: Option<i128> = None;
    while !archive_today_snapshot(&page.url(), &base).map_err(Uncaught::from)? {
        check_cancelled(ctx)?;
        if monotonic(origin) > deadline {
            return Err(AdapterError::timeout(format!(
                "archive.today did not finish in time (last page {})",
                page.url()
            ))
            .into());
        }
        let challenge = first_match(page, &SEL.challenge).await?;
        if let Some(challenge) = challenge
            && settle_until.is_none_or(|until| monotonic(origin) >= until)
        {
            if handed_off {
                return Err(AdapterError::new(
                    ErrorClass::ChallengeRequired,
                    format!("archive.today challenge still shown after the hand-off: {challenge}"),
                )
                .into());
            }
            handed_off = true;
            ctx.needs_human(
                "archive.today asks for a CAPTCHA. Solve it in the live view, then resume.",
                HANDOFF_TIMEOUT_S,
            )
            .await?;
            let until = monotonic(origin) + nanos(SETTLE_AFTER_HANDOFF.as_secs_f64());
            settle_until = Some(until);
            deadline = until + archive_timeout(ctx)?;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let selector = SEL.at_str("archive_today.snapshot_time")?;
    let archived_at =
        page.get_attribute(selector, "datetime", Duration::from_millis(2000)).await.ok().flatten();
    Ok(Snapshot { url: page.url(), archived_at })
}

/// A JSON value as a Python object, for tests that compare bundle documents.
pub fn py_value(value: &Value) -> PyJson {
    to_py(value)
}
