//! `inv_email` (INV-004, card W2.8): which services an email address is registered on.
//!
//! Gravatar is asked for the address's public profile through `ctx.http`, by hash. holehe then asks
//! about 110 services, through its own program `heimdall-holehe` (`tools/py/holehe`) and the run's
//! egress route. holehe's checks are old and some say yes to anything, so each hit is tested with a
//! control address nobody has; a service that knows that one too is not a hit.
//!
//! Every account becomes an [`EmailAccount`] and a `UserAccount`, citing Gravatar's answer or holehe's
//! output, both kept as evidence.

pub mod input;
pub mod parse;

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, RunContext, RunSummary, cancelled,
    context::Health, emit_result, is_cancelled, pystr, tool_env,
};
use heimdall_core::canonical::sha256_hex;
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_ftm::normalize::{canonical_url, registrable_domain};
use serde::Serialize;
use serde_json::{Value, json};

pub use input::EmailInput;
use parse::{Line, Link, Profile, Site, Status, parse_line, parse_profile};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const GRAVATAR: &str = "Gravatar";
/// 03 §6: a structured field of an API.
pub const PROFILE_CONFIDENCE: f64 = 1.0;
/// 03 §6: an enumeration hit without profile parsing.
pub const HIT_CONFIDENCE: f64 = 0.6;
/// A hit whose service gave no answer about the control address.
pub const UNTESTED_CONFIDENCE: f64 = 0.4;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_email's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvEmail {
    InvEmail
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InvEmail;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Gravatar,
    Holehe,
}

/// One account of the address, a run result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmailAccount {
    /// The service: its domain, or "Gravatar".
    pub platform: String,
    pub found_by: Source,
    pub email: String,
    /// Only Gravatar names one.
    pub username: Option<String>,
    pub profile_url: Option<String>,
    /// How holehe asked: `register`, `login`, `password recovery` or `other`.
    pub method: Option<String>,
    /// What the service said about an address nobody has.
    pub control: Option<Status>,
    /// Masked, as the service shows them.
    pub recovery_email: Option<String>,
    pub recovery_phone: Option<String>,
    pub name: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub job_title: Option<String>,
    pub company: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at: Option<String>,
    pub links: Vec<Link>,
    pub confidence: f64,
    pub entity_id: Option<String>,
    pub evidence_sha256: String,
}

impl EmailAccount {
    fn of_profile(email: &str, profile: Profile, evidence: &EvidenceRef) -> Self {
        Self {
            platform: GRAVATAR.to_owned(),
            found_by: Source::Gravatar,
            email: email.to_owned(),
            username: profile.username,
            profile_url: profile.profile_url,
            method: None,
            control: None,
            recovery_email: None,
            recovery_phone: None,
            name: profile.name,
            bio: profile.bio,
            location: profile.location,
            job_title: profile.job_title,
            company: profile.company,
            avatar_url: profile.avatar_url,
            created_at: None,
            links: profile.links,
            confidence: PROFILE_CONFIDENCE,
            entity_id: None,
            evidence_sha256: evidence.sha256.to_string(),
        }
    }

    fn of_site(email: &str, site: Site, evidence: &EvidenceRef) -> Self {
        let tested = site.control == Some(Status::NotRegistered);
        Self {
            platform: site.domain.unwrap_or(site.site),
            found_by: Source::Holehe,
            email: email.to_owned(),
            username: None,
            profile_url: None,
            method: site.method,
            control: site.control,
            recovery_email: site.recovery_email,
            recovery_phone: site.recovery_phone,
            name: site.name,
            bio: None,
            location: None,
            job_title: None,
            company: None,
            avatar_url: None,
            created_at: site.created_at,
            links: Vec::new(),
            confidence: if tested { HIT_CONFIDENCE } else { UNTESTED_CONFIDENCE },
            entity_id: None,
            evidence_sha256: evidence.sha256.to_string(),
        }
    }
}

fn config_str(ctx: &dyn RunContext, key: &str) -> Result<String, AdapterError> {
    let value = ctx.config().get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    value.map(str::to_owned).ok_or_else(|| AdapterError::not_configured(format!("inv_email: {key} is empty")))
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
    .ok_or_else(|| AdapterError::not_configured(format!("inv_email: {key} must be a positive number")))
}

fn env(ctx: &dyn RunContext) -> Result<BTreeMap<String, String>, AdapterError> {
    Ok(tool_env(ctx.egress(), &ctx.scratch_dir()?.to_string_lossy(), &BTreeMap::new()))
}

/// `holehe 1.61`.
async fn version(ctx: &dyn RunContext) -> Result<String, AdapterError> {
    let argv = [config_str(ctx, "holehe_bin")?, "--version".to_owned()];
    tool_kit::tool_version(&argv, &env(ctx)?, Duration::from_secs(60)).await
}

/// An address at the same provider that nobody has, the same for every attempt of a run.
pub fn control_address(run_id: &str, email: &str) -> String {
    let domain = email.rsplit_once('@').map_or("", |(_, domain)| domain);
    format!("q{}@{domain}", &sha256_hex(format!("{run_id}\n{email}"))[..19])
}

/// The address's Gravatar profile, and the answer it is in.
async fn gravatar(ctx: &dyn RunContext, email: &str) -> Result<Option<(Profile, EvidenceRef)>, AdapterError> {
    let base = config_str(ctx, "gravatar_api")?;
    let url = format!("{}/profiles/{}", base.trim_end_matches('/'), sha256_hex(email));
    let mut req = OsmRequest::new(Method::GET, url, GRAVATAR);
    req.headers = vec![("Accept".to_owned(), "application/json".to_owned())];
    let answer = request(ctx, &req).await?;
    match answer.status {
        200 => {}
        404 => return Ok(None),
        status => return Err(AdapterError::parse_error(format!("{GRAVATAR}: HTTP {status}"))),
    }
    let profile = parse_profile(&answer.body)
        .map_err(|e| AdapterError::parse_error(format!("{GRAVATAR}'s answer is {e}")))?;
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        source_url: Some(answer.url),
        origin: Some("api".to_owned()),
        original_name: Some("gravatar_profile.json".to_owned()),
        ..CaptureOptions::default()
    };
    Ok(Some((profile, ctx.capture(answer.body.into(), options).await?)))
}

/// holehe's answers and its output as kept.
struct Checked {
    sites: Vec<Site>,
    evidence: EvidenceRef,
}

impl Checked {
    fn count(&self, status: Status) -> usize {
        self.sites.iter().filter(|s| s.status == status).count()
    }
}

/// The end of a tool's output for an error message, without the proxy URL (04 §6).
fn tail(text: &str, proxy: Option<&str>) -> String {
    let text = match proxy {
        Some(p) => text.replace(p, "<proxy>"),
        None => text.to_owned(),
    };
    let text = pystr::strip(&text);
    let skip = text.chars().count().saturating_sub(300);
    text.chars().skip(skip).collect()
}

async fn holehe(ctx: &dyn RunContext, input: &EmailInput) -> Result<Checked, AdapterError> {
    let mut argv = vec![config_str(ctx, "holehe_bin")?];
    argv.extend(["--control".to_owned(), control_address(ctx.run_id(), &input.email)]);
    argv.extend(["--timeout".to_owned(), config_count(ctx, "request_timeout_s")?.to_string()]);
    argv.extend(["--concurrency".to_owned(), config_count(ctx, "concurrency")?.to_string()]);
    // Its Gravatar check is an older form of the request above.
    argv.extend(["--skip".to_owned(), "gravatar".to_owned()]);
    if input.thorough {
        argv.push("--loud".to_owned());
    }
    argv.extend(["--".to_owned(), input.email.clone()]);

    ctx.rate().acquire().await?; // its own requests bypass ctx.http (04 §6)
    let options = ToolOptions { env: env(ctx)?, cwd: Some(ctx.scratch_dir()?) };
    let mut printed = String::new();
    let mut sites = Vec::new();
    let mut total = 0;
    let mut answered = None;
    let run = tool_kit::run_tool_lines(ctx, &argv, &options, |line| {
        printed.push_str(&line);
        printed.push('\n');
        let mut said = Ok(None);
        match parse_line(&line) {
            Ok(Line::Info { sites }) => total = sites,
            Ok(Line::Site(site)) => {
                sites.push(site);
                #[allow(clippy::cast_precision_loss)] // about a hundred sites
                let pct = 10.0 + 85.0 * (sites.len() as f64 / total.max(1) as f64).min(1.0);
                if sites.len() % 10 == 0 {
                    said = Ok(Some((pct, format!("holehe: {} of {total} services", sites.len()))));
                }
            }
            Ok(Line::End { answered: n, .. }) => answered = Some(n),
            Err(e) => said = Err(AdapterError::parse_error(e)),
        }
        async move {
            match said? {
                Some((pct, message)) => ctx.progress(pct, &message).await,
                None => Ok(()),
            }
        }
    })
    .await?;
    if run.cancelled {
        return Err(cancelled());
    }
    if run.returncode != 0 {
        let detail = tail(&run.stderr_tail, ctx.egress().proxy.as_deref().filter(|p| !p.is_empty()));
        return Err(AdapterError::source_unavailable(format!(
            "holehe exited with {}: {}",
            run.returncode,
            if detail.is_empty() { "no output" } else { &detail }
        )));
    }
    match answered {
        None => return Err(AdapterError::parse_error("holehe stopped before its last line")),
        // "No accounts" can't be trusted (06 §2).
        Some(0) => {
            return Err(AdapterError::source_unavailable("holehe reached no service; is the route up?"));
        }
        Some(_) => {}
    }
    sites.sort_by(|a, b| a.site.cmp(&b.site));
    let options = CaptureOptions {
        mime: Some("application/x-ndjson".to_owned()),
        origin: Some("api".to_owned()),
        original_name: Some("holehe.jsonl".to_owned()),
        ..CaptureOptions::default()
    };
    let evidence = ctx.capture(printed.into_bytes().into(), options).await?;
    Ok(Checked { sites, evidence })
}

/// The account, and the pages its profile links to. A service that names no username is entered with
/// the address as its username: that is what one signs in with there, and `UserAccount` needs one to
/// be the same account in the next run (03 §3).
async fn emit(
    ctx: &dyn RunContext,
    hit: &EmailAccount,
    evidence: &EvidenceRef,
) -> Result<String, AdapterError> {
    let options = || EmitOptions {
        evidence: Some(evidence.clone()),
        confidence: Some(hit.confidence),
        skip_invalid: true,
        ..EmitOptions::default()
    };
    let mut props = Props::new();
    props
        .set("username", [hit.username.clone().unwrap_or_else(|| hit.email.clone())])
        .set("service", [hit.platform.clone()])
        .set("email", [hit.email.clone()])
        .set("sourceUrl", hit.profile_url.clone())
        .set("name", hit.name.clone())
        .set("description", hit.bio.clone())
        .set("address", hit.location.clone())
        .set("createdAt", hit.created_at.clone());
    let account = ctx.emit_entity("UserAccount", &props, options()).await?;
    for message in account.skipped {
        ctx.log().info(
            "inv_email.value_skipped",
            &[("platform", json!(hit.platform)), ("detail", json!(message))],
        );
    }
    for link in &hit.links {
        let canonical = canonical_url(&link.url);
        let host = canonical.split_once("://").and_then(|(_, rest)| rest.split(['/', '?', ':']).next());
        let mut props = Props::new();
        props
            .set("canonicalUrl", [canonical.clone()])
            .set("url", [link.url.clone()])
            .set("domain", host.and_then(|h| registrable_domain(h).ok().flatten()));
        let page = ctx.emit_entity("HdWebResult", &props, options()).await?;
        let mut props = Props::new();
        props.set("account", [account.id.clone()]).set("page", [page.id]);
        ctx.emit_entity("HdProfileLink", &props, options()).await?;
    }
    Ok(account.id)
}

#[async_trait]
impl Adapter for InvEmail {
    type Input = EmailInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn noisy(&self, input: &EmailInput) -> bool {
        input.thorough
    }

    async fn run(&self, ctx: &dyn RunContext, input: EmailInput) -> Result<RunSummary, AdapterError> {
        let email = input.email.as_str();
        let version = version(ctx).await?;
        ctx.progress(2.0, "Gravatar: looking for a profile").await?;
        let profile = gravatar(ctx, email).await;
        if ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        ctx.progress(10.0, "holehe: asking the services").await?;
        let checked = holehe(ctx, &input).await;
        // One source is enough for a result. With neither, or when the run was stopped, it fails; nothing
        // was given yet, so a retry lists nothing twice.
        let failed = match (&profile, &checked) {
            (_, Err(e)) if profile.is_err() || is_cancelled(e) => return Err(e.clone()),
            (_, Err(e)) => Some(("holehe", e)),
            (Err(e), _) => Some((GRAVATAR, e)),
            _ => None,
        };
        let mut notes = Vec::new();
        if let Some((source, e)) = failed {
            ctx.log().warning(
                "inv_email.source_failed",
                &[("source", json!(source)), ("detail", json!(e.message))],
            );
            notes.push(format!("{source} failed: {}", e.message));
        }

        let mut hits: Vec<(EmailAccount, EvidenceRef)> = Vec::new();
        let mut evidence = 0;
        if let Ok(Some((profile, answer))) = profile {
            evidence += 1;
            hits.push((EmailAccount::of_profile(email, profile, &answer), answer));
        }
        if let Ok(checked) = checked {
            evidence += 1;
            for (n, what) in [
                (checked.count(Status::Unanswered), "gave no usable answer"),
                (checked.count(Status::Unreliable), "say yes to any address"),
            ] {
                if n > 0 {
                    notes.push(format!("{n} of {} services {what}", checked.sites.len()));
                }
            }
            for site in checked.sites.into_iter().filter(|s| s.status == Status::Registered) {
                hits.push((EmailAccount::of_site(email, site, &checked.evidence), checked.evidence.clone()));
            }
        }
        for (hit, source) in &mut hits {
            hit.entity_id = Some(emit(ctx, hit, source).await?);
            emit_result(ctx, hit).await?;
        }
        let mut message =
            format!("{} account{} for {email}", hits.len(), if hits.len() == 1 { "" } else { "s" });
        if !notes.is_empty() {
            message += &format!(" ({})", notes.join("; "));
        }
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary {
            message,
            results: i64::try_from(hits.len()).unwrap_or(i64::MAX),
            evidence,
            tool_version: Some(version),
        })
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        match version(ctx).await {
            Ok(v) => Health { ok: true, detail: Some(v) },
            Err(e) => Health { ok: false, detail: Some(e.message) },
        }
    }
}
