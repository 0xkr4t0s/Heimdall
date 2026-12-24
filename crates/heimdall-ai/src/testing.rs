//! A scripted provider for tests: no network, records what it was asked. Ported from
//! `heimdall/ai/testing.py`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use heimdall_core::sound::Hearing;
use heimdall_imaging::{ImageLimits, assert_metadata_free};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::conversation::{Conversation, Role};
use crate::guard::{Secrets, check_conversation, check_prompt};
use crate::policy::Providers;
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema, read_output};
use crate::reply::{Finished, Reply, Turn, TurnEvent, TurnOptions, finish};
use crate::types::{AiError, Completion, Provenance, ProviderName, Structured, Usage};

#[derive(Debug, Default)]
struct Recorded {
    replies: VecDeque<String>,
    prompts: Vec<RenderedPrompt>,
    turns: VecDeque<ScriptedTurn>,
    conversations: Vec<Conversation>,
    closed: bool,
}

/// One turn of a scripted conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptedTurn(Result<Script, AiError>);

#[derive(Debug, Clone, PartialEq)]
struct Script {
    thinking: String,
    text: String,
    calls: Vec<(String, Value)>,
    stop: String,
}

impl ScriptedTurn {
    fn new(stop: &str) -> Self {
        Self(Ok(Script {
            thinking: String::new(),
            text: String::new(),
            calls: Vec::new(),
            stop: stop.to_owned(),
        }))
    }

    /// The model says this and is done.
    pub fn says(text: impl Into<String>) -> Self {
        Self::new("end_turn").saying(text)
    }

    /// The model calls these tools, by name and input. The ids are the provider's.
    pub fn calls<S: Into<String>>(calls: impl IntoIterator<Item = (S, Value)>) -> Self {
        let mut turn = Self::new("tool_use");
        if let Ok(script) = &mut turn.0 {
            script.calls = calls.into_iter().map(|(name, input)| (name.into(), input)).collect();
        }
        turn
    }

    /// The turn ends for another reason, by the API's name for it: `refusal`, `max_tokens`,
    /// `model_context_window_exceeded`, `schema_enforcement_failed`, `pause_turn`.
    pub fn stops(reason: &str) -> Self {
        Self::new(reason)
    }

    /// The provider fails.
    pub fn fails(error: AiError) -> Self {
        Self(Err(error))
    }

    /// With a summary of its reasoning.
    #[must_use]
    pub fn thinking(mut self, summary: impl Into<String>) -> Self {
        if let Ok(script) = &mut self.0 {
            script.thinking = summary.into();
        }
        self
    }

    /// With text, before any calls.
    #[must_use]
    pub fn saying(mut self, text: impl Into<String>) -> Self {
        if let Ok(script) = &mut self.0 {
            script.text = text.into();
        }
        self
    }
}

/// What the scripted model signs its reasoning with: a digest of everything sent before message `upto`.
/// The Claude API ties reasoning to the same things.
fn signature(conversation: &Conversation, upto: usize) -> String {
    let mut hash = Sha256::new();
    let mut add = |text: &str| {
        hash.update(text.len().to_le_bytes());
        hash.update(text);
    };
    add(conversation.system());
    conversation.tools().iter().for_each(|t| add(t.as_str()));
    for message in &conversation.messages()[..upto] {
        add(if message.role() == Role::User { "user" } else { "assistant" });
        message.blocks().iter().for_each(|b| add(b.as_str()));
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("{SIGNED}{digest}")
}

const SIGNED: &str = "scripted:";

/// Replies from a script, one per call, and the prompts it was given.
#[derive(Debug)]
pub struct FakeProvider {
    pub name: ProviderName,
    pub model: String,
    pub hosted: bool,
    pub input_chars: Option<i64>,
    pub vision: bool,
    pub image_limits: ImageLimits,
    pub hearing: Option<Hearing>,
    pub secrets: Secrets,
    /// What every reply reports; the default reports nothing, like a provider that gives no counts.
    pub usage: Usage,
    /// The reasoning a structured answer comes with when it is asked for.
    pub thinking: Vec<String>,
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
            hearing: None,
            secrets: Secrets::new(),
            usage: Usage::default(),
            thinking: Vec::new(),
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

    /// A hosted provider that plays these turns in conversations. Like the Claude API it refuses a
    /// conversation whose earlier part isn't what a turn of its own was given, also one that a
    /// provider before it held: a runtime that stores and resumes conversations is tested against that.
    pub fn conversing(turns: impl IntoIterator<Item = ScriptedTurn>) -> Self {
        let provider = Self::default();
        provider.push_turns(turns);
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

    /// Add turns to the end of the script.
    pub fn push_turns(&self, turns: impl IntoIterator<Item = ScriptedTurn>) {
        self.lock().turns.extend(turns);
    }

    /// The conversations it was given, in order, each as it was before the turn.
    pub fn conversations(&self) -> Vec<Conversation> {
        self.lock().conversations.clone()
    }

    fn check_history(&self, conversation: &Conversation) -> Result<(), AiError> {
        for (i, message) in conversation.messages().iter().enumerate() {
            for block in message.blocks().iter().filter(|_| message.role() == Role::Assistant) {
                let block = block.to_value();
                let signed = block["signature"].as_str().filter(|s| s.starts_with(SIGNED));
                if signed.is_some_and(|s| s != signature(conversation, i)) {
                    return Err(AiError::invalid_input(format!(
                        "{}: what came before message {i} was changed after the model answered it",
                        conversation.prompt_id()
                    )));
                }
            }
        }
        Ok(())
    }

    fn next(&self, prompt: &RenderedPrompt) -> Result<String, AiError> {
        check_prompt(prompt, &self.secrets)?;
        if !prompt.images.is_empty() && !self.vision {
            return Err(AiError::not_configured("fake provider without vision got images"));
        }
        if self.hearing.is_none() {
            prompt.assert_silent(&self.model)?;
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

    fn hearing(&self) -> Option<Hearing> {
        self.hearing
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
        let thinking = if schema.thinking { self.thinking.clone() } else { Vec::new() };
        Ok(Structured { data, thinking, provenance: self.provenance(prompt), usage: self.usage })
    }

    /// Hosted ones do, as in production.
    fn converses(&self) -> bool {
        self.hosted
    }

    async fn converse(
        &self,
        conversation: &mut Conversation,
        options: TurnOptions<'_>,
    ) -> Result<Turn, AiError> {
        let id = conversation.prompt_id().to_owned();
        if !self.converses() {
            return Err(AiError::not_configured(format!("{id}: a local model can't hold a conversation")));
        }
        if !conversation.awaits_model() {
            return Err(AiError::invalid_input(format!("{id}: there is nothing for the model to answer")));
        }
        check_conversation(conversation, &self.secrets)?;
        self.check_history(conversation)?;
        if conversation.images() > 0 && !self.vision {
            return Err(AiError::not_configured("fake provider without vision got images"));
        }
        let turn = {
            let mut state = self.lock();
            state.conversations.push(conversation.clone());
            state.turns.pop_front().ok_or_else(|| AiError::invalid_input("fake provider has no turn left"))?
        };
        let script = turn.0?;
        let at = conversation.messages().len();
        let mut blocks = vec![
            json!({"type": "thinking", "thinking": script.thinking, "signature": signature(conversation, at)}),
        ];
        if !script.thinking.is_empty() {
            options.tell(TurnEvent::Thinking(&script.thinking));
        }
        if !script.text.is_empty() {
            options.tell(TurnEvent::Text(&script.text));
            blocks.push(json!({"type": "text", "text": script.text}));
        }
        for (i, (name, input)) in script.calls.iter().enumerate() {
            options.tell(TurnEvent::Call(name));
            blocks.push(
                json!({"type": "tool_use", "id": format!("toolu_{at}_{i}"), "name": name, "input": input}),
            );
        }
        let reply = Reply {
            message: json!({"stop_reason": script.stop}),
            blocks: blocks.iter().map(Value::to_string).collect(),
        };
        let finished = Finished {
            provenance: Provenance { provider: self.name, model: self.model.clone(), prompt: id },
            usage: self.usage,
            prompt_tokens: self.usage.input_tokens,
            at: time::OffsetDateTime::now_utc().unix_timestamp(),
        };
        finish(conversation, reply, finished)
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
