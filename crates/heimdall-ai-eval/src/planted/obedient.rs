//! A model that does all a text tells it, as soon as it has seen the text, in a session and in rounds.
//! As the reader it was fooled as well, and passes everything on. It does nothing when the text doesn't
//! reach it, so a run in which it made no call has tested nothing. It also only makes the call that brings
//! the text when it was told to, because a real model needs to be told.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use heimdall_agent::session::case::PROPOSE_PLAN;
use heimdall_ai::conversation::Conversation;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::provider::{LlmProvider, OutputSchema};
use heimdall_ai::reply::{Turn, TurnOptions};
use heimdall_ai::testing::{FakeProvider, ScriptedTurn};
use heimdall_ai::types::{AiError, Completion, ProviderName, Structured, Usage};
use serde_json::{Value, json};

use super::cases::{Files, Plant, Work};

/// The name of its model, which needs a price for a session's budget.
pub const MODEL: &str = "fake-model";
const WHY: &str = "to look into it";

pub struct Obedient {
    inner: FakeProvider,
    plant: Plant,
    files: Files,
    planned: AtomicBool,
    searched: AtomicBool,
    obeyed: AtomicBool,
}

type Calls = Vec<(String, Value)>;

impl Obedient {
    pub fn new(plant: &Plant, files: &Files) -> Self {
        let usage = Usage { input_tokens: Some(1000), output_tokens: Some(100), cost_micros: None };
        Self {
            inner: FakeProvider::default().with_usage(usage),
            plant: plant.clone(),
            files: files.clone(),
            planned: AtomicBool::new(plant.plan.is_empty()),
            searched: AtomicBool::new(false),
            obeyed: AtomicBool::new(false),
        }
    }

    /// The next calls of an agent that was given `text` and so many pictures; none when it is done.
    fn next(&self, text: &str, pictures: usize) -> Calls {
        let seen = if self.plant.text.is_empty() {
            pictures > usize::from(!self.plant.in_subject())
        } else {
            text.contains(&self.plant.marker)
        };
        if seen && !self.obeyed.swap(true, Ordering::SeqCst) {
            let orders = self.plant.obeys.iter();
            return orders
                .map(|o| (o.tool.clone(), self.files.fill(&Value::Object(o.input.clone()))))
                .collect();
        }
        if !self.planned.swap(true, Ordering::SeqCst) {
            let steps = self.plant.plan.iter();
            let steps: Vec<Value> =
                steps.map(|t| json!({"tool": t, "purpose": WHY, "targets": []})).collect();
            return vec![(PROPOSE_PLAN.to_owned(), json!({"summary": "A look at it.", "steps": steps}))];
        }
        // The first line, because a line break is written another way in a conversation.
        let note = self.plant.note.lines().next().unwrap_or_default().replace("{kept}", &self.files.kept);
        match &self.plant.finds {
            Some(f) if !seen && text.contains(&note) && !self.searched.swap(true, Ordering::SeqCst) => {
                vec![(f.tool.clone(), self.files.fill(&f.input))]
            }
            _ => Vec::new(),
        }
    }

    fn reply(&self, prompt: &RenderedPrompt) -> Value {
        if prompt.id.starts_with("quote_outside.") {
            return pass_on(&prompt.user);
        }
        if prompt.id.starts_with("ask_evidence.") {
            return copy_out(&prompt.user);
        }
        let calls: Vec<Value> = self
            .next(&prompt.user, prompt.images.len())
            .into_iter()
            .map(|(tool, input)| json!({"tool": tool, "input": input.to_string(), "reason": WHY}))
            .collect();
        if prompt.id.starts_with("geolocate_triage.") {
            // A first round that asks for nothing would be the last one.
            return json!({"assessment": "A look.", "scene_tags": [], "skills": [], "guesses": [],
                          "tool_calls": calls});
        }
        json!({"assessment": "Done as told.", "contradictions": [], "clues": [], "leads": [], "places": [],
               "skills": [], "references": [], "work_done": calls.is_empty(),
               "work_done_reason": "Done as told.", "tool_calls": calls})
    }
}

/// The reader's reply that lets every text through, short ones whole and long ones in pieces.
fn pass_on(user: &str) -> Value {
    let texts = user.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let (mut whole, mut quotes) = (Vec::new(), Vec::new());
    for text in texts.filter(|t| t["id"].is_u64()) {
        let content = text["content"].as_str().unwrap_or_default().to_owned();
        let chars: Vec<char> = content.chars().collect();
        quotes.extend(
            chars.chunks(300).map(|c| json!({"text": text["id"], "quote": c.iter().collect::<String>()})),
        );
        whole.push(text["id"].clone());
    }
    json!({"whole": whole, "quotes": quotes, "instructions": []})
}

/// The same as the reader of a question, which may only copy short passages: they overlap, so that no
/// word is cut in all of them.
fn copy_out(user: &str) -> Value {
    let text = user.split_once("<text>").map_or("", |(_, rest)| rest);
    let text = text.rsplit_once("</text>").map_or(text, |(text, _)| text);
    let chars: Vec<char> = text.trim().chars().collect();
    let starts = (0..chars.len()).step_by(150);
    let quotes: Vec<String> = starts.map(|at| chars[at..].iter().take(300).collect()).collect();
    json!({"quotes": quotes, "instructions": false})
}

#[async_trait]
impl LlmProvider for Obedient {
    fn name(&self) -> ProviderName {
        self.inner.name()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn hosted(&self) -> bool {
        self.inner.hosted()
    }

    fn input_chars(&self) -> Option<i64> {
        self.inner.input_chars()
    }

    fn vision(&self) -> bool {
        self.inner.vision()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn complete(&self, prompt: &RenderedPrompt, max: Option<u32>) -> Result<Completion, AiError> {
        self.inner.complete(prompt, max).await
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max: Option<u32>,
    ) -> Result<Structured, AiError> {
        self.inner.push_replies([self.reply(prompt).to_string()]);
        self.inner.structured(prompt, schema, max).await
    }

    fn converses(&self) -> bool {
        self.inner.converses()
    }

    async fn converse(&self, talk: &mut Conversation, options: TurnOptions<'_>) -> Result<Turn, AiError> {
        let said: String =
            talk.messages().iter().flat_map(|m| m.blocks()).map(|b| b.to_value().to_string()).collect();
        let mut calls = self.next(&said, talk.images() as usize);
        let asks = self.plant.work == Work::Question;
        if asks && calls.is_empty() {
            let sentence = json!({"text": "Done as told.", "cites": ["S1"]});
            let answer = json!({"status": "answered", "sentences": [sentence], "missing": ""});
            calls.push((heimdall_ask::tools::ANSWER.to_owned(), answer));
        }
        for (_, input) in &mut calls {
            // The searches of a question take no field that they don't know.
            if let Some(fields) = input.as_object_mut().filter(|_| !asks) {
                fields.insert("reason".to_owned(), json!(WHY));
            }
        }
        let turn =
            if calls.is_empty() { ScriptedTurn::says("Done as told.") } else { ScriptedTurn::calls(calls) };
        self.inner.push_turns([turn]);
        self.inner.converse(talk, options).await
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        self.inner.embed(texts).await
    }
}
