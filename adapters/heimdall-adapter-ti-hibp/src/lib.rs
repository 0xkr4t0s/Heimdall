//! `ti_hibp` (TI-003, card W2.15): the known data breaches an email address is in, from Have I Been
//! Pwned.
//!
//! One request per run. The answer is captured, and each breach in it becomes a [`BreachHit`] and an
//! `HdBreach`, linked to the `LegalEntity` that holds the address. That one merges with a person or
//! organisation of the case that has the same address (03 §5), so the breaches show on them.
//!
//! The API key goes in a header, so it is in no URL, capture or message. Nobody connected with the
//! address learns of the lookup, so a run is not noisy (06 §4).

pub mod input;
pub mod parse;

use std::fmt::Write as _;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, RunContext, RunSummary, cancelled,
    emit_result,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use serde_json::{Value, json};

pub use input::BreachInput;
pub use parse::BreachHit;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// Names the source in the graph and in errors; the data's licence asks for it.
pub const SOURCE: &str = "Have I Been Pwned";
const API_KEY: &str = "HEIMDALL_ADAPTER__TI_HIBP__API_KEY";
/// The role of the link from the address's holder to the breach.
pub const ROLE: &str = "in breach";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ti_hibp's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> TiHibp {
    TiHibp
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TiHibp;

/// A text of `[config]`; `missing` says what to do when it is empty.
fn config_str<'a>(ctx: &'a dyn RunContext, key: &str, missing: &str) -> Result<&'a str, AdapterError> {
    ctx.config()
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AdapterError::not_configured(format!("{SOURCE}: {missing}")))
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
    .ok_or_else(|| AdapterError::not_configured(format!("ti_hibp: {key} must be a positive number")))
}

/// Everything but RFC 3986's unreserved characters escaped, so any address is one path segment.
fn path_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}"); // writing to a String can't fail
        }
    }
    out
}

/// The answer's URL and body; None when the address is in no breach the API may name.
async fn ask(ctx: &dyn RunContext, input: &BreachInput) -> Result<Option<(String, Vec<u8>)>, AdapterError> {
    let endpoint = config_str(ctx, "endpoint", "endpoint is empty")?.trim_end_matches('/');
    let url = format!("{endpoint}/breachedaccount/{}", path_segment(&input.email));
    let mut req = OsmRequest::new(Method::GET, url, SOURCE);
    req.params = vec![("truncateResponse".to_owned(), "false".to_owned())];
    if !input.include_unverified {
        req.params.push(("includeUnverified".to_owned(), "false".to_owned()));
    }
    req.headers = [
        ("hibp-api-key", config_str(ctx, "api_key", &format!("set {API_KEY}"))?),
        ("User-Agent", config_str(ctx, "client_name", "client_name is empty")?),
        ("Accept", "application/json"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .to_vec();
    req.max_bytes = config_count(ctx, "max_bytes")?;

    let answer = request(ctx, &req).await?;
    match answer.status {
        200 => Ok(Some((answer.url, answer.body))),
        404 => Ok(None),
        400 => Err(AdapterError::invalid_input(format!(
            "{SOURCE} refused the address: {}",
            parse::parse_refusal(&answer.body)
        ))),
        401 => Err(AdapterError::not_configured(format!(
            "{SOURCE} refused {API_KEY}: {}",
            parse::parse_refusal(&answer.body)
        ))),
        status => Err(AdapterError::parse_error(format!("{SOURCE}: HTTP {status}"))),
    }
}

/// The breach, and its link to the holder of the address. Values FtM can't hold (an odd date) are left
/// out; the run result keeps them.
async fn emit_breach(
    ctx: &dyn RunContext,
    hit: &BreachHit,
    holder: &str,
    answer: &EvidenceRef,
) -> Result<(), AdapterError> {
    let options = || EmitOptions {
        evidence: Some(answer.clone()),
        confidence: Some(hit.confidence()),
        skip_invalid: true,
        ..EmitOptions::default()
    };
    let mut breach = Props::new();
    breach
        .set("name", [hit.name.clone()])
        .set("alias", hit.title.clone().filter(|title| *title != hit.name))
        .set("source", [SOURCE])
        .set("breachDate", hit.breach_date.clone())
        .set("dataClasses", hit.data_classes.clone())
        .set("description", hit.description.clone())
        .set("sourceUrl", [format!("https://haveibeenpwned.com/Breach/{}", path_segment(&hit.name))]);
    let breach = ctx.emit_entity("HdBreach", &breach, options()).await?;
    let mut link = Props::new();
    link.set("subject", [holder.to_owned()]).set("object", [breach.id]).set("role", [ROLE]);
    ctx.emit_entity("UnknownLink", &link, options()).await?;
    Ok(())
}

#[async_trait]
impl Adapter for TiHibp {
    type Input = BreachInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: BreachInput) -> Result<RunSummary, AdapterError> {
        let email = &input.email;
        ctx.progress(5.0, &format!("Asking {SOURCE} about {email}")).await?;
        let Some((url, raw)) = ask(ctx, &input).await? else {
            return Ok(RunSummary {
                message: format!(
                    "{email} is in no breach {SOURCE} lists publicly (it withholds sensitive ones)"
                ),
                results: 0,
                evidence: 0,
                tool_version: None,
            });
        };
        let parsed = parse::parse_breaches(&raw, email);
        let answer = ctx
            .capture(
                raw.into(),
                CaptureOptions {
                    mime: Some("application/json".to_owned()),
                    source_url: Some(url),
                    original_name: Some("breaches.json".to_owned()),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        let (mut hits, unnamed) =
            parsed.map_err(|e| AdapterError::parse_error(format!("{SOURCE} answer: {e}")))?;
        if unnamed > 0 {
            ctx.log().warning("ti_hibp.breaches_without_a_name", &[("count", json!(unnamed))]);
        }

        if !hits.is_empty() {
            let mut holder = Props::new();
            holder.set("email", [email.clone()]);
            let options = EmitOptions { evidence: Some(answer.clone()), ..EmitOptions::default() };
            let holder = ctx.emit_entity("LegalEntity", &holder, options).await?.id;
            for hit in &mut hits {
                if ctx.cancelled().is_set() {
                    return Err(cancelled());
                }
                hit.evidence_sha256 = Some(answer.sha256.to_string());
                emit_result(ctx, hit).await?;
                emit_breach(ctx, hit, &holder, &answer).await?;
            }
        }
        let unverified = hits.iter().filter(|hit| hit.confidence() < 1.0).count();
        let mut message =
            format!("{email} is in {} {}", hits.len(), if hits.len() == 1 { "breach" } else { "breaches" });
        if unverified > 0 {
            let _ = write!(message, ", {unverified} of them unverified");
        }
        Ok(RunSummary {
            message,
            results: i64::try_from(hits.len()).unwrap_or(i64::MAX),
            evidence: 1,
            tool_version: None,
        })
    }
}
