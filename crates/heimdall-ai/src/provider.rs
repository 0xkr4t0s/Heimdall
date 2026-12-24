//! The provider interface every AI task uses (ADR-0010), ported from `heimdall/ai/providers/base.py`.

use async_trait::async_trait;
use heimdall_core::sound::Hearing;
use heimdall_imaging::ImageLimits;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::conversation::Conversation;
use crate::prompts::RenderedPrompt;
use crate::reply::{Turn, TurnOptions};
use crate::types::{AiError, Completion, ProviderName, Structured};

/// The output a structured call asks for: the JSON schema sent to the model (pydantic's
/// `model_json_schema()` form), the name messages use for it, and the check the output must pass,
/// which stands in for pydantic's `model_validate_json` (an output that fails it is
/// `ParseError("<prompt>: output does not match <name>")`).
pub struct OutputSchema<'a> {
    pub name: &'a str,
    pub json_schema: &'a Value,
    pub accepts: &'a (dyn Fn(&Value) -> bool + Send + Sync),
    /// Ask for a summary of the model's reasoning beside the answer ([`Structured::thinking`]). A
    /// provider that has none to give answers without.
    pub thinking: bool,
}

impl std::fmt::Debug for OutputSchema<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputSchema").field("name", &self.name).finish_non_exhaustive()
    }
}

/// An LLM behind one interface: the Claude API or Ollama.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn name(&self) -> ProviderName;

    fn model(&self) -> &str;

    /// True when prompts leave the operator's hardware.
    fn hosted(&self) -> bool;

    /// Roughly how many characters of prompt the model takes, or `None` when that is far beyond
    /// anything a task sends (the hosted model).
    fn input_chars(&self) -> Option<i64>;

    /// True when the provider takes images in prompts (AI-008).
    fn vision(&self) -> bool;

    /// The largest picture the model takes as it is; pictures are fitted to it before they are sent.
    fn image_limits(&self) -> ImageLimits {
        ImageLimits::default()
    }

    /// How much sound the model takes in a prompt (AI-018); `None` when it can't hear, or when this way of
    /// reaching it doesn't carry sound.
    fn hearing(&self) -> Option<Hearing> {
        None
    }

    /// The provider itself, to reach what only its own type has (tests, `heimdall ai-check`).
    fn as_any(&self) -> &dyn std::any::Any;

    async fn complete(&self, prompt: &RenderedPrompt, max_tokens: Option<u32>)
    -> Result<Completion, AiError>;

    /// Output constrained to `schema`'s JSON schema and checked with `schema.accepts`.
    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max_tokens: Option<u32>,
    ) -> Result<Structured, AiError>;

    /// True when the provider can hold a conversation with tools ([`converse`](Self::converse)).
    fn converses(&self) -> bool {
        false
    }

    /// The model's next turn in a conversation (AI-012), added to it unless the turn didn't finish. The
    /// caller goes through [`take_turn`](crate::turn::take_turn), which keeps the spend caps and the
    /// ledger. An error leaves the conversation as it was.
    async fn converse(
        &self,
        conversation: &mut Conversation,
        _options: TurnOptions<'_>,
    ) -> Result<Turn, AiError> {
        Err(AiError::not_configured(format!(
            "{}: the case's model ({}) can't hold a conversation with tools",
            conversation.prompt_id(),
            self.model()
        )))
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError>;

    /// Release the provider's connections. Nothing else is done with it afterwards.
    async fn aclose(&self) {}
}

impl std::fmt::Debug for dyn LlmProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmProvider").field("name", &self.name()).field("model", &self.model()).finish()
    }
}

/// `provider.structured(prompt, T)`: the call, with `T`'s schema, read into `T`. Output that doesn't
/// read as `T` is the `ParseError` the providers raise for output that fails the check.
pub async fn structured<T: DeserializeOwned>(
    provider: &dyn LlmProvider,
    prompt: &RenderedPrompt,
    name: &str,
    json_schema: &Value,
    max_tokens: Option<u32>,
) -> Result<Structured<T>, AiError> {
    let accepts = |v: &Value| serde_json::from_value::<T>(v.clone()).is_ok();
    let schema = OutputSchema { name, json_schema, accepts: &accepts, thinking: false };
    let out = provider.structured(prompt, &schema, max_tokens).await?;
    let data = serde_json::from_value::<T>(out.data)
        .map_err(|_| AiError::parse_error(format!("{}: output does not match {name}", prompt.id)))?;
    Ok(Structured { data, thinking: out.thinking, provenance: out.provenance, usage: out.usage })
}

/// The JSON text of a structured answer, checked as pydantic's `model_validate_json` would be:
/// it must parse and pass `schema.accepts`.
pub(crate) fn read_output(text: &str, schema: &OutputSchema<'_>) -> Option<Value> {
    let value: Value = serde_json::from_str(text).ok()?;
    (schema.accepts)(&value).then_some(value)
}
