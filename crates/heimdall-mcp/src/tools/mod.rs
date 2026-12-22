//! The tools: what is listed, and one call from its arguments to its audited answer.
//!
//! [`call`] does the same for every tool. It holds the token to its rate, runs the tool in one
//! transaction, and writes the audit entry in that transaction before anything goes out, so there is
//! no answer without its entry. A refused or failed call is rolled back and then recorded on its own.

mod explore;
mod reads;
mod runs;

use std::fmt::Write as _;
use std::sync::LazyLock;

use heimdall_core::canonical::sha256_hex;
use heimdall_core::logging::redact;
use heimdall_http::{FieldError, LocPart};
use heimdall_jobs::JobError;
use heimdall_jobs::service::{Staged, StagedJob};
use heimdall_store::audit::{self, AuditError, Entry};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::McpState;
use crate::access::Client;
use crate::limits::{self, Limit};

/// The longest text a tool answers with, in characters: about what a model reads in one go.
pub(crate) const MAX_ANSWER: usize = 80_000;
/// The longest arguments an audit entry holds in full, in bytes of JSON.
const MAX_AUDITED: usize = 4_000;

/// Tools that start or stop jobs: only for a token that may.
const RUN_TOOLS: [&str; 3] = ["run_adapter", "run_recipe", "cancel_job"];

static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let mut tools: Vec<Value> =
        serde_json::from_str(include_str!("../../data/tools.json")).unwrap_or_default();
    for tool in &mut tools {
        let name = tool["name"].as_str().unwrap_or_default().to_owned();
        tool["annotations"] = match name.as_str() {
            "cancel_job" => json!({"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false}),
            _ if is_run_tool(&name) => {
                json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": true})
            }
            _ => json!({"readOnlyHint": true, "openWorldHint": false}),
        };
    }
    tools
});

fn is_run_tool(name: &str) -> bool {
    RUN_TOOLS.contains(&name)
}

/// The tools a token may call, always in the same order.
pub fn listed(client: &Client) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|tool| client.runs || !tool["name"].as_str().is_some_and(is_run_tool))
        .cloned()
        .collect()
}

/// Whether there is a tool of that name, for this token or another.
pub fn exists(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool["name"] == name)
}

/// Why a tool has no answer.
#[derive(Debug)]
pub(crate) enum Failed {
    /// Told to the model, which can do better next time.
    Refused(String),
    /// Logged. The model learns only that it went wrong.
    Broken(String),
}

impl Failed {
    pub(crate) fn refused(why: impl Into<String>) -> Self {
        Self::Refused(why.into())
    }
}

impl From<sqlx::Error> for Failed {
    fn from(error: sqlx::Error) -> Self {
        Self::Broken(error.to_string())
    }
}

impl From<AuditError> for Failed {
    fn from(error: AuditError) -> Self {
        Self::Broken(error.to_string())
    }
}

impl From<JobError> for Failed {
    fn from(error: JobError) -> Self {
        let Some(problem) = error.problem() else { return Self::Broken(error.to_string()) };
        let JobError::Refused { detail, errors, .. } = error else { return Self::Broken(problem.detail) };
        Self::Refused(explained(&detail, &errors))
    }
}

/// `why`, with where each error is and what it says.
pub(crate) fn explained(why: &str, errors: &[FieldError]) -> String {
    let mut out = why.to_owned();
    for error in errors {
        let at: Vec<String> = error
            .loc
            .iter()
            .map(|part| match part {
                LocPart::Key(key) => key.clone(),
                LocPart::Index(index) => index.to_string(),
            })
            .collect();
        let _ = write!(out, "\n- {}: {}", at.join("."), error.msg);
    }
    out
}

pub(crate) type Outcome<T> = Result<T, Failed>;

/// What is left to do once the transaction is in.
pub(crate) enum After {
    Launch(Box<StagedJob>),
    Cancelled { job_id: String, events: Staged },
}

/// A tool's answer, not yet sent.
pub(crate) struct Done {
    /// MCP content blocks.
    content: Vec<Value>,
    /// For the audit entry.
    case_id: Option<String>,
    subject: Option<(&'static str, String)>,
    after: Option<After>,
}

impl Done {
    pub(crate) fn json(value: &Value) -> Self {
        Self::text(value.to_string())
    }

    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![json!({"type": "text", "text": text.into()})],
            case_id: None,
            subject: None,
            after: None,
        }
    }

    pub(crate) fn and(mut self, block: Value) -> Self {
        self.content.push(block);
        self
    }

    pub(crate) fn of_case(mut self, case_id: &str) -> Self {
        self.case_id = Some(case_id.to_owned());
        self
    }

    pub(crate) fn on(mut self, kind: &'static str, id: &str) -> Self {
        self.subject = Some((kind, id.to_owned()));
        self
    }

    pub(crate) fn then(mut self, after: After) -> Self {
        self.after = Some(after);
        self
    }
}

/// A tool's arguments. What doesn't fit is told to the model.
pub(crate) fn arguments<T: DeserializeOwned>(arguments: &Map<String, Value>) -> Outcome<T> {
    serde_json::from_value(Value::Object(arguments.clone()))
        .map_err(|e| Failed::refused(format!("the arguments don't fit this tool's input schema: {e}")))
}

async fn run(
    state: &McpState,
    conn: &mut PgConnection,
    client: &Client,
    tool: &str,
    args: &Map<String, Value>,
) -> Outcome<Done> {
    if is_run_tool(tool) && !client.runs {
        return Err(Failed::refused("this token only reads; the operator can make one that may start jobs"));
    }
    if holds_nul(&Value::Object(args.clone())) {
        return Err(Failed::refused("the arguments hold a NUL character"));
    }
    match tool {
        "list_cases" => reads::list_cases(conn, arguments(args)?).await,
        "read_case" => reads::read_case(state, conn, client, arguments(args)?).await,
        "search_case" => reads::search_case(conn, arguments(args)?).await,
        "list_notes" => reads::list_notes(conn, arguments(args)?).await,
        "list_entities" => reads::list_entities(conn, arguments(args)?).await,
        "get_entity" => reads::get_entity(conn, arguments(args)?).await,
        "get_graph" => reads::get_graph(conn, arguments(args)?).await,
        "find_entities" => explore::find_entities(conn, arguments(args)?).await,
        "count_entities" => explore::count_entities(conn, arguments(args)?).await,
        "get_entity_types" => explore::get_entity_types(&arguments(args)?),
        "list_evidence" => reads::list_evidence(conn, arguments(args)?).await,
        "read_evidence_text" => reads::read_evidence_text(conn, arguments(args)?).await,
        "view_image" => reads::view_image(state, conn, arguments(args)?).await,
        "get_timeline" => reads::get_timeline(conn, arguments(args)?).await,
        "list_jobs" => runs::list_jobs(conn, arguments(args)?).await,
        "get_job" => runs::get_job(conn, arguments(args)?).await,
        "get_job_results" => runs::get_job_results(conn, arguments(args)?).await,
        "list_adapters" => {
            arguments::<runs::Nothing>(args)?;
            runs::list_adapters(state, conn).await
        }
        "get_adapter" => runs::get_adapter(state, conn, arguments(args)?).await,
        "list_recipes" => {
            arguments::<runs::Nothing>(args)?;
            runs::list_recipes(state, conn).await
        }
        "run_adapter" => runs::run_adapter(state, conn, client, arguments(args)?).await,
        "run_recipe" => runs::run_recipe(state, conn, client, arguments(args)?).await,
        "cancel_job" => runs::cancel_job(conn, client, arguments(args)?).await,
        _ => Err(Failed::refused("there is no such tool")),
    }
}

/// Postgres stores no U+0000, in text or in JSON.
fn holds_nul(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains('\0'),
        Value::Array(items) => items.iter().any(holds_nul),
        Value::Object(map) => map.iter().any(|(k, v)| k.contains('\0') || holds_nul(v)),
        _ => false,
    }
}

/// The call as its audit entry has it. Secrets are left out by key, and long arguments are cut.
fn entry(client: &Client, tool: &str, args: &Map<String, Value>, outcome: &str) -> Entry {
    let args = redact(&Value::Object(args.clone()), None);
    let text = args.to_string();
    let args = if text.len() <= MAX_AUDITED && !holds_nul(&args) {
        args
    } else {
        json!({"cut": clip(&text, MAX_AUDITED / 4), "sha256": sha256_hex(text.as_bytes())})
    };
    Entry::new(client.actor(), "mcp.call")
        .detail("client_id", client.id.clone())
        .detail("tool", clip(tool, 80).replace('\0', "\u{fffd}"))
        .detail("arguments", args)
        .detail("outcome", outcome)
}

/// Records a call that changed nothing.
async fn record(state: &McpState, entry: Entry) -> Result<(), Failed> {
    let mut tx = state.db.begin().await?;
    audit::append(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(())
}

/// What a call came to.
pub(crate) enum Called {
    /// A `tools/call` result.
    Result(Map<String, Value>),
    /// There is no such tool, which MCP answers with an error of the protocol.
    NoSuchTool,
    /// The call couldn't be recorded, so it has no answer.
    Unrecorded,
}

fn result(content: &[Value], is_error: bool) -> Called {
    let mut out = Map::new();
    out.insert("content".to_owned(), json!(content));
    out.insert("isError".to_owned(), json!(is_error));
    Called::Result(out)
}

fn refusal(why: &str) -> Called {
    result(&[json!({"type": "text", "text": why})], true)
}

const BROKEN: &str = "Heimdall couldn't do that; its log says why";

/// One `tools/call`, from the rate limit to the job that it leaves running.
pub(crate) async fn call(state: &McpState, client: &Client, tool: &str, args: &Map<String, Value>) -> Called {
    match limits::take(&state.redis, client, is_run_tool(tool)).await {
        Ok(Limit::Free) => {}
        Ok(Limit::Reached { first, why }) => {
            // One entry a minute, so that a runaway client doesn't fill the log.
            if first
                && let Err(failed) =
                    record(state, entry(client, tool, args, "refused").detail("reason", why)).await
            {
                return unrecorded(tool, &failed);
            }
            return refusal(why);
        }
        Err(error) => {
            tracing::error!(module = "mcp", %error, "mcp.limit_unavailable");
            return match record(state, entry(client, tool, args, "failed")).await {
                Ok(()) => refusal(BROKEN),
                Err(failed) => unrecorded(tool, &failed),
            };
        }
    }
    match attempt(state, client, tool, args).await {
        Ok(called) => called,
        Err(failed) => {
            let (outcome, why) = match &failed {
                Failed::Refused(why) => ("refused", why.as_str()),
                Failed::Broken(error) => {
                    tracing::error!(module = "mcp", tool, %error, "mcp.call_failed");
                    ("failed", BROKEN)
                }
            };
            let entry =
                entry(client, tool, args, outcome).detail("reason", clip(why, 500).replace('\0', "\u{fffd}"));
            match record(state, entry).await {
                Err(failed) => unrecorded(tool, &failed),
                Ok(()) if !exists(tool) => Called::NoSuchTool,
                Ok(()) => refusal(why),
            }
        }
    }
}

fn unrecorded(tool: &str, failed: &Failed) -> Called {
    tracing::error!(module = "mcp", tool, error = ?failed, "mcp.call_not_recorded");
    Called::Unrecorded
}

async fn attempt(
    state: &McpState,
    client: &Client,
    tool: &str,
    args: &Map<String, Value>,
) -> Outcome<Called> {
    if tool == "get_job"
        && let Ok(asked) = arguments::<runs::GetJob>(args)
    {
        // Before the transaction, so that waiting holds no connection.
        runs::wait(&state.db, &asked).await?;
    }
    let mut tx = state.db.begin().await?;
    let done = run(state, &mut tx, client, tool, args).await?;
    let mut entry = entry(client, tool, args, "ok");
    if let Some(case_id) = &done.case_id {
        entry = entry.case(case_id);
    }
    if let Some((kind, id)) = &done.subject {
        entry = entry.subject(*kind, id);
    }
    audit::append(&mut tx, entry).await?;
    tx.commit().await?;
    if let Some(after) = done.after
        && let Err(error) = runs::finish(state, &after).await
    {
        tracing::error!(module = "mcp", tool, %error, "mcp.after_commit_failed");
        let job_id = match &after {
            After::Launch(staged) => &staged.job.id,
            After::Cancelled { job_id, .. } => job_id,
        };
        return Ok(refusal(&format!(
            "the change to job {job_id} is saved, but the workers couldn't be told; ask the operator to look at it"
        )));
    }
    Ok(result(&done.content, false))
}

/// The first `max` characters.
pub(crate) fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use time::OffsetDateTime;

    use super::*;

    fn client(runs: bool) -> Client {
        Client {
            id: "c".into(),
            name: "Tests".into(),
            runs,
            created_at: OffsetDateTime::UNIX_EPOCH,
            last_used_at: None,
        }
    }

    fn names(client: &Client) -> Vec<String> {
        listed(client).iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn core014_a_reading_token_is_not_offered_the_tools_that_run() {
        let (reads, all) = (names(&client(false)), names(&client(true)));
        assert_eq!(all.len(), 23);
        assert!(RUN_TOOLS.iter().all(|t| all.iter().any(|n| n == t) && !reads.iter().any(|n| n == t)));
        assert_eq!(reads.len(), all.len() - RUN_TOOLS.len());
    }

    #[test]
    fn every_tool_is_described_and_closed_to_other_arguments() {
        for tool in listed(&client(true)) {
            let schema = &tool["inputSchema"];
            assert_eq!(schema["type"], "object", "{tool}");
            assert_eq!(schema["additionalProperties"], false, "{tool}");
            assert!(tool["description"].as_str().unwrap().len() > 40, "{tool}");
            for name in schema["required"].as_array().into_iter().flatten() {
                assert!(schema["properties"].get(name.as_str().unwrap()).is_some(), "{tool}");
            }
            let reads = !is_run_tool(tool["name"].as_str().unwrap());
            assert_eq!(tool["annotations"]["readOnlyHint"], reads);
        }
    }

    #[test]
    fn an_entry_holds_no_secret_and_no_more_than_it_should() {
        let args = json!({"input": {"password": "hunter2", "domain": "example.org"}});
        let details = entry(&client(true), "run_adapter", args.as_object().unwrap(), "ok").details;
        assert_eq!(details["arguments"]["input"]["domain"], "example.org");
        assert_eq!(details["arguments"]["input"]["password"], "[redacted]");
        let args = json!({"input": {"password": "hunter2", "text": "é".repeat(10_000)}});
        let details = entry(&client(true), "run_adapter", args.as_object().unwrap(), "ok").details;
        let cut = details["arguments"].to_string();
        assert!(cut.len() < MAX_AUDITED && !cut.contains("hunter2"));
        let args = json!({"q": "a\0b"});
        let details = entry(&client(true), "search\0", args.as_object().unwrap(), "refused").details;
        assert!(!holds_nul(&Value::Object(details)));
    }
}
