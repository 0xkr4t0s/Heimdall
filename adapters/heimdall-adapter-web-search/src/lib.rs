//! `web_search` (GEO-023, card A27): search the open web for a name, a phrase or a shop sign
//! (13 §6). Port of `backend/heimdall/adapters/web_search/`.
//!
//! Flow: open the engine's results page for the terms (a challenge is handed to the operator; an
//! outright refusal fails the run as `Blocked`) → capture it as evidence → parse the ranked results
//! from that same HTML. In read mode, the first N result pages are then opened one by one and the
//! text each shows is kept as text evidence, so it is searchable and can go to entity extraction;
//! a page that can't be read is reported and skipped.
//!
//! The terms go to a third party, so every run is noisy (06 §4) and the geolocation agent treats
//! it as an outside tool. Result links and everything a read page loads are checked against the
//! platform's own network (06 §8): internal addresses are never opened.

pub mod parse;

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, RefusedUrls, RequestFilter, Selectors, WaitOptions, WaitUntil, capture_page, first_match,
    pause_default, wait_for_ready,
};
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, EmitOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, InputError, RunContext, RunSummary,
    cancelled, check_public_url, emit_result, pyfloat, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_core::timeutil::{py_isoformat, utcnow};
use heimdall_ftm::Props;
use heimdall_ftm::normalize::registrable_domain;
use heimdall_geoint_types::lax;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use parse::{ENGINE, WebPageText, WebSearchHit, page_text, parse_results, search_url, target_url};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The DOM knowledge, a copy of the reference's `selectors.yaml` (its lock is beside it).
pub const SELECTORS_YAML: &str = include_str!("../selectors.yaml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("web_search's adapter.toml is valid")
});

/// `SEL`: the adapter's selectors.
pub static SEL: LazyLock<Selectors> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    Selectors::from_yaml(SELECTORS_YAML).expect("web_search's selectors.yaml is valid")
});

/// `MAX_RESULTS`: one results page.
pub const MAX_RESULTS: i64 = 30;
/// `MAX_READ`.
pub const MAX_READ: i64 = 5;
const INNER_TEXT: &str = "() => (document.body ? document.body.innerText : '')";
const REGION_PATTERN: &str = "^[a-z]{2}-[a-z]{2,3}$";

/// What the catalogue holds.
pub fn adapter() -> WebSearch {
    WebSearch
}

/// The adapter. Its results are [`WebSearchHit`] and, in read mode, [`WebPageText`].
#[derive(Debug, Clone, Copy, Default)]
pub struct WebSearch;

/// `WebSearchInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchInput {
    /// The search terms, whitespace collapsed.
    pub query: String,
    /// 1 to 30, default 10.
    pub max_results: i64,
    /// The engine's region code, e.g. "de-de".
    pub region: Option<String>,
    /// Open the first N (0 to 5) result pages and keep their text.
    pub read: i64,
}

impl WebSearchInput {
    /// The terms with defaults for the rest (tests).
    pub fn new(query: &str) -> Self {
        Self { query: query.to_owned(), max_results: 10, region: None, read: 0 }
    }
}

fn bounded_int(
    object: &serde_json::Map<String, Value>,
    field: &str,
    default: i64,
    (low, high): (i64, i64),
    errors: &mut Vec<InputError>,
) -> Option<i64> {
    let Some(raw) = object.get(field) else { return Some(default) };
    match lax::int(raw) {
        Ok(n) if n < low => {
            errors.push(InputError::at(field, format!("Input should be greater than or equal to {low}")));
            None
        }
        Ok(n) if n > high => {
            errors.push(InputError::at(field, format!("Input should be less than or equal to {high}")));
            None
        }
        Ok(n) => Some(n),
        Err(msg) => {
            errors.push(InputError::at(field, msg));
            None
        }
    }
}

/// `" ".join(query.split())`.
fn collapse(text: &str) -> String {
    text.split(pystr::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

impl AdapterInput for WebSearchInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of WebSearchInput",
            )]);
        };
        static REGION: LazyLock<Regex> = LazyLock::new(|| {
            #[allow(clippy::unwrap_used)] // a constant pattern
            Regex::new(REGION_PATTERN).unwrap()
        });
        let mut errors = Vec::new();
        let query = match object.get("query") {
            None => {
                errors.push(InputError::at("query", "Field required"));
                None
            }
            Some(Value::String(s)) => {
                let n = pystr::len(s);
                if n < 1 {
                    errors.push(InputError::at("query", "String should have at least 1 character"));
                    None
                } else if n > 300 {
                    errors.push(InputError::at("query", "String should have at most 300 characters"));
                    None
                } else {
                    let terms = collapse(s);
                    if terms.is_empty() {
                        errors.push(InputError::at("query", "Value error, the search terms are empty"));
                        None
                    } else {
                        Some(terms)
                    }
                }
            }
            Some(_) => {
                errors.push(InputError::at("query", "Input should be a valid string"));
                None
            }
        };
        let max_results = bounded_int(object, "max_results", 10, (1, MAX_RESULTS), &mut errors);
        let region = match object.get("region") {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) if REGION.is_match(s) => Some(Some(s.clone())),
            Some(Value::String(_)) => {
                errors.push(InputError::at(
                    "region",
                    format!("String should match pattern '{REGION_PATTERN}'"),
                ));
                None
            }
            Some(_) => {
                errors.push(InputError::at("region", "Input should be a valid string"));
                None
            }
        };
        let read = bounded_int(object, "read", 0, (0, MAX_READ), &mut errors);
        match (query, max_results, region, read) {
            (Some(query), Some(max_results), Some(region), Some(read)) if errors.is_empty() => {
                Ok(Self { query, max_results, region, read })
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
                "query": {
                    "description": "A name, a phrase or the text of a sign; quote a phrase to match it exactly",
                    "maxLength": 300,
                    "minLength": 1,
                    "title": "Search terms",
                    "type": "string"
                },
                "max_results": {
                    "default": 10,
                    "maximum": MAX_RESULTS,
                    "minimum": 1,
                    "title": "Max results",
                    "type": "integer"
                },
                "region": {
                    "anyOf": [{"pattern": REGION_PATTERN, "type": "string"}, {"type": "null"}],
                    "default": null,
                    "description": "The engine's region code, e.g. \"de-de\" or \"ru-ru\"; empty for no region",
                    "title": "Region"
                },
                "read": {
                    "default": 0,
                    "description": "Open the first N result pages and keep the text each shows as text evidence",
                    "maximum": MAX_READ,
                    "minimum": 0,
                    "title": "Read the first N pages",
                    "type": "integer"
                }
            },
            "required": ["query"],
            "title": "WebSearchInput",
            "type": "object"
        })
    }
}

/// `str(ctx.config[key])` as a float (`float(...)`).
fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, AdapterError> {
    let bad = |shown: &str| {
        AdapterError::parse_error(format!("ValueError: could not convert string to float: {shown}"))
    };
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| bad(&n.to_string())),
        Some(Value::String(s)) => pyfloat::parse(s).ok_or_else(|| bad(&pystr::repr(s))),
        Some(other) => Err(bad(&other.to_string())),
        None => Err(AdapterError::parse_error(format!("KeyError: {}", pystr::repr(key)))),
    }
}

fn config_str(ctx: &dyn RunContext, key: &str) -> String {
    match ctx.config().get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[async_trait]
impl Adapter for WebSearch {
    type Input = WebSearchInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn noisy(&self, _input: &WebSearchInput) -> bool {
        true // the terms leave for a third party
    }

    async fn run(&self, ctx: &dyn RunContext, input: WebSearchInput) -> Result<RunSummary, AdapterError> {
        let sel = &*SEL;
        let page = ctx.browser()?.page();
        let url = search_url(&config_str(ctx, "search_url"), &input.query, input.region.as_deref());
        ctx.rate().acquire().await?; // one search
        ctx.progress(5.0, "Searching the web").await?;
        page.goto_until(&url, WaitUntil::DomContentLoaded).await?;
        wait_for_ready(ctx, sel, sel.at_str("results.ready")?, WaitOptions::default()).await?;
        if first_match(page, &[sel.at_str("results.blocked")?.to_owned()]).await?.is_some() {
            return Err(AdapterError::new(
                ErrorClass::Blocked,
                "the search engine refused this exit; try another egress route or profile",
            ));
        }
        pause_default().await;

        ctx.progress(40.0, "Capturing the results page").await?;
        let capture = capture_page(ctx).await?;
        let wanted = usize::try_from(input.max_results).unwrap_or(0);
        let hits = parse_results(
            &capture.html,
            sel,
            &input.query,
            &page.url(),
            Some(capture.html_ref.sha256.as_str()),
            wanted,
        )?;
        for hit in &hits {
            emit_result(ctx, hit).await?;
        }
        let mut evidence = 2;
        let mut message = format!("{} results for {}", hits.len(), pystr::repr(&input.query));
        let mut results = i64::try_from(hits.len()).unwrap_or(i64::MAX);

        let to_read = &hits[..hits.len().min(usize::try_from(input.read).unwrap_or(0))];
        if !to_read.is_empty() {
            let refused: RefusedUrls = Arc::new(Mutex::new(Vec::new()));
            let filter: RequestFilter = Arc::new(|url: &str| internal(url, false).is_some());
            page.refuse_requests(filter, refused.clone()).await?;
            let outcome = read_all(ctx, page, to_read, &refused).await;
            page.allow_requests().await;
            let read = outcome?;
            let _ = page.goto("about:blank").await;
            evidence += read;
            results += i64::try_from(to_read.len()).unwrap_or(i64::MAX);
            message.push_str(&format!("; read {read} of {} pages", to_read.len()));
        }
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary { message, results, evidence, tool_version: None })
    }
}

/// The read loop inside `_public_only`: the pages read, in order. Returns how many were read.
async fn read_all(
    ctx: &dyn RunContext,
    page: &dyn BrowserPage,
    to_read: &[WebSearchHit],
    refused: &RefusedUrls,
) -> Result<i64, AdapterError> {
    let mut read = 0;
    for (n, hit) in to_read.iter().enumerate() {
        if ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        let pct = 50.0 + 45.0 * (n as f64) / (to_read.len() as f64);
        let shown = hit.site_name.as_deref().filter(|s| !s.is_empty()).unwrap_or(&hit.url);
        ctx.progress(pct, &format!("Reading {shown}")).await?;
        if n > 0 {
            pause_default().await;
        }
        let outcome = read_one(ctx, page, hit, refused).await?;
        emit_result(ctx, &outcome).await?;
        read += i64::from(outcome.text_sha256.is_some());
    }
    Ok(read)
}

/// `_internal`: why `url` may not be opened, or None for a public http(s) address. With `web_only`
/// off, other schemes (data:, blob:, about:) pass: they make no request.
pub fn internal(url: &str, web_only: bool) -> Option<String> {
    if !["http://", "https://", "ws://", "wss://"].iter().any(|p| url.starts_with(p)) {
        return web_only.then(|| "not a web address".to_owned());
    }
    check_public_url(url).err().map(|e| e.message)
}

/// The first line of a Playwright error as the reference quotes it (`str(exc).splitlines()[0]`):
/// the page calls' messages carry the class the reference's exception had as a prefix.
fn playwright_text(e: &AdapterError) -> String {
    let text = e.message.strip_prefix("TimeoutError: ").or_else(|| e.message.strip_prefix("Error: "));
    text.unwrap_or(&e.message).lines().next().unwrap_or_default().to_owned()
}

fn lock(refused: &RefusedUrls) -> std::sync::MutexGuard<'_, Vec<String>> {
    refused.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `_read`: open one result page and keep its visible text. Never fails for a page that can't be
/// read; only the run's own calls (capture, graph) can fail it.
async fn read_one(
    ctx: &dyn RunContext,
    page: &dyn BrowserPage,
    hit: &WebSearchHit,
    refused: &RefusedUrls,
) -> Result<WebPageText, AdapterError> {
    let url = hit.url.as_str();
    let timeout_s = config_float(ctx, "read_timeout_s")?;
    let skipped = |error: String, final_url: Option<String>| {
        ctx.log().info(
            "web_search.read_skipped",
            &[("url", Value::String(url.to_owned())), ("error", Value::String(error.clone()))],
        );
        WebPageText::skipped(hit.rank, url, final_url, error)
    };

    if let Some(why) = internal(url, true) {
        return Ok(skipped(why, None));
    }
    lock(refused).clear();
    let timeout = Duration::try_from_secs_f64(timeout_s).unwrap_or(Duration::ZERO);
    let status = match page.goto_status(url, WaitUntil::DomContentLoaded, timeout).await {
        Ok(status) => status,
        Err(e) if e.class == ErrorClass::Timeout => {
            return Ok(skipped(format!("did not load within {}s", pyfloat::format_g(timeout_s)), None));
        }
        Err(e) => {
            let first = playwright_text(&e);
            let blocked = lock(refused).first().cloned();
            if let Some(blocked) = blocked {
                let host = parse::hostname(&blocked)?.unwrap_or_else(|| "None".to_owned());
                return Ok(skipped(format!("led to an internal address ({host}); not opened"), None));
            }
            if first.contains("Download is starting") {
                return Ok(skipped("a file download, not a page".to_owned(), None));
            }
            return Ok(skipped(format!("could not open: {}", pystr::prefix(&first, 200)), None));
        }
    };
    let final_url = page.url();
    if let Some(why) = internal(&final_url, true) {
        // a redirect the request guard didn't see
        let _ = page.goto("about:blank").await;
        return Ok(skipped(format!("led to an internal address; not read ({why})"), None));
    }
    if let Some(status) = status.filter(|s| *s >= 400) {
        return Ok(skipped(format!("HTTP {status}"), Some(final_url)));
    }
    let _ = page.wait_for_load_state_within(WaitUntil::Load, Duration::from_secs(5)).await;
    let read = async {
        if first_match(page, &SEL.at_list("read.challenge")?).await?.is_some() {
            return Ok(None);
        }
        let title = page.title().await?;
        let body = match page.evaluate(INNER_TEXT).await? {
            Value::String(s) => s,
            Value::Null => "None".to_owned(),
            other => other.to_string(),
        };
        Ok::<_, AdapterError>(Some((title, body)))
    };
    let (title, body) = match read.await {
        Ok(Some(read)) => read,
        Ok(None) => {
            return Ok(skipped(
                "a challenge page; capture it by hand with Page capture".to_owned(),
                Some(final_url),
            ));
        }
        Err(e) if e.class == ErrorClass::NotConfigured => return Err(e),
        Err(e) => {
            let first = playwright_text(&e);
            return Ok(skipped(format!("could not read: {}", pystr::prefix(&first, 200)), Some(final_url)));
        }
    };
    let title = Some(title).filter(|t| !t.is_empty());
    let final_url = page.url();
    if internal(&final_url, true).is_some() {
        // a script moved the page on while it was being read
        return Ok(skipped("led to an internal address; not read".to_owned(), None));
    }
    let max_chars = config_float(ctx, "read_max_chars")?;
    let (text, truncated) = page_text(title.as_deref(), &body, py_int(max_chars)?);
    if text.is_empty() {
        return Ok(skipped("the page shows no text".to_owned(), Some(final_url)));
    }
    let host = parse::hostname(&final_url)?.unwrap_or_else(|| "page".to_owned()).to_lowercase();
    let chars = i64::try_from(pystr::len(&text)).unwrap_or(i64::MAX);
    let reference = ctx
        .capture(
            CaptureData::Bytes(text.into_bytes()),
            CaptureOptions {
                mime: Some("text/plain".to_owned()),
                source_url: Some(final_url.clone()),
                original_name: Some(format!("{:02}-{host}.txt", hit.rank)),
                ..CaptureOptions::default()
            },
        )
        .await?;
    emit(ctx, hit, &final_url, title.as_deref(), &reference).await?;
    Ok(WebPageText {
        rank: hit.rank,
        url: url.to_owned(),
        final_url: Some(final_url),
        title,
        text_sha256: Some(reference.sha256.to_string()),
        chars,
        truncated,
        error: None,
    })
}

/// `int(float(x))`: toward zero; infinity and NaN raise.
fn py_int(value: f64) -> Result<i64, AdapterError> {
    if value.is_nan() {
        return Err(AdapterError::parse_error("ValueError: cannot convert float NaN to integer"));
    }
    if value.is_infinite() {
        return Err(AdapterError::parse_error("OverflowError: cannot convert float infinity to integer"));
    }
    #[allow(clippy::cast_possible_truncation)] // saturates past i64, where Python's int doesn't
    Ok(value.trunc() as i64)
}

/// `domain_of` of `heimdall.fusion` (adapters can't depend on `heimdall-fusion`): the page's
/// registrable domain, or its host when it has none or can't be normalised.
fn domain_of(url: &str) -> Result<Option<String>, AdapterError> {
    let Some(host) = parse::hostname(url)? else { return Ok(None) };
    Ok(Some(match registrable_domain(&host) {
        Ok(Some(domain)) if !domain.is_empty() => domain,
        _ => host,
    }))
}

/// `_emit`: the text read and the web result it documents, as capture_page writes a captured page
/// (GRAPH-001). Results that were only listed stay out of the graph, like reverse image hits.
async fn emit(
    ctx: &dyn RunContext,
    hit: &WebSearchHit,
    final_url: &str,
    title: Option<&str>,
    text: &EvidenceRef,
) -> Result<(), AdapterError> {
    let url = hit.url.as_str();
    let title: Vec<String> =
        title.or(hit.title.as_deref().filter(|t| !t.is_empty())).map(str::to_owned).into_iter().collect();
    let options = || EmitOptions { evidence: Some(text.clone()), ..EmitOptions::default() };
    let mut page = Props::new();
    page.set("title", title.clone())
        .set("sourceUrl", [final_url])
        .set("retrievedAt", [py_isoformat(utcnow())])
        .set("mimeType", ["text/plain"])
        .set("contentHash", [text.sha256.to_string()]);
    let page_id = ctx.emit_entity("HyperText", &page, options()).await?.id;
    let mut urls = vec![url.to_owned()];
    if final_url != url {
        urls.push(final_url.to_owned());
    }
    let mut result = Props::new();
    result
        .set("canonicalUrl", [hit.canonical_url.clone()])
        .set("url", urls)
        .set("title", title)
        .set("domain", domain_of(url)?)
        .set("engines", [hit.engine.clone()])
        .set("proof", [page_id]);
    ctx.emit_entity("HdWebResult", &result, options()).await?;
    Ok(())
}
