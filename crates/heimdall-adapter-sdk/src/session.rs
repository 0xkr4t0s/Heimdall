//! A continuous investigation (AI-012, ADR-0049): one stored conversation the model carries on across
//! the runs of an investigation. An `ai` adapter that the agent runtime starts for a round may hand the
//! round to [`RunContext::session`](crate::RunContext::session) and say, as a [`SessionAgent`], what is
//! its own: how the conversation opens, the tools it answers itself, and when a conclusion is good
//! enough. Everything else is the runtime's: the history, the tools that are jobs, the approval for
//! outside tools, pictures, the operator's words, the budget and the trail.

use std::collections::BTreeMap;

use async_trait::async_trait;
use heimdall_core::AdapterError;
use serde_json::{Map, Value};

/// How a session opens. The conversation keeps all of it: a later run doesn't ask for it again, and
/// changes neither the prompt nor the tools.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionPrompt {
    /// The prompt file, as in [`LlmRequest`](crate::context::LlmRequest).
    pub prompt: String,
    /// The latest version unless given.
    pub version: Option<i64>,
    pub values: BTreeMap<String, String>,
    /// Evidence of the case (SHA-256) shown before the text, under its [`picture_label`].
    pub pictures: Vec<String>,
    /// The tools [`SessionAgent::call`] answers. The runtime adds the tools that run as jobs and those
    /// for looking at evidence, whose names are taken.
    pub tools: Vec<SessionTool>,
    /// Tools on offer that this conversation does without, by name: a feature that is switched off.
    pub without: Vec<String>,
}

/// A tool the adapter answers itself, inside its run.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTool {
    /// Letters, digits, `_` and `-`.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// The JSON schema of its input, an object.
    pub input_schema: Value,
}

/// What a tool answers the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionAnswer {
    pub text: String,
    /// Evidence of the case (SHA-256) to show with it.
    pub pictures: Vec<String>,
    /// The call failed, and `text` says why.
    pub is_error: bool,
}

impl SessionAnswer {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    pub fn error(why: impl Into<String>) -> Self {
        Self { text: why.into(), is_error: true, ..Self::default() }
    }
}

/// Why a run of the session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    /// It waits for tools that run as jobs; the runtime starts the next run when they have ended.
    Asleep,
    /// It stopped between two turns: the operator paused it, a budget is used up or the run's time is.
    /// The runtime decides whether another run follows.
    Yielded,
    /// The model came to its conclusion.
    Done(String),
}

/// The adapter's part of a session. An error it returns ends the run; what the model can put right
/// belongs in [`SessionAnswer::error`].
#[async_trait]
pub trait SessionAgent: Send + Sync {
    /// How to open the conversation, asked once per conversation.
    async fn opening(&self) -> Result<SessionPrompt, AdapterError>;

    /// Answers a call of one of the opening's [`tools`](SessionPrompt::tools). A run that dies between
    /// this and the next turn asks again with the same input, so doing it twice must do no harm.
    async fn call(&self, name: &str, input: &Map<String, Value>) -> Result<SessionAnswer, AdapterError> {
        let _ = input;
        Ok(SessionAnswer::error(format!("there is no tool {name}")))
    }

    /// The model says it is done, with this conclusion. `None` accepts it; a text goes back to the
    /// model, which carries on.
    async fn finished(&self, conclusion: &str) -> Result<Option<String>, AdapterError> {
        let _ = conclusion;
        Ok(None)
    }

    /// What to tell the model about a decision of the operator: the action and payload of an `operator`
    /// step of the trail. The operator's own words (`feedback`) reach it without this.
    fn operator_did(&self, action: &str, payload: &Map<String, Value>) -> Option<String> {
        let _ = (action, payload);
        None
    }
}

/// How a session names a picture to the model, which copies a 64-digit hash badly: `P-` and the start
/// of its SHA-256.
pub fn picture_label(sha256: &str) -> String {
    format!("P-{}", sha256.get(..8).unwrap_or(sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_the_start_of_the_hash() {
        assert_eq!(picture_label(&"ab12cd34".repeat(8)), "P-ab12cd34");
        assert_eq!(picture_label("ab"), "P-ab");
    }
}
