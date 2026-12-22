//! `ti_urlscan` (TI-005, card W2.15): past scans of a website from urlscan.io's search.
//!
//! A run searches for a domain (and every name under it) or for one address, page by page, newest
//! scan first. Each answer is captured. Each scan becomes a [`WebsiteScan`]; the addresses scanned
//! become `HdWebResult`s, and names in scope become `HdDomain`s joined to the IP addresses they were
//! served from.
//!
//! Search only: this crate asks for no scan, and it opens neither the site nor urlscan's report or
//! picture of it. It works without an API key; one that is set goes in a header, so it is in no URL, capture or message.

pub mod input;
pub mod parse;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, ErrorClass, RunContext, RunSummary,
    cancelled, check_public_url, emit_result, is_cancelled, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::registrable_domain;
use serde_json::{Value, json};

pub use input::{Subject, UrlscanInput};
pub use parse::{ENGINE, WebsiteScan};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const LABEL: &str = "urlscan.io";
const API_KEY: &str = "HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_urlscan's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> Urlscan {
    Urlscan
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Urlscan;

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
    .ok_or_else(|| AdapterError::not_configured(format!("ti_urlscan: {key} must be a positive number")))
}

/// What a run has found so far.
#[derive(Default)]
struct Kept {
    /// Each scan with the answer that listed it, newest first.
    scans: Vec<(WebsiteScan, EvidenceRef)>,
    seen: HashSet<String>,
    answers: i64,
    total: Option<i64>,
    /// How far back urlscan searched, when it says that it is limited.
    limit_days: Option<i64>,
}

/// One search request, its answer's body if urlscan accepted it.
async fn ask(ctx: &dyn RunContext, params: Vec<(String, String)>) -> Result<(String, Vec<u8>), AdapterError> {
    let endpoint = config_str(ctx, "endpoint")
        .ok_or_else(|| AdapterError::not_configured("ti_urlscan: endpoint is empty"))?;
    let mut req = OsmRequest::new(Method::GET, endpoint, LABEL);
    req.params = params;
    req.headers = vec![("Accept".to_owned(), "application/json".to_owned())];
    // urlscan answers without a key too, with a smaller quota.
    req.headers.extend(config_str(ctx, "api_key").map(|key| ("api-key".to_owned(), key.to_owned())));
    req.max_bytes = config_count(ctx, "max_bytes")?;
    let answer = request(ctx, &req).await.map_err(|mut e| {
        if e.class == ErrorClass::Blocked {
            e.message += " (it may not allow this search without a key, or the egress address is blocked)";
        }
        e
    })?;
    let reason = || parse::parse_refusal(&answer.body);
    match answer.status {
        200 => Ok((answer.url, answer.body)),
        400 => Err(AdapterError::invalid_input(format!("{LABEL} refused the search: {}", reason()))),
        401 => Err(AdapterError::not_configured(format!("{LABEL} refused {API_KEY}: {}", reason()))),
        status => Err(AdapterError::parse_error(format!("{LABEL}: HTTP {status}"))),
    }
}

/// Asks for the next page and keeps its scans. The next page's start, if there is one to ask for.
async fn search_page(
    ctx: &dyn RunContext,
    query: &str,
    wanted: usize,
    after: Option<String>,
    kept: &mut Kept,
) -> Result<Option<String>, AdapterError> {
    let size = config_count(ctx, "page_size")?.min(wanted - kept.scans.len());
    let mut params = vec![("q".to_owned(), query.to_owned()), ("size".to_owned(), size.to_string())];
    params.extend(after.clone().map(|a| ("search_after".to_owned(), a)));
    let (url, raw) = ask(ctx, params).await?;
    let parsed = parse::parse_page(&raw);
    let answer = ctx
        .capture(
            raw.into(),
            CaptureOptions {
                mime: Some("application/json".to_owned()),
                source_url: Some(url),
                original_name: Some(format!("urlscan_search_{:02}.json", kept.answers + 1)),
                ..CaptureOptions::default()
            },
        )
        .await?;
    kept.answers += 1;
    let page = parsed.map_err(|e| AdapterError::parse_error(format!("{LABEL} answer: {e}")))?;
    if page.skipped > 0 {
        ctx.log().info("ti_urlscan.scans_without_an_address", &[("count", json!(page.skipped))]);
    }
    kept.total = kept.total.or(page.total);
    kept.limit_days = kept.limit_days.or(page.limit_days);
    for mut scan in page.scans {
        if kept.scans.len() < wanted && kept.seen.insert(scan.scan_id.clone()) {
            scan.rank = kept.scans.len() + 1;
            scan.evidence_sha256 = Some(answer.sha256.to_string());
            kept.scans.push((scan, answer.clone()));
        }
    }
    // A short page is the last one, and one that starts where it was asked to would repeat for ever.
    let more = page.listed >= size && kept.scans.len() < wanted && page.next != after;
    Ok(page.next.filter(|_| more))
}

fn cite(answer: &EvidenceRef) -> EmitOptions {
    // Values FtM can't hold (an odd date or country) are left out; the run result keeps them.
    EmitOptions { evidence: Some(answer.clone()), skip_invalid: true, ..EmitOptions::default() }
}

/// What the scans of one answer say about one page, or about one name on one IP address.
#[derive(Default)]
struct Said<'a> {
    scans: Vec<&'a WebsiteScan>,
}

impl<'a> Said<'a> {
    fn each<F>(&self, value: F) -> BTreeSet<&'a str>
    where
        F: Fn(&'a WebsiteScan) -> Option<&'a String>,
    {
        self.scans.iter().filter_map(|scan| value(scan)).map(String::as_str).collect()
    }
}

/// `scans` by `key` and answer, in the order found, so that every statement cites the answer that
/// makes it.
fn grouped<'a, K: Clone + Eq + std::hash::Hash>(
    scans: &'a [(WebsiteScan, EvidenceRef)],
    key: impl Fn(&WebsiteScan) -> Option<K>,
) -> Vec<(K, &'a EvidenceRef, Said<'a>)> {
    let mut index: HashMap<(K, String), usize> = HashMap::new();
    let mut groups: Vec<(K, &EvidenceRef, Said)> = Vec::new();
    for (scan, answer) in scans {
        let Some(k) = key(scan) else { continue };
        let at = *index.entry((k.clone(), answer.sha256.to_string())).or_insert_with(|| {
            groups.push((k, answer, Said::default()));
            groups.len() - 1
        });
        groups[at].2.scans.push(scan);
    }
    groups
}

/// The scanned addresses as web results, first seen at their earliest scan in this run.
async fn emit_pages(ctx: &dyn RunContext, kept: &Kept) -> Result<usize, AdapterError> {
    let mut first: HashMap<&str, &str> = HashMap::new();
    for (scan, _) in &kept.scans {
        if let Some(at) = scan.scanned_at.as_deref() {
            let earliest = first.entry(&scan.canonical_url).or_insert(at);
            *earliest = at.min(*earliest);
        }
    }
    for (page, answer, said) in grouped(&kept.scans, |s| Some(s.canonical_url.clone())) {
        let earliest = first.get(page.as_str()).copied();
        let mut urls = said.each(|s| Some(&s.url));
        urls.extend(said.each(|s| Some(&s.final_url)));
        let host = input::host_of(&page);
        let mut props = Props::new();
        props
            .set("canonicalUrl", [page.clone()])
            .set("url", urls)
            .set("title", said.each(|s| s.title.as_ref()))
            .set("domain", host.map(|h| registrable_domain(&h).ok().flatten().unwrap_or(h)))
            .set(
                "firstSeen",
                said.each(|s| s.scanned_at.as_ref()).into_iter().find(|at| Some(*at) == earliest),
            )
            .set("engines", [ENGINE]);
        ctx.emit_entity("HdWebResult", &props, cite(answer)).await?;
    }
    let pages: HashSet<&str> = kept.scans.iter().map(|(s, _)| s.canonical_url.as_str()).collect();
    Ok(pages.len())
}

/// The names in scope and the IP addresses they were served from. A site that a scan was redirected
/// to stays out: it is in the web result.
async fn emit_infrastructure(ctx: &dyn RunContext, kept: &Kept, scope: &str) -> Result<(), AdapterError> {
    let in_scope = |url: &str| {
        input::host_of(url)
            .filter(|host| host == scope || host.strip_suffix(scope).is_some_and(|rest| rest.ends_with('.')))
    };
    let mut domains: HashMap<String, String> = HashMap::new();
    for (scan, answer) in &kept.scans {
        for host in [in_scope(&scan.url), in_scope(&scan.final_url)].into_iter().flatten() {
            if domains.contains_key(&host) {
                continue;
            }
            let mut props = Props::new();
            props
                .set("name", [host.clone()])
                .set("registrableDomain", registrable_domain(&host).ok().flatten());
            let id = ctx.emit_entity("HdDomain", &props, cite(answer)).await?.id;
            domains.insert(host, id);
        }
    }
    let served = |s: &WebsiteScan| {
        let ip = s.ip.clone()?;
        let literal = if ip.contains(':') { format!("[{ip}]") } else { ip.clone() };
        check_public_url(&format!("http://{literal}/")).ok()?;
        Some((in_scope(&s.final_url)?, ip))
    };
    for ((host, ip), answer, said) in grouped(&kept.scans, served) {
        let mut address = Props::new();
        address
            .set("ipAddress", [ip.clone()])
            .set("version", [if ip.contains(':') { "6" } else { "4" }])
            .set("asn", said.each(|s| s.asn.as_ref()))
            .set("asnOrg", said.each(|s| s.asn_org.as_ref()))
            .set("country", said.each(|s| s.country.as_ref()));
        let ip_id = ctx.emit_entity("HdIpAddress", &address, cite(answer)).await?.id;
        // The first and last time a scan saw it: observations, not when it began or ended.
        let times = said.each(|s| s.scanned_at.as_ref());
        let seen: BTreeSet<&str> = times.first().into_iter().chain(times.last()).copied().collect();
        let mut link = Props::new();
        link.set("domain", domains.get(&host).cloned()).set("ipAddress", [ip_id]).set("date", seen);
        ctx.emit_entity("HdResolvesTo", &link, cite(answer)).await?;
    }
    Ok(())
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn describe(input: &UrlscanInput, kept: &Kept, pages: usize, stopped: Option<&AdapterError>) -> String {
    let shown: String = input.label().chars().take(80).collect();
    let mut message = format!(
        "{} of {} for {}",
        count(kept.scans.len(), "past scan"),
        count(pages, "page"),
        pystr::repr(&shown)
    );
    if let Some(total) = kept.total.filter(|t| usize::try_from(*t).is_ok_and(|t| t > kept.scans.len())) {
        message += &format!(" (newest of {total}{})", if total >= 10_000 { " or more" } else { "" });
    }
    if let Some(days) = kept.limit_days {
        message += &format!("; urlscan.io searched only the last {days} days");
    }
    if let Some(e) = stopped {
        message += &format!("; stopped early: {}", e.message);
    }
    message
}

#[async_trait]
impl Adapter for Urlscan {
    type Input = UrlscanInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: UrlscanInput) -> Result<RunSummary, AdapterError> {
        let query = input.query();
        let wanted = usize::try_from(input.max_results).unwrap_or(0);
        let mut kept = Kept::default();
        let mut after = None;
        let mut stopped = None;
        // Two more than full pages need, for entries that are left out.
        for _ in 0..wanted.div_ceil(config_count(ctx, "page_size")?) + 2 {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            #[allow(clippy::cast_precision_loss)] // at most 1000 scans
            let pct = 5.0 + 85.0 * kept.scans.len() as f64 / wanted.max(1) as f64;
            ctx.progress(pct, &format!("Searching past scans, {} so far", kept.scans.len())).await?;
            match search_page(ctx, &query, wanted, after.take(), &mut kept).await {
                Ok(Some(next)) => after = Some(next),
                Ok(None) => break,
                // Older pages are missing then, and the message says so: a retry would spend the
                // account's quota on the first pages again.
                Err(e) if !kept.scans.is_empty() && !is_cancelled(&e) => {
                    stopped = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        for (scan, _) in &kept.scans {
            emit_result(ctx, scan).await?;
        }
        let pages = emit_pages(ctx, &kept).await?;
        if let Some(scope) = input.scope() {
            emit_infrastructure(ctx, &kept, &scope).await?;
        }
        Ok(RunSummary {
            message: describe(&input, &kept, pages, stopped.as_ref()),
            results: i64::try_from(kept.scans.len()).unwrap_or(i64::MAX),
            evidence: kept.answers,
            tool_version: None,
        })
    }
}
