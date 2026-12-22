//! What the model searches with. Every tool reads: it runs in a read-only transaction, gets the cases it
//! may see from Heimdall and never from the model, and answers for any other case as for one that
//! doesn't exist.
//!
//! A step's `input` has the form of the API's own query, so that it opens on the screen that asks the
//! same. The Claude API takes no recursive schema for a tool, and a set holds sets, so the model writes
//! such a query as JSON in a text; [`ReadTool::check`] reads it.

mod graph;
mod held;

use async_trait::async_trait;
use heimdall_explore::ExploreError;
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::PgConnection;

use crate::reader::Outside;

/// The tool the answer is given with. It isn't a search and makes no step.
pub const ANSWER: &str = "answer";

/// The searches, in the order the model is told of them. `heimdall-nearby` (GEO-030, card Q5d) goes
/// here: one more [`ReadTool`] and its line.
pub static TOOLS: [&dyn ReadTool; 10] = [
    &held::ListCases,
    &graph::ListTypes,
    &graph::Find,
    &graph::CountBy,
    &graph::FindChains,
    &graph::MostConnected,
    &graph::OneThing,
    &held::SearchText,
    &held::Timeline,
    &held::ReadEvidence,
];

pub fn tool(name: &str) -> Option<&'static dyn ReadTool> {
    TOOLS.iter().copied().find(|t| t.name() == name)
}

/// Why a search has no result.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    /// Something the model, or the operator, can put right.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Broken(String),
}

impl ToolError {
    pub fn refused(why: impl Into<String>) -> Self {
        Self::Refused(why.into())
    }
}

impl From<sqlx::Error> for ToolError {
    fn from(error: sqlx::Error) -> Self {
        // Knows the statement timeout.
        ExploreError::from(error).into()
    }
}

impl From<ExploreError> for ToolError {
    fn from(error: ExploreError) -> Self {
        match error {
            ExploreError::Invalid(errors) => Self::Refused(explained(&errors)),
            ExploreError::Refused { detail, .. } => Self::Refused(detail),
            ExploreError::TooSlow => Self::Refused(error.to_string()),
            ExploreError::Database(_) | ExploreError::Audit(_) => Self::Broken(error.to_string()),
        }
    }
}

/// What a search found.
#[derive(Debug, Default)]
pub struct Found {
    pub result: Value,
    /// It says something of every case it looked in without naming them, as a count does. Otherwise the
    /// cases are those whose ids are in the result.
    pub of_all: bool,
    /// Text of a file, which a call of its own reads before the model sees any of it.
    pub outside: Option<Outside>,
}

impl From<Value> for Found {
    fn from(result: Value) -> Self {
        Self { result, ..Self::default() }
    }
}

#[async_trait]
pub trait ReadTool: Send + Sync {
    fn name(&self) -> &'static str;

    fn description(&self) -> &'static str;

    /// What the model fills in. Not recursive.
    fn schema(&self) -> Value;

    /// The input as it is stored and run, whether the model wrote it or the operator, or what is wrong
    /// with it. Whether the things it names are there is seen when it runs.
    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>>;

    /// Runs a checked input over the cases in `scope`, in a read-only transaction.
    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError>;
}

fn wrong(msg: impl Into<String>) -> Vec<FieldError> {
    vec![FieldError::new(["input"], msg)]
}

/// `input` as `T`, for its checks.
fn typed<T: DeserializeOwned>(input: &Value) -> Result<T, Vec<FieldError>> {
    T::deserialize(input).map_err(|e| wrong(e.to_string()))
}

/// The same for an input that was checked.
fn checked<T: DeserializeOwned>(input: &Value) -> Result<T, ToolError> {
    T::deserialize(input).map_err(|e| ToolError::Refused(e.to_string()))
}

/// Each error with where it is, on a line.
pub fn explained(errors: &[FieldError]) -> String {
    let line = |error: &FieldError| {
        let mut parts = error.loc.iter().peekable();
        parts.next_if(|p| matches!(p, LocPart::Key(k) if k == "body" || k == "input"));
        let at: Vec<String> = parts
            .map(|part| match part {
                LocPart::Key(key) => key.clone(),
                LocPart::Index(n) => n.to_string(),
            })
            .collect();
        if at.is_empty() { error.msg.clone() } else { format!("{}: {}", at.join("."), error.msg) }
    };
    errors.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The case an input names, which has to be one the question may use; without one, every one of them.
fn within(scope: &[String], case_id: Option<&str>) -> Result<Vec<String>, ToolError> {
    match case_id {
        None => Ok(scope.to_vec()),
        Some(id) if scope.iter().any(|open| open == id) => Ok(vec![id.to_owned()]),
        Some(id) => Err(no_case(id)),
    }
}

/// The same words for a case that is left out and for one that doesn't exist.
fn no_case(id: &str) -> ToolError {
    ToolError::refused(format!("there is no case {id} among those this question may use"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use heimdall_ai::conversation::{Conversation, Tool};
    use heimdall_ai::prompts::RenderedPrompt;

    use super::*;

    #[test]
    fn ai015_every_tool_can_be_offered_and_has_its_own_name() {
        let names: BTreeSet<&str> = TOOLS.iter().map(|t| t.name()).chain([ANSWER]).collect();
        assert_eq!(names.len(), TOOLS.len() + 1);
        let tools: Vec<Tool> = TOOLS
            .iter()
            .map(|t| Tool {
                name: t.name().into(),
                description: t.description().into(),
                input_schema: t.schema(),
            })
            .collect();
        Conversation::new(&RenderedPrompt::new("t.v1", "", "x"), &tools).unwrap();
        assert!(tool("find").is_some() && tool(ANSWER).is_none());
    }
}
