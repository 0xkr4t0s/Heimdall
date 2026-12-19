//! `media_thumbs` (M1.9, MV-004, 06 §5, card A6): reverse-search result thumbnails, fetched into the
//! case. Port of `backend/heimdall/adapters/media_thumbs/`.
//!
//! Fusion merges result groups whose thumbnails look alike (pHash), and the UI shows thumbnails
//! without hot-linking the engines' CDNs: `GET /api/thumbs` serves the copies this adapter captured.
//! Each thumbnail is an evidence item (`origin` download, `source_url` the thumbnail URL) and gets
//! its pHash at capture like every image. The job runner adds a run of this adapter to a search job
//! for each engine run whose hits have thumbnails that the case doesn't have yet.
//!
//! One thumbnail that can't be fetched or isn't an image is skipped, not fatal; the run fails only
//! when none could be fetched for a reason worth retrying (the CDN or the route is down).

pub mod parse;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::http::request_error_kind;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, HttpError, InputError, RunContext,
    RunSummary, check_public_url, emit_result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use parse::{Hop, Skip, http_url, image_kind, redirect};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_thumbs's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> MediaThumbs {
    MediaThumbs
}

/// The request timeout (`timeout=20`; httpx limits each wait, this the whole request).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The job input (`ThumbsInput`): 1 to 200 thumbnail URLs, as pydantic's `HttpUrl` writes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbsInput {
    pub urls: Vec<String>,
}

impl AdapterInput for ThumbsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of ThumbsInput",
            )]);
        };
        let Some(value) = object.get("urls") else {
            return Err(vec![InputError::at("urls", "Field required")]);
        };
        let Value::Array(items) = value else {
            return Err(vec![InputError::at("urls", "Input should be a valid list")]);
        };
        // pydantic-core stops at the length limit before it reports any item.
        if items.len() > 200 {
            return Err(vec![InputError::at(
                "urls",
                format!("List should have at most 200 items after validation, not {}", items.len()),
            )]);
        }
        let mut errors = Vec::new();
        let mut urls = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            match http_url(item) {
                Ok(url) => urls.push(url),
                Err(msg) => errors.push(InputError::new(vec!["urls".into(), i.into()], msg)),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if urls.is_empty() {
            return Err(vec![InputError::at(
                "urls",
                "List should have at least 1 item after validation, not 0",
            )]);
        }
        Ok(ThumbsInput { urls })
    }

    /// `model_dump(mode="json")`: the URLs as pydantic writes them.
    fn dump(&self) -> Option<Value> {
        Some(json!({"urls": self.urls}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "urls": {
                    "items": {"format": "uri", "maxLength": 2083, "minLength": 1, "type": "string"},
                    "maxItems": 200,
                    "minItems": 1,
                    "title": "Thumbnail URLs",
                    "type": "array",
                },
            },
            "required": ["urls"],
            "title": "ThumbsInput",
            "type": "object",
        })
    }
}

/// One captured thumbnail: the adapter's result type (`Thumbnail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumbnail {
    /// As the engine listed it.
    pub url: String,
    pub sha256: String,
    pub phash: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// Why a fetch gave no thumbnail.
enum Failed {
    /// This one is left out.
    Skip(Skip),
    /// The run ends.
    Run(AdapterError),
}

impl From<Skip> for Failed {
    fn from(skip: Skip) -> Self {
        Failed::Skip(skip)
    }
}

/// `int(ctx.config[key])`.
fn config_int(config: &Map<String, Value>, key: &str) -> Result<i64, AdapterError> {
    config.get(key).and_then(parse::py_int).ok_or_else(|| {
        AdapterError::new(ErrorClass::NotConfigured, format!("media_thumbs: config {key} is not an integer"))
    })
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaThumbs;

impl MediaThumbs {
    /// GET with redirects followed by hand, so every hop is checked against internal hosts (06 §8).
    async fn get(ctx: &dyn RunContext, url: &str) -> Result<Vec<u8>, Failed> {
        let max_bytes = config_int(ctx.config(), "max_bytes").map_err(Failed::Run)?;
        let max_redirects = config_int(ctx.config(), "max_redirects").map_err(Failed::Run)?;
        let http = ctx.http().map_err(Failed::Run)?;
        let mut url = url.to_owned();
        for _ in 0..max_redirects.saturating_add(1).max(0) {
            check_public_url(&url).map_err(|e| Skip::new(e.message))?;
            let mut resp = match http.get(&url).follow_redirects(false).timeout(REQUEST_TIMEOUT).send().await
            {
                Ok(resp) => resp,
                Err(HttpError::Rate(e)) => return Err(Failed::Run(e)),
                Err(HttpError::Request(e)) => return Err(Skip::retryable(request_error_kind(&e)).into()),
            };
            let status = resp.status().as_u16();
            if parse::is_redirect(status)
                && let Some(location) = resp.headers().get("location")
            {
                // httpx reads header values as Latin-1.
                let location: String = location.as_bytes().iter().map(|&b| char::from(b)).collect();
                match redirect(&url, &location) {
                    Hop::Next(next) => {
                        url = next;
                        continue;
                    }
                    Hop::Unreadable => return Err(Skip::retryable("RemoteProtocolError").into()),
                    Hop::Crash(message) => return Err(Failed::Run(AdapterError::parse_error(message))),
                }
            }
            if status == 429 {
                return Err(Failed::Run(AdapterError::rate_limited("thumbnail CDN: HTTP 429", None)));
            }
            if status >= 500 {
                return Err(Skip::retryable(format!("HTTP {status}")).into());
            }
            if status != 200 {
                return Err(Skip::new(format!("HTTP {status}")).into());
            }
            let mut body = Vec::new();
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        body.extend_from_slice(&chunk);
                        if i64::try_from(body.len()).unwrap_or(i64::MAX) > max_bytes {
                            return Err(Skip::new(format!("bigger than {max_bytes} bytes")).into());
                        }
                    }
                    Ok(None) => return Ok(body),
                    Err(e) => return Err(Skip::retryable(request_error_kind(&e)).into()),
                }
            }
        }
        Err(Skip::new("too many redirects").into())
    }
}

#[async_trait]
impl Adapter for MediaThumbs {
    type Input = ThumbsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ThumbsInput) -> Result<RunSummary, AdapterError> {
        let mut urls: Vec<String> = Vec::with_capacity(input.urls.len());
        for url in input.urls {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        let total = urls.len();
        let mut fetched: i64 = 0;
        let mut retryable = 0;
        for (i, url) in urls.iter().enumerate() {
            if ctx.cancelled().is_set() {
                break;
            }
            let kind = match Self::get(ctx, url).await {
                Ok(raw) => {
                    let max_pixels = config_int(ctx.config(), "max_pixels")?;
                    image_kind(&raw, max_pixels).map(|kind| (raw, kind)).map_err(Failed::Skip)
                }
                Err(failed) => Err(failed),
            };
            let (raw, (mime, width, height)) = match kind {
                Ok(found) => found,
                Err(Failed::Run(e)) => return Err(e),
                Err(Failed::Skip(skip)) => {
                    retryable += usize::from(skip.retryable);
                    ctx.log().info("thumb.skipped", &[("url", json!(url)), ("reason", json!(skip.reason))]);
                    continue;
                }
            };
            let options = CaptureOptions {
                mime: Some(mime.to_owned()),
                source_url: Some(url.clone()),
                origin: Some("download".to_owned()),
                ..CaptureOptions::default()
            };
            let evidence = ctx.capture(raw.into(), options).await?;
            let thumbnail = Thumbnail {
                url: url.clone(),
                sha256: evidence.sha256.to_string(),
                phash: evidence.phash,
                width,
                height,
            };
            emit_result(ctx, &thumbnail).await?;
            fetched += 1;
            #[allow(clippy::cast_precision_loss)] // at most 200 URLs
            let pct = (100 * (i + 1)) as f64 / total as f64;
            ctx.progress(pct, &format!("{fetched} of {total} thumbnails")).await?;
        }
        if fetched == 0 && total > 0 && retryable == total {
            return Err(AdapterError::source_unavailable(format!(
                "none of {total} thumbnails could be fetched"
            )));
        }
        Ok(RunSummary {
            message: format!("{fetched} of {total} thumbnails fetched"),
            results: fetched,
            evidence: fetched,
            tool_version: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        let thumbs = adapter();
        let meta = Adapter::meta(&thumbs);
        assert_eq!(meta.name, "media_thumbs");
        assert_eq!(meta.config.get("max_redirects"), Some(&json!(3)));
    }
}
