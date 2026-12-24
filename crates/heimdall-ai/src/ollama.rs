//! The Ollama provider: a model on the operator's own hardware (ADR-0010), ported from
//! `heimdall/ai/providers/ollama.py`.
//!
//! Used for `local_only` cases and for embeddings. Ollama sits on the internal network, so the client
//! comes from `heimdall-egress` on a direct route with no proxy.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use heimdall_egress::{HttpClientOptions, ResolvedRoute, build_http_client};
use heimdall_imaging::assert_metadata_free;
use serde_json::{Map, Value, json};

use crate::guard::{Secrets, check_prompt};
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema, read_output};
use crate::pystr::{py_repr, py_str_json};
use crate::types::{AiError, Completion, Provenance, ProviderName, Structured, Usage};

/// Cautious: English runs nearer 4, other scripts lower.
pub const CHARS_PER_TOKEN: i64 = 3;

/// The direct route the local model is reached on.
pub fn local_route() -> ResolvedRoute {
    ResolvedRoute::new("local", None)
}

/// How the provider is set up (`OllamaProvider(...)` in Python).
#[derive(Debug, Clone)]
pub struct OllamaConfig {
    pub url: String,
    pub model: String,
    pub embed_model: String,
    pub vision_model: Option<String>,
    pub secrets: Secrets,
    pub max_tokens: u32,
    pub num_ctx: u32,
    pub timeout: Duration,
}

/// Ollama behind [`LlmProvider`].
#[derive(Debug, Clone)]
pub struct OllamaProvider {
    config: OllamaConfig,
    url: String,
    client: reqwest::Client,
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

impl OllamaProvider {
    pub fn new(config: OllamaConfig) -> Result<Self, AiError> {
        let options = HttpClientOptions { timeout: config.timeout, user_agent: "heimdall".to_owned() };
        let client = build_http_client(&local_route(), &options)?;
        let url = config.url.trim_end_matches('/').to_owned();
        Ok(Self { config, url, client })
    }

    pub fn embed_model(&self) -> &str {
        &self.config.embed_model
    }

    pub fn vision_model(&self) -> Option<&str> {
        self.config.vision_model.as_deref()
    }

    /// What the context window leaves for the prompt once the output is reserved.
    pub fn prompt_room(&self) -> i64 {
        (i64::from(self.config.num_ctx) - i64::from(self.config.max_tokens)).max(0) * CHARS_PER_TOKEN
    }

    async fn chat(
        &self,
        prompt: &RenderedPrompt,
        max_tokens: Option<u32>,
        format: Option<&Value>,
    ) -> Result<Map<String, Value>, AiError> {
        check_prompt(prompt, &self.config.secrets)?;
        prompt.assert_silent(&self.config.model)?;
        let size = (prompt.system.chars().count() + prompt.user.chars().count()) as i64;
        let room = self.prompt_room();
        if size > room {
            // Ollama would cut the prompt silently to fit; refuse instead (ADR-0026).
            return Err(AiError::invalid_input(format!(
                "{}: the prompt ({size} characters) is longer than the local model's context leaves room for \
                 ({room}); raise HEIMDALL_AI__OLLAMA_NUM_CTX",
                prompt.id
            )));
        }
        let mut model = self.config.model.clone();
        let mut user = json!({"role": "user", "content": prompt.user});
        if !prompt.images.is_empty() {
            let Some(vision) = &self.config.vision_model else {
                return Err(AiError::not_configured(
                    "this prompt has images and no local vision model is set; set HEIMDALL_AI__OLLAMA_VISION_MODEL \
                     (10-runbook)",
                ));
            };
            model = vision.clone();
            let mut labels = Vec::new();
            let mut images = Vec::new();
            for (n, image) in prompt.images.iter().enumerate() {
                assert_metadata_free(image.data())?;
                labels.push(format!("Image {}: {}", n + 1, image.label()));
                images.push(B64.encode(image.data()));
            }
            user = json!({"role": "user", "content": format!("{}\n\n{}", labels.join("\n"), prompt.user), "images": images});
        }
        let mut messages = vec![user];
        if !prompt.system.is_empty() {
            messages.insert(0, json!({"role": "system", "content": prompt.system}));
        }
        let num_predict = max_tokens.filter(|m| *m != 0).unwrap_or(self.config.max_tokens);
        let mut payload = json!({
            "model": model,
            "messages": messages,
            "stream": false,
            "options": {"num_predict": num_predict, "num_ctx": self.config.num_ctx},
        });
        if let Some(format) = format {
            payload["format"] = format.clone();
        }
        let body = self.post("/api/chat", &payload, &model).await?;
        if body.get("done_reason").and_then(Value::as_str) == Some("length") {
            return Err(AiError::parse_error("the output hit max_tokens before it was complete"));
        }
        let has_content = body
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
            .is_some_and(Value::is_string);
        if !has_content {
            return Err(AiError::parse_error("Ollama returned no message"));
        }
        Ok(body)
    }

    async fn post(&self, path: &str, payload: &Value, model: &str) -> Result<Map<String, Value>, AiError> {
        let unreachable = |e: reqwest::Error| {
            if e.is_timeout() {
                AiError::timeout("Ollama timed out")
            } else {
                AiError::source_unavailable("Ollama unreachable")
            }
        };
        let response = self
            .client
            .post(format!("{}{path}", self.url))
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(unreachable)?;
        if status == 404 {
            return Err(AiError::not_configured(format!(
                "Ollama has no model {}; pull it first (10-runbook)",
                py_repr(model)
            )));
        }
        if status >= 400 {
            return Err(AiError::source_unavailable(format!("Ollama error {status}")));
        }
        match heimdall_http::pyjson::loads(&bytes) {
            None => Err(AiError::parse_error("Ollama returned invalid JSON")),
            Some(Value::Object(map)) => Ok(map),
            Some(_) => Err(AiError::parse_error("Ollama returned an unexpected body")),
        }
    }

    fn provenance(&self, body: &Map<String, Value>, prompt: &RenderedPrompt) -> Provenance {
        let model = match body.get("model") {
            Some(v) if truthy(v) => py_str_json(v),
            _ => self.config.model.clone(),
        };
        Provenance { provider: ProviderName::Ollama, model, prompt: prompt.id.clone() }
    }
}

fn message_content(body: &Map<String, Value>) -> &str {
    body.get("message").and_then(|m| m.get("content")).and_then(Value::as_str).unwrap_or("")
}

/// The counts Ollama reports; anything but a whole number is no count.
fn usage(body: &Map<String, Value>) -> Usage {
    Usage {
        input_tokens: body.get("prompt_eval_count").and_then(Value::as_i64),
        output_tokens: body.get("eval_count").and_then(Value::as_i64),
        cost_micros: None,
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Ollama
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn hosted(&self) -> bool {
        false
    }

    fn input_chars(&self) -> Option<i64> {
        Some(self.prompt_room())
    }

    fn vision(&self) -> bool {
        self.config.vision_model.is_some()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn complete(
        &self,
        prompt: &RenderedPrompt,
        max_tokens: Option<u32>,
    ) -> Result<Completion, AiError> {
        let body = self.chat(prompt, max_tokens, None).await?;
        Ok(Completion {
            text: message_content(&body).to_owned(),
            provenance: self.provenance(&body, prompt),
            usage: usage(&body),
        })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        let body = self.chat(prompt, max_tokens, Some(schema.json_schema)).await?;
        let data = read_output(message_content(&body), schema).ok_or_else(|| {
            AiError::parse_error(format!("{}: output does not match {}", prompt.id, schema.name))
        })?;
        Ok(Structured {
            data,
            thinking: Vec::new(),
            provenance: self.provenance(&body, prompt),
            usage: usage(&body),
        })
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let model = self.config.embed_model.clone();
        let body = self.post("/api/embed", &json!({"model": model, "input": texts}), &model).await?;
        let embeddings = match body.get("embeddings") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        if embeddings.len() != texts.len() {
            return Err(AiError::parse_error("Ollama returned the wrong number of embeddings"));
        }
        embeddings
            .iter()
            .map(|e| {
                e.as_array()
                    .and_then(|v| v.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>())
                    .ok_or_else(|| AiError::parse_error("Ollama returned an unexpected body"))
            })
            .collect()
    }
}
