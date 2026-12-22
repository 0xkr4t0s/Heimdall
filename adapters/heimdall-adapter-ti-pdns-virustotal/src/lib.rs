//! `ti_pdns_virustotal` (TI-001, TI-002, card W2.14): passive DNS from VirusTotal.
//!
//! A domain gives the addresses it has been seen pointing at; an IP address gives the domains seen
//! pointing at it. Each page of the answer is captured, and each resolution in it becomes a
//! [`PassiveDnsHit`] and, in the graph, the `HdDomain`, the `HdIpAddress`, the `HdDnsRecord` and the
//! `HdResolvesTo` between them, dated by when it was seen.
//!
//! The lookup reads what VirusTotal already has; nothing is submitted and the target sees nothing.
//! The API key goes in a header, so it is in no URL, capture or message.

pub mod input;
pub mod parse;

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, OsmResponse, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, ErrorClass, RunContext, RunSummary,
    emit_result,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::registrable_domain;
use serde_json::{Value, json};

pub use input::{PassiveDnsInput, Target};
pub use parse::PassiveDnsHit;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// `HdDnsRecord.source` of what this adapter states.
pub const SOURCE: &str = "virustotal";
const LABEL: &str = "VirusTotal";
const API_KEY: &str = "HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY";
/// The most resolutions VirusTotal lists in one answer.
const PAGE_SIZE: usize = 40;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_pdns_virustotal's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiPdnsVirustotal {
    TiPdnsVirustotal
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TiPdnsVirustotal;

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
    .ok_or_else(|| {
        AdapterError::not_configured(format!("ti_pdns_virustotal: {key} must be a positive number"))
    })
}

/// What a run has found so far.
#[derive(Default)]
struct Found {
    /// Each resolution with the answer that listed it, in the order given.
    hits: Vec<(PassiveDnsHit, EvidenceRef)>,
    seen: HashSet<(String, String)>,
    answers: i64,
    /// VirusTotal has no record of the target.
    unknown: bool,
    total: Option<u64>,
    /// More was offered than was kept.
    more: bool,
    /// The quota ran out before the last page.
    cut_short: bool,
}

async fn ask(ctx: &dyn RunContext, url: &str, cursor: Option<&str>) -> Result<OsmResponse, AdapterError> {
    let key = config_str(ctx, "api_key")
        .ok_or_else(|| AdapterError::not_configured(format!("{LABEL}: set {API_KEY}")))?;
    let mut req = OsmRequest::new(Method::GET, url, LABEL);
    req.params = vec![("limit".to_owned(), PAGE_SIZE.to_string())];
    req.params.extend(cursor.map(|c| ("cursor".to_owned(), c.to_owned())));
    req.headers =
        vec![("x-apikey".to_owned(), key.to_owned()), ("Accept".to_owned(), "application/json".to_owned())];
    req.max_bytes = config_count(ctx, "max_bytes")?;
    let answer = request(ctx, &req).await.map_err(|e| match e.class {
        ErrorClass::Blocked => {
            AdapterError::not_configured(format!("{} (the key may not read passive DNS)", e.message))
        }
        _ => e,
    })?;
    match answer.status {
        200 | 404 => Ok(answer),
        400 => Err(AdapterError::invalid_input(format!(
            "{LABEL} refused the lookup: {}",
            parse::parse_refusal(&answer.body)
        ))),
        401 => Err(AdapterError::not_configured(format!(
            "{LABEL} refused {API_KEY}: {}",
            parse::parse_refusal(&answer.body)
        ))),
        status => Err(AdapterError::parse_error(format!("{LABEL}: HTTP {status}"))),
    }
}

async fn look_up(ctx: &dyn RunContext, input: &PassiveDnsInput) -> Result<Found, AdapterError> {
    let endpoint = config_str(ctx, "endpoint")
        .ok_or_else(|| AdapterError::not_configured("ti_pdns_virustotal: endpoint is empty"))?
        .trim_end_matches('/');
    let collection = match input.target {
        Target::Domain(_) => "domains",
        Target::Ip(_) => "ip_addresses",
    };
    let url = format!("{endpoint}/{collection}/{}/resolutions", input.target.as_str());

    let mut found = Found::default();
    let mut cursor: Option<String> = None;
    // Bounded by the pages that hold `max_results`, whatever cursor the API keeps giving.
    for page_no in 0..input.max_results.div_ceil(PAGE_SIZE) {
        #[allow(clippy::cast_precision_loss)] // at most ten pages
        let pct = 5.0 + 90.0 * (page_no * PAGE_SIZE) as f64 / input.max_results as f64;
        ctx.progress(pct.min(95.0), &format!("Asking {LABEL} about {}", input.target.as_str())).await?;
        let answer = match ask(ctx, &url, cursor.as_deref()).await {
            // A daily quota doesn't come back within a run: what was found is kept.
            Err(e) if e.class == ErrorClass::RateLimited && page_no > 0 => {
                ctx.log().warning("pdns.rate_limited", &[("pages", json!(page_no))]);
                found.cut_short = true;
                return Ok(found);
            }
            answer => answer?,
        };
        let unknown = answer.status == 404;
        let parsed = parse::parse_page(&answer.body, &input.target);
        let evidence = ctx
            .capture(
                answer.body.into(),
                CaptureOptions {
                    mime: Some("application/json".to_owned()),
                    source_url: Some(answer.url),
                    original_name: Some(format!("resolutions_{:02}.json", page_no + 1)),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        found.answers += 1;
        if unknown {
            found.unknown = page_no == 0;
            return Ok(found);
        }
        let page = parsed.map_err(|e| AdapterError::parse_error(format!("{LABEL} answer: {e}")))?;
        if page.skipped > 0 {
            ctx.log().info("pdns.entries_skipped", &[("count", json!(page.skipped))]);
        }
        found.total = found.total.or(page.total);
        for mut hit in page.hits {
            if found.hits.len() == input.max_results {
                found.more = true;
                return Ok(found);
            }
            if !found.seen.insert((hit.domain.clone(), hit.ip_address.clone())) {
                continue;
            }
            hit.rank = found.hits.len() + 1;
            hit.evidence_sha256 = Some(evidence.sha256.to_string());
            found.hits.push((hit, evidence.clone()));
        }
        cursor = page.cursor;
        if cursor.is_none() {
            return Ok(found);
        }
    }
    found.more = true;
    Ok(found)
}

async fn emit(
    ctx: &dyn RunContext,
    schema: &str,
    props: &Props,
    evidence: &EvidenceRef,
) -> Result<String, AdapterError> {
    let options = EmitOptions { evidence: Some(evidence.clone()), ..EmitOptions::default() };
    Ok(ctx.emit_entity(schema, props, options).await?.id)
}

/// States each resolution. The domain and the address are stated once a run, citing the first answer
/// that names them; the record and the link cite the answer that lists them.
async fn emit_graph(ctx: &dyn RunContext, hits: &[(PassiveDnsHit, EvidenceRef)]) -> Result<(), AdapterError> {
    let mut domains: HashMap<&str, String> = HashMap::new();
    let mut addresses: HashMap<&str, String> = HashMap::new();
    for (hit, evidence) in hits {
        let domain = match domains.get(hit.domain.as_str()) {
            Some(id) => id.clone(),
            None => {
                let mut props = Props::new();
                props
                    .set("name", [hit.domain.clone()])
                    .set("registrableDomain", registrable_domain(&hit.domain).ok().flatten());
                let id = emit(ctx, "HdDomain", &props, evidence).await?;
                domains.insert(&hit.domain, id.clone());
                id
            }
        };
        let v6 = hit.ip_address.contains(':');
        let address = match addresses.get(hit.ip_address.as_str()) {
            Some(id) => id.clone(),
            None => {
                let mut props = Props::new();
                props.set("ipAddress", [hit.ip_address.clone()]).set("version", [if v6 { "6" } else { "4" }]);
                let id = emit(ctx, "HdIpAddress", &props, evidence).await?;
                addresses.insert(&hit.ip_address, id.clone());
                id
            }
        };
        let mut record = Props::new();
        record
            .set("domain", [domain.clone()])
            .set("rrtype", [if v6 { "AAAA" } else { "A" }])
            .set("value", [hit.ip_address.clone()])
            .set("lastSeen", hit.seen_at.clone())
            .set("source", [SOURCE]);
        emit(ctx, "HdDnsRecord", &record, evidence).await?;
        let mut link = Props::new();
        // `date`, not `endDate`: that it was seen on a day doesn't say it ended then.
        link.set("domain", [domain]).set("ipAddress", [address]).set("date", hit.seen_at.clone());
        emit(ctx, "HdResolvesTo", &link, evidence).await?;
    }
    Ok(())
}

fn summary_line(input: &PassiveDnsInput, found: &Found) -> String {
    let target = input.target.as_str();
    if found.unknown {
        return format!("{LABEL} has no record of {target}");
    }
    let n = found.hits.len();
    let mut line = match (&input.target, n) {
        (Target::Domain(_), 1) => format!("{target} was seen at 1 address"),
        (Target::Domain(_), _) => format!("{target} was seen at {n} addresses"),
        (Target::Ip(_), 1) => format!("1 domain was seen at {target}"),
        (Target::Ip(_), _) => format!("{n} domains were seen at {target}"),
    };
    if found.cut_short || found.more {
        if let Some(total) = found.total.filter(|total| *total > n as u64) {
            line.push_str(&format!(" of {total} listed"));
        } else {
            line.push_str("; more are listed");
        }
    }
    if found.cut_short {
        line.push_str("; the key's quota ran out");
    }
    line
}

#[async_trait]
impl Adapter for TiPdnsVirustotal {
    type Input = PassiveDnsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: PassiveDnsInput) -> Result<RunSummary, AdapterError> {
        // Nothing is given out before the last page: a retried run would list it twice.
        let found = look_up(ctx, &input).await?;
        for (hit, _) in &found.hits {
            emit_result(ctx, hit).await?;
        }
        emit_graph(ctx, &found.hits).await?;
        Ok(RunSummary {
            message: summary_line(&input, &found),
            results: i64::try_from(found.hits.len()).unwrap_or(i64::MAX),
            evidence: found.answers,
            tool_version: None,
        })
    }
}
