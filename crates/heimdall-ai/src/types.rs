//! What every provider returns: the output plus its provenance (AI-002), and the errors of the AI
//! layer. Ported from `heimdall/ai/types.py`.

use std::fmt;
use std::time::Duration;

use heimdall_core::errors::{AdapterError, ErrorClass};
use serde_json::Value;

use crate::plans::PlanId;

/// Which provider answered: the Claude API, the local model or one of the providers of
/// [`crate::plans`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderName {
    Anthropic,
    Ollama,
    Plan(PlanId),
}

impl ProviderName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Ollama => "ollama",
            Self::Plan(id) => id.as_str(),
        }
    }
}

impl fmt::Display for ProviderName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stored with every AI output so the UI can say which model and prompt produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub provider: ProviderName,
    /// The model that actually answered (after any server-side fallback).
    pub model: String,
    /// Prompt id with version, e.g. `extract_entities.v1`.
    pub prompt: String,
}

impl Provenance {
    /// `{"provider", "model", "prompt"}`, as `Provenance.as_dict()` gives it.
    pub fn as_pairs(&self) -> [(&'static str, String); 3] {
        [
            ("provider", self.provider.as_str().to_owned()),
            ("model", self.model.clone()),
            ("prompt", self.prompt.clone()),
        ]
    }
}

/// The tokens a provider counted for one call; `None` where it gave no number. Input is in tokens at
/// the plain input rate: tokens written to or read from Claude's prompt cache count at what they bill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// What the provider says it charged, in millionths of a US dollar. It goes before the price table.
    pub cost_micros: Option<i64>,
}

/// A plain text answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub provenance: Provenance,
    pub usage: Usage,
}

/// A structured answer: the JSON the provider checked against the schema it was given.
#[derive(Debug, Clone, PartialEq)]
pub struct Structured<T = Value> {
    pub data: T,
    /// Summaries of the model's reasoning, in order, where they were asked for and it gave any.
    pub thinking: Vec<String>,
    pub provenance: Provenance,
    pub usage: Usage,
}

/// The class of an AI error: one of the adapter error classes, or one of the three the AI layer
/// adds. Each of the three is its own class in Python (`type(exc).__name__` is the stored name) and
/// none is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiErrorClass {
    Adapter(ErrorClass),
    /// The model declined the request (Claude's `refusal` stop reason).
    ModelRefused,
    /// The case's policy forbids this AI call.
    AiDisabled,
    /// A spend cap (AI-011) would be crossed; the provider was not called.
    SpendCapReached,
}

impl AiErrorClass {
    /// The stored class name, e.g. `"SpendCapReached"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adapter(class) => class.as_str(),
            Self::ModelRefused => "ModelRefused",
            Self::AiDisabled => "AiDisabled",
            Self::SpendCapReached => "SpendCapReached",
        }
    }

    pub const fn retryable(self) -> bool {
        match self {
            Self::Adapter(class) => class.retryable(),
            Self::ModelRefused | Self::AiDisabled | Self::SpendCapReached => false,
        }
    }
}

/// An error of the AI layer. `message` is shown to the operator, so it never holds a secret.
/// `usage` is what the model's answer cost when the error came after it answered (a refusal, a cut
/// off or unreadable reply), so the spend ledger counts it (`with_usage` in Python).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct AiError {
    pub class: AiErrorClass,
    pub message: String,
    /// Only for `RateLimited`: how long the source asked us to wait.
    pub retry_after: Option<Duration>,
    pub usage: Option<Usage>,
}

impl AiError {
    pub fn new(class: AiErrorClass, message: impl Into<String>) -> Self {
        Self { class, message: message.into(), retry_after: None, usage: None }
    }

    pub fn adapter(class: ErrorClass, message: impl Into<String>) -> Self {
        Self::new(AiErrorClass::Adapter(class), message)
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::adapter(ErrorClass::InvalidInput, message)
    }

    pub fn not_configured(message: impl Into<String>) -> Self {
        Self::adapter(ErrorClass::NotConfigured, message)
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::adapter(ErrorClass::ParseError, message)
    }

    pub fn source_unavailable(message: impl Into<String>) -> Self {
        Self::adapter(ErrorClass::SourceUnavailable, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::adapter(ErrorClass::Timeout, message)
    }

    pub fn model_refused(message: impl Into<String>) -> Self {
        Self::new(AiErrorClass::ModelRefused, message)
    }

    pub fn ai_disabled(message: impl Into<String>) -> Self {
        Self::new(AiErrorClass::AiDisabled, message)
    }

    pub fn spend_cap_reached(message: impl Into<String>) -> Self {
        Self::new(AiErrorClass::SpendCapReached, message)
    }

    /// Mark an error raised after the model answered with what the answer cost.
    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }

    /// The stored class name, e.g. `"ModelRefused"`.
    pub fn error_class(&self) -> &'static str {
        self.class.as_str()
    }

    pub fn retryable(&self) -> bool {
        self.class.retryable()
    }

    /// The adapter error an `ai` adapter sees through its run context. The three AI classes have no
    /// adapter class of their own in `heimdall-core`, so they become `Blocked` (also never
    /// retried) with the same message; the job layer should store [`AiError::error_class`] where it
    /// still holds the `AiError`.
    pub fn into_adapter_error(self) -> AdapterError {
        let class = match self.class {
            AiErrorClass::Adapter(class) => class,
            AiErrorClass::ModelRefused | AiErrorClass::AiDisabled | AiErrorClass::SpendCapReached => {
                ErrorClass::Blocked
            }
        };
        AdapterError { class, message: self.message, retry_after: self.retry_after }
    }
}

impl From<AdapterError> for AiError {
    fn from(e: AdapterError) -> Self {
        Self {
            class: AiErrorClass::Adapter(e.class),
            message: e.message,
            retry_after: e.retry_after,
            usage: None,
        }
    }
}
