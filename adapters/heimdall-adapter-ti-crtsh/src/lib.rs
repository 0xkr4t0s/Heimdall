//! `ti_crtsh` (TI-001, card A4): certificate-transparency entries for a domain, and the subdomains
//! they name. Port of `backend/heimdall/adapters/ti_crtsh/`.
//!
//! Flow: two JSON queries to crt.sh, one for the domain itself and one for every name under it
//! (`%.<domain>`), each captured as evidence → the domain and every subdomain the entries name become
//! `HdDomain`s citing the answer that listed them (newest first, up to `max_subdomains`) → the newest
//! `max_certificates` certificates are downloaded as PEM, captured, and become `HdCertificate`s keyed
//! by the SHA-256 of their DER bytes, each joined to the in-scope names it covers by
//! `HdUsesCertificate`. The fingerprint cites the PEM; everything else about a certificate (issuer,
//! names, validity, the links) comes from crt.sh's JSON and cites that answer. A precertificate (CT
//! poison extension) is captured and listed but not added to the graph: its fingerprint is not that
//! of the certificate served over TLS. Downloads stop at `download_budget_s` after the run started.
//!
//! crt.sh is slow and often answers 502/503 or an HTML error page under load: those are
//! `SourceUnavailable`, which the runner retries with backoff. A certificate that can't be
//! downloaded is skipped; the run fails only when every download failed for a reason worth retrying.
//!
//! Two things the reference didn't have (TI-006, card W3.2). The start of a name, `acme%`, may stand in
//! for the domain; crt.sh answers a very broad one with only a part of what it has. And a monitor's
//! check ([`CrtShInput::watch`]) reads the listing alone: a [`CtListing`] per certificate, no download
//! and nothing in the graph, so that asking every hour costs crt.sh one query.

pub mod parse;

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, EmitOptions, ErrorClass, HttpError, InputError,
    RunContext, RunSummary, emit_result, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::registrable_domain;
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

pub use parse::{
    CtCertificate, CtEntry, CtListing, CtSubdomain, ParseError, der_of, fingerprint, ftm_time, host_name,
    is_precertificate, newest, parse_entries, scoped_names, subdomains, word,
};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_crtsh's adapter.toml is valid")
});

/// The most certificates a monitor's check reports, the newest first. Every check writes them again,
/// and a new one is among the first.
const MAX_LISTED: usize = 200;

/// What the catalogue holds.
pub fn adapter() -> CrtSh {
    CrtSh
}

/// The job input (`CrtShInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrtShInput {
    /// Normalised, never a public suffix; or the start of a name, `acme%` ([`word`]).
    pub domain: String,
    pub include_expired: bool,
    /// 0 to 100, default 20.
    pub max_certificates: i64,
    /// 0 to 10000, default 1000.
    pub max_subdomains: i64,
    /// A monitor's check: only certificates that haven't expired, as a [`CtListing`] each. Set by
    /// `heimdall-monitors`, so it isn't in the schema the forms are made from.
    pub watch: bool,
}

impl CrtShInput {
    /// An input with the defaults for this (already normalised) domain.
    pub fn new(domain: &str) -> Self {
        Self {
            domain: domain.to_owned(),
            include_expired: true,
            max_certificates: 20,
            max_subdomains: 1000,
            watch: false,
        }
    }
}

const DOMAIN_HELP: &str = "Or the start of a name, such as acme%, to find it in any domain.";

fn read_domain(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    match text.chars().count() {
        0 => return Err("String should have at least 1 character".to_owned()),
        n if n > 253 => return Err("String should have at most 253 characters".to_owned()),
        _ => {}
    }
    if let Some(word) = word(text) {
        return Ok(word);
    }
    if pystr::strip(text).ends_with('%') {
        return Err(format!(
            "Value error, the start of a name needs {} or more letters, digits, dots or hyphens before the %",
            parse::MIN_WORD
        ));
    }
    let Some((name, _)) = host_name(text) else {
        return Err(format!("Value error, not a domain: {}", pystr::repr(text)));
    };
    match registrable_domain(&name) {
        Err(e) => Err(format!("Value error, {e}")),
        // A public suffix ("com", "github.io"): far too broad to ask about.
        Ok(None) => Err(format!("Value error, {name} is a public suffix, not a domain")),
        Ok(Some(_)) => Ok(name),
    }
}

fn read_bounded(value: &Value, min: i64, max: i64) -> Result<i64, String> {
    match lax::int(value)? {
        n if n < min => Err(format!("Input should be greater than or equal to {min}")),
        n if n > max => Err(format!("Input should be less than or equal to {max}")),
        n => Ok(n),
    }
}

fn field<T: Clone>(
    object: &Map<String, Value>,
    name: &str,
    default: T,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> T {
    match object.get(name) {
        None => default,
        Some(value) => read(value).unwrap_or_else(|msg| {
            errors.push(InputError::at(name, msg));
            default
        }),
    }
}

impl AdapterInput for CrtShInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CrtShInput",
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
        let input = CrtShInput {
            domain,
            include_expired: field(object, "include_expired", true, &mut errors, lax::boolean),
            max_certificates: field(object, "max_certificates", 20, &mut errors, |v| read_bounded(v, 0, 100)),
            max_subdomains: field(object, "max_subdomains", 1000, &mut errors, |v| {
                read_bounded(v, 0, 10_000)
            }),
            watch: field(object, "watch", false, &mut errors, lax::boolean),
        };
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn dump(&self) -> Option<Value> {
        let mut out = json!({
            "domain": self.domain,
            "include_expired": self.include_expired,
            "max_certificates": self.max_certificates,
            "max_subdomains": self.max_subdomains,
        });
        if self.watch {
            out["watch"] = json!(true);
        }
        Some(out)
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "domain": {
                    "description": DOMAIN_HELP,
                    "maxLength": 253, "minLength": 1, "title": "Domain", "type": "string",
                },
                "include_expired": {"default": true, "title": "Include Expired", "type": "boolean"},
                "max_certificates": {
                    "default": 20, "maximum": 100, "minimum": 0,
                    "title": "Certificates to download", "type": "integer",
                },
                "max_subdomains": {
                    "default": 1000, "maximum": 10000, "minimum": 0,
                    "title": "Subdomains to add to the graph", "type": "integer",
                },
            },
            "required": ["domain"],
            "title": "CrtShInput",
            "type": "object",
        })
    }
}

// ---------- config ----------

fn config<'a>(ctx: &'a dyn RunContext, key: &str) -> Result<&'a Value, AdapterError> {
    ctx.config()
        .get(key)
        .ok_or_else(|| AdapterError::not_configured(format!("ti_crtsh: config {key} is missing")))
}

/// `float(ctx.config[key])`.
fn config_float(ctx: &dyn RunContext, key: &str) -> Result<f64, AdapterError> {
    let value = config(ctx, key)?;
    let parsed = match value {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => lax::float(&Value::String(s.clone())).ok(),
        _ => None,
    };
    parsed.ok_or_else(|| AdapterError::not_configured(format!("ti_crtsh: config {key} is not a number")))
}

/// `int(ctx.config[key])`.
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<i64, AdapterError> {
    let value = config(ctx, key)?;
    #[allow(clippy::cast_possible_truncation)] // `int(float)` truncates
    let parsed = match value {
        Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
        }
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => pystr::strip(s).replace('_', "").parse::<i64>().ok(),
        _ => None,
    };
    parsed.ok_or_else(|| AdapterError::not_configured(format!("ti_crtsh: config {key} is not an integer")))
}

/// `str(ctx.config[key])`.
fn config_str(ctx: &dyn RunContext, key: &str) -> Result<String, AdapterError> {
    Ok(match config(ctx, key)? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

/// Python's `format(x, "g")`: six significant digits, trailing zeros dropped, an exponent from 1e-5
/// down or 1e6 up.
pub fn py_g(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    if !x.is_finite() {
        return if x.is_nan() {
            "nan".to_owned()
        } else if x > 0.0 {
            "inf".to_owned()
        } else {
            "-inf".to_owned()
        };
    }
    let sci = format!("{x:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() }
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exp.unsigned_abs())
    } else {
        let decimals = usize::try_from(5 - exp).unwrap_or(0);
        trim(&format!("{x:.decimals$}"))
    }
}

// ---------- the adapter ----------

/// Why a certificate was skipped, and whether another try later could work.
struct Skip {
    reason: String,
    retryable: bool,
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct CrtSh;

fn evidence(r: &EvidenceRef) -> EmitOptions {
    EmitOptions { evidence: Some(r.clone()), ..EmitOptions::default() }
}

impl CrtSh {
    /// One GET to crt.sh (`ctx.http` takes the rate-limit token): the body and the URL it came from.
    async fn get(
        ctx: &dyn RunContext,
        params: Vec<(String, String)>,
        timeout_s: f64,
    ) -> Result<(Vec<u8>, String), AdapterError> {
        let is_download = params.iter().any(|(k, _)| k == "d");
        let max_bytes = config_int(ctx, "max_json_mb")?.saturating_mul(1024 * 1024);
        let url = config_str(ctx, "base_url")? + "/";
        let mut request = ctx.http()?.get(&url).query(params);
        if let Ok(timeout) = Duration::try_from_secs_f64(timeout_s) {
            request = request.timeout(timeout);
        }
        let failed = |e: HttpError| match e {
            HttpError::Rate(e) => e,
            HttpError::Request(e) if e.is_timeout() => {
                AdapterError::timeout(format!("crt.sh did not answer within {}s", py_g(timeout_s)))
            }
            HttpError::Request(e) => AdapterError::source_unavailable(format!(
                "crt.sh: {}",
                heimdall_adapter_sdk::http::request_error_kind(&e)
            )),
        };
        let mut resp = request.send().await.map_err(failed)?;
        let status = resp.status().as_u16();
        if status == 429 {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<f64>().ok())
                .and_then(|s| Duration::try_from_secs_f64(s).ok());
            return Err(AdapterError::rate_limited("crt.sh: HTTP 429", retry_after));
        }
        if status >= 500 {
            return Err(AdapterError::source_unavailable(format!("crt.sh: HTTP {status}")));
        }
        // crt.sh gives a 404 now and then for what it serves a minute later. A question's is worth
        // another try (a name without certificates is an empty list); a download's is skipped, as in
        // the reference, and doesn't fail the run.
        if status == 404 && is_download {
            return Err(AdapterError::invalid_input("crt.sh: not found"));
        }
        if status != 200 {
            return Err(AdapterError::source_unavailable(format!("crt.sh: HTTP {status}")));
        }
        let final_url = resp.url().to_string();
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| failed(HttpError::Request(e)))? {
            body.extend_from_slice(&chunk);
            if i64::try_from(body.len()).unwrap_or(i64::MAX) > max_bytes {
                return Err(AdapterError::source_unavailable(format!(
                    "crt.sh answer bigger than {max_bytes} bytes"
                )));
            }
        }
        Ok((body, final_url))
    }

    async fn certificate(
        ctx: &dyn RunContext,
        entry: &CtEntry,
    ) -> Result<Result<(CtCertificate, EvidenceRef), Skip>, AdapterError> {
        let timeout_s = config_float(ctx, "cert_timeout_s")?;
        let (raw, url) = match Self::get(ctx, vec![("d".to_owned(), entry.id.to_string())], timeout_s).await {
            Ok(got) => got,
            Err(e) if matches!(e.class, ErrorClass::SourceUnavailable | ErrorClass::Timeout) => {
                return Ok(Err(Skip { reason: e.message, retryable: true }));
            }
            Err(e) if e.class == ErrorClass::InvalidInput => {
                return Ok(Err(Skip { reason: e.message, retryable: false }));
            }
            Err(e) => return Err(e),
        };
        let der = match der_of(&raw) {
            Ok(der) => der,
            Err(ParseError(reason)) => return Ok(Err(Skip { reason, retryable: false })),
        };
        let options = CaptureOptions {
            mime: Some("application/x-pem-file".to_owned()),
            source_url: Some(url),
            ..CaptureOptions::default()
        };
        let pem = ctx.capture(raw.into(), options).await?;
        let cert = CtCertificate {
            crtsh_id: entry.id,
            sha256: fingerprint(&der),
            serial: entry.serial_number.clone(),
            issuer: entry.issuer_name.clone(),
            subject: entry.common_name.clone(),
            names: entry.identities(),
            not_before: entry.not_before,
            not_after: entry.not_after,
            entry_timestamp: entry.entry_timestamp,
            precertificate: is_precertificate(&der),
            evidence_sha256: pem.sha256.to_string(),
        };
        Ok(Ok((cert, pem)))
    }
}

impl CrtSh {
    /// The rest of a monitor's check.
    async fn list(
        ctx: &dyn RunContext,
        entries: &[CtEntry],
        cited: &HashMap<i64, EvidenceRef>,
        answers: usize,
    ) -> Result<RunSummary, AdapterError> {
        let base = config_str(ctx, "base_url")?;
        let listed = newest(entries, MAX_LISTED);
        for entry in &listed {
            let listing = CtListing {
                crtsh_id: entry.id,
                url: format!("{base}/?id={}", entry.id),
                issuer: entry.issuer_name.clone(),
                serial: entry.serial_number.clone(),
                subject: entry.common_name.clone(),
                names: entry.identities(),
                not_before: entry.not_before,
                not_after: entry.not_after,
                entry_timestamp: entry.entry_timestamp,
                evidence_sha256: cited[&entry.id].sha256.to_string(),
            };
            emit_result(ctx, &listing).await?;
        }
        let mut message = format!("{} certificates listed", entries.len());
        if listed.len() < entries.len() {
            message.push_str(&format!("; compared the {} newest", listed.len()));
        }
        Ok(RunSummary {
            message,
            results: i64::try_from(listed.len()).unwrap_or(i64::MAX),
            evidence: i64::try_from(answers).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }
}

/// `HdDomain`s emitted in this run, by name.
struct Domains {
    ids: HashMap<String, String>,
}

impl Domains {
    async fn emit(
        &mut self,
        ctx: &dyn RunContext,
        name: &str,
        cite: &EvidenceRef,
    ) -> Result<String, AdapterError> {
        if let Some(id) = self.ids.get(name) {
            return Ok(id.clone());
        }
        let mut props = Props::new();
        props.set("name", [name]);
        if let Ok(Some(registrable)) = registrable_domain(name) {
            props.set("registrableDomain", [registrable]);
        }
        let id = ctx.emit_entity("HdDomain", &props, evidence(cite)).await?.id;
        self.ids.insert(name.to_owned(), id.clone());
        Ok(id)
    }
}

#[async_trait]
impl Adapter for CrtSh {
    type Input = CrtShInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    #[allow(clippy::too_many_lines)] // one flow, as the reference's `run`
    async fn run(&self, ctx: &dyn RunContext, input: CrtShInput) -> Result<RunSummary, AdapterError> {
        let started = Instant::now();
        let root = input.domain.as_str();
        let queries = if root.ends_with('%') {
            vec![root.to_owned()]
        } else if input.watch {
            // Both questions had the same answer, the domain's own certificates in it, on the two
            // domains compared on 2026-12-22. crt.sh fails so often that one is a better check than two.
            vec![format!("%.{root}")]
        } else {
            vec![root.to_owned(), format!("%.{root}")]
        };
        let mut entries: Vec<CtEntry> = Vec::new();
        let mut cited: HashMap<i64, EvidenceRef> = HashMap::new(); // crt.sh ID → the answer that listed it first
        let mut answers: Vec<EvidenceRef> = Vec::new();
        for query in queries {
            if ctx.cancelled().is_set() {
                return Ok(RunSummary {
                    message: "cancelled".to_owned(),
                    results: 0,
                    evidence: i64::try_from(answers.len()).unwrap_or(0),
                    tool_version: None,
                });
            }
            let mut params = vec![
                ("q".to_owned(), query),
                ("output".to_owned(), "json".to_owned()),
                ("deduplicate".to_owned(), "Y".to_owned()),
            ];
            if input.watch || !input.include_expired {
                params.push(("exclude".to_owned(), "expired".to_owned()));
            }
            let (raw, url) = Self::get(ctx, params, config_float(ctx, "query_timeout_s")?).await?;
            let options = CaptureOptions {
                mime: Some("application/json".to_owned()),
                source_url: Some(url),
                ..CaptureOptions::default()
            };
            let answer = ctx.capture(raw.as_slice().into(), options).await?;
            answers.push(answer.clone());
            // crt.sh's own timeout page: worth another try later.
            let found = parse_entries(&raw)
                .map_err(|ParseError(msg)| AdapterError::source_unavailable(format!("crt.sh: {msg}")))?;
            for entry in found {
                if let std::collections::hash_map::Entry::Vacant(slot) = cited.entry(entry.id) {
                    slot.insert(answer.clone());
                    entries.push(entry);
                }
            }
        }
        ctx.progress(10.0, &format!("{} CT entries", entries.len())).await?;

        if input.watch {
            return Self::list(ctx, &entries, &cited, answers.len()).await;
        }

        let mut domains = Domains { ids: HashMap::new() };
        if !root.ends_with('%') {
            domains.emit(ctx, root, &answers[0]).await?;
        }
        // The first entry naming a name is the answer it cites.
        let mut first_cite: HashMap<String, &EvidenceRef> = HashMap::new();
        for entry in &entries {
            for name in scoped_names(entry, root) {
                first_cite.entry(name).or_insert(&cited[&entry.id]);
            }
        }
        let subs = subdomains(&entries, root);
        let max_subdomains = usize::try_from(input.max_subdomains).unwrap_or(0);
        for sub in subs.iter().take(max_subdomains) {
            if ctx.cancelled().is_set() {
                break;
            }
            domains.emit(ctx, &sub.name, first_cite[&sub.name]).await?;
            emit_result(ctx, sub).await?;
        }

        let (mut certs, mut precerts, mut retryable, mut tried) = (0usize, 0usize, 0usize, 0usize);
        let mut out_of_time = false;
        let picked = newest(&entries, usize::try_from(input.max_certificates).unwrap_or(0));
        let budget = config_float(ctx, "download_budget_s")?;
        for (i, entry) in picked.iter().enumerate() {
            if ctx.cancelled().is_set() {
                break;
            }
            if started.elapsed().as_secs_f64() > budget {
                out_of_time = true;
                break;
            }
            tried += 1;
            let (cert, pem) = match Self::certificate(ctx, entry).await? {
                Ok(got) => got,
                Err(skip) => {
                    retryable += usize::from(skip.retryable);
                    ctx.log().info(
                        "crtsh.cert_skipped",
                        &[("crtsh_id", json!(entry.id)), ("reason", json!(skip.reason))],
                    );
                    continue;
                }
            };
            emit_result(ctx, &cert).await?;
            if cert.precertificate {
                precerts += 1;
                continue;
            }
            let listing = &cited[&entry.id];
            let mut fingerprint_props = Props::new();
            fingerprint_props.set("sha256", [cert.sha256.as_str()]);
            let cert_id = ctx.emit_entity("HdCertificate", &fingerprint_props, evidence(&pem)).await?.id;
            // crt.sh leaves some fields null: only what it gave is stated.
            let mut listed = Props::new();
            let single = [
                ("sha256", Some(cert.sha256.clone())),
                ("serial", cert.serial.clone()),
                ("issuer", cert.issuer.clone()),
                ("subject", cert.subject.clone()),
            ];
            for (name, value) in single {
                if let Some(value) = value.filter(|v| !v.is_empty()) {
                    listed.set(name, [value]);
                }
            }
            if !cert.names.is_empty() {
                listed.set("sans", cert.names.clone());
            }
            for (name, value) in
                [("notBefore", ftm_time(cert.not_before)), ("notAfter", ftm_time(cert.not_after))]
            {
                if let Some(value) = value {
                    listed.set(name, [value]);
                }
            }
            listed.set("ctLogIds", [format!("crt.sh:{}", cert.crtsh_id)]);
            ctx.emit_entity("HdCertificate", &listed, evidence(listing)).await?;
            for name in scoped_names(entry, root) {
                let domain_id = domains.emit(ctx, &name, listing).await?;
                let mut link = Props::new();
                link.set("domain", [domain_id]).set("certificate", [cert_id.clone()]);
                ctx.emit_entity("HdUsesCertificate", &link, evidence(listing)).await?;
            }
            certs += 1;
            #[allow(clippy::cast_precision_loss)] // at most 100 certificates
            let pct = 10.0 + (90 * (i + 1)) as f64 / picked.len() as f64;
            ctx.progress(pct, &format!("{certs} of {} certificates", picked.len())).await?;
        }
        if tried > 0 && certs + precerts == 0 && retryable == tried {
            return Err(AdapterError::source_unavailable(format!(
                "none of {tried} certificates could be downloaded from crt.sh"
            )));
        }

        let shown = subs.len().min(max_subdomains);
        let more = if shown < subs.len() { format!(" (newest {shown} added)") } else { String::new() };
        let mut message =
            format!("{} CT entries, {} names{more}, {certs} certificates added", entries.len(), subs.len());
        if precerts > 0 {
            message += &format!(", {precerts} precertificates listed only");
        }
        if out_of_time {
            message += &format!(" (time budget reached after {tried} of {} downloads)", picked.len());
        }
        let downloaded = certs + precerts;
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        Ok(RunSummary {
            message,
            results: count(shown + downloaded),
            evidence: count(answers.len() + downloaded),
            tool_version: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "ti_crtsh");
    }

    #[test]
    fn py_g_matches_python() {
        for (x, s) in [
            (120.0, "120"),
            (0.2, "0.2"),
            (30.0, "30"),
            (1e-5, "1e-05"),
            (1e6, "1e+06"),
            (123_456.0, "123456"),
            (1_234_567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (2.5, "2.5"),
        ] {
            assert_eq!(py_g(x), s);
        }
    }
}
