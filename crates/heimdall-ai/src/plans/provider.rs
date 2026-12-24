//! A subscription, or another company's API, behind [`LlmProvider`]: OpenAI's Responses API for ChatGPT
//! and OpenAI, Chat Completions for the rest. One call per answer. Conversations with tools stay with the Claude API
//! for now, so an investigation on a plan runs in rounds, as it does on the local model.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use heimdall_core::config::Effort;
use heimdall_core::errors::ErrorClass;
use heimdall_core::secret::Secret;
use heimdall_core::sound::{Hearing, Sound};
use heimdall_egress::{ROUTE_CHECK_TIMEOUT, ResolvedRoute, build_sdk_http_client, ensure_route_up};
use heimdall_imaging::assert_metadata_free;
use heimdall_store::Database;
use reqwest::Response;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

use super::chatgpt::{self, AuthServer};
use super::{Billing, Plan, PlanId, Reach};
use crate::claude::{MAX_RETRIES, effort_name, parse_retry_after, retry_timeout, should_retry};
use crate::guard::{Secrets, check_prompt};
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema};
use crate::reply::Events;
use crate::types::{AiError, AiErrorClass, Completion, Provenance, ProviderName, Structured, Usage};

/// Heimdall says who it is to every plan. Never another client's name.
pub(crate) const USER_AGENT: &str = concat!("heimdall/", env!("CARGO_PKG_VERSION"));
/// About 130,000 tokens: what the smaller models behind the key plans take beside their answer.
pub(super) const KEY_PLAN_CHARS: i64 = 400_000;

/// How a plan's requests are signed.
#[derive(Clone)]
pub enum PlanAuth {
    /// The key the provider gives its subscribers.
    Key(Secret),
    /// The stored ChatGPT session, renewed as it runs out.
    ChatGpt { db: Database, master: Option<Secret> },
}

impl std::fmt::Debug for PlanAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Key(_) => "Key",
            Self::ChatGpt { .. } => "ChatGpt",
        })
    }
}

#[derive(Debug, Clone)]
pub struct PlanConfig {
    pub plan: &'static Plan,
    pub model: String,
    pub vision: bool,
    /// See [`Choice::hearing`](super::Choice::hearing).
    pub hearing: Option<Hearing>,
    pub auth: PlanAuth,
    pub route: ResolvedRoute,
    pub secrets: Secrets,
    pub effort: Effort,
    pub max_tokens: u32,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct PlanProvider {
    config: PlanConfig,
    client: reqwest::Client,
    server: AuthServer,
    base_url: String,
    models_url: String,
    sleep_between_retries: bool,
}

/// One answer.
pub(super) struct Answer {
    pub(super) text: String,
    pub(super) model: Option<String>,
    pub(super) usage: Usage,
}

enum Fault {
    /// Asking again can help; how long the provider asked to wait.
    Again(AiError, Option<HeaderMap>),
    /// The credential was refused.
    Rejected,
    /// The model doesn't take the reasoning effort it was asked for.
    Effort(AiError),
    Final(AiError),
}

impl Fault {
    /// With what the failed answer was billed, where the provider said so.
    fn billed(self, usage: Usage) -> Self {
        if usage == Usage::default() {
            return self;
        }
        match self {
            Self::Again(e, headers) => Self::Again(e.with_usage(usage), headers),
            Self::Effort(e) => Self::Effort(e.with_usage(usage)),
            Self::Final(e) => Self::Final(e.with_usage(usage)),
            Self::Rejected => Self::Rejected,
        }
    }
}

impl From<AiError> for Fault {
    fn from(e: AiError) -> Self {
        Self::Final(e)
    }
}

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ListedPrice {
    pub input: f64,
    pub output: f64,
}

/// A model the plan offers.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlanModel {
    pub id: String,
    pub name: String,
    /// It takes pictures. `None` when the list doesn't say.
    pub vision: Option<bool>,
    /// It takes sound, over this provider. `None` when neither the list nor its documentation says.
    #[serde(default)]
    pub hears: Option<bool>,
    /// `None` when the list doesn't say, and for the subscriptions.
    #[serde(default)]
    pub price: Option<ListedPrice>,
}

impl PlanProvider {
    pub fn new(config: PlanConfig) -> Result<Self, AiError> {
        let Reach::Api { base_url, models_url } = config.plan.reach else {
            return Err(AiError::not_configured(format!(
                "{} is asked through the local helper",
                config.plan.name
            )));
        };
        let client = build_sdk_http_client(&config.route, config.timeout)?;
        Ok(Self {
            server: AuthServer::new(client.clone()),
            client,
            base_url: base_url.to_owned(),
            models_url: models_url.to_owned(),
            config,
            sleep_between_retries: true,
        })
    }

    /// Talk to a test server, for the API and the sign-in alike, and retry at once.
    #[must_use]
    pub fn with_test_server(mut self, base: &str) -> Self {
        base.clone_into(&mut self.base_url);
        self.models_url = format!("{base}/models");
        self.server = self.server.with_base_url(base);
        self.sleep_between_retries = false;
        self
    }

    pub fn plan(&self) -> &'static Plan {
        self.config.plan
    }

    pub fn secrets(&self) -> &Secrets {
        &self.config.secrets
    }

    async fn credential(&self, rejected: Option<&Secret>) -> Result<Secret, AiError> {
        match &self.config.auth {
            PlanAuth::Key(key) => Ok(key.clone()),
            PlanAuth::ChatGpt { db, master } => {
                chatgpt::fresh_token(db, master.as_ref(), &self.server, rejected.map(Secret::expose)).await
            }
        }
    }

    fn per_token(&self) -> bool {
        self.config.plan.billing == Billing::PerToken
    }

    /// It speaks OpenAI's Responses API.
    fn responses(&self) -> bool {
        matches!(self.config.plan.id, PlanId::ChatGpt | PlanId::OpenAi)
    }

    /// The reasoning efforts to ask for: the one that is set, as this provider names it, and what to try
    /// when the model doesn't take it. Models differ in that and no list says how.
    fn efforts(&self) -> Vec<Option<&'static str>> {
        let set = self.config.effort;
        let first = match self.config.plan.id {
            PlanId::ChatGpt => return vec![Some(responses_effort(set))],
            PlanId::OpenAi | PlanId::Gemini => responses_effort(set),
            PlanId::OpenRouter => effort_name(set),
            PlanId::Mistral if matches!(set, Effort::Xhigh | Effort::Max) => "high",
            PlanId::Mistral => effort_name(set),
            _ => return vec![None],
        };
        let mut efforts = vec![Some(first)];
        if matches!(first, "xhigh" | "max") {
            efforts.push(Some("high"));
        }
        efforts.push(None);
        efforts
    }

    /// Room for the answer. Reasoning counts towards it, so a caller's small limit would leave none.
    fn room(&self, max_tokens: Option<u32>) -> u32 {
        max_tokens.unwrap_or(0).max(self.config.max_tokens)
    }

    fn responses_body(
        &self,
        prompt: &RenderedPrompt,
        schema: Option<&OutputSchema<'_>>,
        max_tokens: Option<u32>,
        effort: Option<&str>,
    ) -> Result<Value, AiError> {
        let mut content = Vec::new();
        for image in &prompt.images {
            assert_metadata_free(image.data())?;
            content.push(json!({"type": "input_text", "text": format!("Image: {}", image.label())}));
            content.push(json!({"type": "input_image", "detail": "high", "image_url": data_url(image)}));
        }
        for sound in &prompt.sounds {
            content.push(json!({"type": "input_text", "text": format!("Recording: {}", sound.label())}));
            let data = format!("data:audio/wav;base64,{}", B64.encode(sound.data()));
            content.push(json!({"type": "input_audio", "audio_url": data}));
        }
        content.push(json!({"type": "input_text", "text": prompt.user}));
        let mut body = json!({
            "model": self.config.model,
            "input": [{"type": "message", "role": "user", "content": content}],
            // Both are what plan use requires.
            "store": false,
            "stream": true,
        });
        if let Some(effort) = effort {
            body["reasoning"] = json!({"effort": effort});
        }
        if self.per_token() {
            // A plan takes no such limit.
            body["max_output_tokens"] = json!(self.room(max_tokens));
        }
        if !prompt.system.is_empty() {
            body["instructions"] = json!(prompt.system);
        }
        if let Some(schema) = schema {
            // Not strict: strict mode refuses schemas with optional fields. The answer is checked here.
            body["text"] = json!({"format": {
                "type": "json_schema", "name": format_name(schema.name), "schema": schema.json_schema, "strict": false,
            }});
        }
        Ok(body)
    }

    fn chat_body(
        &self,
        prompt: &RenderedPrompt,
        schema: Option<&OutputSchema<'_>>,
        max_tokens: Option<u32>,
        effort: Option<&str>,
    ) -> Result<Value, AiError> {
        let system = system_with(prompt, schema);
        let user = if prompt.images.is_empty() && prompt.sounds.is_empty() {
            json!(prompt.user)
        } else {
            let mut parts = Vec::new();
            for image in &prompt.images {
                assert_metadata_free(image.data())?;
                parts.push(json!({"type": "text", "text": format!("Image: {}", image.label())}));
                parts.push(json!({"type": "image_url", "image_url": {"url": data_url(image)}}));
            }
            for sound in &prompt.sounds {
                let data = json!({"data": B64.encode(sound.data()), "format": "wav"});
                parts.push(json!({"type": "text", "text": format!("Recording: {}", sound.label())}));
                parts.push(json!({"type": "input_audio", "input_audio": data}));
            }
            parts.push(json!({"type": "text", "text": prompt.user}));
            Value::Array(parts)
        };
        let mut messages = Vec::new();
        if !system.is_empty() {
            messages.push(json!({"role": "system", "content": system}));
        }
        messages.push(json!({"role": "user", "content": user}));
        let mut body = json!({
            "model": self.config.model, "messages": messages, "max_tokens": self.room(max_tokens), "stream": false,
        });
        let router = self.config.plan.id == PlanId::OpenRouter;
        if router {
            // Only companies that don't collect what they are sent.
            body["provider"] = json!({"data_collection": "deny"});
        }
        match effort {
            Some(effort) if router => body["reasoning"] = json!({"effort": effort}),
            Some(effort) => body["reasoning_effort"] = json!(effort),
            None => {}
        }
        Ok(body)
    }

    /// The path and body of a request.
    fn request(
        &self,
        prompt: &RenderedPrompt,
        schema: Option<&OutputSchema<'_>>,
        max_tokens: Option<u32>,
        effort: Option<&str>,
    ) -> Result<(String, String), AiError> {
        let (path, body) = if self.responses() {
            ("responses", self.responses_body(prompt, schema, max_tokens, effort)?)
        } else {
            ("chat/completions", self.chat_body(prompt, schema, max_tokens, effort)?)
        };
        Ok((format!("{}/{path}", self.base_url), body.to_string()))
    }

    /// One answer to the prompt, with the call's retries.
    async fn ask(
        &self,
        prompt: &RenderedPrompt,
        schema: Option<&OutputSchema<'_>>,
        max_tokens: Option<u32>,
        conversation: &str,
    ) -> Result<Answer, AiError> {
        let mut efforts = self.efforts().into_iter();
        let (url, mut body) = self.request(prompt, schema, max_tokens, efforts.next().flatten())?;
        let mut credential = self.credential(None).await?;
        let (mut retries, mut renewed) = (0, false);
        // What attempts that failed part way were billed.
        let mut spent: Option<Usage> = None;
        let with_spent = |e: AiError, spent: Option<Usage>| match spent {
            Some(spent) => e.with_usage(spent),
            None => e,
        };
        loop {
            let mut request = self
                .client
                .post(&url)
                .header("content-type", "application/json")
                .header("user-agent", USER_AGENT)
                .bearer_auth(credential.expose())
                .body(body.clone());
            if self.config.plan.id == PlanId::OpenCode {
                request = request.header("x-opencode-session", conversation);
            }
            let fault = match request.send().await {
                Err(e) => Fault::Again(self.transport(&e), None),
                Ok(r) if !r.status().is_success() => self.refused(r).await,
                Ok(r) => {
                    let read =
                        if self.responses() { self.read_responses(r).await } else { self.read_chat(r).await };
                    match read {
                        Ok(mut answer) => {
                            answer.usage = spent.map_or(answer.usage, |before| both(before, answer.usage));
                            return Ok(answer);
                        }
                        Err(fault) => fault,
                    }
                }
            };
            if let Fault::Again(e, _) | Fault::Effort(e) | Fault::Final(e) = &fault
                && let Some(more) = e.usage
            {
                spent = Some(spent.map_or(more, |before| both(before, more)));
            }
            match fault {
                Fault::Rejected if !renewed && matches!(self.config.auth, PlanAuth::ChatGpt { .. }) => {
                    renewed = true;
                    credential = self.credential(Some(&credential)).await?;
                }
                Fault::Rejected => return Err(with_spent(self.rejected(), spent)),
                Fault::Again(_, headers) if retries < MAX_RETRIES => {
                    if self.sleep_between_retries {
                        let wait = retry_timeout(retries, headers.as_ref(), rand::random::<f64>());
                        if wait > 60.0 {
                            let mut e = self.rate_limited();
                            e.retry_after = Duration::try_from_secs_f64(wait).ok();
                            return Err(with_spent(e, spent));
                        }
                        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                    }
                    retries += 1;
                }
                Fault::Effort(e) => {
                    let Some(effort) = efforts.next() else { return Err(with_spent(e, spent)) };
                    tracing::info!(module = "ai", model = %self.config.model, effort, "ai.effort_lowered");
                    body = self.request(prompt, schema, max_tokens, effort)?.1;
                }
                Fault::Again(e, _) | Fault::Final(e) => return Err(with_spent(e, spent)),
            }
        }
    }

    fn name(&self) -> &'static str {
        self.config.plan.name
    }

    fn transport(&self, e: &reqwest::Error) -> AiError {
        if e.is_timeout() {
            AiError::timeout(format!("{} timed out", self.name()))
        } else {
            AiError::source_unavailable(format!("{} can't be reached", self.name()))
        }
    }

    fn unexpected(&self) -> AiError {
        AiError::parse_error(format!("{} gave an answer that can't be read", self.name()))
    }

    fn rate_limited(&self) -> AiError {
        AiError::adapter(ErrorClass::RateLimited, format!("{} asks to slow down", self.name()))
    }

    fn rejected(&self) -> AiError {
        AiError::not_configured(match self.config.auth {
            PlanAuth::Key(_) => format!("{} didn't accept the key; check it in Settings", self.name()),
            PlanAuth::ChatGpt { .. } => {
                "ChatGPT didn't accept the sign-in; sign in again in Settings".to_owned()
            }
        })
    }

    /// The plan is used up. Not retried: that would only keep knocking until the plan renews.
    fn used_up(&self) -> AiError {
        let what = if self.per_token() {
            "the account's credit or limit is used up"
        } else {
            "its usage limit is reached"
        };
        AiError::adapter(
            ErrorClass::Blocked,
            format!(
                "{} says {what}; see {} or choose another provider in Settings",
                self.name(),
                self.config.plan.manage_url
            ),
        )
    }

    /// What an error answer means. The provider's own words are only repeated where they help the
    /// operator and hold no secret.
    async fn refused(&self, response: Response) -> Fault {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = response.bytes().await.unwrap_or_default();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        self.fault(status, &body, headers)
    }

    fn fault(&self, status: u16, body: &Value, headers: HeaderMap) -> Fault {
        // Gemini puts its error in a list.
        let body = body.get(0).unwrap_or(body);
        let error = &body["error"];
        if self.per_token()
            && let Some(fault) = self.api_fault(status, body)
        {
            return fault;
        }
        let code = error["code"].as_str().or_else(|| error["type"].as_str()).unwrap_or("");
        match code {
            "subscription_sharing_usage_limit_exceeded" | "insufficient_quota" | "usage_limit_reached" => {
                return Fault::Final(self.used_up());
            }
            "subscription_sharing_user_not_eligible" => {
                return Fault::Final(AiError::not_configured(
                    "OpenAI doesn't let this ChatGPT account or workspace use its plan in other apps",
                ));
            }
            _ => {}
        }
        match status {
            401 => Fault::Rejected,
            402 => Fault::Final(self.used_up()),
            403 => Fault::Final(AiError::not_configured(format!(
                "{} refused access{}",
                self.name(),
                self.words(body)
            ))),
            429 => {
                let mut e = self.rate_limited();
                e.retry_after = parse_retry_after(&headers).and_then(|s| Duration::try_from_secs_f64(s).ok());
                Fault::Again(e, Some(headers))
            }
            s if should_retry(s, &headers) => {
                Fault::Again(AiError::source_unavailable(format!("{} error {s}", self.name())), Some(headers))
            }
            s => Fault::Final(AiError::invalid_input(format!(
                "{} refused the request ({s}){}",
                self.name(),
                self.words(body)
            ))),
        }
    }

    /// What only the APIs billed by the token answer.
    fn api_fault(&self, status: u16, body: &Value) -> Option<Fault> {
        // OpenRouter's name for what went wrong.
        let kind = body["error"]["metadata"]["error_type"].as_str().unwrap_or("");
        if matches!(kind, "refusal" | "content_policy_violation") {
            return Some(Fault::Final(self.declined()));
        }
        if !matches!(status, 400 | 422) {
            return None;
        }
        // Only what it says about the error: a failed OpenAI answer repeats the request, effort included.
        let said = [&body["error"], &body["detail"], &body["message"]];
        let said = said.map(ToString::to_string).concat().to_lowercase();
        // Gemini answers a wrong key with 400.
        if said.contains("valid api key") || said.contains("api_key_invalid") {
            return Some(Fault::Rejected);
        }
        ["effort", "reasoning", "thinking"].iter().any(|word| said.contains(word)).then(|| {
            Fault::Effort(AiError::invalid_input(format!(
                "{} refused the request ({status}){}",
                self.name(),
                self.words(body)
            )))
        })
    }

    /// `: <the provider's message>`, or nothing.
    fn words(&self, body: &Value) -> String {
        let said = [&body["error"]["message"], &body["detail"], &body["message"]];
        let message = said.into_iter().find_map(Value::as_str).unwrap_or("").trim();
        if message.is_empty() || self.config.secrets.iter().any(|s| message.contains(s.as_str())) {
            return String::new();
        }
        format!(": {}", message.chars().take(200).collect::<String>())
    }

    /// The Responses stream. Only `response.completed` makes an answer.
    async fn read_responses(&self, mut response: Response) -> Result<Answer, Fault> {
        let mut events = Events::default();
        let (mut text, mut refusal) = (String::new(), false);
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => {
                    let e = AiError::source_unavailable(format!("{} ended its answer part way", self.name()));
                    return Err(Fault::Again(e, None));
                }
                Err(e) => return Err(Fault::Again(self.transport(&e), None)),
            };
            for data in events.push(&chunk) {
                if data == "[DONE]" {
                    continue;
                }
                let event: Value = serde_json::from_str(&data).map_err(|_| self.unexpected())?;
                let reply = &event["response"];
                match event["type"].as_str().unwrap_or("") {
                    "response.output_text.delta" => text.push_str(event["delta"].as_str().unwrap_or("")),
                    "response.refusal.delta" | "response.refusal.done" => refusal = true,
                    "response.completed" => {
                        let usage = usage(reply, "input_tokens", "output_tokens");
                        if refusal {
                            return Err(self.declined().with_usage(usage).into());
                        }
                        return Ok(Answer { text, model: model(reply), usage });
                    }
                    "response.incomplete" => {
                        let usage = usage(reply, "input_tokens", "output_tokens");
                        let filtered = reply["incomplete_details"]["reason"] == "content_filter";
                        let e = if filtered { self.declined() } else { cut_off() };
                        return Err(e.with_usage(usage).into());
                    }
                    "response.failed" => return Err(self.failed(reply)),
                    // The event carries the error's fields itself.
                    "error" => return Err(self.failed(&json!({"error": event}))),
                    _ => {}
                }
            }
        }
    }

    /// An error that came once the stream was open, where no status goes with it.
    fn failed(&self, reply: &Value) -> Fault {
        let status = match reply["error"]["code"].as_str().unwrap_or("") {
            "rate_limit_exceeded" => 429,
            "server_error"
            | "server_is_overloaded"
            | "subscription_sharing_usage_unavailable"
            | "subscription_sharing_user_unavailable"
            | "" => 503,
            "subscription_sharing_invalid_user" => 401,
            _ => 400,
        };
        self.fault(status, reply, HeaderMap::new())
    }

    async fn read_chat(&self, response: Response) -> Result<Answer, Fault> {
        let bytes = response.bytes().await.map_err(|e| Fault::Again(self.transport(&e), None))?;
        let reply: Value = serde_json::from_slice(&bytes).map_err(|_| self.unexpected())?;
        let choice = &reply["choices"][0];
        // OpenRouter answers 200 when the company behind it failed part way.
        let error = [&reply["error"], &choice["error"]].into_iter().find(|e| e.is_object());
        let mut usage = usage(&reply, "prompt_tokens", "completion_tokens");
        if self.per_token() {
            count_all(&mut usage, &reply["usage"]);
        }
        if let Some(error) = error {
            let status = error["code"].as_u64().and_then(|c| u16::try_from(c).ok()).unwrap_or(503);
            return Err(self.fault(status, &json!({"error": error}), HeaderMap::new()).billed(usage));
        }
        match choice["finish_reason"].as_str() {
            Some("length" | "model_length") => return Err(cut_off().with_usage(usage).into()),
            Some("content_filter" | "sensitive") => return Err(self.declined().with_usage(usage).into()),
            Some("error") => {
                let e = AiError::source_unavailable(format!("{} ended its answer part way", self.name()));
                return Err(Fault::Again(e, None).billed(usage));
            }
            _ => {}
        }
        let text =
            text_of(&choice["message"]["content"]).ok_or_else(|| self.unexpected().with_usage(usage))?;
        Ok(Answer { text: without_reasoning(&text).to_owned(), model: model(&reply), usage })
    }

    fn declined(&self) -> AiError {
        AiError::model_refused(format!("{} declined the request", self.name()))
    }

    fn provenance(&self, answer: &Answer, prompt: &RenderedPrompt) -> Provenance {
        Provenance {
            provider: ProviderName::Plan(self.config.plan.id),
            model: answer.model.clone().unwrap_or_else(|| self.config.model.clone()),
            prompt: prompt.id.clone(),
        }
    }

    /// Refuses more sound than the model takes over this provider.
    fn assert_heard(&self, prompt: &RenderedPrompt) -> Result<(), AiError> {
        let Some(Hearing { max_s }) = self.config.hearing else {
            return prompt.assert_silent(&self.config.model);
        };
        let asked: f64 = prompt.sounds.iter().map(Sound::seconds).sum();
        if asked <= max_s {
            return Ok(());
        }
        Err(AiError::invalid_input(format!(
            "{}: {asked:.0} s of sound, and {} takes {max_s:.0} s at a time",
            prompt.id,
            self.name()
        )))
    }

    async fn preflight(&self, prompt: &RenderedPrompt) -> Result<(), AiError> {
        check_prompt(prompt, &self.config.secrets)?;
        self.assert_heard(prompt)?;
        ensure_route_up(&self.config.route, ROUTE_CHECK_TIMEOUT).await?;
        Ok(())
    }

    /// The models this account can use, in the provider's order.
    pub async fn models(&self) -> Result<Vec<PlanModel>, AiError> {
        ensure_route_up(&self.config.route, ROUTE_CHECK_TIMEOUT).await?;
        let mut credential = self.credential(None).await?;
        let mut renewed = false;
        let body = loop {
            let request = self
                .client
                .get(&self.models_url)
                .header("user-agent", USER_AGENT)
                .bearer_auth(credential.expose());
            let response = request.send().await.map_err(|e| self.transport(&e))?;
            if response.status().is_success() {
                let bytes = response.bytes().await.map_err(|e| self.transport(&e))?;
                break serde_json::from_slice::<Value>(&bytes).map_err(|_| self.unexpected())?;
            }
            match self.refused(response).await {
                Fault::Rejected if !renewed && matches!(self.config.auth, PlanAuth::ChatGpt { .. }) => {
                    renewed = true;
                    credential = self.credential(Some(&credential)).await?;
                }
                Fault::Rejected => return Err(self.rejected()),
                Fault::Again(e, _) | Fault::Final(e) | Fault::Effort(e) => return Err(e),
            }
        };
        let mut models = read_models(&body, self.per_token()).ok_or_else(|| self.unexpected())?;
        for model in &mut models {
            model.hears = self.config.plan.id.hears(&model.id, model.hears);
        }
        Ok(models)
    }
}

/// What marks a model that doesn't answer in text, in a list that doesn't say.
const NOT_CHAT: [&str; 16] = [
    "embed",
    "tts",
    "whisper",
    "moderation",
    "image",
    "realtime",
    "transcribe",
    "audio",
    "dall-e",
    "sora",
    "imagen",
    "veo",
    "aqa",
    "lyria",
    "davinci",
    "babbage",
];

/// A price as OpenRouter lists it: a text, in dollars per token. The models that pick another model have -1.
fn per_million(price: &Value) -> Option<f64> {
    let dollars: f64 = price.as_str()?.parse().ok()?;
    (dollars.is_finite() && dollars >= 0.0).then(|| (dollars * 1e12).round() / 1e6)
}

/// `{"models": [{"slug", "display_name", "visibility"}]}` from ChatGPT, `{"data": [{"id"}]}` from the rest.
/// The lists of the APIs billed by the token hold models of every kind: those that can't answer a question
/// in text are left out.
fn read_models(body: &Value, per_token: bool) -> Option<Vec<PlanModel>> {
    let items = body["models"].as_array().or_else(|| body["data"].as_array())?;
    let read = |item: &Value| {
        if item["visibility"].as_str().is_some_and(|v| v != "list") {
            return None;
        }
        let id = item["slug"].as_str().or_else(|| item["id"].as_str()).filter(|id| !id.is_empty())?;
        let id = id.strip_prefix("models/").unwrap_or(id);
        let name = item["display_name"].as_str().or_else(|| item["name"].as_str()).unwrap_or(id);
        let mut model =
            PlanModel { id: id.to_owned(), name: name.to_owned(), vision: None, hears: None, price: None };
        if !per_token {
            return Some(model);
        }
        let has = |list: &Value, kind: &str| Some(list.as_array()?.iter().any(|k| k == kind));
        let (architecture, can) = (&item["architecture"], &item["capabilities"]);
        let chats = has(&architecture["output_modalities"], "text")
            .or_else(|| can["completion_chat"].as_bool())
            .unwrap_or_else(|| !NOT_CHAT.iter().any(|word| id.contains(word)));
        // A batch's answers come hours later, through another API.
        if !chats || id.ends_with(":batch") {
            return None;
        }
        model.vision = has(&architecture["input_modalities"], "image").or_else(|| can["vision"].as_bool());
        model.hears = has(&architecture["input_modalities"], "audio");
        let price = &item["pricing"];
        model.price = per_million(&price["prompt"])
            .zip(per_million(&price["completion"]))
            .map(|(input, output)| ListedPrice { input, output });
        Some(model)
    };
    Some(items.iter().filter_map(read).collect())
}

/// The system text, with the schema in it. The plans' models differ in what `response_format` they take;
/// all of them read.
pub(super) fn system_with(prompt: &RenderedPrompt, schema: Option<&OutputSchema<'_>>) -> String {
    let mut system = prompt.system.clone();
    if let Some(schema) = schema {
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str(&format!(
            "Answer with one JSON value that matches this JSON schema, and nothing before or after it:\n{}",
            schema.json_schema
        ));
    }
    system
}

/// Holds answers to a schema here. One that doesn't match is asked for once more, and both are counted.
pub(super) struct Held<'a> {
    prompt: &'a RenderedPrompt,
    schema: &'a OutputSchema<'a>,
    spent: Option<Usage>,
}

impl<'a> Held<'a> {
    pub(super) const TIMES: usize = 2;

    pub(super) fn to(prompt: &'a RenderedPrompt, schema: &'a OutputSchema<'a>) -> Self {
        Self { prompt, schema, spent: None }
    }

    /// The JSON of an answer that matches, with what every answer so far used.
    pub(super) fn take(
        &mut self,
        answered: Result<Answer, AiError>,
    ) -> Result<Option<(Value, Answer)>, AiError> {
        let mut answer = answered.map_err(|e| match (self.spent, e.usage) {
            (Some(before), Some(more)) => e.with_usage(both(before, more)),
            (Some(before), None) => e.with_usage(before),
            (None, _) => e,
        })?;
        answer.usage = self.spent.map_or(answer.usage, |before| both(before, answer.usage));
        self.spent = Some(answer.usage);
        let data = json_in(&answer.text).filter(|v| v.is_object() && (self.schema.accepts)(v));
        Ok(data.map(|data| (data, answer)))
    }

    /// None did.
    pub(super) fn failed(self) -> AiError {
        let e = AiError::new(
            AiErrorClass::Adapter(ErrorClass::ParseError),
            format!("{}: output does not match {}", self.prompt.id, self.schema.name),
        );
        e.with_usage(self.spent.unwrap_or_default())
    }
}

fn data_url(image: &heimdall_imaging::ImagePart) -> String {
    format!("data:{};base64,{}", image.media_type().as_str(), B64.encode(image.data()))
}

fn responses_effort(effort: Effort) -> &'static str {
    match effort {
        Effort::Max => "xhigh",
        other => effort_name(other),
    }
}

/// A schema's name as the Responses API takes it.
fn format_name(name: &str) -> String {
    let known = |c: char| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' };
    let name: String = name.chars().map(known).take(64).collect();
    if name.is_empty() { "answer".to_owned() } else { name }
}

pub(super) fn cut_off() -> AiError {
    AiError::parse_error("the output hit the model's limit before it was complete")
}

fn model(reply: &Value) -> Option<String> {
    reply["model"].as_str().filter(|m| !m.is_empty()).map(str::to_owned)
}

fn usage(reply: &Value, input: &str, output: &str) -> Usage {
    let count = |name: &str| reply["usage"][name].as_i64();
    Usage { input_tokens: count(input), output_tokens: count(output), cost_micros: None }
}

/// What the bill has beyond the plain counts: reasoning that Gemini only puts in the total, and what
/// OpenRouter says it charged, with the other company's bill where the operator's own key there was used.
fn count_all(usage: &mut Usage, reported: &Value) {
    if let (Some(input), Some(output), Some(total)) =
        (usage.input_tokens, usage.output_tokens, reported["total_tokens"].as_i64())
    {
        usage.output_tokens = Some(output.max(total - input));
    }
    let own_key = reported["is_byok"] == true;
    let theirs = reported["cost_details"]["upstream_inference_cost"].as_f64().filter(|_| own_key);
    usage.cost_micros = reported["cost"]
        .as_f64()
        .map(|cost| cost + theirs.unwrap_or(0.0))
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
        .map(|cost| (cost * 1e6).round() as i64);
}

/// The text of a message: Mistral's reasoning models answer in parts, their reasoning among them.
fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            Some(parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect())
        }
        _ => None,
    }
}

fn both(a: Usage, b: Usage) -> Usage {
    let sum = |a: Option<i64>, b: Option<i64>| Some(a? + b?);
    Usage {
        input_tokens: sum(a.input_tokens, b.input_tokens),
        output_tokens: sum(a.output_tokens, b.output_tokens),
        cost_micros: sum(a.cost_micros, b.cost_micros),
    }
}

/// Some open models write their reasoning in front of the answer.
fn without_reasoning(text: &str) -> &str {
    let text = text.trim();
    match text.strip_prefix("<think>") {
        Some(rest) => rest.split_once("</think>").map_or("", |(_, answer)| answer.trim()),
        None => text,
    }
}

/// The JSON in an answer: all of it, what a code fence holds, or the outermost object.
fn json_in(text: &str) -> Option<Value> {
    let text = text.trim();
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    let (start, end) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(start..=end)?).ok()
}

#[async_trait]
impl LlmProvider for PlanProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Plan(self.config.plan.id)
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn hosted(&self) -> bool {
        true
    }

    fn input_chars(&self) -> Option<i64> {
        (self.config.plan.id != PlanId::ChatGpt).then_some(KEY_PLAN_CHARS)
    }

    fn vision(&self) -> bool {
        self.config.vision
    }

    fn hearing(&self) -> Option<Hearing> {
        self.config.hearing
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
        let answer = self.ask(prompt, None, max_tokens, &conversation_id()).await?;
        let provenance = self.provenance(&answer, prompt);
        Ok(Completion { text: answer.text, provenance, usage: answer.usage })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        self.preflight(prompt).await?;
        let conversation = conversation_id();
        let mut held = Held::to(prompt, schema);
        for _ in 0..Held::TIMES {
            let answered = self.ask(prompt, Some(schema), max_tokens, &conversation).await;
            if let Some((data, answer)) = held.take(answered)? {
                let provenance = self.provenance(&answer, prompt);
                return Ok(Structured { data, thinking: Vec::new(), provenance, usage: answer.usage });
            }
        }
        Err(held.failed())
    }

    async fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        Err(AiError::not_configured("embeddings run on the local model (ADR-0010)"))
    }
}

fn conversation_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai014_the_json_is_found_in_what_models_put_around_it() {
        for text in [
            r#"{"a":1}"#,
            " {\"a\":1}\n",
            "```json\n{\"a\":1}\n```",
            "Here it is:\n{\"a\":1}\nDone.",
            without_reasoning("<think>{\"b\":2} or so</think>\n{\"a\":1}"),
        ] {
            assert_eq!(json_in(text), Some(json!({"a": 1})), "{text}");
        }
        assert_eq!(json_in("no"), None);
        assert_eq!(json_in("} {"), None);
        assert_eq!(without_reasoning("<think>never closed"), "");
    }

    #[test]
    fn ai014_model_lists_in_both_shapes() {
        let ids = |body: Value| -> Option<Vec<String>> {
            read_models(&body, false).map(|m| m.into_iter().map(|m| m.id).collect())
        };
        let chatgpt = json!({"models": [
            {"slug": "b", "display_name": "B", "visibility": "list"},
            {"slug": "hidden", "display_name": "H", "visibility": "hide"},
            {"slug": "a", "display_name": "A", "visibility": "list"},
        ]});
        assert_eq!(ids(chatgpt), Some(vec!["b".to_owned(), "a".to_owned()]));
        assert_eq!(ids(json!({"data": [{"id": "kimi-k3"}, {"id": ""}]})), Some(vec!["kimi-k3".to_owned()]));
        assert_eq!(ids(json!({})), None);
    }
}
