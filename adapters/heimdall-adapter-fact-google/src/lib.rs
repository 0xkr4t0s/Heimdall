//! `fact_google` (MV-010, card W1.6): published fact checks from the Google Fact Check Tools API.
//!
//! A run searches for a claim (`claims:search`), for a public image (`claims:imageSearch`), or for
//! the text of an evidence item, whose first passages are searched one by one. Each answer is
//! captured, and each review in it becomes a [`FactCheckHit`] and an `HdWebResult` with the
//! publisher and the rating.
//!
//! The API key goes in a header, so it is in no URL, capture or message. What is searched leaves for
//! Google under that key's account, so every run is noisy (06 §4).

pub mod input;
pub mod parse;
pub mod text;

use std::collections::HashSet;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, ErrorClass, RunContext, RunSummary,
    cancelled, emit_result, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::registrable_domain;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

pub use input::{FactCheckInput, Subject};
pub use parse::{ENGINE, FactCheckHit};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const LABEL: &str = "Google Fact Check Tools";
const API_KEY: &str = "HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY";
/// Of an evidence item's text, only this much is read; its first passages are what is searched.
const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// Pages asked for in one search, whatever the API keeps offering.
const MAX_PAGES: usize = 5;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("fact_google's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> FactGoogle {
    FactGoogle
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FactGoogle;

fn config_str<'a>(ctx: &'a dyn RunContext, key: &str) -> Option<&'a str> {
    ctx.config().get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .and_then(|n| usize::try_from(n).ok())
    .filter(|n| *n > 0)
    .ok_or_else(|| AdapterError::not_configured(format!("fact_google: {key} must be a positive number")))
}

/// One search: the method, its query and what the answers are filed under.
struct Search<'a> {
    query: &'a str,
    image: bool,
    source_sha256: Option<&'a str>,
}

/// What a run has found so far.
#[derive(Default)]
struct Kept {
    /// Each fact check with the answer that listed it, in the order found.
    hits: Vec<(FactCheckHit, EvidenceRef)>,
    /// Canonical URL and claim: one article may check several claims.
    seen: HashSet<(String, Option<String>)>,
    pages: HashSet<String>,
    answers: i64,
}

/// One request, its answer's body if the API accepted it.
async fn ask(
    ctx: &dyn RunContext,
    url: &str,
    params: Vec<(String, String)>,
) -> Result<(String, Vec<u8>), AdapterError> {
    let key = config_str(ctx, "api_key")
        .ok_or_else(|| AdapterError::not_configured(format!("{LABEL}: set {API_KEY}")))?;
    let mut req = OsmRequest::new(Method::GET, url, LABEL);
    req.params = params;
    req.headers = vec![
        ("X-Goog-Api-Key".to_owned(), key.to_owned()),
        ("Accept".to_owned(), "application/json".to_owned()),
    ];
    req.max_bytes = config_count(ctx, "max_bytes")?;
    let answer = request(ctx, &req).await.map_err(|e| match e.class {
        ErrorClass::Blocked => AdapterError::not_configured(format!(
            "{} (is the API enabled for the key's project, and do the key's restrictions allow it?)",
            e.message
        )),
        _ => e,
    })?;
    match answer.status {
        200 => Ok((answer.url, answer.body)),
        status @ (400 | 401) => {
            let (message, about_key) = parse::parse_refusal(&answer.body);
            Err(if about_key || status == 401 {
                AdapterError::not_configured(format!("{LABEL} refused {API_KEY}: {message}"))
            } else {
                AdapterError::invalid_input(format!("{LABEL} refused the search: {message}"))
            })
        }
        status => Err(AdapterError::parse_error(format!("{LABEL}: HTTP {status}"))),
    }
}

async fn search(
    ctx: &dyn RunContext,
    input: &FactCheckInput,
    search: &Search<'_>,
    kept: &mut Kept,
) -> Result<(), AdapterError> {
    let endpoint = config_str(ctx, "endpoint")
        .ok_or_else(|| AdapterError::not_configured("fact_google: endpoint is empty"))?
        .trim_end_matches('/');
    let (method, field) = if search.image { ("imageSearch", "imageUri") } else { ("search", "query") };
    let wanted = usize::try_from(input.max_results).unwrap_or(0);
    let mut params =
        vec![(field.to_owned(), search.query.to_owned()), ("pageSize".to_owned(), wanted.to_string())];
    for (name, value) in [
        ("languageCode", input.language.clone()),
        ("reviewPublisherSiteFilter", input.publisher_site.clone()),
        ("maxAgeDays", input.max_age_days.map(|n| n.to_string())),
    ] {
        params.extend(value.map(|v| (name.to_owned(), v)));
    }

    let mut found = 0;
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut params = params.clone();
        params.extend(token.take().map(|t| ("pageToken".to_owned(), t)));
        let (url, raw) = ask(ctx, &format!("{endpoint}/claims:{method}"), params).await?;
        let parsed = parse::parse_page(&raw);
        let answer = ctx
            .capture(
                raw.into(),
                CaptureOptions {
                    mime: Some("application/json".to_owned()),
                    source_url: Some(url),
                    original_name: Some(format!("fact_checks_{:02}.json", kept.answers + 1)),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        kept.answers += 1;
        let page = parsed.map_err(|e| AdapterError::parse_error(format!("{LABEL} answer: {e}")))?;
        if page.skipped > 0 {
            ctx.log().info("fact_google.reviews_without_a_page", &[("count", json!(page.skipped))]);
        }
        for mut hit in page.hits {
            if found == wanted {
                return Ok(());
            }
            found += 1;
            if !kept.seen.insert((hit.canonical_url.clone(), hit.claim.clone())) {
                continue; // an earlier passage found it
            }
            hit.rank = found;
            hit.query = search.query.to_owned();
            hit.source_sha256 = search.source_sha256.map(str::to_owned);
            hit.evidence_sha256 = Some(answer.sha256.to_string());
            kept.pages.insert(hit.canonical_url.clone());
            kept.hits.push((hit, answer.clone()));
        }
        token = page.next;
        if token.is_none() || found == wanted {
            break;
        }
    }
    Ok(())
}

/// `Full Fact rates "…" (claimed by …): False`.
pub fn describe(hit: &FactCheckHit) -> String {
    let publisher = hit.publisher.as_deref().or(hit.publisher_site.as_deref()).unwrap_or("Fact check");
    let claim = hit.claim.as_deref().map_or_else(|| "a claim".to_owned(), |c| format!("\"{c}\""));
    let by = hit.claimant.as_deref().map(|c| format!(" (claimed by {c})")).unwrap_or_default();
    format!("{publisher} on {claim}{by}: {}", hit.rating.as_deref().unwrap_or("no rating given"))
}

/// The article as a web result, citing the answer that listed it. Values FtM can't hold (an odd
/// publisher address or date) are left out; the run result keeps them.
async fn emit_web_result(
    ctx: &dyn RunContext,
    hit: &FactCheckHit,
    answer: &EvidenceRef,
) -> Result<(), AdapterError> {
    let domain = hit
        .site_name
        .as_ref()
        .map(|host| registrable_domain(host).ok().flatten().unwrap_or_else(|| host.clone()));
    let mut props = Props::new();
    props
        .set("canonicalUrl", [hit.canonical_url.clone()])
        .set("url", [hit.url.clone()])
        .set("title", hit.title.clone())
        .set("domain", domain)
        .set("firstSeen", hit.review_date.clone())
        .set("engines", [ENGINE])
        .set("publisher", hit.publisher.clone().or_else(|| hit.publisher_site.clone()))
        .set("publisherUrl", hit.publisher_site.as_ref().map(|site| format!("https://{site}")))
        .set("summary", [describe(hit)]);
    let options =
        EmitOptions { evidence: Some(answer.clone()), skip_invalid: true, ..EmitOptions::default() };
    ctx.emit_entity("HdWebResult", &props, options).await?;
    Ok(())
}

/// The passages of an evidence item to search for.
async fn evidence_passages(ctx: &dyn RunContext, sha256: &str) -> Result<Vec<String>, AdapterError> {
    let short = pystr::prefix(sha256, 12);
    let item = ctx
        .read_evidence(sha256)
        .await?
        .ok_or_else(|| AdapterError::invalid_input(format!("no evidence {short}… in this case")))?;
    let unreadable = |e: std::io::Error| {
        AdapterError::source_unavailable(format!("evidence {short}… can't be read: {}", e.kind()))
    };
    let mut data = Vec::new();
    let file = tokio::fs::File::open(&item.path).await.map_err(unreadable)?;
    file.take(MAX_TEXT_BYTES).read_to_end(&mut data).await.map_err(unreadable)?;
    let mime = item.reference.mime.as_str();
    let passages = match text::paragraphs(mime, &data) {
        Some(paragraphs) => text::passages(&paragraphs, config_count(ctx, "max_passages")?),
        None => Vec::new(),
    };
    if passages.is_empty() {
        return Err(AdapterError::invalid_input(format!("evidence {short}… ({mime}) has no text to search")));
    }
    Ok(passages)
}

#[async_trait]
impl Adapter for FactGoogle {
    type Input = FactCheckInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn noisy(&self, _input: &FactCheckInput) -> bool {
        true // the claim, or the evidence's words, leave for a third party
    }

    async fn run(&self, ctx: &dyn RunContext, input: FactCheckInput) -> Result<RunSummary, AdapterError> {
        let (queries, image, source) = match &input.subject {
            Subject::Claim(query) => (vec![query.clone()], false, None),
            Subject::Image(url) => (vec![url.clone()], true, None),
            Subject::Evidence(sha) => (evidence_passages(ctx, sha).await?, false, Some(sha.as_str())),
        };
        let mut kept = Kept::default();
        let mut failed = None;
        for (i, query) in queries.iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            #[allow(clippy::cast_precision_loss)] // a handful of searches
            let pct = 5.0 + 90.0 * i as f64 / queries.len() as f64;
            ctx.progress(pct, &format!("Searching fact checks for {}", pystr::repr(text::cut(query, 80))))
                .await?;
            let subject = Search { query, image, source_sha256: source };
            if let Err(e) = search(ctx, &input, &subject, &mut kept).await {
                failed = Some(e);
                break;
            }
        }
        // An error that is retried runs all searches again, and results given now would then be listed
        // twice. After any other error, what was found before it is kept.
        if let Some(e) = failed.take_if(|e| e.retryable()) {
            return Err(e);
        }
        for (hit, answer) in &kept.hits {
            emit_result(ctx, hit).await?;
            emit_web_result(ctx, hit, answer).await?;
        }
        if let Some(e) = failed {
            return Err(e);
        }
        let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let message = format!(
            "{} on {} for {}",
            count(kept.seen.len(), "fact check", "fact checks"),
            count(kept.pages.len(), "page", "pages"),
            match &input.subject {
                Subject::Claim(query) => pystr::repr(text::cut(query, 80)),
                Subject::Image(_) => "the image".to_owned(),
                Subject::Evidence(_) => count(queries.len(), "passage of the text", "passages of the text"),
            }
        );
        Ok(RunSummary {
            message,
            results: i64::try_from(kept.seen.len()).unwrap_or(i64::MAX),
            evidence: kept.answers,
            tool_version: None,
        })
    }
}
