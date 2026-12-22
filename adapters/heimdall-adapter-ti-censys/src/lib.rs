//! `ti_censys` (TI-002, card W2.14): what Censys saw running on an IP address.
//!
//! One request reads the record Censys already has of the address: open ports with the protocol and
//! programs behind them, the network, the location and the names. Nothing is scanned, so the address
//! sees nothing. The record is captured and becomes one [`HostReport`]; the `HdIpAddress` gets its
//! network and country.
//!
//! The access token goes in a header, so it is in no URL, capture or message.

pub mod input;
pub mod parse;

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
use serde_json::Value;

pub use input::HostInput;
pub use parse::{HostReport, HostService};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const LABEL: &str = "Censys";
const API_TOKEN: &str = "HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN";
/// Pins the shape of the record; without it Censys answers with its newest one.
const HOST_V1: &str = "application/vnd.censys.api.v3.host.v1+json";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_censys's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiCensys {
    TiCensys
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TiCensys;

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
    .ok_or_else(|| AdapterError::not_configured(format!("ti_censys: {key} must be a positive number")))
}

/// The record of `ip` (200), or the answer that there is none (404).
async fn ask(ctx: &dyn RunContext, ip: &str) -> Result<OsmResponse, AdapterError> {
    let endpoint = config_str(ctx, "endpoint")
        .ok_or_else(|| AdapterError::not_configured("ti_censys: endpoint is empty"))?
        .trim_end_matches('/');
    let token = config_str(ctx, "api_token")
        .ok_or_else(|| AdapterError::not_configured(format!("{LABEL}: set {API_TOKEN}")))?;
    let mut req = OsmRequest::new(Method::GET, format!("{endpoint}/global/asset/host/{ip}"), LABEL);
    req.headers = vec![
        ("Authorization".to_owned(), format!("Bearer {token}")),
        ("Accept".to_owned(), HOST_V1.to_owned()),
    ];
    if let Some(id) = config_str(ctx, "organization_id") {
        req.headers.push(("X-Organization-ID".to_owned(), id.to_owned()));
    }
    req.max_bytes = config_count(ctx, "max_bytes")?;
    let answer = request(ctx, &req).await.map_err(|e| match e.class {
        ErrorClass::Blocked => AdapterError::not_configured(format!(
            "{} (the account may not look up hosts, or its credits are used up)",
            e.message
        )),
        _ => e,
    })?;
    let reason = || parse::parse_refusal(&answer.body);
    match answer.status {
        200 | 404 => Ok(answer),
        401 => Err(AdapterError::not_configured(format!("{LABEL} refused {API_TOKEN}: {}", reason()))),
        402 => Err(AdapterError::not_configured(format!("{LABEL} wants payment: {}", reason()))),
        400 | 422 => Err(AdapterError::invalid_input(format!("{LABEL} refused the lookup: {}", reason()))),
        status => Err(AdapterError::parse_error(format!("{LABEL}: HTTP {status}"))),
    }
}

/// How sure the country of an address is: a located address is an estimate (03 §6).
const LOCATED: f64 = 0.8;

/// States the address with its network and country. Values FtM can't hold are left out; the run result
/// keeps them.
async fn emit_address(
    ctx: &dyn RunContext,
    report: &HostReport,
    evidence: &EvidenceRef,
) -> Result<(), AdapterError> {
    let mut address = Props::new();
    address.set("ipAddress", [report.ip.clone()]);
    let mut located = address.clone();
    address
        .set("version", [if report.ip.contains(':') { "6" } else { "4" }])
        .set("asn", report.asn.clone())
        .set("asnOrg", report.network.clone());
    let options =
        EmitOptions { evidence: Some(evidence.clone()), skip_invalid: true, ..EmitOptions::default() };
    ctx.emit_entity("HdIpAddress", &address, options.clone()).await?;
    if let Some(country) = &report.country_code {
        located.set("country", [country.clone()]);
        ctx.emit_entity("HdIpAddress", &located, EmitOptions { confidence: Some(LOCATED), ..options })
            .await?;
    }
    Ok(())
}

#[async_trait]
impl Adapter for TiCensys {
    type Input = HostInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: HostInput) -> Result<RunSummary, AdapterError> {
        ctx.progress(10.0, &format!("Asking {LABEL} about {}", input.ip)).await?;
        let answer = ask(ctx, &input.ip).await?;
        let known = answer.status == 200;
        let parsed = parse::parse_host(&answer.body, &input.ip);
        let evidence = ctx
            .capture(
                answer.body.into(),
                CaptureOptions {
                    mime: Some("application/json".to_owned()),
                    source_url: Some(answer.url),
                    original_name: Some("censys_host.json".to_owned()),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        if !known {
            return Ok(RunSummary {
                message: format!("{LABEL} has no record of {}", input.ip),
                evidence: 1,
                ..RunSummary::default()
            });
        }
        let mut report = parsed.map_err(|e| AdapterError::parse_error(format!("{LABEL} answer: {e}")))?;
        report.evidence_sha256 = Some(evidence.sha256.to_string());
        emit_result(ctx, &report).await?;
        emit_address(ctx, &report, &evidence).await?;
        let services = match report.services.len() {
            0 => "no open services".to_owned(),
            1 => "1 open service".to_owned(),
            n => format!("{n} open services"),
        };
        let network = report.network.as_ref().or(report.asn.as_ref());
        let network = network.map(|name| format!(", network {name}")).unwrap_or_default();
        Ok(RunSummary {
            message: format!("{}: {services}{network}", input.ip),
            results: 1,
            evidence: 1,
            tool_version: None,
        })
    }
}
