//! `ti_rdap` (M4, TI-001; card A3): a domain's registration data over RDAP, into the graph. Port of
//! `backend/heimdall/adapters/ti_rdap/`.
//!
//! The domain one label below its ICANN suffix is looked up (private suffixes are ignored, so
//! `app.herokuapp.com` asks about `herokuapp.com` and `github.io` about itself), at the RDAP service
//! the IANA bootstrap file names for its TLD (RFC 9224). The bootstrap file is fetched through
//! `ctx.http` like everything else and kept by the adapter (one per worker process) for
//! `bootstrap_ttl_s`. When the registry's record links to the registrar's own record (thin
//! registries such as .com do), that is asked as well, since registrant details live there. Each
//! answer is captured as evidence and cited by the statements taken from it.
//!
//! Emits the `HdDomain` (registrar, created/expires/changed dates, name servers) and, when a record
//! names a registrant that isn't redacted, an `Organization` (or `LegalEntity` without an
//! organisation name) with an `UnknownLink` of role "registrant" to the domain. The registrant is
//! emitted once per run, from the registrar's answer when it names one, else the registry's.
//!
//! A TLD without an RDAP service, or a domain the registry doesn't know (404), ends the run with
//! nothing emitted. A registrar that can't be reached only costs its own details.
//!
//! Requests go through [`Transport`]: the run uses [`CtxTransport`] (`ctx.http`, redirects not
//! followed); tests hand [`TiRdap::run_with`] a scripted one, since the sources are HTTPS hosts a
//! loopback mock can't stand in for.

pub mod parse;
pub mod testing;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, EmitOptions, HttpError, InputError, RunContext,
    RunSummary, check_public_url, emit_result, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize;
use serde_json::{Value, json};

use heimdall_adapter_sdk::pyjson::{self, LoadError, PyJson as Py};
pub use parse::{
    Contact, ParseFailure, RdapDomain, Services, base_urls, bootstrap_services, domain_url, parse_domain,
};

/// The manifest, as the reference's `adapter.toml` (a copy; the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_rdap's adapter.toml is valid")
});

pub const ACCEPT_RDAP: &str = "application/rdap+json, application/json;q=0.9";
pub const MAX_REDIRECTS: usize = 3;
/// `timeout=20` of each request (httpx applies it to each wait; here it bounds the request).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// What the catalogue holds: a fresh adapter with an empty bootstrap cache.
pub fn adapter() -> TiRdap {
    TiRdap::default()
}

// ---------- the input ----------

/// The job input (`RdapInput`): a domain, normalised as the graph stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdapInput {
    pub domain: String,
}

impl RdapInput {
    /// The input pydantic would make of `{"domain": domain}`, or its errors.
    pub fn new(domain: &str) -> Result<Self, Vec<InputError>> {
        Self::validate(&json!({ "domain": domain }))
    }
}

impl AdapterInput for RdapInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of RdapInput",
            )]);
        };
        let at = |msg: String| Err(vec![InputError::at("domain", msg)]);
        match object.get("domain") {
            None => at("Field required".to_owned()),
            Some(Value::String(text)) if pystr::len(text) > 253 => {
                at("String should have at most 253 characters".to_owned())
            }
            Some(Value::String(text)) => match normalize::domain(text) {
                Ok(domain) => Ok(Self { domain }),
                Err(e) => at(format!("Value error, {e}")),
            },
            Some(_) => at("Input should be a valid string".to_owned()),
        }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {"domain": {"maxLength": 253, "title": "Domain", "type": "string"}},
            "required": ["domain"],
            "title": "RdapInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({ "domain": self.domain }))
    }
}

// ---------- requests ----------

/// A request that failed before an answer came, as httpx raises it.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// `httpx.TimeoutException`.
    Timeout,
    /// Any other `httpx.HTTPError`, by its class name (`ConnectError`).
    Http(&'static str),
    /// An error the context raised (the rate gate's `Timeout`, no HTTP client).
    Adapter(AdapterError),
}

impl From<HttpError> for Failure {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::Rate(e) => Failure::Adapter(e),
            HttpError::Request(e) if e.is_timeout() => Failure::Timeout,
            HttpError::Request(e) => Failure::Http(heimdall_adapter_sdk::http::request_error_kind(&e)),
        }
    }
}

/// The body of an answer, read chunk by chunk.
#[async_trait]
pub trait Body: Send {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, Failure>;
}

/// An answer's status, the headers the adapter reads, and its body (not read yet).
pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub retry_after: Option<String>,
    pub body: Box<dyn Body>,
}

/// One GET with `Accept: application/rdap+json`, redirects not followed.
#[async_trait]
pub trait Transport: Send + Sync {
    async fn get(&self, url: &str) -> Result<Reply, Failure>;
}

/// The run's transport: `ctx.http`, so the egress route and the rate gate apply to every request.
pub struct CtxTransport<'a>(pub &'a dyn RunContext);

/// A header as httpx gives it: several values joined by `", "`; bytes that aren't ASCII read as
/// UTF-8, else Latin-1.
fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v: &HeaderValue| match std::str::from_utf8(v.as_bytes()) {
            Ok(text) => text.to_owned(),
            Err(_) => v.as_bytes().iter().map(|&b| char::from(b)).collect(),
        })
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

struct ReqwestBody(heimdall_adapter_sdk::reqwest::Response);

#[async_trait]
impl Body for ReqwestBody {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        match self.0.chunk().await {
            Ok(chunk) => Ok(chunk.map(|b| b.to_vec())),
            Err(e) => Err(Failure::from(HttpError::Request(e))),
        }
    }
}

#[async_trait]
impl Transport for CtxTransport<'_> {
    async fn get(&self, url: &str) -> Result<Reply, Failure> {
        let http = self.0.http().map_err(Failure::Adapter)?;
        let response = http
            .get(url)
            .follow_redirects(false)
            .header(ACCEPT, HeaderValue::from_static(ACCEPT_RDAP))
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        Ok(Reply {
            status: response.status().as_u16(),
            location: header(response.headers(), "location"),
            retry_after: header(response.headers(), "retry-after"),
            body: Box::new(ReqwestBody(response)),
        })
    }
}

// ---------- the adapter ----------

/// Why a run stopped: a typed error, or what the reference raises without catching (an internal
/// error there, `ParseError` here with the same text).
#[derive(Debug)]
enum Stop {
    Adapter(AdapterError),
    Crash(String),
}

impl From<AdapterError> for Stop {
    fn from(e: AdapterError) -> Self {
        Stop::Adapter(e)
    }
}

impl From<Stop> for AdapterError {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Adapter(e) => e,
            Stop::Crash(message) => AdapterError::parse_error(message),
        }
    }
}

type Cache = HashMap<String, (Instant, Arc<Services>)>;

/// The adapter. It keeps the bootstrap files it fetched, by URL, for `bootstrap_ttl_s` (the
/// reference keeps them per worker process; the worker holds one adapter).
#[derive(Debug, Clone, Default)]
pub struct TiRdap {
    bootstrap: Arc<Mutex<Cache>>,
}

#[async_trait]
impl Adapter for TiRdap {
    type Input = RdapInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: RdapInput) -> Result<RunSummary, AdapterError> {
        self.run_with(ctx, &CtxTransport(ctx), input).await
    }
}

/// `httpx.URL(url).host`.
fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_owned()))
        .unwrap_or_default()
}

/// A config value as Python holds it, for `str()` and `bool()`.
fn py_of(value: &Value) -> Py {
    match value {
        Value::Null => Py::Null,
        Value::Bool(b) => Py::Bool(*b),
        Value::Number(n) if n.is_f64() => Py::Float(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => Py::Int(n.to_string()),
        Value::String(s) => Py::str(s.clone()),
        Value::Array(items) => Py::List(items.iter().map(py_of).collect()),
        Value::Object(map) => Py::Dict(map.iter().map(|(k, v)| (k.as_str().into(), py_of(v))).collect()),
    }
}

fn bad_config(key: &str, why: &str) -> Stop {
    Stop::Crash(format!("{why} (config {key})"))
}

fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, Stop> {
    ctx.config().get(key).ok_or_else(|| Stop::Crash(format!("KeyError: '{key}'")))
}

/// `int(value)` of a config value.
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<i64, Stop> {
    let invalid = || bad_config(key, "ValueError: invalid literal for int()");
    match config(ctx, key)? {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Ok(i),
            #[allow(clippy::cast_possible_truncation)] // checked to be in range
            (None, Some(f)) if f.is_finite() && f.abs() < 9.2e18 => Ok(f.trunc() as i64),
            _ => Err(invalid()),
        },
        Value::String(text) => {
            let text = pystr::strip(text);
            let (negative, digits) = match text.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, text.strip_prefix('+').unwrap_or(text)),
            };
            let well_formed = !digits.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__")
                && digits.chars().all(|c| c == '_' || pystr::digit_value(c).is_some());
            if !well_formed {
                return Err(invalid());
            }
            let mut value: i64 = 0;
            for c in digits.chars().filter(|&c| c != '_') {
                let d = i64::from(pystr::digit_value(c).unwrap_or(0));
                value = value.checked_mul(10).and_then(|v| v.checked_add(d)).ok_or_else(invalid)?;
            }
            Ok(if negative { -value } else { value })
        }
        _ => Err(bad_config(key, "TypeError: int() argument must be a string or a number")),
    }
}

/// `float(value)` of a config value.
fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, Stop> {
    match config(ctx, key)? {
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => heimdall_adapter_sdk::pyfloat::parse(text)
            .ok_or_else(|| bad_config(key, "ValueError: could not convert string to float")),
        _ => Err(bad_config(key, "TypeError: float() argument must be a string or a real number")),
    }
}

/// `_flag`: a bool as itself, anything else by its text.
fn flag(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            let text = py_of(other).py_str();
            matches!(pystr::strip(&text).to_lowercase().as_str(), "1" | "true" | "yes" | "on")
        }
    }
}

impl TiRdap {
    /// The run, with requests sent through `transport`.
    pub async fn run_with(
        &self,
        ctx: &dyn RunContext,
        transport: &dyn Transport,
        input: RdapInput,
    ) -> Result<RunSummary, AdapterError> {
        Ok(self.run_inner(ctx, transport, &input).await?)
    }

    async fn run_inner(
        &self,
        ctx: &dyn RunContext,
        transport: &dyn Transport,
        input: &RdapInput,
    ) -> Result<RunSummary, Stop> {
        // What the registry has a record of.
        let Some(name) = normalize::icann_registered_domain(&input.domain).ok().flatten() else {
            return Err(AdapterError::invalid_input(format!(
                "{} is a public suffix, not a registered domain",
                input.domain
            ))
            .into());
        };
        let services = self.services(ctx, transport).await?;
        let bases = base_urls(&services, &name);
        let Some(base) = bases.first() else {
            let tld = name.rsplit('.').next().unwrap_or(&name);
            return Ok(summary(format!("no RDAP service for .{tld}"), 0));
        };

        let url = domain_url(base, &name);
        let Some((final_url, raw)) = get(ctx, transport, &url).await? else {
            return Ok(summary(format!("{name} is not registered (the registry answered 404)"), 0));
        };
        let (registry, registry_ref) = take(ctx, &name, &final_url, raw).await?;
        let domain_id = emit_domain(ctx, &name, &registry, &registry_ref).await?;
        let registered = registry.registered_at.as_deref().filter(|s| !s.is_empty()).unwrap_or("?");
        let mut message = format!("{name}: registered {}", pystr::prefix(registered, 10));
        let mut results = 1;
        let mut holder = (registry.clone(), registry_ref.clone());

        if let Some(registrar_url) = registry.registrar_url.as_deref().filter(|u| !u.is_empty())
            && flag(ctx.config().get("follow_registrar"))
            && !ctx.cancelled().is_set()
        {
            let attempt = async {
                let Some((url, raw)) = get(ctx, transport, registrar_url).await? else { return Ok(None) };
                let (registrar, reference) = take(ctx, &name, &url, raw).await?;
                emit_domain(ctx, &name, &registrar, &reference).await?;
                Ok::<_, Stop>(Some((registrar, reference)))
            };
            match attempt.await {
                Ok(None) => {}
                Ok(Some((registrar, reference))) => {
                    results += 1;
                    // The registrar knows its customer best.
                    if registrar.registrant.is_some() {
                        holder = (registrar, reference);
                    }
                }
                // The registry's record stands on its own.
                Err(Stop::Adapter(e)) => {
                    ctx.log().warning(
                        "rdap.registrar_failed",
                        &[
                            ("error", json!(e.class.as_str())),
                            ("detail", json!(pystr::prefix(&e.message, 200))),
                        ],
                    );
                    message.push_str("; the registrar's record could not be read");
                }
                Err(crash) => return Err(crash),
            }
        }
        emit_registrant(ctx, &domain_id, &holder.0, &holder.1).await?;
        Ok(summary(message, results))
    }

    /// The bootstrap file's services, from the cache while it is fresh.
    async fn services(&self, ctx: &dyn RunContext, transport: &dyn Transport) -> Result<Arc<Services>, Stop> {
        let url = py_of(config(ctx, "bootstrap_url")?).py_str();
        let cached = self.bootstrap.lock().unwrap_or_else(PoisonError::into_inner).get(&url).cloned();
        if let Some((at, services)) = cached
            && at.elapsed().as_secs_f64() < config_float(ctx, "bootstrap_ttl_s")?
        {
            return Ok(services);
        }
        let Some((_, raw)) = get(ctx, transport, &url).await? else {
            return Err(AdapterError::source_unavailable("RDAP bootstrap file: HTTP 404").into());
        };
        let data = match pyjson::loads(&raw) {
            Ok(data) => data,
            Err(e @ LoadError::Recursion(_)) => {
                return Err(Stop::Crash(format!("RecursionError: {e}")));
            }
            Err(e @ LoadError::IntTooLong(_)) => return Err(Stop::Crash(format!("ValueError: {e}"))),
            Err(e) => {
                return Err(AdapterError::parse_error(format!("RDAP bootstrap file is not JSON: {e}")).into());
            }
        };
        let services = Arc::new(bootstrap_services(&data).map_err(AdapterError::parse_error)?);
        self.bootstrap
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(url, (Instant::now(), services.clone()));
        Ok(services)
    }
}

fn summary(message: String, results: i64) -> RunSummary {
    RunSummary { message, results, evidence: results, tool_version: None }
}

/// (final URL, body) of a 200, or None for a 404. Redirects are followed by hand, so every hop is
/// checked against internal hosts and must stay on HTTPS (06 §8); registrar links come from third
/// parties. Bodies over `max_bytes` are refused.
async fn get(
    ctx: &dyn RunContext,
    transport: &dyn Transport,
    url: &str,
) -> Result<Option<(String, Vec<u8>)>, Stop> {
    let max_bytes = config_int(ctx, "max_bytes")?;
    let mut url = url.to_owned();
    for hop in 0..=MAX_REDIRECTS {
        check_public_url(&url)?;
        if hop > 0 && !url.starts_with("https://") {
            return Err(
                AdapterError::parse_error(format!("RDAP {}: redirected off HTTPS", host(&url))).into()
            );
        }
        let failed = |f: Failure, url: &str| -> Stop {
            match f {
                Failure::Timeout => AdapterError::timeout(format!("RDAP {} timed out", host(url))).into(),
                Failure::Http(kind) => {
                    AdapterError::source_unavailable(format!("RDAP {}: {kind}", host(url))).into()
                }
                Failure::Adapter(e) => e.into(),
            }
        };
        let mut reply = transport.get(&url).await.map_err(|f| failed(f, &url))?;
        let status = reply.status;
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = &reply.location
        {
            url = heimdall_adapter_sdk::pyurl::urljoin(&url, location)
                .map_err(|e| Stop::Crash(format!("ValueError: {e}")))?;
            continue;
        }
        let h = host(&url);
        match status {
            404 => return Ok(None),
            429 => {
                let retry_after = reply
                    .retry_after
                    .as_deref()
                    .and_then(heimdall_adapter_sdk::pyfloat::parse)
                    .and_then(|s| Duration::try_from_secs_f64(s).ok());
                return Err(AdapterError::rate_limited(format!("RDAP {h}: HTTP 429"), retry_after).into());
            }
            403 => return Err(AdapterError::blocked(format!("RDAP {h}: HTTP 403")).into()),
            s if s >= 500 => {
                return Err(AdapterError::source_unavailable(format!("RDAP {h}: HTTP {s}")).into());
            }
            200 => {}
            s => return Err(AdapterError::parse_error(format!("RDAP {h}: HTTP {s}")).into()),
        }
        let mut body = Vec::new();
        while let Some(chunk) = reply.body.chunk().await.map_err(|f| failed(f, &url))? {
            body.extend_from_slice(&chunk);
            if i64::try_from(body.len()).unwrap_or(i64::MAX) > max_bytes {
                return Err(AdapterError::parse_error(format!(
                    "RDAP {h}: answer bigger than {max_bytes} bytes"
                ))
                .into());
            }
        }
        return Ok(Some((url, body)));
    }
    Err(AdapterError::source_unavailable(format!("RDAP {}: too many redirects", host(&url))).into())
}

/// Capture an answer, then parse it: what the statements rely on is stored even if it turns out
/// not to parse.
async fn take(
    ctx: &dyn RunContext,
    name: &str,
    url: &str,
    raw: Vec<u8>,
) -> Result<(RdapDomain, EvidenceRef), Stop> {
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        source_url: Some(url.to_owned()),
        ..CaptureOptions::default()
    };
    let reference = ctx.capture(raw.as_slice().into(), options).await?;
    let data = match pyjson::loads(&raw) {
        Ok(data) => data,
        Err(e @ LoadError::Recursion(_)) => {
            return Err(Stop::Crash(format!("RecursionError: {e}")));
        }
        Err(e @ LoadError::IntTooLong(_)) => return Err(Stop::Crash(format!("ValueError: {e}"))),
        Err(e) => return Err(AdapterError::parse_error(format!("RDAP answer is not JSON: {e}")).into()),
    };
    let record = match parse_domain(&data, url) {
        Ok(record) => record,
        Err(ParseFailure::Parse(message)) => return Err(AdapterError::parse_error(message).into()),
        Err(ParseFailure::Crash(message)) => return Err(Stop::Crash(message)),
    };
    if record.ldh_name != name {
        return Err(
            AdapterError::parse_error(format!("RDAP answer is for {}, not {name}", record.ldh_name)).into()
        );
    }
    emit_result(ctx, &record).await?;
    Ok((record, reference))
}

async fn emit_domain(
    ctx: &dyn RunContext,
    name: &str,
    record: &RdapDomain,
    reference: &EvidenceRef,
) -> Result<String, Stop> {
    let mut props = Props::new();
    props.set("name", [name]);
    // None under a private suffix (github.io).
    if let Some(registrable) = normalize::registrable_domain(name).ok().flatten() {
        props.set("registrableDomain", [registrable]);
    }
    for (prop, value) in [
        ("registrar", &record.registrar),
        ("createdAt", &record.registered_at),
        ("expiresAt", &record.expires_at),
        ("modifiedAt", &record.changed_at),
    ] {
        if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
            props.set(prop, [value]);
        }
    }
    if !record.nameservers.is_empty() {
        props.set("nameservers", record.nameservers.clone());
    }
    // A value FtM refuses (a date that isn't one) raises `InvalidProps` in the reference, which no
    // `except AdapterError` catches: the run fails, even when it came from the registrar.
    heimdall_ftm::clean_props("HdDomain", &props, None)
        .map_err(|e| Stop::Crash(format!("InvalidProps: {e}")))?;
    let options = EmitOptions { evidence: Some(reference.clone()), ..EmitOptions::default() };
    Ok(ctx.emit_entity("HdDomain", &props, options).await?.id)
}

/// Once per run, from one answer. The link is keyed on (holder, domain, role), so a holder that
/// resolves to the same entity (same email) keeps one link across runs.
async fn emit_registrant(
    ctx: &dyn RunContext,
    domain_id: &str,
    record: &RdapDomain,
    reference: &EvidenceRef,
) -> Result<(), Stop> {
    let Some(registrant) = record.registrant.as_ref().filter(|r| r.known()) else { return Ok(()) };
    let schema = if registrant.org.is_some() { "Organization" } else { "LegalEntity" };
    let mut holder = Props::new();
    holder.set("name", [registrant.org.clone().or_else(|| registrant.name.clone()).unwrap_or_default()]);
    if let Some(email) = registrant.email.as_deref().filter(|e| !e.is_empty()) {
        holder.set("email", [email]);
    }
    if let Some(country) = registrant.country.as_deref().filter(|c| !c.is_empty()) {
        holder.set("country", [country]);
    }
    let options =
        EmitOptions { evidence: Some(reference.clone()), skip_invalid: true, ..EmitOptions::default() };
    let emitted = ctx.emit_entity(schema, &holder, options).await?;
    for reason in &emitted.skipped {
        ctx.log().info("rdap.value_skipped", &[("reason", json!(reason))]);
    }
    let mut link = Props::new();
    link.set("subject", [emitted.id]);
    link.set("object", [domain_id]);
    link.set("role", ["registrant"]);
    ctx.emit_entity(
        "UnknownLink",
        &link,
        EmitOptions { evidence: Some(reference.clone()), ..EmitOptions::default() },
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "ti_rdap");
    }

    #[test]
    fn flags_read_as_python_reads_them() {
        assert!(flag(None));
        assert!(!flag(Some(&json!("false"))));
        assert!(flag(Some(&json!(" YES "))));
        assert!(!flag(Some(&json!(0))));
        assert!(flag(Some(&json!(1))));
    }
}
