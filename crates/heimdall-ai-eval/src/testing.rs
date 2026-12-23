//! A scripted provider for the eval's tests and the command's: each call takes the next step of a
//! script, an answer or an error, and every prompt is recorded (the parity generator's
//! `ScriptedProvider`).

use std::collections::VecDeque;
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::{
    AiError, Completion, LlmProvider, OutputSchema, Provenance, ProviderName, Structured, Usage,
};
use heimdall_core::errors::ErrorClass;
use serde_json::Value;

/// One call's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The model's text, read against the output schema.
    Reply(String),
    /// The error the call raises: a class name (`RateLimited`, `ModelRefused`, ...) and message.
    Error(String, String),
}

impl Step {
    /// A step as the fixtures write it: a string is an answer, `[class, message]` an error.
    pub fn from_json(value: &Value) -> Option<Step> {
        match value {
            Value::String(s) => Some(Step::Reply(s.clone())),
            Value::Array(pair) => {
                Some(Step::Error(pair.first()?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned()))
            }
            _ => None,
        }
    }
}

/// The error of a class named as Python names it.
pub fn error_named(class: &str, message: &str) -> AiError {
    match class {
        "ModelRefused" => AiError::model_refused(message),
        "AiDisabled" => AiError::ai_disabled(message),
        "SpendCapReached" => AiError::spend_cap_reached(message),
        other => AiError::adapter(ErrorClass::from_str(other).unwrap_or(ErrorClass::InvalidInput), message),
    }
}

#[derive(Debug)]
pub struct ScriptedProvider {
    pub name: ProviderName,
    pub model: String,
    pub hosted: bool,
    state: Mutex<(VecDeque<Step>, Vec<RenderedPrompt>)>,
}

impl ScriptedProvider {
    /// A hosted `anthropic` provider answering as `fake-model`.
    pub fn new(script: impl IntoIterator<Item = Step>) -> Self {
        Self {
            name: ProviderName::Anthropic,
            model: "fake-model".to_owned(),
            hosted: true,
            state: Mutex::new((script.into_iter().collect(), Vec::new())),
        }
    }

    /// As a local model: `ollama`, not hosted.
    #[must_use]
    pub fn local(mut self) -> Self {
        self.name = ProviderName::Ollama;
        self.hosted = false;
        self
    }

    fn lock(&self) -> MutexGuard<'_, (VecDeque<Step>, Vec<RenderedPrompt>)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The prompts it was given, in order.
    pub fn prompts(&self) -> Vec<RenderedPrompt> {
        self.lock().1.clone()
    }

    fn next(&self, prompt: &RenderedPrompt) -> Result<String, AiError> {
        let mut state = self.lock();
        state.1.push(prompt.clone());
        match state.0.pop_front() {
            Some(Step::Reply(text)) => Ok(text),
            Some(Step::Error(class, message)) => Err(error_named(&class, &message)),
            None => Err(AiError::invalid_input("scripted provider has no step left")),
        }
    }

    fn provenance(&self, prompt: &RenderedPrompt) -> Provenance {
        Provenance { provider: self.name, model: self.model.clone(), prompt: prompt.id.clone() }
    }
}

#[async_trait]
impl LlmProvider for ScriptedProvider {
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
        None
    }

    fn vision(&self) -> bool {
        true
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
        Ok(Completion { text, provenance: self.provenance(prompt), usage: Usage::default() })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        _max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        let text = self.next(prompt)?;
        let data =
            serde_json::from_str::<Value>(&text).ok().filter(|v| (schema.accepts)(v)).ok_or_else(|| {
                AiError::parse_error(format!("{}: output does not match {}", prompt.id, schema.name))
            })?;
        Ok(Structured {
            data,
            thinking: Vec::new(),
            provenance: self.provenance(prompt),
            usage: Usage::default(),
        })
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        Ok(texts.iter().map(|_| Vec::new()).collect())
    }
}
