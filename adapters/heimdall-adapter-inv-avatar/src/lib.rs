//! `inv_avatar` (card W2.7, INV-003): the avatars a username search found, fetched into the case.
//!
//! Each avatar is an evidence item (`origin` download, `source_url` the avatar's address) and gets
//! its pHash at capture like every image. The result, an [`AccountAvatar`], says whose it is and
//! whether it can be compared: a site's stand-in for "no avatar" and a picture of one or two
//! colours (an initial on a disc, an identicon) are kept but say nothing about who uses them.
//!
//! The job runner (`heimdall_jobs::avatars`) adds a run of this adapter to a job whose results list
//! avatars, and when the run succeeds it links the accounts whose avatars match, across the case.
//!
//! An avatar that can't be fetched or isn't an image is skipped, not fatal: each one is on another
//! platform. The run fails only when none could be fetched for reasons worth retrying. Results are
//! given once everything is fetched, so a retried run lists nothing twice.

pub mod input;
pub mod picture;

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::http::request_error_kind;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, HttpError, RunContext, RunSummary, check_public_url, emit_result,
};
use heimdall_core::evidence::EvidenceRef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

pub use input::{AccountUrl, AvatarInput};
use picture::Picture;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_avatar's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvAvatar {
    InvAvatar
}

/// Avatars fetched at once, each from its own platform; the rate limit still holds.
const AT_ONCE: usize = 4;

/// One account's avatar: the adapter's result type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountAvatar {
    /// The `UserAccount` entity.
    pub account: String,
    pub platform: String,
    pub username: String,
    /// As the search listed it.
    pub url: String,
    pub sha256: String,
    pub phash: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Whether accounts may be linked by it.
    pub compared: bool,
    /// Why it isn't compared.
    pub note: Option<String>,
}

/// One avatar left out; `retryable` when trying again later might work.
#[derive(Debug)]
struct Skip {
    reason: String,
    retryable: bool,
}

impl Skip {
    fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), retryable: false }
    }

    fn retryable(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), retryable: true }
    }
}

/// The adapter's limits, from its config.
struct Limits {
    max_bytes: usize,
    max_pixels: u64,
    max_redirects: u64,
    request: Duration,
    budget: Duration,
}

impl Limits {
    fn read(config: &Map<String, Value>) -> Result<Self, AdapterError> {
        // An override from the environment arrives as text.
        let number = |key: &str| {
            let value = config.get(key);
            value
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
                .ok_or_else(|| {
                    AdapterError::not_configured(format!("inv_avatar: config {key} is not a whole number"))
                })
        };
        Ok(Self {
            max_bytes: usize::try_from(number("max_bytes")?).unwrap_or(usize::MAX),
            max_pixels: number("max_pixels")?,
            max_redirects: number("max_redirects")?,
            request: Duration::from_secs(number("request_timeout_s")?),
            budget: Duration::from_secs(number("fetch_budget_s")?),
        })
    }
}

/// GET with redirects followed by hand, so every hop is checked against internal hosts (06 §8).
async fn get(ctx: &dyn RunContext, limits: &Limits, address: &str) -> Result<Vec<u8>, Skip> {
    let http = ctx.http().map_err(|e| Skip::retryable(e.message))?;
    let mut url = address.to_owned();
    for _ in 0..=limits.max_redirects {
        check_public_url(&url).map_err(|e| Skip::new(e.message))?;
        let mut resp = match http.get(&url).follow_redirects(false).timeout(limits.request).send().await {
            Ok(resp) => resp,
            Err(HttpError::Rate(e)) => return Err(Skip::retryable(e.message)),
            Err(HttpError::Request(e)) => return Err(Skip::retryable(request_error_kind(&e))),
        };
        let status = resp.status();
        if status.is_redirection()
            && let Some(location) = resp.headers().get("location")
        {
            let next = location.to_str().ok().and_then(|l| url::Url::parse(&url).ok()?.join(l).ok());
            url = next.ok_or_else(|| Skip::new("a redirect to an unreadable address"))?.into();
            continue;
        }
        if status.as_u16() == 429 || status.is_server_error() {
            return Err(Skip::retryable(format!("HTTP {}", status.as_u16())));
        }
        if status.as_u16() != 200 {
            return Err(Skip::new(format!("HTTP {}", status.as_u16())));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| Skip::retryable(request_error_kind(&e)))? {
            body.extend_from_slice(&chunk);
            if body.len() > limits.max_bytes {
                return Err(Skip::new(format!("bigger than {} bytes", limits.max_bytes)));
            }
        }
        return Ok(body);
    }
    Err(Skip::new("too many redirects"))
}

/// One address's picture, unless the run is over its budget or cancelled.
async fn fetch(
    ctx: &dyn RunContext,
    limits: &Limits,
    deadline: Instant,
    address: &str,
) -> Result<(Vec<u8>, Picture), Skip> {
    let late = || Skip::retryable("no time left in this run");
    if ctx.cancelled().is_set() || Instant::now() >= deadline {
        return Err(late());
    }
    let raw = tokio::select! {
        got = tokio::time::timeout_at(deadline, get(ctx, limits, address)) => got.map_err(|_| late())??,
        () = ctx.cancelled().wait() => return Err(late()),
    };
    let max_pixels = limits.max_pixels;
    tokio::task::spawn_blocking(move || picture::read(&raw, max_pixels).map(|p| (raw, p)))
        .await
        .map_err(|e| Skip::new(format!("the picture could not be read: {e}")))?
        .map_err(Skip::new)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InvAvatar;

#[async_trait]
impl Adapter for InvAvatar {
    type Input = AvatarInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: AvatarInput) -> Result<RunSummary, AdapterError> {
        let limits = Limits::read(ctx.config())?;
        ctx.http()?; // no route, no run: said once, not per avatar
        let deadline = Instant::now() + limits.budget;
        // One request per address, whoever uses it.
        let mut addresses: Vec<String> = Vec::new();
        for a in &input.accounts {
            if !addresses.contains(&a.url) {
                addresses.push(a.url.clone());
            }
        }
        let total = addresses.len();
        let mut pictures: HashMap<String, (EvidenceRef, Picture)> = HashMap::new();
        let mut retryable = 0;
        let limits = &limits;
        let mut fetched = futures::stream::iter(addresses)
            .map(|url| async move {
                let got = fetch(ctx, limits, deadline, &url).await;
                (url, got)
            })
            .buffered(AT_ONCE);
        let mut done = 0;
        while let Some((url, got)) = fetched.next().await {
            done += 1;
            match got {
                Ok((raw, picture)) => {
                    let options = CaptureOptions {
                        mime: Some(picture.mime.to_owned()),
                        source_url: Some(url.clone()),
                        origin: Some("download".to_owned()),
                        ..CaptureOptions::default()
                    };
                    let evidence = ctx.capture(raw.into(), options).await?;
                    pictures.insert(url, (evidence, picture));
                }
                Err(skip) => {
                    retryable += usize::from(skip.retryable);
                    ctx.log().info("avatar.skipped", &[("url", json!(url)), ("reason", json!(skip.reason))]);
                }
            }
            #[allow(clippy::cast_precision_loss)] // at most 100
            let pct = (100 * done) as f64 / total as f64;
            ctx.progress(pct, &format!("{} of {total} avatars", pictures.len())).await?;
        }
        if pictures.is_empty() && retryable == total && !ctx.cancelled().is_set() {
            return Err(AdapterError::source_unavailable(format!(
                "none of {total} avatars could be fetched"
            )));
        }
        let mut results = 0;
        for a in &input.accounts {
            let Some((evidence, picture)) = pictures.get(&a.url) else { continue };
            let note = if picture::is_placeholder_address(&a.url) {
                Some("the platform's picture for accounts without an avatar")
            } else if picture.plain {
                Some("a plain picture, such as an initial on a colour")
            } else if evidence.phash.is_none() {
                Some("no perceptual hash could be computed")
            } else {
                None
            };
            let avatar = AccountAvatar {
                account: a.account.clone(),
                platform: a.platform.clone(),
                username: a.username.clone(),
                url: a.url.clone(),
                sha256: evidence.sha256.to_string(),
                phash: evidence.phash.clone(),
                width: picture.width,
                height: picture.height,
                compared: note.is_none(),
                note: note.map(str::to_owned),
            };
            emit_result(ctx, &avatar).await?;
            results += 1;
        }
        Ok(RunSummary {
            message: format!("{} of {total} avatars fetched", pictures.len()),
            results,
            evidence: i64::try_from(pictures.len()).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }
}
