//! The Anthropic Claude API provider, the default (ADR-0010), ported from
//! `heimdall/ai/providers/claude.py`.
//!
//! The Python provider drives the official Python SDK (anthropic 1.13.0); this one speaks the
//! Messages API directly and keeps what the SDK did for it: the beta endpoint, the headers, up to two
//! retries with the SDK's backoff and its reading of `retry-after`, `retry-after-ms` and
//! `x-should-retry`, and the schema transform for structured output. Unlike the SDK it reads the stop
//! reason before the output, so a refusal or a cut-off answer is reported as that. Traffic goes through
//! the configured egress route (06 §2) with a client from `heimdall-egress`; a route that is down
//! fails closed. Nothing ambient is read: the key and the base URL are passed in.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use heimdall_core::config::Effort;
use heimdall_core::errors::ErrorClass;
use heimdall_core::secret::Secret;
use heimdall_egress::{ROUTE_CHECK_TIMEOUT, ResolvedRoute, build_sdk_http_client, ensure_route_up};
use heimdall_imaging::{ImageLimits, assert_metadata_free};
use reqwest::header::HeaderMap;
use serde_json::{Map, Value, json};

use crate::claude_models::{cache_read_per_mille, image_limits};
use crate::guard::{Secrets, check_prompt};
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema, read_output};
use crate::pystr::py_float_parse;
use crate::schema::transform_schema;
use crate::types::{AiError, Completion, Provenance, ProviderName, Structured, Usage};

pub const API_URL: &str = "https://api.anthropic.com";
/// On a policy decline, re-run the request on Anthropic's recommended fallback model in the same call.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const API_VERSION: &str = "2023-06-01";
/// How long a prompt-cache entry lives. One hour, so the system prompt of a versioned prompt stays
/// cached across an investigation's gaps (an operator reading results between extractions, agent
/// rounds minutes apart). The API prices a 1-hour write at 2x input and a read at a fraction of it;
/// see [`usage`] for how the spend ledger counts both. Generally available: no beta header.
pub const CACHE_TTL: &str = "1h";
/// The stop reason of Claude 5.6 and later when the output never came to match the schema it was
/// given: a billed 200 whose content is to be thrown away.
pub const SCHEMA_ENFORCEMENT_FAILED: &str = "schema_enforcement_failed";
/// The SDK's defaults: two retries, backoff from half a second up to eight.
pub const MAX_RETRIES: u32 = 2;
const INITIAL_RETRY_DELAY: f64 = 0.5;
const MAX_RETRY_DELAY: f64 = 8.0;
/// `time.sleep`'s platform limit, which the SDK caps a server's `retry-after` at.
const MAX_RETRY_AFTER: f64 = 4_294_967.0;

/// How the provider is set up (`ClaudeProvider(...)` in Python).
#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    pub api_key: Secret,
    pub model: String,
    pub route: ResolvedRoute,
    pub secrets: Secrets,
    pub effort: Effort,
    pub max_tokens: u32,
    pub timeout: Duration,
    pub refusal_fallback: bool,
}

/// The Claude API behind [`LlmProvider`].
#[derive(Debug, Clone)]
pub struct ClaudeProvider {
    config: ClaudeConfig,
    client: reqwest::Client,
    base_url: String,
    sleep_between_retries: bool,
}

pub(crate) fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
    }
}

impl ClaudeProvider {
    /// A provider whose client takes the route's proxy and `config.timeout` for each wait.
    pub fn new(config: ClaudeConfig) -> Result<Self, AiError> {
        let client = build_sdk_http_client(&config.route, config.timeout)?;
        Ok(Self { config, client, base_url: API_URL.to_owned(), sleep_between_retries: true })
    }

    /// Talk to another base URL (a test server); the key and everything else stay.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Retry at once instead of waiting (tests).
    #[must_use]
    pub fn without_retry_delays(mut self) -> Self {
        self.sleep_between_retries = false;
        self
    }

    /// The key the requests carry (to tell which key a provider was built with).
    pub fn api_key(&self) -> &Secret {
        &self.config.api_key
    }

    /// The secrets no prompt may contain.
    pub fn secrets(&self) -> &Secrets {
        &self.config.secrets
    }

    /// Replace the route (a test points it at a proxy that is down).
    pub fn set_route(&mut self, route: ResolvedRoute) {
        self.config.route = route;
    }

    async fn preflight(&self, prompt: &RenderedPrompt) -> Result<(), AiError> {
        check_prompt(prompt, &self.config.secrets)?;
        ensure_route_up(&self.config.route, ROUTE_CHECK_TIMEOUT).await?;
        Ok(())
    }

    fn body(
        &self,
        prompt: &RenderedPrompt,
        max_tokens: Option<u32>,
        format: Option<Value>,
    ) -> Result<Value, AiError> {
        let mut body = Map::new();
        let max_tokens = max_tokens.filter(|m| *m != 0).unwrap_or(self.config.max_tokens);
        body.insert("max_tokens".to_owned(), json!(max_tokens));
        body.insert("messages".to_owned(), json!([{"role": "user", "content": content(prompt)?}]));
        body.insert("model".to_owned(), json!(self.config.model));
        if self.config.refusal_fallback {
            body.insert("fallbacks".to_owned(), json!("default"));
        }
        let mut output_config = json!({"effort": effort_name(self.config.effort)});
        if let Some(format) = format {
            output_config["format"] = format;
        }
        body.insert("output_config".to_owned(), output_config);
        if !prompt.system.is_empty() {
            body.insert("system".to_owned(), system_blocks(&prompt.system));
        }
        Ok(Value::Object(body))
    }

    /// POST the body to the beta Messages endpoint, with the SDK's retries; the reply's JSON.
    async fn send(&self, body: &Value) -> Result<Value, AiError> {
        let url = format!("{}/v1/messages?beta=true", self.base_url);
        let mut retries_taken = 0;
        loop {
            let remaining = MAX_RETRIES - retries_taken;
            let mut request = self
                .client
                .post(&url)
                .header("accept", "application/json")
                .header("content-type", "application/json")
                .header("user-agent", "heimdall")
                .header("x-api-key", self.config.api_key.expose())
                .header("anthropic-version", API_VERSION)
                .body(body.to_string());
            if self.config.refusal_fallback {
                request = request.header("anthropic-beta", FALLBACK_BETA);
            }
            let response = match request.send().await {
                Ok(r) => r,
                Err(e) => {
                    if remaining > 0 {
                        self.sleep_for_retry(retries_taken, None).await;
                        retries_taken += 1;
                        continue;
                    }
                    return Err(if e.is_timeout() {
                        AiError::timeout("Claude API timed out")
                    } else {
                        AiError::source_unavailable("Claude API unreachable")
                    });
                }
            };
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            if (200..300).contains(&status) {
                let bytes = match response.bytes().await {
                    Ok(b) => b,
                    Err(e) if remaining > 0 => {
                        let _ = e;
                        self.sleep_for_retry(retries_taken, None).await;
                        retries_taken += 1;
                        continue;
                    }
                    Err(e) => {
                        return Err(if e.is_timeout() {
                            AiError::timeout("Claude API timed out")
                        } else {
                            AiError::source_unavailable("Claude API unreachable")
                        });
                    }
                };
                return serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .filter(Value::is_object)
                    .ok_or_else(unexpected_body);
            }
            // Read the error body to the end, as the SDK does, before deciding.
            let _ = response.bytes().await;
            if remaining > 0 && should_retry(status, &headers) {
                self.sleep_for_retry(retries_taken, Some(&headers)).await;
                retries_taken += 1;
                continue;
            }
            return Err(status_error(status, &headers));
        }
    }

    async fn sleep_for_retry(&self, retries_taken: u32, headers: Option<&HeaderMap>) {
        if !self.sleep_between_retries {
            return;
        }
        let seconds = retry_timeout(retries_taken, headers, rand::random::<f64>());
        tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
    }

    /// The model that answered: after a server-side fallback the top-level model names it.
    fn answered_by<'a>(&'a self, msg: &'a Value) -> &'a str {
        msg.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or(&self.config.model)
    }

    fn provenance(&self, msg: &Value, prompt: &RenderedPrompt) -> Provenance {
        let model = self.answered_by(msg).to_owned();
        Provenance { provider: ProviderName::Anthropic, model, prompt: prompt.id.clone() }
    }

    /// Send the body and count what the answer cost.
    async fn ask(&self, body: &Value) -> Result<(Value, Usage), AiError> {
        let msg = self.send(body).await?;
        let usage = usage(&msg, self.answered_by(&msg))?;
        Ok((msg, usage))
    }
}

fn unexpected_body() -> AiError {
    AiError::parse_error("Claude API returned an unexpected body")
}

/// The system prompt as one text block with a cache breakpoint. A prompt's system text is fixed per
/// version while the user turn varies, so this is the prefix later calls share; the breakpoint sits on
/// it rather than on the request's last block, where a single-turn call would write a cache entry no
/// other call reads. Below the model's minimum cacheable length the API caches nothing and bills
/// nothing extra.
fn system_blocks(system: &str) -> Value {
    json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral", "ttl": CACHE_TTL}}])
}

/// The user turn: plain text, or each image (labelled) followed by the text (AI-008).
fn content(prompt: &RenderedPrompt) -> Result<Value, AiError> {
    if prompt.images.is_empty() {
        return Ok(json!(prompt.user));
    }
    let mut blocks = Vec::new();
    for image in &prompt.images {
        assert_metadata_free(image.data())?;
        blocks.push(json!({"type": "text", "text": format!("Image: {}", image.label())}));
        blocks.push(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": image.media_type().as_str(), "data": B64.encode(image.data())},
        }));
    }
    blocks.push(json!({"type": "text", "text": prompt.user}));
    Ok(Value::Array(blocks))
}

/// The SDK's `_should_retry` for an error status.
pub fn should_retry(status: u16, headers: &HeaderMap) -> bool {
    match headers.get("x-should-retry").map(|v| v.as_bytes()) {
        Some(b"true") => return true,
        Some(b"false") => return false,
        _ => {}
    }
    matches!(status, 408 | 409 | 429) || status >= 500
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The SDK's `_parse_retry_after_header`: `retry-after-ms`, else `retry-after` in seconds (floats
/// allowed), else an HTTP date. Seconds, possibly negative.
pub fn parse_retry_after(headers: &HeaderMap) -> Option<f64> {
    if let Some(ms) = header_str(headers, "retry-after-ms").and_then(py_float_parse) {
        return Some(ms / 1000.0);
    }
    let value = header_str(headers, "retry-after")?;
    if let Some(seconds) = py_float_parse(value) {
        return Some(seconds);
    }
    let at = httpdate(value)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    Some((at - now) as f64)
}

/// `email.utils.parsedate_tz` on the forms servers send (`Wed, 21 Oct 2015 07:28:00 GMT`), as Unix
/// seconds.
fn httpdate(value: &str) -> Option<i64> {
    let format = time::macros::format_description!(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
    );
    time::PrimitiveDateTime::parse(value.trim(), &format).ok().map(|t| t.assume_utc().unix_timestamp())
}

/// The SDK's `_calculate_retry_timeout`: what the server asked for (when above zero, capped), else
/// exponential backoff with up to a quarter taken off at random (`jitter` in [0, 1)).
pub fn retry_timeout(retries_taken: u32, headers: Option<&HeaderMap>, jitter: f64) -> f64 {
    if let Some(after) = headers.and_then(parse_retry_after)
        && after > 0.0
    {
        return after.min(MAX_RETRY_AFTER);
    }
    let sleep = (INITIAL_RETRY_DELAY * 2f64.powi(retries_taken.min(1000) as i32)).min(MAX_RETRY_DELAY);
    (sleep * (1.0 - 0.25 * jitter)).max(0.0)
}

/// SDK errors to the job layer's retry classes (04 §3). The SDK has already retried twice.
fn status_error(status: u16, headers: &HeaderMap) -> AiError {
    match status {
        429 => {
            let seconds =
                header_str(headers, "retry-after").filter(|v| !v.is_empty()).and_then(py_float_parse);
            let mut e = AiError::adapter(ErrorClass::RateLimited, "Claude API rate limit");
            e.retry_after = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok());
            e
        }
        401 | 403 => AiError::not_configured("the Anthropic API key was rejected"),
        s if s >= 500 => AiError::source_unavailable(format!("Claude API error {s}")),
        s => AiError::invalid_input(format!("Claude API refused the request ({s})")),
    }
}

/// Everything billed as input, in tokens at the plain input rate: the API counts cache writes and
/// reads apart from `input_tokens`. A 1-hour cache write ([`CACHE_TTL`]) bills at twice the input
/// rate, so its tokens count twice; a read counts at the fraction the answering model bills it at
/// ([`cache_read_per_mille`]), rounded up. The spend ledger multiplies this by the input price, so its
/// cost, the caps and an investigation's token budget all follow the bill. Python counted every cache
/// token once.
fn usage(msg: &Value, model: &str) -> Result<Usage, AiError> {
    let u = msg.get("usage").filter(|u| u.is_object()).ok_or_else(unexpected_body)?;
    let count = |name: &str| u.get(name).and_then(Value::as_i64);
    let input = count("input_tokens").ok_or_else(unexpected_body)?;
    let output = count("output_tokens").ok_or_else(unexpected_body)?;
    let written = count("cache_creation_input_tokens").unwrap_or(0);
    let read = count("cache_read_input_tokens").unwrap_or(0);
    let read = (read * cache_read_per_mille(model) + 999) / 1000;
    Ok(Usage { input_tokens: Some(input + 2 * written + read), output_tokens: Some(output) })
}

/// Two answers to one call, both billed.
fn both(a: Usage, b: Usage) -> Usage {
    let sum = |a: Option<i64>, b: Option<i64>| Some(a.unwrap_or(0) + b.unwrap_or(0));
    Usage {
        input_tokens: sum(a.input_tokens, b.input_tokens),
        output_tokens: sum(a.output_tokens, b.output_tokens),
    }
}

/// The text blocks of a reply, in order.
fn text_blocks(msg: &Value) -> Result<Vec<&str>, AiError> {
    let content = msg.get("content").and_then(Value::as_array).ok_or_else(unexpected_body)?;
    Ok(content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .map(|b| b.get("text").and_then(Value::as_str).unwrap_or(""))
        .collect())
}

fn stop_reason(msg: &Value) -> Option<&str> {
    msg.get("stop_reason").and_then(Value::as_str)
}

fn check_stop(msg: &Value, usage: Usage) -> Result<(), AiError> {
    match stop_reason(msg) {
        Some("refusal") => {
            let category = msg
                .get("stop_details")
                .filter(|d| d.as_object().is_some_and(|o| !o.is_empty()))
                .and_then(|d| d.get("category"))
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .unwrap_or("no category");
            Err(AiError::model_refused(format!("the model declined the request ({category})"))
                .with_usage(usage))
        }
        Some("max_tokens") => {
            Err(AiError::parse_error("the output hit max_tokens before it was complete").with_usage(usage))
        }
        Some("model_context_window_exceeded") => {
            Err(AiError::parse_error("the output filled the model's context window before it was complete")
                .with_usage(usage))
        }
        Some(SCHEMA_ENFORCEMENT_FAILED) => Err(AiError::parse_error(format!(
            "the model could not make its output fit the schema ({SCHEMA_ENFORCEMENT_FAILED})"
        ))
        .with_usage(usage)),
        _ => Ok(()),
    }
}

#[async_trait]
impl LlmProvider for ClaudeProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Anthropic
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn hosted(&self) -> bool {
        true
    }

    /// A long context; no case file comes near it.
    fn input_chars(&self) -> Option<i64> {
        None
    }

    fn vision(&self) -> bool {
        true
    }

    fn image_limits(&self) -> ImageLimits {
        image_limits(&self.config.model)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn complete(
        &self,
        prompt: &RenderedPrompt,
        max_tokens: Option<u32>,
    ) -> Result<Completion, AiError> {
        self.preflight(prompt).await?;
        let (msg, usage) = self.ask(&self.body(prompt, max_tokens, None)?).await?;
        let texts = text_blocks(&msg)?;
        check_stop(&msg, usage)?;
        Ok(Completion { text: texts.concat(), provenance: self.provenance(&msg, prompt), usage })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        self.preflight(prompt).await?;
        let transformed = transform_schema(schema.json_schema).map_err(|e| AiError::invalid_input(e.0))?;
        let format = json!({"schema": transformed, "type": "json_schema"});
        let body = self.body(prompt, max_tokens, Some(format))?;
        let (mut msg, mut usage) = self.ask(&body).await?;
        if stop_reason(&msg) == Some(SCHEMA_ENFORCEMENT_FAILED) {
            // The request is valid and the same one can succeed: once more, and both are paid for.
            let (again, more) = self.ask(&body).await.map_err(|e| e.with_usage(usage))?;
            (msg, usage) = (again, both(usage, more));
        }
        check_stop(&msg, usage)?;
        // As the SDK does: every text block has to match, and the first is the answer.
        let mut parsed = Vec::new();
        for text in text_blocks(&msg)? {
            let value = read_output(text, schema).ok_or_else(|| {
                AiError::parse_error(format!("{}: output does not match {}", prompt.id, schema.name))
                    .with_usage(usage)
            })?;
            parsed.push(value);
        }
        let Some(data) = parsed.into_iter().next() else {
            return Err(AiError::parse_error(format!("{}: no structured output in the response", prompt.id))
                .with_usage(usage));
        };
        Ok(Structured { data, provenance: self.provenance(&msg, prompt), usage })
    }

    async fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        Err(AiError::not_configured("embeddings run on the local model (ADR-0010)"))
    }
}
