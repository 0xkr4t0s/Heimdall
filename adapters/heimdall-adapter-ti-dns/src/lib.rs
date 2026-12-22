//! `ti_dns` (M4, TI-001, card A2): a domain's DNS records, into the graph. Port of
//! `backend/heimdall/adapters/ti_dns/`.
//!
//! Each record type is one DNS-over-HTTPS query (RFC 8484, wire format by POST) to the configured
//! resolver, sent through `ctx.http`, so it leaves through the run's egress route and takes a
//! rate-limit token like any other request; nothing resolves through the worker's own resolver
//! (ADR-0025). The questions and answers of a run are captured as one JSON document (raw wire bytes
//! plus their text form), which every emitted statement cites.
//!
//! Emits `HdDomain` (with `nameservers` from its NS records), an `HdDnsRecord` per record, and for
//! A/AAAA records an `HdIpAddress` with an `HdResolvesTo` from the domain. At the end of a CNAME
//! chain the addresses belong to the chain's last name, which gets its own `HdDomain`; the queried
//! domain resolves to them as well.
//!
//! One record type that fails (resolver error, SERVFAIL) doesn't discard the others; the run fails
//! only when none could be asked, and a 429 stops the run's queries so the source's `retry_after`
//! holds. NXDOMAIN ends the run early with nothing emitted but the evidence, unless the answer
//! carries a CNAME chain (RFC 6604): that dangling CNAME is emitted and named in the run's message.
//!
//! A monitor's check ([`DnsInput::watch`], TI-006, card W3.2; not in the reference) also emits a
//! [`DnsRecordSet`] per type that was answered, so that a type without an answer is never taken for
//! one without records. It fails when no type was answered.

pub mod parse;
pub mod tables;
pub mod wire;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use heimdall_adapter_sdk::context::{CaptureOptions, EmitOptions};
use heimdall_adapter_sdk::reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, InputError, RunContext, RunSummary,
    emit_result,
};
use heimdall_core::canonical::canonical_json;
use heimdall_core::evidence::EvidenceRef;
use heimdall_core::timeutil::{py_isoformat, utcnow};
use heimdall_ftm::Props;
use heimdall_ftm::normalize as n;
use heimdall_geoint_types::lax;
use serde_json::{Value, json};

pub use parse::{
    AnswerError, DnsAnswer, DnsRecord, DnsRecordSet, RRTYPES, make_query, message_text, parse_answer,
    record_sets,
};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_dns's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiDns {
    TiDns
}

const DNS_MESSAGE: &str = "application/dns-message";

const RRTYPE_MSG: &str = "Input should be 'A', 'AAAA', 'CNAME', 'MX', 'NS', 'TXT', 'SOA' or 'CAA'";

/// The job input (`DnsInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsInput {
    /// Normalised as the graph holds a domain (lower case, IDNA, no final dot).
    pub domain: String,
    /// At least one; default all eight.
    pub rrtypes: Vec<String>,
    /// A monitor's check. Set by `heimdall-monitors`, so it isn't in the schema the forms are made from.
    pub watch: bool,
}

impl DnsInput {
    /// An input for `domain` (already normalised) asking for every type.
    pub fn new(domain: &str) -> Self {
        Self { domain: domain.to_owned(), rrtypes: RRTYPES.map(str::to_owned).to_vec(), watch: false }
    }

    /// An input asking for these types.
    pub fn with_types(domain: &str, rrtypes: &[&str]) -> Self {
        Self { rrtypes: rrtypes.iter().map(|t| (*t).to_owned()).collect(), ..Self::new(domain) }
    }
}

fn read_domain(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    // Python counts characters (code points).
    if text.chars().count() > 253 {
        return Err("String should have at most 253 characters".to_owned());
    }
    n::domain(text).map_err(|e| format!("Value error, {}", e.0))
}

fn read_rrtypes(value: &Value, errors: &mut Vec<InputError>) -> Vec<String> {
    let Value::Array(items) = value else {
        errors.push(InputError::at("rrtypes", "Input should be a valid list"));
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut bad = false;
    for (i, item) in items.iter().enumerate() {
        match item.as_str().filter(|t| RRTYPES.contains(t)) {
            Some(t) => out.push(t.to_owned()),
            None => {
                bad = true;
                errors.push(InputError::new(
                    vec!["rrtypes".into(), heimdall_adapter_sdk::LocPart::Index(i)],
                    RRTYPE_MSG,
                ));
            }
        }
    }
    if !bad && out.is_empty() {
        errors.push(InputError::at("rrtypes", "List should have at least 1 item after validation, not 0"));
    }
    out
}

impl AdapterInput for DnsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of DnsInput",
            )]);
        };
        let mut errors = Vec::new();
        let domain = match object.get("domain") {
            None => {
                errors.push(InputError::at("domain", "Field required"));
                String::new()
            }
            Some(value) => read_domain(value).unwrap_or_else(|msg| {
                errors.push(InputError::at("domain", msg));
                String::new()
            }),
        };
        let rrtypes = match object.get("rrtypes") {
            None => RRTYPES.map(str::to_owned).to_vec(),
            Some(value) => read_rrtypes(value, &mut errors),
        };
        let watch = match object.get("watch").map(lax::boolean) {
            None => false,
            Some(Ok(watch)) => watch,
            Some(Err(msg)) => {
                errors.push(InputError::at("watch", msg));
                false
            }
        };
        if errors.is_empty() { Ok(DnsInput { domain, rrtypes, watch }) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        let mut out = json!({"domain": self.domain, "rrtypes": self.rrtypes});
        if self.watch {
            out["watch"] = json!(true);
        }
        Some(out)
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "domain": {"maxLength": 253, "title": "Domain", "type": "string"},
                "rrtypes": {
                    "items": {"enum": RRTYPES, "type": "string"},
                    "minItems": 1,
                    "title": "Record types",
                    "type": "array",
                },
            },
            "required": ["domain"],
            "title": "DnsInput",
            "type": "object",
        })
    }
}

/// httpx 0.28's `Response.is_redirect`: any 3xx status, with or without a `Location`.
fn is_redirect(status: u16) -> bool {
    (300..=399).contains(&status)
}

/// One DoH exchange: the answer's bytes, or the typed error the reference raises.
async fn ask(ctx: &dyn RunContext, resolver: &str, query: &[u8]) -> Result<Vec<u8>, AdapterError> {
    let dns = HeaderValue::from_static(DNS_MESSAGE);
    let resp = ctx
        .http()?
        .post(resolver)
        .header(CONTENT_TYPE, dns.clone())
        .header(ACCEPT, dns)
        .body(query.to_vec())
        .follow_redirects(false)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.into_adapter_error("DNS resolver"))?;
    let status = resp.status().as_u16();
    if status == 429 {
        let retry_after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(heimdall_adapter_sdk::pyfloat::parse)
            .and_then(|s| Duration::try_from_secs_f64(s).ok());
        return Err(AdapterError::rate_limited("DNS resolver: HTTP 429", retry_after));
    }
    if status >= 500 {
        return Err(AdapterError::source_unavailable(format!("DNS resolver: HTTP {status}")));
    }
    if is_redirect(status) {
        // A redirected POST could go anywhere; point resolver_url at the target.
        return Err(AdapterError::not_configured(format!("resolver_url redirects (HTTP {status})")));
    }
    if status != 200 {
        return Err(AdapterError::not_configured(format!("resolver_url refused the query: HTTP {status}")));
    }
    let body = resp
        .bytes()
        .await
        .map_err(|e| heimdall_adapter_sdk::HttpError::Request(e).into_adapter_error("DNS resolver"))?;
    Ok(body.to_vec())
}

/// Failures of one record type that leave the others worth asking.
fn per_type(e: &AdapterError) -> bool {
    matches!(e.class, ErrorClass::SourceUnavailable | ErrorClass::Timeout | ErrorClass::ParseError)
}

fn emit_options(evidence: &EvidenceRef) -> EmitOptions {
    EmitOptions { evidence: Some(evidence.clone()), ..EmitOptions::default() }
}

async fn emit_domain(
    ctx: &dyn RunContext,
    name: &str,
    evidence: &EvidenceRef,
    nameservers: &[String],
) -> Result<String, AdapterError> {
    let mut props = Props::new();
    props.set("name", [name]);
    let registrable = n::registrable_domain(name).map_err(|e| AdapterError::parse_error(e.0))?;
    if let Some(registrable) = registrable.filter(|r| !r.is_empty()) {
        props.set("registrableDomain", [registrable]);
    }
    if !nameservers.is_empty() {
        props.set("nameservers", nameservers.iter().cloned());
    }
    Ok(ctx.emit_entity("HdDomain", &props, emit_options(evidence)).await?.id)
}

async fn emit_records(
    ctx: &dyn RunContext,
    domain: &str,
    records: &[DnsRecord],
    evidence: &EvidenceRef,
) -> Result<(), AdapterError> {
    let nameservers: Vec<String> =
        records.iter().filter(|r| r.name == domain && r.rrtype == "NS").map(|r| r.value.clone()).collect();
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    owners.insert(domain.to_owned(), emit_domain(ctx, domain, evidence, &nameservers).await?);
    let domain_id = owners[domain].clone();
    for record in records {
        emit_result(ctx, record).await?;
        if !owners.contains_key(&record.name) {
            let id = emit_domain(ctx, &record.name, evidence, &[]).await?;
            owners.insert(record.name.clone(), id);
        }
        let owner_id = owners[&record.name].clone();
        let mut props = Props::new();
        props.set("domain", [owner_id.as_str()]);
        props.set("rrtype", [record.rrtype.as_str()]);
        props.set("value", [record.value.as_str()]);
        props.set("source", ["dns"]);
        if let Err(e) = ctx.emit_entity("HdDnsRecord", &props, emit_options(evidence)).await {
            if e.class != ErrorClass::ParseError {
                return Err(e);
            }
            // e.g. a null MX ("0 .")
            ctx.log().info(
                "dns.record_skipped",
                &[("rrtype", json!(record.rrtype)), ("reason", json!(e.message))],
            );
            continue;
        }
        if record.rrtype == "A" || record.rrtype == "AAAA" {
            let version = if record.rrtype == "A" { "4" } else { "6" };
            let mut ip = Props::new();
            ip.set("ipAddress", [record.value.as_str()]);
            ip.set("version", [version]);
            let ip_id = ctx.emit_entity("HdIpAddress", &ip, emit_options(evidence)).await?.id;
            let mut sources = vec![owner_id.clone()];
            if domain_id != owner_id {
                sources.push(domain_id.clone());
            }
            for source in sources {
                let mut link = Props::new();
                link.set("domain", [source]);
                link.set("ipAddress", [ip_id.as_str()]);
                ctx.emit_entity("HdResolvesTo", &link, emit_options(evidence)).await?;
            }
        }
    }
    Ok(())
}

/// Python's `str(value)` for the configured resolver URL.
fn config_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct TiDns;

#[async_trait]
impl Adapter for TiDns {
    type Input = DnsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: DnsInput) -> Result<RunSummary, AdapterError> {
        let resolver = ctx
            .config()
            .get("resolver_url")
            .map(config_text)
            .ok_or_else(|| AdapterError::not_configured("resolver_url is not set"))?;
        let mut rrtypes: Vec<String> = Vec::new();
        for t in &input.rrtypes {
            if !rrtypes.contains(t) {
                rrtypes.push(t.clone());
            }
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut answers: Vec<DnsAnswer> = Vec::new();
        let mut exchanges: Vec<Value> = Vec::new();
        let mut failed: Vec<(String, AdapterError)> = Vec::new();
        let mut not_asked: Vec<String> = Vec::new();
        for (i, rrtype) in rrtypes.iter().enumerate() {
            if ctx.cancelled().is_set() {
                break;
            }
            let query = make_query(&input.domain, rrtype);
            let asked_at = py_isoformat(utcnow());
            let outcome = match ask(ctx, &resolver, &query).await {
                Ok(wire) => match parse_answer(&query, &wire) {
                    Ok(answer) => Ok((wire, answer)),
                    Err(AnswerError::Parse(message)) => Err(AdapterError::parse_error(message)),
                    Err(AnswerError::Crash(name)) => {
                        // The reference lets this exception out of the run.
                        return Err(AdapterError::parse_error(format!(
                            "DNS answer could not be read ({name})"
                        )));
                    }
                },
                Err(e) => Err(e),
            };
            let (wire, answer) = match outcome {
                Ok(pair) => pair,
                Err(e) if e.class == ErrorClass::RateLimited => {
                    if answers.is_empty() {
                        return Err(e); // the runner retries after `retry_after`
                    }
                    // Asking again right away would only be refused again.
                    not_asked = rrtypes[i..].to_vec();
                    ctx.log().warning("dns.rate_limited", &[("not_asked", json!(not_asked))]);
                    break;
                }
                Err(e) if per_type(&e) => {
                    ctx.log().warning(
                        "dns.query_failed",
                        &[("rrtype", json!(rrtype)), ("error", json!(e.class.as_str()))],
                    );
                    failed.push((rrtype.clone(), e));
                    continue;
                }
                Err(e) => return Err(e),
            };
            exchanges.push(json!({
                "rrtype": rrtype,
                "asked_at": asked_at,
                "rcode": answer.rcode,
                "query_b64": b64.encode(&query),
                "answer_b64": b64.encode(&wire),
                "answer_text": message_text(&wire).unwrap_or_default(),
            }));
            #[allow(clippy::cast_precision_loss)] // at most eight types
            let pct = 100.0 * (i + 1) as f64 / rrtypes.len() as f64;
            ctx.progress(pct, &format!("{rrtype}: {}", answer.rcode)).await?;
            let nxdomain = answer.rcode == "NXDOMAIN";
            answers.push(answer);
            if nxdomain {
                break; // every other type gets the same answer
            }
        }
        if answers.is_empty() {
            if let Some((_, first)) = failed.into_iter().next() {
                return Err(first);
            }
            return Ok(RunSummary {
                message: "cancelled before any query".to_owned(),
                ..RunSummary::default()
            });
        }

        let bundle = json!({"domain": input.domain, "resolver": resolver, "exchanges": exchanges});
        let options = CaptureOptions {
            mime: Some("application/json".to_owned()),
            source_url: Some(resolver.clone()),
            ..CaptureOptions::default()
        };
        let evidence = ctx.capture(canonical_json(&bundle).into_bytes().into(), options).await?;
        if input.watch {
            let sets = record_sets(&input.domain, &rrtypes, &answers);
            if sets.is_empty() {
                // Every answer was an error of the domain's own servers, SERVFAIL most often.
                let rcodes: BTreeSet<&str> = answers.iter().map(|a| a.rcode.as_str()).collect();
                let rcodes = rcodes.into_iter().collect::<Vec<_>>().join(", ");
                return Err(AdapterError::source_unavailable(format!(
                    "no DNS answer about {} ({rcodes})",
                    input.domain
                )));
            }
            for (rrtype, values) in sets {
                let evidence_sha256 = evidence.sha256.to_string();
                let set = DnsRecordSet { domain: input.domain.clone(), rrtype, values, evidence_sha256 };
                emit_result(ctx, &set).await?;
            }
        }
        let nxdomain = answers.iter().find(|a| a.rcode == "NXDOMAIN");
        if nxdomain.is_some_and(|a| a.records.is_empty()) {
            return Ok(RunSummary {
                message: format!("{} does not exist (NXDOMAIN)", input.domain),
                evidence: 1,
                ..RunSummary::default()
            });
        }

        // RFC 6604: the rcode is about the end of a CNAME chain, so NXDOMAIN with records is a
        // dangling CNAME, which is worth keeping (a takeover candidate). A CNAME'd name returns its
        // CNAME for every type asked; it is one record (the last one seen, in the first one's place).
        let answered: Vec<&DnsAnswer> =
            answers.iter().filter(|a| a.rcode == "NOERROR" || a.rcode == "NXDOMAIN").collect();
        let mut records: Vec<DnsRecord> = Vec::new();
        for record in answered.iter().flat_map(|a| &a.records) {
            match records
                .iter_mut()
                .find(|r| r.name == record.name && r.rrtype == record.rrtype && r.value == record.value)
            {
                Some(existing) => *existing = record.clone(),
                None => records.push(record.clone()),
            }
        }
        if !answered.is_empty() {
            // SERVFAIL alone says nothing about the domain.
            emit_records(ctx, &input.domain, &records, &evidence).await?;
        }
        let mut message = format!("{} records for {}", records.len(), input.domain);
        if let Some(gone) = nxdomain.and_then(|a| a.records.last()) {
            message.push_str(&format!("; dangling CNAME, {} does not exist", gone.value));
        }
        let mut not_answered: Vec<&str> = failed.iter().map(|(t, _)| t.as_str()).collect();
        not_answered.extend(
            answers
                .iter()
                .filter(|a| a.rcode != "NOERROR" && a.rcode != "NXDOMAIN")
                .map(|a| a.rrtype.as_str()),
        );
        if !not_answered.is_empty() {
            message.push_str(&format!("; no answer for {}", not_answered.join(", ")));
        }
        if !not_asked.is_empty() {
            message.push_str(&format!("; rate limited, not asked: {}", not_asked.join(", ")));
        }
        let results = i64::try_from(records.len()).unwrap_or(i64::MAX);
        Ok(RunSummary { message, results, evidence: 1, tool_version: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        let ti = adapter();
        let meta = Adapter::meta(&ti);
        assert_eq!(meta.name, "ti_dns");
        assert_eq!(meta.config["resolver_url"], json!("https://cloudflare-dns.com/dns-query"));
    }

    #[test]
    fn every_3xx_is_a_redirect() {
        assert!(is_redirect(307));
        assert!(is_redirect(304));
        assert!(!is_redirect(200));
    }
}
