//! The tools that take an evidence item (UI-011), read beside the pivots of an entity
//! ([`crate::pivots`]): those whose `[pivot]` takes evidence of the item's type, and AI extraction
//! for a text. Each says what it answers, what starts it, why it can't start now, and how its last
//! run on this item ended.

use heimdall_adapter_sdk::{AdapterKind, RegisteredAdapter, Registry};
use heimdall_evidence::service::EvidenceItem;
use heimdall_evidence::text::is_text_mime;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::adapter_state::{AdapterState, adapter_state};
use crate::last_run::{Asked, LastRun, last_runs};
use crate::pivots::{as_stored, evidence_kinds};
use crate::routes::EXTRACT_ADAPTER;

/// The question a tool answers about an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answers {
    /// Where and when it was taken.
    Place,
    /// Where else it is, or what was published about it.
    Find,
    /// What is in it.
    Read,
}

/// From the adapter's name, which starts with its area (04 §1). Keyframes are what a video is
/// searched with.
pub fn answers(adapter: &str) -> Answers {
    if adapter == "media_keyframes" {
        return Answers::Find;
    }
    match adapter.split('_').next() {
        Some("geo") => Answers::Place,
        Some("revimg" | "fact" | "web" | "ti" | "inv") => Answers::Find,
        _ => Answers::Read,
    }
}

/// The recipe name of a job this tool starts from an item, which says how the job is shown.
fn recipe_of(adapter: &str) -> Option<&'static str> {
    match adapter {
        EXTRACT_ADAPTER => Some("entity_extraction"),
        "media_keyframes" => Some("reverse_video_search"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvidenceTool {
    pub adapter: String,
    pub title: String,
    pub answers: Answers,
    /// The job that runs it: `POST /cases/{id}/jobs` with this adapter, input and recipe.
    pub input: Map<String, Value>,
    pub recipe: Option<&'static str>,
    /// Why it can't run now; none when it can.
    pub blocked: Option<String>,
    pub last_run: Option<LastRun>,
}

struct CaseRow {
    status: String,
    noisy_actions: bool,
    llm_policy: String,
}

/// The field of the adapter's input that takes the item.
fn field_for<'a>(reg: &'a RegisteredAdapter, item: &EvidenceItem) -> Option<&'a str> {
    if reg.name() == EXTRACT_ADAPTER {
        return is_text_mime(&item.mime).then_some("evidence_sha256");
    }
    let pivot = &reg.adapter.meta().pivot;
    evidence_kinds(&item.mime).into_iter().find_map(|kind| pivot.get(kind)).map(String::as_str)
}

fn blocked(case: &CaseRow, is_ai: bool, noisy: bool, state: &AdapterState) -> Option<String> {
    if case.status != "open" {
        return Some("the case is archived".to_owned());
    }
    if !state.enabled {
        return Some(state.reason.clone().unwrap_or_else(|| "turned off".to_owned()));
    }
    if is_ai && !matches!(case.llm_policy.as_str(), "hosted" | "local_only") {
        return Some("AI is turned off for this case".to_owned());
    }
    (noisy && !case.noisy_actions).then(|| "needs noisy actions on for this case".to_owned())
}

/// The tools that take the item, in the registry's (name) order.
pub async fn evidence_tools(
    conn: &mut PgConnection,
    registry: &Registry,
    item: &EvidenceItem,
) -> Result<Vec<EvidenceTool>, sqlx::Error> {
    let case = sqlx::query_as!(
        CaseRow,
        r#"SELECT status, noisy_actions, llm_policy FROM core."case" WHERE id = $1"#,
        item.case_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut tools = Vec::new();
    let mut asked: Vec<Asked> = Vec::new();
    for reg in registry.iter() {
        let Some(field) = field_for(reg, item) else { continue };
        let input = Map::from_iter([(field.to_owned(), Value::String(item.sha256.clone()))]);
        let Ok(checked) = reg.adapter.validate_input(&Value::Object(input.clone())) else { continue };
        let state = adapter_state(&mut *conn, reg).await?;
        let is_ai = reg.adapter.meta().kind == AdapterKind::Ai;
        asked.push((reg.name().to_owned(), as_stored(reg.adapter.as_ref(), &checked, &input)));
        tools.push(EvidenceTool {
            adapter: reg.name().to_owned(),
            title: reg.adapter.meta().title.clone(),
            answers: answers(reg.name()),
            recipe: recipe_of(reg.name()),
            blocked: blocked(&case, is_ai, reg.adapter.noisy(&checked), &state),
            input,
            last_run: None,
        });
    }
    let last = last_runs(&mut *conn, &item.case_id, &asked).await?;
    for (tool, run) in tools.iter_mut().zip(last) {
        tool.last_run = run;
    }
    Ok(tools)
}
