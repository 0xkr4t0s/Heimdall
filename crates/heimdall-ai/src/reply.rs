//! The model's side of a conversation: a streamed reply put together from its events, and what each way
//! a turn can end means for the history.
//!
//! A block goes back to the API exactly as it came, reasoning and its signature included, so blocks are
//! kept as JSON text with their fields in the order they arrived rather than as parsed values.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::claude::{SCHEMA_ENFORCEMENT_FAILED, check_stop, stop_reason};
use crate::conversation::{Answered, Block, Conversation, ToolCall, tool_call};
use crate::types::{AiError, Provenance, Usage};

/// What a caller may show while a turn runs. Nothing here is final: the turn is what
/// [`Turn`] says when it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEvent<'a> {
    /// A piece of the summary of the model's reasoning.
    Thinking(&'a str),
    /// A piece of its text.
    Text(&'a str),
    /// It started to write a call of this tool.
    Call(&'a str),
    /// The answer broke off and is asked for again: forget what came before.
    Restarted,
}

pub type OnEvent<'a> = &'a (dyn Fn(TurnEvent<'_>) + Send + Sync);

/// How one turn is asked for.
#[derive(Clone, Copy, Default)]
pub struct TurnOptions<'a> {
    /// The most the model may write, reasoning included.
    pub max_tokens: Option<u32>,
    pub on_event: Option<OnEvent<'a>>,
}

impl TurnOptions<'_> {
    pub(crate) fn tell(&self, event: TurnEvent<'_>) {
        if let Some(on_event) = self.on_event {
            on_event(event);
        }
    }
}

impl fmt::Debug for TurnOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnOptions").field("max_tokens", &self.max_tokens).finish_non_exhaustive()
    }
}

/// Why a turn didn't finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfinished {
    /// It reached `max_tokens`. The same turn can be asked for again with more room.
    CutOff,
    /// The conversation no longer fits the model's context window.
    ContextFull,
    /// The model, or a classifier in front of it, declined.
    Refused,
    /// A tool's input never came to match its schema, twice.
    SchemaFailed,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The model waits for the results of these calls ([`Conversation::answer`]).
    Calls(Vec<ToolCall>),
    /// It has said what it had to say. A turn without any text leaves the conversation as it was; to go
    /// on from one, say something first, because the same request would come to the same end.
    Done,
    /// The API stopped it part way; the next turn carries on.
    Paused,
    /// The answer was thrown away and the conversation is as it was before. It was still paid for.
    Unfinished { why: Unfinished, error: AiError },
}

/// One turn of the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub outcome: Outcome,
    /// Its text, empty for an unfinished turn.
    pub text: String,
    /// Summaries of its reasoning and its notes between calls, in order, where it gave any.
    pub thinking: Vec<String>,
    pub provenance: Provenance,
    /// Everything the turn cost, answers that were thrown away included.
    pub usage: Usage,
    /// The size of the prompt it answered, cached or not: how full the context window is.
    pub prompt_tokens: Option<i64>,
}

/// A whole reply: the message without its content, and the content blocks as text.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reply {
    pub message: Value,
    pub blocks: Vec<String>,
}

/// The parts of a finished turn that don't come from its blocks.
pub(crate) struct Finished {
    pub provenance: Provenance,
    pub usage: Usage,
    pub prompt_tokens: Option<i64>,
    /// When the request was sent, in Unix seconds.
    pub at: i64,
}

fn unreadable(usage: Usage) -> AiError {
    AiError::parse_error("Claude API returned a turn that can't be read").with_usage(usage)
}

/// Read a reply and add it to the conversation, if it ended in a way that belongs there.
pub(crate) fn finish(
    conversation: &mut Conversation,
    reply: Reply,
    finished: Finished,
) -> Result<Turn, AiError> {
    let Finished { provenance, usage, prompt_tokens, at } = finished;
    let turn = |outcome, text, thinking| Turn {
        outcome,
        text,
        thinking,
        provenance: provenance.clone(),
        usage,
        prompt_tokens,
    };
    let reason = stop_reason(&reply.message);
    if let Err(error) = check_stop(&reply.message, usage) {
        let why = match reason {
            Some("refusal") => Unfinished::Refused,
            Some("model_context_window_exceeded") => Unfinished::ContextFull,
            Some(SCHEMA_ENFORCEMENT_FAILED) => Unfinished::SchemaFailed,
            _ => Unfinished::CutOff,
        };
        return Ok(turn(Outcome::Unfinished { why, error }, String::new(), Vec::new()));
    }

    let mut blocks = Vec::new();
    for text in reply.blocks {
        let value: Value = serde_json::from_str(&text).map_err(|_| unreadable(usage))?;
        blocks.push((text, value));
    }
    let (mut kept, mut text, mut thinking, mut calls) = (Vec::new(), String::new(), Vec::new(), Vec::new());
    let mut says_something = false;
    for (raw, value) in sent_back(blocks) {
        says_something |=
            !matches!(value["type"].as_str(), Some("thinking" | "redacted_thinking" | "fallback"));
        match value["type"].as_str() {
            Some("text") => text.push_str(value["text"].as_str().unwrap_or("")),
            Some("thinking") => thinking
                .extend(value["thinking"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned)),
            Some("tool_use") => {
                let call = tool_call(&value).filter(|c| c.input.is_object());
                calls.push(call.ok_or_else(|| unreadable(usage))?);
            }
            _ => {}
        }
        kept.push(Block::try_from(raw).map_err(|_| unreadable(usage))?);
    }
    let outcome = match reason {
        Some("tool_use") if !calls.is_empty() => Outcome::Calls(calls),
        Some("end_turn" | "stop_sequence") if calls.is_empty() => Outcome::Done,
        Some("pause_turn") if calls.is_empty() => Outcome::Paused,
        // A reason that is new, or calls where the reason says there are none: nothing here is safe to
        // run or to send back.
        _ => {
            return Err(AiError::parse_error("the model's turn ended in a way Heimdall doesn't know")
                .with_usage(usage));
        }
    };
    // A turn that only reasoned says nothing, and the API takes no such message before another one.
    if says_something || outcome == Outcome::Paused {
        let answered = Answered {
            model: provenance.model.clone(),
            at,
            prompt_tokens,
            paused: outcome == Outcome::Paused,
        };
        // Its own size, without the answers that were thrown away before it.
        let written = reply.message["usage"]["output_tokens"].as_i64().or(usage.output_tokens);
        conversation.record(kept, answered, written.unwrap_or(0));
    }
    Ok(turn(outcome, text, thinking))
}

/// The blocks that go back to the API. After a server-side fallback the first model's reasoning and calls
/// stay behind (the model that took over never saw them), while the `fallback` block keeps its place: the
/// API reads from it which reasoning belongs to which model. Text with nothing in it is refused.
fn sent_back(blocks: Vec<(String, Value)>) -> Vec<(String, Value)> {
    let boundary = blocks.iter().rposition(|(_, b)| b["type"] == "fallback").unwrap_or(0);
    let keep = |i: usize, block: &Value| match block["type"].as_str() {
        Some("text") => block["text"].as_str().is_some_and(|t| !t.trim().is_empty()),
        Some("thinking" | "redacted_thinking" | "tool_use" | "connector_text") => i >= boundary,
        _ => true,
    };
    blocks.into_iter().enumerate().filter(|(i, (_, b))| keep(*i, b)).map(|(_, b)| b).collect()
}

/// Server-sent events, cut out of the bytes as they arrive.
#[derive(Debug, Default)]
pub(crate) struct Events {
    line: Vec<u8>,
    data: String,
}

impl Events {
    /// The `data` of each event that `bytes` completes.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                break;
            }
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(std::mem::take(&mut self.data));
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            }
        }
        events
    }
}

/// Why a stream can't be read on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamFault {
    /// An `error` event, with the API's name for the error.
    Api(String),
    Unreadable,
}

#[derive(Deserialize)]
struct Event<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    index: Option<usize>,
    message: Option<Value>,
    #[serde(borrow)]
    content_block: Option<Fields<'a>>,
    #[serde(borrow)]
    delta: Option<Fields<'a>>,
    usage: Option<Value>,
    error: Option<Value>,
}

/// An object's fields in the order they were written, each as written.
struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder;
        impl<'de> Visitor<'de> for InOrder {
            type Value = Vec<(String, &'de RawValue)>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(fields)
            }
        }
        deserializer.deserialize_map(InOrder).map(Fields)
    }
}

impl Fields<'_> {
    fn text(&self, name: &str) -> Option<String> {
        let (_, raw) = self.0.iter().find(|(k, _)| k == name)?;
        serde_json::from_str(raw.get()).ok()
    }
}

/// A block whose deltas are still coming in.
#[derive(Debug, Default)]
struct Open {
    /// Name and JSON text, in order.
    fields: Vec<(String, String)>,
    /// Text fields that grow, by name.
    texts: BTreeMap<String, String>,
    /// The JSON text of a tool's input.
    input: String,
    citations: Vec<String>,
}

impl Open {
    fn new(start: &Fields<'_>) -> Self {
        let fields = start.0.iter().map(|(k, v)| (k.clone(), v.get().to_owned())).collect();
        Self { fields, ..Self::default() }
    }

    fn set(&mut self, name: &str, json: String) {
        match self.fields.iter_mut().find(|(k, _)| k == name) {
            Some((_, value)) => *value = json,
            None => self.fields.push((name.to_owned(), json)),
        }
    }

    fn grow(&mut self, name: &str, more: &str) {
        let start = || {
            let json = self.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
            json.and_then(|j| serde_json::from_str::<String>(j).ok()).unwrap_or_default()
        };
        if !self.texts.contains_key(name) {
            let text = start();
            self.texts.insert(name.to_owned(), text);
        }
        if let Some(text) = self.texts.get_mut(name) {
            text.push_str(more);
        }
    }

    /// The whole block as JSON text.
    fn close(mut self) -> String {
        for (name, text) in std::mem::take(&mut self.texts) {
            self.set(&name, Value::String(text).to_string());
        }
        if !self.input.trim().is_empty() {
            let input = std::mem::take(&mut self.input);
            self.set("input", input);
        }
        if !self.citations.is_empty() {
            let citations = format!("[{}]", self.citations.join(","));
            self.set("citations", citations);
        }
        let fields: Vec<String> =
            self.fields.into_iter().map(|(k, v)| format!("{}:{v}", Value::String(k))).collect();
        format!("{{{}}}", fields.join(","))
    }
}

/// A reply while it streams in.
#[derive(Debug, Default)]
pub(crate) struct Streamed {
    message: Option<Map<String, Value>>,
    blocks: Vec<String>,
    open: Option<Open>,
    /// Characters of output so far, to price an answer that breaks off.
    pub chars: i64,
    pub complete: bool,
}

impl Streamed {
    /// Take in one event.
    pub fn event(&mut self, data: &str, options: &TurnOptions<'_>) -> Result<(), StreamFault> {
        let event: Event<'_> = serde_json::from_str(data).map_err(|_| StreamFault::Unreadable)?;
        match event.kind.as_ref() {
            "message_start" => {
                let Some(Value::Object(mut message)) = event.message else {
                    return Err(StreamFault::Unreadable);
                };
                message.remove("content");
                self.message = Some(message);
            }
            "content_block_start" => {
                let block = event.content_block.ok_or(StreamFault::Unreadable)?;
                if self.open.is_some() || event.index != Some(self.blocks.len()) {
                    return Err(StreamFault::Unreadable);
                }
                if block.text("type").as_deref() == Some("tool_use")
                    && let Some(name) = block.text("name")
                {
                    options.tell(TurnEvent::Call(&name));
                }
                self.open = Some(Open::new(&block));
            }
            "content_block_delta" => {
                let delta = event.delta.ok_or(StreamFault::Unreadable)?;
                let open = self.open.as_mut().filter(|_| event.index == Some(self.blocks.len()));
                self.chars += delta_of(open.ok_or(StreamFault::Unreadable)?, &delta, options)?;
            }
            "content_block_stop" => {
                let open = self.open.take().filter(|_| event.index == Some(self.blocks.len()));
                self.blocks.push(open.ok_or(StreamFault::Unreadable)?.close());
            }
            "message_delta" => {
                let message = self.message.as_mut().ok_or(StreamFault::Unreadable)?;
                for (name, raw) in event.delta.map(|d| d.0).unwrap_or_default() {
                    let value = serde_json::from_str(raw.get()).map_err(|_| StreamFault::Unreadable)?;
                    message.insert(name, value);
                }
                // The counts are totals so far; what the event leaves out stands as it was.
                if let Some(Value::Object(counts)) = event.usage {
                    let usage = message.entry("usage").or_insert_with(|| Value::Object(Map::new()));
                    for (name, count) in counts.into_iter().filter(|(_, v)| !v.is_null()) {
                        usage[name] = count;
                    }
                }
            }
            "message_stop" => self.complete = true,
            "error" => {
                let kind = event.error.as_ref().and_then(|e| e["type"].as_str()).unwrap_or("").to_owned();
                return Err(StreamFault::Api(kind));
            }
            // `ping`, and events the API adds later.
            _ => {}
        }
        Ok(())
    }

    /// The message so far, without its content; `None` before it has begun.
    pub fn message(&self) -> Option<Value> {
        self.message.clone().map(Value::Object)
    }

    /// The whole reply. A block that was never closed is not in it: only an unfinished turn leaves one.
    pub fn into_reply(self) -> Option<Reply> {
        let mut message = Value::Object(self.message?);
        // Where the API switched models part way, the message still names the first.
        let taken_over = self.blocks.iter().rev().find_map(|b| {
            let block: Value = serde_json::from_str(b).ok()?;
            (block["type"] == "fallback").then(|| block["to"]["model"].as_str().map(str::to_owned))?
        });
        if let Some(model) = taken_over {
            message["model"] = Value::String(model);
        }
        if self.open.is_some() && matches!(stop_reason(&message), Some("tool_use" | "end_turn")) {
            return None;
        }
        Some(Reply { message, blocks: self.blocks })
    }
}

/// Add a delta to its block; how many characters it brought.
fn delta_of(open: &mut Open, delta: &Fields<'_>, options: &TurnOptions<'_>) -> Result<i64, StreamFault> {
    let kind = delta.text("type").ok_or(StreamFault::Unreadable)?;
    let mut chars = 0;
    match kind.as_str() {
        "input_json_delta" => {
            let json = delta.text("partial_json").ok_or(StreamFault::Unreadable)?;
            chars += json.chars().count() as i64;
            open.input.push_str(&json);
        }
        "citations_delta" => {
            let citation = delta.0.iter().find(|(k, _)| k == "citation").ok_or(StreamFault::Unreadable)?;
            open.citations.push(citation.1.get().to_owned());
        }
        // `text_delta`, `thinking_delta`, `signature_delta` and others built like them: each names the
        // field of the block it adds to.
        _ => {
            for (name, raw) in delta.0.iter().filter(|(name, _)| name != "type") {
                let Ok(more) = serde_json::from_str::<String>(raw.get()) else { continue };
                open.grow(name, &more);
                match (kind.as_str(), name.as_str()) {
                    ("text_delta", "text") if !more.is_empty() => options.tell(TurnEvent::Text(&more)),
                    ("thinking_delta", "thinking") if !more.is_empty() => {
                        options.tell(TurnEvent::Thinking(&more));
                    }
                    _ => {}
                }
                if name != "signature" {
                    chars += more.chars().count() as i64;
                }
            }
        }
    }
    Ok(chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai012_events_come_out_whole_however_the_bytes_were_cut() {
        let stream = "event: ping\r\ndata: {\"a\":1}\r\n\r\n: note\n\nevent: x\ndata: {\"b\":\ndata:\"é→\"}\n\ndata: cut";
        for size in 1..=stream.len() {
            let mut events = Events::default();
            let found: Vec<String> = stream.as_bytes().chunks(size).flat_map(|c| events.push(c)).collect();
            assert_eq!(found, ["{\"a\":1}", "{\"b\":\n\"é→\"}"], "in chunks of {size}");
        }
    }
}
