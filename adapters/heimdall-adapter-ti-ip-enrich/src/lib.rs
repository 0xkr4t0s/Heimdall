//! `ti_ip_enrich` (card W2.14; TI-001, TI-002): who is behind an IP address.
//!
//! A run asks three things, and one that fails doesn't cost the others:
//!
//! 1. **Reverse DNS**: the address's PTR names. Whoever holds an address can write any name there,
//!    so each name is asked for its own addresses, and only one that leads back enters the graph.
//! 2. **The announcing network** (AS number, name, prefix), from Team Cymru's DNS zones.
//! 3. **Hosting provider, holder and location**, from ipapi.is. It answers a few lookups a day
//!    without a key, but then doesn't say whether an address is a hosting provider's.
//!
//! The first two go over DNS-over-HTTPS through `ctx.http` (ADR-0025) and are captured as one JSON
//! document; ipapi.is's answer is captured as it came. Each statement cites the one it is from.

pub mod parse;

use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureOptions, EmitOptions, ErrorClass, InputError,
    RunContext, RunSummary, cancelled, check_public_url, emit_result, is_cancelled, pystr,
};
use heimdall_core::canonical::canonical_json;
use heimdall_core::evidence::EvidenceRef;
use heimdall_core::timeutil::{py_isoformat, utcnow};
use heimdall_ftm::Props;
use heimdall_ftm::normalize;
use serde::Serialize;
use serde_json::{Value, json};

use parse::{DnsFailure, Location, Network, Owner};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
pub const API_KEY: &str = "HEIMDALL_ADAPTER__TI_IP_ENRICH__API_KEY";
const RESOLVER: &str = "DNS resolver";
const OWNER: &str = "ipapi.is";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Networks whose name is asked for; an address with more origins than this is an anycast oddity.
const MAX_NETWORKS: usize = 5;
/// ipapi.is estimates the country and sorts networks by itself, so neither is a registry's word.
const ESTIMATE: f64 = 0.8;
/// How long ipapi.is is left alone after a 429 that doesn't say.
const QUOTA_PAUSE: Duration = Duration::from_secs(3600);

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_ip_enrich's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiIpEnrich {
    TiIpEnrich::default()
}

/// The adapter. It remembers when ipapi.is said its daily quota is spent: that service blocks an
/// address that keeps asking for a day.
#[derive(Debug, Clone, Default)]
pub struct TiIpEnrich {
    spent_until: Arc<Mutex<Option<Instant>>>,
}

// ---------- the input ----------

/// A public address, in the form the graph stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpInput {
    pub ip: IpAddr,
}

fn read_ip(value: &Value) -> Result<IpAddr, String> {
    let text = value.as_str().ok_or("Input should be a valid string")?;
    let ip: IpAddr = normalize::ip(text)
        .ok()
        .and_then(|ip| ip.parse().ok())
        .ok_or_else(|| format!("not an IP address: {}", pystr::repr(pystr::prefix(text, 60))))?;
    let host = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
    if ip.is_multicast() || check_public_url(&format!("http://{host}/")).is_err() {
        return Err(format!("{ip} is not a public address, so nobody outside its network knows it"));
    }
    Ok(ip)
}

impl AdapterInput for IpInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of IpInput",
            )]);
        };
        match object.get("ip") {
            None => Err("Field required".to_owned()),
            Some(value) => read_ip(value),
        }
        .map(|ip| Self { ip })
        .map_err(|message| vec![InputError::at("ip", message)])
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"ip": self.ip}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "IpInput",
            "type": "object",
            "properties": {
                "ip": {"type": "string", "title": "IP address", "description": "A public IPv4 or IPv6 address"},
            },
            "required": ["ip"],
        })
    }
}

// ---------- the result ----------

/// A name in the address's reverse DNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReverseName {
    pub name: String,
    /// Whether the name's own addresses include this one; `None` when that couldn't be asked.
    pub leads_back: Option<bool>,
}

/// What a run found out about an address.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IpProfile {
    pub ip: IpAddr,
    pub reverse_dns: Vec<ReverseName>,
    pub networks: Vec<Network>,
    #[serde(flatten)]
    pub owner: Owner,
    /// What couldn't be asked or answered, in words.
    pub missing: Vec<String>,
    pub dns_evidence_sha256: Option<String>,
    pub owner_evidence_sha256: Option<String>,
}

// ---------- requests ----------

fn config_str<'a>(ctx: &'a dyn RunContext, key: &str) -> Option<&'a str> {
    ctx.config().get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn config_url(ctx: &dyn RunContext, key: &str) -> Result<String, AdapterError> {
    config_str(ctx, key)
        .map(str::to_owned)
        .ok_or_else(|| AdapterError::not_configured(format!("ti_ip_enrich: {key} is not set")))
}

/// A whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .and_then(|n| usize::try_from(n).ok())
    .ok_or_else(|| AdapterError::not_configured(format!("ti_ip_enrich: {key} must be a whole number")))
}

/// The DNS questions of a run and what came back.
struct Dns<'a> {
    ctx: &'a dyn RunContext,
    resolver: String,
    max_bytes: usize,
    exchanges: Vec<Value>,
    /// Set once asking on is pointless: rate limited, or the resolver refuses this adapter.
    stopped: Option<AdapterError>,
}

impl Dns<'_> {
    async fn ask(&mut self, name: &str, rrtype: (&str, u64)) -> Result<Vec<String>, AdapterError> {
        if let Some(e) = &self.stopped {
            return Err(e.clone());
        }
        let answer = self.send(name, rrtype).await;
        if let Err(e) = &answer
            && matches!(e.class, ErrorClass::RateLimited | ErrorClass::NotConfigured | ErrorClass::Blocked)
        {
            self.stopped = Some(e.clone());
        }
        answer
    }

    async fn send(&mut self, name: &str, rrtype: (&str, u64)) -> Result<Vec<String>, AdapterError> {
        let mut req = OsmRequest::new(Method::GET, self.resolver.as_str(), RESOLVER);
        req.params = vec![("name".to_owned(), name.to_owned()), ("type".to_owned(), rrtype.0.to_owned())];
        req.headers = vec![("Accept".to_owned(), "application/dns-json".to_owned())];
        req.timeout = REQUEST_TIMEOUT;
        req.max_bytes = self.max_bytes;
        let asked_at = py_isoformat(utcnow());
        let answer = request(self.ctx, &req).await?;
        if answer.status != 200 {
            return Err(AdapterError::not_configured(format!(
                "resolver_url refused the query: HTTP {}",
                answer.status
            )));
        }
        self.exchanges.push(json!({
            "name": name,
            "rrtype": rrtype.0,
            "asked_at": asked_at,
            "answer": String::from_utf8_lossy(&answer.body),
        }));
        parse::dns_records(&answer.body, rrtype.1).map_err(|e| match e {
            DnsFailure::NotDns => AdapterError::parse_error(
                "DNS resolver: the answer is not DNS in JSON (resolver_url must support that format)",
            ),
            DnsFailure::Refused(code) => AdapterError::source_unavailable(format!("{RESOLVER}: {code}")),
        })
    }
}

/// Whether `name` has `ip` among its own addresses.
async fn leads_back(dns: &mut Dns<'_>, name: &str, ip: IpAddr) -> Result<bool, AdapterError> {
    let rrtype = if ip.is_ipv4() { ("A", parse::A) } else { ("AAAA", parse::AAAA) };
    let addresses = dns.ask(name, rrtype).await?;
    Ok(addresses.iter().any(|a| a.parse::<IpAddr>() == Ok(ip)))
}

async fn reverse_dns(
    dns: &mut Dns<'_>,
    ip: IpAddr,
    max_names: usize,
) -> Result<Vec<ReverseName>, AdapterError> {
    let mut names: Vec<ReverseName> = Vec::new();
    for raw in dns.ask(&parse::reverse_name(ip), ("PTR", parse::PTR)).await? {
        let domain = normalize::domain(&raw).ok().filter(|d| d.contains('.'));
        let name = domain.clone().unwrap_or_else(|| raw.trim_end_matches('.').to_owned());
        if name.is_empty() || names.iter().any(|n| n.name == name) {
            continue;
        }
        let leads_back = match domain {
            None => Some(false), // not a name that can have an address
            Some(_) if names.len() >= max_names => None,
            Some(domain) => match leads_back(dns, &domain, ip).await {
                Ok(yes) => Some(yes),
                Err(e) if is_cancelled(&e) => return Err(e),
                Err(_) => None,
            },
        };
        names.push(ReverseName { name, leads_back });
    }
    Ok(names)
}

async fn networks(dns: &mut Dns<'_>, ip: IpAddr) -> Result<Vec<Network>, AdapterError> {
    let mut found = parse::origins(&dns.ask(&parse::origin_name(ip), ("TXT", parse::TXT)).await?);
    for network in found.iter_mut().take(MAX_NETWORKS) {
        match dns.ask(&format!("{}.asn.cymru.com", network.asn), ("TXT", parse::TXT)).await {
            Ok(records) => network.name = parse::as_name(&records),
            Err(e) if is_cancelled(&e) => return Err(e),
            Err(_) => {} // the number stands without its name
        }
    }
    Ok(found)
}

impl TiIpEnrich {
    /// ipapi.is's answer: its address (without the key) and body.
    async fn ask_owner(&self, ctx: &dyn RunContext, ip: IpAddr) -> Result<(String, Vec<u8>), AdapterError> {
        let spent = *self.spent_until.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(left) = spent.and_then(|until| until.checked_duration_since(Instant::now())) {
            return Err(AdapterError::rate_limited(format!("{OWNER}: its daily quota is spent"), Some(left)));
        }
        let key = config_str(ctx, "api_key");
        let mut req = OsmRequest::new(Method::GET, config_url(ctx, "owner_url")?, OWNER);
        req.params = vec![("q".to_owned(), ip.to_string())];
        req.headers = vec![("Accept".to_owned(), "application/json".to_owned())];
        req.headers.extend(key.map(|key| ("X-API-Key".to_owned(), key.to_owned())));
        req.timeout = REQUEST_TIMEOUT;
        req.max_bytes = config_count(ctx, "max_bytes")?;
        match request(ctx, &req).await {
            Ok(answer) if answer.status == 200 => Ok((answer.url, answer.body)),
            Ok(answer) if answer.status == 401 => {
                Err(AdapterError::not_configured(format!("{OWNER} refused {API_KEY}")))
            }
            Ok(answer) => Err(AdapterError::parse_error(format!("{OWNER}: HTTP {}", answer.status))),
            Err(e) if e.class == ErrorClass::RateLimited => {
                let until = Instant::now().checked_add(e.retry_after.unwrap_or(QUOTA_PAUSE));
                *self.spent_until.lock().unwrap_or_else(PoisonError::into_inner) = until;
                Err(AdapterError::rate_limited(format!("{OWNER}: its daily quota is spent"), e.retry_after))
            }
            Err(e) if e.class == ErrorClass::Blocked && key.is_some() => {
                Err(AdapterError::not_configured(format!("{OWNER} refused {API_KEY}")))
            }
            Err(e) => Err(e),
        }
    }
}

// ---------- the graph ----------

async fn capture_json(
    ctx: &dyn RunContext,
    raw: Vec<u8>,
    source_url: String,
    name: &str,
) -> Result<EvidenceRef, AdapterError> {
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        source_url: Some(source_url),
        original_name: Some(name.to_owned()),
        ..CaptureOptions::default()
    };
    ctx.capture(raw.into(), options).await
}

/// The address with these values, citing `evidence`.
async fn emit_address(
    ctx: &dyn RunContext,
    ip: IpAddr,
    values: Props,
    evidence: &EvidenceRef,
    confidence: Option<f64>,
) -> Result<String, AdapterError> {
    let mut props = values;
    props.set("ipAddress", [ip.to_string()]).set("version", [if ip.is_ipv4() { "4" } else { "6" }]);
    let options = EmitOptions {
        evidence: Some(evidence.clone()),
        confidence,
        skip_invalid: true, // e.g. a country FtM doesn't know; the run result keeps it
        ..EmitOptions::default()
    };
    Ok(ctx.emit_entity("HdIpAddress", &props, options).await?.id)
}

fn network_props(networks: &[Network]) -> Props {
    let mut props = Props::new();
    props
        .set("asn", networks.iter().map(|n| n.asn.clone()))
        .set("asnOrg", networks.iter().filter_map(|n| n.name.clone()));
    props
}

async fn emit_name(
    ctx: &dyn RunContext,
    name: &str,
    ip_id: &str,
    evidence: &EvidenceRef,
) -> Result<(), AdapterError> {
    let options = || EmitOptions { evidence: Some(evidence.clone()), ..EmitOptions::default() };
    let mut domain = Props::new();
    domain.set("name", [name]).set("registrableDomain", normalize::registrable_domain(name).ok().flatten());
    let domain_id = ctx.emit_entity("HdDomain", &domain, options()).await?.id;
    let mut link = Props::new();
    link.set("domain", [domain_id.as_str()]).set("ipAddress", [ip_id]);
    ctx.emit_entity("HdResolvesTo", &link, options()).await?;
    Ok(())
}

fn place(location: &Location) -> Option<String> {
    let parts: Vec<&str> = [&location.city, &location.region, &location.country]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn describe(profile: &IpProfile) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(profile.networks.iter().map(|n| match &n.name {
        Some(name) => format!("{} {name}", n.asn),
        None => n.asn.clone(),
    }));
    parts.extend(match (&profile.owner.hosting_provider, &profile.owner.holder) {
        (Some(provider), _) => Some(format!("hosted by {provider}")),
        (None, Some(holder)) => holder.name.as_ref().map(|name| format!("held by {name}")),
        (None, None) => None,
    });
    parts.extend(profile.owner.location.as_ref().and_then(place).map(|p| format!("probably in {p}")));
    parts.extend(profile.reverse_dns.first().map(|n| match n.leads_back {
        Some(true) => format!("name {}", n.name),
        _ => format!("name {} (not confirmed)", n.name),
    }));
    if parts.is_empty() {
        parts.push("nothing found".to_owned());
    }
    parts.extend(profile.missing.iter().cloned());
    format!("{}: {}", profile.ip, parts.join("; "))
}

#[async_trait]
impl Adapter for TiIpEnrich {
    type Input = IpInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: IpInput) -> Result<RunSummary, AdapterError> {
        let ip = input.ip;
        let mut failed: Vec<(&str, AdapterError)> = Vec::new();
        // An error of one part is kept and the run goes on, unless the run was cancelled.
        let mut keep = |part: &'static str, e: AdapterError| {
            if is_cancelled(&e) {
                return Err(e);
            }
            ctx.log().warning("ip_enrich.part_failed", &[("part", json!(part)), ("error", json!(e.message))]);
            failed.push((part, e));
            Ok(())
        };

        let mut dns = Dns {
            ctx,
            resolver: config_url(ctx, "resolver_url")?,
            max_bytes: config_count(ctx, "max_bytes")?,
            exchanges: Vec::new(),
            stopped: None,
        };
        let max_names = config_count(ctx, "max_names")?;
        ctx.progress(5.0, "Asking for the address's names").await?;
        let mut names = Vec::new();
        match reverse_dns(&mut dns, ip, max_names).await {
            Ok(found) => names = found,
            Err(e) => keep("reverse DNS", e)?,
        }
        ctx.progress(35.0, "Asking which network announces it").await?;
        let mut announcing = Vec::new();
        match networks(&mut dns, ip).await {
            Ok(found) => announcing = found,
            Err(e) => keep("the announcing network", e)?,
        }
        let mut evidence = 0;
        let mut dns_ref = None;
        if !dns.exchanges.is_empty() {
            let bundle = json!({"ip": ip, "resolver": dns.resolver, "exchanges": dns.exchanges});
            let raw = canonical_json(&bundle).into_bytes();
            dns_ref = Some(capture_json(ctx, raw, dns.resolver.clone(), "ip_dns.json").await?);
            evidence += 1;
        }

        ctx.progress(65.0, "Asking who holds it and where it is").await?;
        let mut owner = Owner::default();
        let mut owner_ref = None;
        match self.ask_owner(ctx, ip).await {
            Ok((url, raw)) => {
                let read = parse::owner(&raw, ip);
                let reference = capture_json(ctx, raw, url, "ip_owner.json").await?;
                evidence += 1;
                match read {
                    Ok(found) => {
                        owner = found;
                        owner_ref = Some(reference);
                    }
                    Err(e) => {
                        keep("the holder and location", AdapterError::parse_error(format!("{OWNER}: {e}")))?;
                    }
                }
            }
            Err(e) => keep("the holder and location", e)?,
        }
        if failed.len() == 3 {
            // Nothing was learnt. An error that a retry may cure comes first.
            let at = failed.iter().position(|(_, e)| e.retryable()).unwrap_or(0);
            return Err(failed.swap_remove(at).1);
        }
        if ctx.cancelled().is_set() {
            return Err(cancelled());
        }

        // ipapi.is names the network too: used, on its own evidence, where DNS named none.
        let networks_ref = if announcing.is_empty()
            && let Some(network) = owner.network.take()
        {
            announcing.push(network);
            owner_ref.clone()
        } else {
            owner.network = None;
            dns_ref.clone()
        };
        if let Some(reference) = &networks_ref {
            emit_address(ctx, ip, network_props(&announcing), reference, None).await?;
        }
        if let Some(reference) = &owner_ref {
            let place = owner.location.as_ref();
            let mut props = Props::new();
            props
                .set("hostingProvider", owner.hosting_provider.clone())
                .set("country", place.and_then(|l| l.country_code.clone().or_else(|| l.country.clone())));
            emit_address(ctx, ip, props, reference, Some(ESTIMATE)).await?;
        }
        if let Some(reference) = &dns_ref {
            let confirmed: Vec<&ReverseName> = names.iter().filter(|n| n.leads_back == Some(true)).collect();
            if !confirmed.is_empty() {
                let id = emit_address(ctx, ip, Props::new(), reference, None).await?;
                for name in confirmed {
                    emit_name(ctx, &name.name, &id, reference).await?;
                }
            }
        }

        let mut missing: Vec<String> =
            failed.iter().map(|(part, e)| format!("{part} not known ({})", e.message)).collect();
        if owner_ref.is_some() && owner.is_hosting.is_none() {
            missing.push(format!("whether it is a hosting provider's is only told with {API_KEY}"));
        }
        let sha = |r: &Option<EvidenceRef>| r.as_ref().map(|r| r.sha256.to_string());
        let profile = IpProfile {
            ip,
            reverse_dns: names,
            networks: announcing,
            owner,
            missing,
            dns_evidence_sha256: sha(&dns_ref),
            owner_evidence_sha256: sha(&owner_ref),
        };
        emit_result(ctx, &profile).await?;
        Ok(RunSummary { message: describe(&profile), results: 1, evidence, tool_version: None })
    }
}
