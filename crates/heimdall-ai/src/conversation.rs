//! A conversation with tools (AI-012, ADR-0048): one history the model adds to and Heimdall answers,
//! turn after turn, beside the single call of [`LlmProvider::structured`](crate::LlmProvider).
//!
//! **The history only grows.** Claude ties the reasoning in a turn to everything sent before it: the
//! system prompt, the tools and every earlier message. Change any of it and the API refuses the
//! conversation or drops the reasoning, and the prompt cache starts again from the change. So a
//! [`Conversation`] has no way to edit or remove, and it holds every message as the JSON text that is
//! sent, written once: a later version of Heimdall that would word a message differently still sends a
//! stored conversation as it was.
//!
//! What the caller does with it: [`Conversation::new`] from a prompt and its tools, then a turn
//! ([`take_turn`](crate::turn::take_turn)). While [`Conversation::pending_calls`] has calls, run them and
//! give every result back at once with [`Conversation::answer`]; to add something else to a conversation
//! that isn't waiting for results, [`Conversation::say`].
//!
//! It is stored with serde. An [`Opening`] and its [`Message`]s can be kept apart, so a runtime can add a
//! row per message, and [`Conversation::restore`] puts them together again. The JSON of a message is kept
//! as text inside strings, so a `jsonb` column, which reorders keys, can't change it.

use std::collections::BTreeSet;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use heimdall_imaging::{ImagePart, assert_metadata_free};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::ledger::{Estimate, estimate_tokens};
use crate::prompts::RenderedPrompt;
use crate::schema::{open_ended, transform_schema};
use crate::types::AiError;

/// How long the API keeps a cached prefix after the request that last used it ([`crate::claude::CACHE_TTL`]),
/// less a margin for the next request to arrive in.
const CACHE_WARM_SECONDS: i64 = 55 * 60;
/// What writing a token to the cache for an hour costs, in input tokens.
const CACHE_WRITE: i64 = 2;
const TOOL_NAME_MAX: usize = 128;

/// A tool the model may call. Its input is held to the schema by the API (`strict`), except for
/// keywords the API can't enforce, which reach the model as part of the description. A schema with fields
/// named by the caller, such as map tags, goes as it is and without `strict`, which would allow only an
/// empty object there. The caller still reads the input into its own type and answers with
/// [`ToolResult::error`] when it doesn't fit.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// Letters, digits, `_` and `-`, at most 128.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// The JSON schema of the input, an object.
    pub input_schema: Value,
}

/// A call the model made and waits for.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// Text or a picture in something said to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Image(ImagePart),
}

impl Part {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }
}

/// What a tool call came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub call_id: String,
    pub parts: Vec<Part>,
    /// The call failed; the parts say why, so the model can try something else.
    pub is_error: bool,
}

impl ToolResult {
    pub fn new(call_id: impl Into<String>, parts: Vec<Part>) -> Self {
        Self { call_id: call_id.into(), parts, is_error: false }
    }

    pub fn error(call_id: impl Into<String>, why: impl Into<String>) -> Self {
        Self { call_id: call_id.into(), parts: vec![Part::text(why)], is_error: true }
    }
}

/// One JSON object of a request, as the text that is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Block(String);

impl Block {
    pub(crate) fn from_value(value: &Map<String, Value>) -> Self {
        Self(Value::Object(value.clone()).to_string())
    }

    /// The text as sent.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn to_value(&self) -> Value {
        serde_json::from_str(&self.0).unwrap_or_default()
    }

    /// The block with a cache breakpoint on it. The marker is no part of what the model reads or of
    /// what its reasoning is tied to, so it may move.
    fn marked(&self) -> String {
        let marker = json!({"type": "ephemeral", "ttl": crate::claude::CACHE_TTL});
        format!("{{\"cache_control\":{marker},{}", &self.0[1..])
    }
}

impl From<Block> for String {
    fn from(block: Block) -> Self {
        block.0
    }
}

impl TryFrom<String> for Block {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        match serde_json::from_str::<Map<String, Value>>(&text) {
            // The marker is put in after the opening brace, which so has to come first.
            Ok(fields) if !fields.is_empty() => Ok(Self(text.trim().to_owned())),
            _ => Err("a block of a stored conversation is not a JSON object".to_owned()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// How a turn of the model came about, kept with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answered {
    /// The model that answered.
    pub model: String,
    /// When the request was sent, in Unix seconds: the prompt cache counts from here.
    pub at: i64,
    /// Everything the model read for this turn, cached or not.
    pub prompt_tokens: Option<i64>,
    /// The API stopped in the middle of the turn and carries on when it is sent back as it is.
    pub paused: bool,
}

/// One message of the history. It can be read and stored, not changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    role: Role,
    blocks: Vec<Block>,
    /// About what it adds to the prompt; for a turn of the model, what the API counted.
    tokens: i64,
    /// Of which pictures.
    image_tokens: i64,
    images: u32,
    answered: Option<Answered>,
}

impl Message {
    pub fn role(&self) -> Role {
        self.role
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Set on the model's turns.
    pub fn answered(&self) -> Option<&Answered> {
        self.answered.as_ref()
    }

    fn calls(&self) -> Vec<ToolCall> {
        if self.role == Role::User {
            return Vec::new();
        }
        self.blocks.iter().filter_map(|b| tool_call(&b.to_value())).collect()
    }

    fn result_ids(&self) -> Vec<String> {
        if self.role == Role::Assistant {
            return Vec::new();
        }
        let id = |b: &Block| {
            let block = b.to_value();
            (block["type"] == "tool_result").then(|| block["tool_use_id"].as_str().map(str::to_owned))?
        };
        self.blocks.iter().filter_map(id).collect()
    }
}

/// The call in a `tool_use` block.
pub(crate) fn tool_call(block: &Value) -> Option<ToolCall> {
    if block["type"] != "tool_use" {
        return None;
    }
    Some(ToolCall {
        id: block["id"].as_str()?.to_owned(),
        name: block["name"].as_str()?.to_owned(),
        input: block["input"].clone(),
    })
}

/// What a conversation starts from and keeps: the prompt it was opened with, its system text and its
/// tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    prompt: String,
    system: String,
    tools: Vec<Block>,
}

/// A conversation with tools. See the module's documentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Stored")]
pub struct Conversation {
    opening: Opening,
    messages: Vec<Message>,
}

#[derive(Deserialize)]
struct Stored {
    opening: Opening,
    messages: Vec<Message>,
}

impl TryFrom<Stored> for Conversation {
    type Error = AiError;

    fn try_from(stored: Stored) -> Result<Self, AiError> {
        Self::restore(stored.opening, stored.messages)
    }
}

impl Conversation {
    /// A conversation opened with a prompt: its system text, the tools, then its pictures and user text
    /// as the first message. The tools can't change later, so name every one the conversation may need.
    pub fn new(prompt: &RenderedPrompt, tools: &[Tool]) -> Result<Self, AiError> {
        let mut names = BTreeSet::new();
        let mut blocks = Vec::new();
        for tool in tools {
            let known = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            if tool.name.is_empty() || tool.name.len() > TOOL_NAME_MAX || !tool.name.chars().all(known) {
                return Err(AiError::invalid_input(format!(
                    "{}: {:?} can't name a tool",
                    prompt.id, tool.name
                )));
            }
            if !names.insert(&tool.name) {
                return Err(AiError::invalid_input(format!("{}: two tools named {}", prompt.id, tool.name)));
            }
            let schema = transform_schema(&tool.input_schema)
                .ok()
                .filter(|s| s["type"] == "object")
                .ok_or_else(|| {
                    AiError::invalid_input(format!("{}: {} has no usable input schema", prompt.id, tool.name))
                })?;
            blocks.push(object(if open_ended(&tool.input_schema) {
                json!({"name": tool.name, "description": tool.description, "input_schema": tool.input_schema})
            } else {
                json!({
                    "name": tool.name, "description": tool.description, "input_schema": schema, "strict": true,
                })
            }));
        }
        let opening = Opening { prompt: prompt.id.clone(), system: prompt.system.clone(), tools: blocks };
        let mut conversation = Self { opening, messages: Vec::new() };
        let mut parts: Vec<Part> = prompt.images.iter().cloned().map(Part::Image).collect();
        parts.push(Part::text(&prompt.user));
        conversation.say(&parts)?;
        Ok(conversation)
    }

    /// A stored conversation. It is checked for what the API would refuse: it opens with a user message,
    /// and each of the model's calls is answered in the message after it.
    pub fn restore(opening: Opening, messages: Vec<Message>) -> Result<Self, AiError> {
        let broken = |what: &str| {
            AiError::invalid_input(format!("{}: the stored conversation {what}", opening.prompt))
        };
        if messages.first().is_none_or(|m| m.role != Role::User) {
            return Err(broken("doesn't open with a message to the model"));
        }
        let mut calls = BTreeSet::new();
        for message in &messages {
            if message.blocks.is_empty() || (message.role == Role::Assistant) != message.answered.is_some() {
                return Err(broken("has a message that can't be read"));
            }
            let results = message.result_ids();
            if results.len() != calls.len() || !results.iter().all(|id| calls.contains(id)) {
                return Err(broken("has tool calls and results that don't match"));
            }
            calls = message.calls().into_iter().map(|c| c.id).collect();
        }
        Ok(Self { opening, messages })
    }

    /// Say something to the model. Refused while it waits for the results of its calls.
    pub fn say(&mut self, parts: &[Part]) -> Result<(), AiError> {
        if !self.pending_calls().is_empty() {
            return Err(self.misuse("the model waits for the results of its calls"));
        }
        self.add(Vec::new(), parts)
    }

    /// Give the model the results of its calls: one for each, all together. `note` is text or pictures
    /// from Heimdall or the operator after them. What a tool returned belongs in its result, where the
    /// model knows it as data, never in the note.
    pub fn answer(&mut self, results: &[ToolResult], note: &[Part]) -> Result<(), AiError> {
        let calls = self.pending_calls();
        if calls.is_empty() {
            return Err(self.misuse("the model has made no calls to answer"));
        }
        let mut ordered = Vec::new();
        for call in &calls {
            let mut found = results.iter().filter(|r| r.call_id == call.id);
            match (found.next(), found.next()) {
                (Some(result), None) => ordered.push(result),
                _ => return Err(self.misuse(&format!("{} ({}) needs one result", call.name, call.id))),
            }
        }
        if results.len() != calls.len() {
            return Err(self.misuse("a result is for a call the model didn't make"));
        }
        self.add(ordered, note)
    }

    /// The calls that wait for results, in the order the model made them.
    pub fn pending_calls(&self) -> Vec<ToolCall> {
        self.messages.last().map(Message::calls).unwrap_or_default()
    }

    /// True when the next step is the model's.
    pub fn awaits_model(&self) -> bool {
        self.messages.last().is_some_and(|m| m.answered.as_ref().is_none_or(|a| a.paused))
    }

    /// The id of the prompt it was opened with, e.g. `investigate.v1`.
    pub fn prompt_id(&self) -> &str {
        &self.opening.prompt
    }

    pub fn opening(&self) -> &Opening {
        &self.opening
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Pictures in the whole history. The API takes at most 600 in a request (100 for a model with a
    /// 200,000-token context), and 128 MB in all.
    pub fn images(&self) -> u32 {
        self.messages.iter().map(|m| m.images).sum()
    }

    pub(crate) fn system(&self) -> &str {
        &self.opening.system
    }

    pub(crate) fn tools(&self) -> &[Block] {
        &self.opening.tools
    }

    /// True when a model that took over from another wrote part of the history.
    pub(crate) fn fell_back(&self) -> bool {
        let mut blocks = self.messages.iter().filter(|m| m.role == Role::Assistant).flat_map(|m| &m.blocks);
        blocks.any(|b| b.to_value()["type"] == "fallback")
    }

    fn misuse(&self, why: &str) -> AiError {
        AiError::invalid_input(format!("{}: {why}", self.opening.prompt))
    }

    fn add(&mut self, results: Vec<&ToolResult>, parts: &[Part]) -> Result<(), AiError> {
        let mut written = Written::default();
        let mut blocks = Vec::new();
        for result in results {
            let mut block = json!({"type": "tool_result", "tool_use_id": result.call_id});
            let content = written.parts(&result.parts)?;
            if !content.is_empty() {
                block["content"] = Value::Array(content);
            }
            if result.is_error {
                block["is_error"] = json!(true);
            }
            blocks.push(object(block));
        }
        blocks.extend(written.parts(parts)?.into_iter().map(object));
        if blocks.is_empty() {
            return Err(self.misuse("there is nothing to say to the model"));
        }
        let (tokens, image_tokens) = estimate_tokens(written.chars, &written.sizes);
        self.messages.push(Message {
            role: Role::User,
            blocks,
            tokens,
            image_tokens,
            images: u32::try_from(written.sizes.len()).unwrap_or(u32::MAX),
            answered: None,
        });
        Ok(())
    }

    /// The model's turn, as it goes back to it.
    pub(crate) fn record(&mut self, blocks: Vec<Block>, answered: Answered, output_tokens: i64) {
        self.messages.push(Message {
            role: Role::Assistant,
            blocks,
            tokens: output_tokens,
            image_tokens: 0,
            images: 0,
            answered: Some(answered),
        });
    }

    /// The `tools` of a request.
    pub(crate) fn tools_json(&self) -> String {
        let tools: Vec<&str> = self.opening.tools.iter().map(Block::as_str).collect();
        format!("[{}]", tools.join(","))
    }

    /// The `messages` of a request, with cache breakpoints at the end of the last two messages to the
    /// model. The newer one caches everything up to here for the next turn; the older one is where the
    /// request before this one put its own, so what that wrote is found however much was added since
    /// (from a single breakpoint the API looks back 20 blocks).
    pub(crate) fn messages_json(&self) -> String {
        let users = self.messages.iter().enumerate().filter(|(_, m)| m.role == Role::User).map(|(i, _)| i);
        let marked: Vec<usize> = users.rev().take(2).collect();
        let mut out = String::from("[");
        for (i, message) in self.messages.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("{{\"role\":\"{}\",\"content\":[", message.role.as_str()));
            for (j, block) in message.blocks.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                if marked.contains(&i) && j + 1 == message.blocks.len() {
                    out.push_str(&block.marked());
                } else {
                    out.push_str(block.as_str());
                }
            }
            out.push_str("]}");
        }
        out.push(']');
        out
    }

    /// About what the next turn's prompt will be billed as, in tokens at the plain input price: what the
    /// last turn read counts as a cache read (`cache_read_per_mille`) while the cache still holds it, and
    /// everything newer, or everything when it has run out, as a cache write. Pictures are those that
    /// are new.
    pub(crate) fn estimate(&self, now: OffsetDateTime, cache_read_per_mille: i64) -> Estimate {
        let last = self.messages.iter().enumerate().rev().find_map(|(i, m)| {
            let answered = m.answered.as_ref()?;
            Some((i, answered.at, answered.prompt_tokens?))
        });
        let (from, known, warm) = match last {
            Some((i, at, prompt_tokens)) => {
                (i, prompt_tokens, now.unix_timestamp() - at < CACHE_WARM_SECONDS)
            }
            None => {
                let chars = |s: &str| s.chars().count() as i64;
                let opening =
                    chars(self.system()) + self.tools().iter().map(|t| chars(t.as_str())).sum::<i64>();
                (0, estimate_tokens(opening, &[]).0, false)
            }
        };
        let new = &self.messages[from..];
        let tokens: i64 = new.iter().map(|m| m.tokens).sum();
        let known = if warm { (known * cache_read_per_mille + 999) / 1000 } else { CACHE_WRITE * known };
        Estimate {
            input_tokens: known + CACHE_WRITE * tokens,
            image_tokens: CACHE_WRITE * new.iter().map(|m| m.image_tokens).sum::<i64>(),
            images: new.iter().map(|m| m.images).sum(),
        }
    }
}

/// A block from a `json!` object.
fn object(value: Value) -> Block {
    match value {
        Value::Object(map) => Block::from_value(&map),
        other => Block(other.to_string()),
    }
}

/// What has been written into a message so far, for its estimate.
#[derive(Default)]
struct Written {
    chars: i64,
    sizes: Vec<(u32, u32)>,
}

impl Written {
    fn text(&mut self, text: &str) -> Value {
        self.chars += text.chars().count() as i64;
        json!({"type": "text", "text": text})
    }

    /// The parts as content blocks, each picture under its label (AI-008). The API takes no text without
    /// anything to read in it, so blank ones are left out.
    fn parts(&mut self, parts: &[Part]) -> Result<Vec<Value>, AiError> {
        let mut blocks = Vec::new();
        for part in parts {
            match part {
                Part::Text(text) if text.trim().is_empty() => {}
                Part::Text(text) => blocks.push(self.text(text)),
                Part::Image(image) => {
                    assert_metadata_free(image.data())?;
                    blocks.push(self.text(&format!("Image: {}", image.label())));
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": image.media_type().as_str(),
                            "data": B64.encode(image.data()),
                        },
                    }));
                    self.sizes.push((image.width(), image.height()));
                }
            }
        }
        Ok(blocks)
    }
}
