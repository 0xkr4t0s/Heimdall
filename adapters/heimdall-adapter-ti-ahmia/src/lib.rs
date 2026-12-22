//! `ti_ahmia` (TI-004, card W2.16): dark web search over Tor.
//!
//! A run asks Ahmia, on its own onion service, and each engine the operator added
//! (`other_engines`) for the search terms. Every result page is captured; each page it lists is an
//! [`OnionHit`], an `HdWebResult`, and the `HdOnionService` it is on. No listed page is opened:
//! `capture_onion` does that when the operator asks.
//!
//! The run refuses every route but Tor (06 §2), and a Tor that is down ends it before anything is
//! sent. The search terms leave for the engines, so every run is noisy (06 §4).

pub mod input;
pub mod parse;

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, OsmResponse, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, RunContext, RunSummary, cancelled,
    emit_result, is_cancelled, pystr, require_tor,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::onion;
use heimdall_ftm::pyurl::{urlencode, urlsplit};
use serde_json::{Value, json};

pub use input::OnionSearchInput;
pub use parse::OnionHit;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// Ahmia's name in results and in `HdWebResult.engines`.
pub const AHMIA: &str = "ahmia";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_ahmia's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiAhmia {
    TiAhmia
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TiAhmia;

/// A search engine of the run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Engine {
    name: String,
    kind: EngineKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EngineKind {
    /// Its base address. The search goes with the hidden fields of its start page's form.
    Ahmia(String),
    /// The address of a search, with `{query}` where the terms go.
    Template(String),
}

fn config_str<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default()
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
    .ok_or_else(|| AdapterError::not_configured(format!("ti_ahmia: {key} must be a positive number")))
}

/// The engines to ask, Ahmia first.
fn engines(ctx: &dyn RunContext) -> Result<Vec<Engine>, AdapterError> {
    let bad = |what: String| AdapterError::not_configured(format!("ti_ahmia: {what}"));
    let endpoint = config_str(ctx, "endpoint").trim_end_matches('/');
    if endpoint.is_empty() {
        return Err(bad("endpoint is empty".to_owned()));
    }
    let mut out = vec![Engine { name: AHMIA.to_owned(), kind: EngineKind::Ahmia(endpoint.to_owned()) }];
    for entry in config_str(ctx, "other_engines").split_whitespace() {
        let (name, url) =
            entry.split_once('=').filter(|(_, url)| url.contains("{query}")).ok_or_else(|| {
                bad(format!("other_engines: {} is not name=address with {{query}}", pystr::repr(entry)))
            })?;
        let named = !name.is_empty()
            && name.len() <= 40
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !named {
            return Err(bad(format!(
                "other_engines: {} is not a name of lower-case letters, digits and _",
                pystr::repr(name)
            )));
        }
        if out.iter().any(|e| e.name == name) {
            return Err(bad(format!("other_engines: two engines are named {name}")));
        }
        out.push(Engine { name: name.to_owned(), kind: EngineKind::Template(url.to_owned()) });
    }
    Ok(out)
}

async fn get(
    ctx: &dyn RunContext,
    engine: &str,
    url: &str,
    params: Vec<(String, String)>,
) -> Result<OsmResponse, AdapterError> {
    let mut req = OsmRequest::new(Method::GET, url, engine);
    req.params = params;
    req.headers = vec![("Accept".to_owned(), "text/html".to_owned())];
    req.timeout = Duration::from_secs(config_count(ctx, "timeout_s")?);
    req.max_bytes = usize::try_from(config_count(ctx, "max_bytes")?).unwrap_or(usize::MAX);
    request(ctx, &req).await
}

fn unexpected(engine: &str, status: u16) -> AdapterError {
    AdapterError::parse_error(format!("{engine}: HTTP {status}"))
}

/// The engine's answer to the search.
async fn ask(ctx: &dyn RunContext, engine: &Engine, query: &str) -> Result<OsmResponse, AdapterError> {
    let name = engine.name.as_str();
    let q = ("q".to_owned(), query.to_owned());
    match &engine.kind {
        EngineKind::Ahmia(endpoint) => {
            let start = get(ctx, name, &format!("{endpoint}/"), Vec::new()).await?;
            if start.status != 200 {
                return Err(unexpected(name, start.status));
            }
            let fields = parse::form_fields(&String::from_utf8_lossy(&start.body)).ok_or_else(|| {
                AdapterError::parse_error("ahmia: its start page has no search form (has the site changed?)")
            })?;
            let params = std::iter::once(q).chain(fields).collect();
            let answer = get(ctx, name, &format!("{endpoint}/search/"), params).await?;
            match answer.status {
                200 => Ok(answer),
                // What it does with a search whose hidden field is missing or too old.
                300..=399 => {
                    Err(AdapterError::source_unavailable("ahmia: sent the search back to its start page"))
                }
                status => Err(unexpected(name, status)),
            }
        }
        EngineKind::Template(template) => {
            // `q=<terms>` as a form would write it, without the name.
            let terms = urlencode(&[q]);
            let url = template.replace("{query}", terms.strip_prefix("q=").unwrap_or(&terms));
            let answer = get(ctx, name, &url, Vec::new()).await?;
            if answer.status == 200 { Ok(answer) } else { Err(unexpected(name, answer.status)) }
        }
    }
}

/// The host of an address without its user, path and port, when it is an onion service.
fn onion_of(url: &str) -> Option<String> {
    onion(&urlsplit(url).ok()?.hostname()?).ok()
}

/// Asks one engine and captures its answer; the hits it lists, and that answer.
async fn search(
    ctx: &dyn RunContext,
    engine: &Engine,
    input: &OnionSearchInput,
) -> Result<(Vec<OnionHit>, EvidenceRef), AdapterError> {
    let answer = ask(ctx, engine, &input.query).await?;
    let html = String::from_utf8_lossy(&answer.body);
    let own = onion_of(&answer.url);
    let max = usize::try_from(input.max_results).unwrap_or(0);
    let mut hits = parse::parse_results(&html, &engine.name, own.as_deref(), max);
    let options = CaptureOptions {
        mime: Some("text/html".to_owned()),
        source_url: Some(answer.url),
        original_name: Some(format!("{}_results.html", engine.name)),
        ..CaptureOptions::default()
    };
    let page = ctx.capture(answer.body.into(), options).await?;
    for hit in &mut hits {
        hit.query.clone_from(&input.query);
        hit.evidence_sha256 = Some(page.sha256.to_string());
    }
    Ok((hits, page))
}

/// The page as a web result and its service, both citing the engine's answer. Values FtM can't hold
/// are left out; the run result keeps them.
async fn emit(ctx: &dyn RunContext, hit: &OnionHit, page: &EvidenceRef) -> Result<(), AdapterError> {
    let cite = || EmitOptions { evidence: Some(page.clone()), skip_invalid: true, ..EmitOptions::default() };
    let mut service = Props::new();
    service
        .set("onionAddress", [hit.onion_address.clone()])
        // The service's own address, so that it can be captured from the graph.
        .set("sourceUrl", [format!("http://{}/", hit.onion_address)]);
    ctx.emit_entity("HdOnionService", &service, cite()).await?;
    let mut result = Props::new();
    result
        .set("canonicalUrl", [hit.canonical_url.clone()])
        .set("url", [hit.url.clone()])
        .set("title", hit.title.clone())
        .set("domain", [hit.onion_address.clone()])
        .set("engines", [hit.engine.clone()])
        .set("summary", hit.description.clone());
    ctx.emit_entity("HdWebResult", &result, cite()).await?;
    Ok(())
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[async_trait]
impl Adapter for TiAhmia {
    type Input = OnionSearchInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn noisy(&self, _input: &OnionSearchInput) -> bool {
        true // the search terms leave for a third party
    }

    async fn run(&self, ctx: &dyn RunContext, input: OnionSearchInput) -> Result<RunSummary, AdapterError> {
        require_tor(ctx.egress())?;
        let engines = engines(ctx)?;
        let mut found: Vec<(Vec<OnionHit>, EvidenceRef)> = Vec::new();
        let mut failed: Vec<AdapterError> = Vec::new();
        for (i, engine) in engines.iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            #[allow(clippy::cast_precision_loss)] // a handful of engines
            let pct = 5.0 + 90.0 * i as f64 / engines.len() as f64;
            ctx.progress(pct, &format!("Asking {} over Tor", engine.name)).await?;
            match search(ctx, engine, &input).await {
                Ok(answer) => found.push(answer),
                Err(e) if is_cancelled(&e) => return Err(e),
                Err(e) => {
                    ctx.log().warning(
                        "ti_ahmia.engine_failed",
                        &[("engine", json!(engine.name)), ("error", json!(e.message))],
                    );
                    failed.push(e);
                }
            }
        }
        // Results are given once every engine was asked, so a run that is retried lists none twice.
        // It is retried only when no engine answered.
        if found.is_empty() {
            let retry = failed.iter().position(AdapterError::retryable).unwrap_or(0);
            return Err(failed.swap_remove(retry));
        }
        let mut results = 0;
        let mut services: BTreeMap<&str, usize> = BTreeMap::new();
        let mut pages: BTreeMap<&str, usize> = BTreeMap::new();
        for (hits, page) in &found {
            for hit in hits {
                emit_result(ctx, hit).await?;
                emit(ctx, hit, page).await?;
                results += 1;
                *services.entry(&hit.onion_address).or_default() += 1;
                *pages.entry(&hit.canonical_url).or_default() += 1;
            }
        }
        let mut message = format!(
            "{} on {} for {}",
            count(pages.len(), "page", "pages"),
            count(services.len(), "onion service", "onion services"),
            pystr::repr(pystr::prefix(&input.query, 80)),
        );
        for e in &failed {
            message.push_str(&format!("; no answer from {}", e.message));
        }
        Ok(RunSummary {
            message,
            results,
            evidence: i64::try_from(found.len()).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }
}
