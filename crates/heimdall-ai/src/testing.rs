//! A scripted provider for tests: no network, records what it was asked. Ported from
//! `heimdall/ai/testing.py`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use heimdall_imaging::{ImageLimits, assert_metadata_free};
use serde_json::Value;

use crate::guard::{Secrets, check_prompt};
use crate::policy::Providers;
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema, read_output};
use crate::types::{AiError, Completion, Provenance, ProviderName, Structured, Usage};

#[derive(Debug, Default)]
struct Recorded {
    replies: VecDeque<String>,
    prompts: Vec<RenderedPrompt>,
    closed: bool,
}

/// Replies from a script, one per call, and the prompts it was given.
#[derive(Debug)]
pub struct FakeProvider {
    pub name: ProviderName,
    pub model: String,
    pub hosted: bool,
    pub input_chars: Option<i64>,
    pub vision: bool,
    pub image_limits: ImageLimits,
    pub secrets: Secrets,
    /// What every reply reports; the default reports nothing, like a provider that gives no counts.
    pub usage: Usage,
    state: Mutex<Recorded>,
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self {
            name: ProviderName::Anthropic,
            model: "fake-model".to_owned(),
            hosted: true,
            input_chars: None,
            vision: true,
            image_limits: ImageLimits::default(),
            secrets: Secrets::new(),
            usage: Usage::default(),
            state: Mutex::new(Recorded::default()),
        }
    }
}

impl FakeProvider {
    /// A hosted provider answering with `replies` in turn.
    pub fn new<S: Into<String>>(replies: impl IntoIterator<Item = S>) -> Self {
        let provider = Self::default();
        provider.lock().replies = replies.into_iter().map(Into::into).collect();
        provider
    }

    /// As a local model: `ollama`, not hosted.
    #[must_use]
    pub fn local(mut self) -> Self {
        self.name = ProviderName::Ollama;
        self.hosted = false;
        self
    }

    #[must_use]
    pub fn without_vision(mut self) -> Self {
        self.vision = false;
        self
    }

    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = usage;
        self
    }

    #[must_use]
    pub fn with_secrets(mut self, secrets: Secrets) -> Self {
        self.secrets = secrets;
        self
    }

    fn lock(&self) -> MutexGuard<'_, Recorded> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The prompts it was given, in order.
    pub fn prompts(&self) -> Vec<RenderedPrompt> {
        self.lock().prompts.clone()
    }

    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    /// Add replies to the end of the script.
    pub fn push_replies<S: Into<String>>(&self, replies: impl IntoIterator<Item = S>) {
        self.lock().replies.extend(replies.into_iter().map(Into::into));
    }

    fn next(&self, prompt: &RenderedPrompt) -> Result<String, AiError> {
        check_prompt(prompt, &self.secrets)?;
        if !prompt.images.is_empty() && !self.vision {
            return Err(AiError::not_configured("fake provider without vision got images"));
        }
        for image in &prompt.images {
            assert_metadata_free(image.data())?;
        }
        let mut state = self.lock();
        state.prompts.push(prompt.clone());
        // Python pops from an empty list (IndexError); the script ran out.
        state.replies.pop_front().ok_or_else(|| AiError::invalid_input("fake provider has no reply left"))
    }

    fn provenance(&self, prompt: &RenderedPrompt) -> Provenance {
        Provenance { provider: self.name, model: self.model.clone(), prompt: prompt.id.clone() }
    }
}

#[async_trait]
impl LlmProvider for FakeProvider {
    fn name(&self) -> ProviderName {
        self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn hosted(&self) -> bool {
        self.hosted
    }

    fn input_chars(&self) -> Option<i64> {
        self.input_chars
    }

    fn vision(&self) -> bool {
        self.vision
    }

    fn image_limits(&self) -> ImageLimits {
        self.image_limits
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn complete(
        &self,
        prompt: &RenderedPrompt,
        _max_tokens: Option<u32>,
    ) -> Result<Completion, AiError> {
        let text = self.next(prompt)?;
        Ok(Completion { text, provenance: self.provenance(prompt), usage: self.usage })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        _max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        let text = self.next(prompt)?;
        let data: Value = read_output(&text, schema).ok_or_else(|| {
            AiError::parse_error(format!("{}: output does not match {}", prompt.id, schema.name))
        })?;
        Ok(Structured { data, provenance: self.provenance(prompt), usage: self.usage })
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        Ok(texts.iter().map(|t| vec![t.chars().count() as f64]).collect())
    }

    async fn aclose(&self) {
        self.lock().closed = true;
    }
}

/// Providers that always hand out these two.
pub fn fixed_providers(
    hosted: Option<Arc<dyn LlmProvider>>,
    local: Option<Arc<dyn LlmProvider>>,
) -> Providers {
    Providers { hosted, local, ..Providers::default() }
}
