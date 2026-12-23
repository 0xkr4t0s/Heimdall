//! `GET /entities/{entity_id}/pivots` (GRAPH-007, from `api/routes/graph.py`) and
//! `POST /cases/{case_id}/ai/extract` (AI-001, from `api/routes/ai.py`): the two routes that start
//! or offer adapter runs from elsewhere in the API.

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::extract::State;
use axum::http::StatusCode;
use heimdall_adapter_sdk::pystr;
use heimdall_evidence::service::{self as evidence, Provenance};
use heimdall_graph::GraphError;
use heimdall_graph::queries::get_entity;
use heimdall_graph::routes::output;
use heimdall_http::problem::LocPart;
use heimdall_http::{FieldError, PathParams, Problem, RawBody};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Answer, Fail, JobsState};
use crate::last_run::{Asked, last_runs};
use crate::pivots::pivots_for;
use crate::service::{self, JobRequest};

/// The adapter extraction runs.
pub const EXTRACT_ADAPTER: &str = "ai_extract";

static SHA256: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new("^[0-9a-f]{64}$").unwrap()
});

fn graph_fail(err: GraphError) -> Fail {
    match err {
        GraphError::Refused { status, detail } => Problem::new(status, detail).into(),
        other => Fail::Internal(other.to_string()),
    }
}

/// Adapters that take this entity, or one of its values, as input, each with the input that runs
/// it (GRAPH-007). Adapters that are off are listed with the reason. `last_run` is there only for one
/// that has run on this value in the case (UI-011).
pub(super) async fn list_pivots(State(state): State<JobsState>, path: PathParams) -> Answer {
    let entity_id = path.get("entity_id").unwrap_or_default().to_owned();
    let mut tx = state.db.begin().await?;
    let entity = get_entity(&mut tx, &entity_id).await.map_err(graph_fail)?;
    let mut states = HashMap::new();
    let pivots =
        pivots_for(&mut tx, &state.registry, &entity, None, &mut states).await.map_err(graph_fail)?;
    let asked: Vec<Asked> = pivots.iter().map(|p| (p.adapter.clone(), p.stored.clone())).collect();
    let last = last_runs(&mut tx, &entity.case_id, &asked).await?;
    tx.commit().await?;
    let out: Vec<Value> = pivots
        .into_iter()
        .zip(last)
        .map(|(p, last)| {
            let mut out = json!({
                "adapter": p.adapter,
                "title": p.title,
                "kind": p.kind,
                "value": p.value,
                "input": p.input,
                "enabled": p.enabled,
                "off_reason": p.off_reason,
                "noisy": p.noisy,
            });
            if let Some(last) = last {
                out["last_run"] = json!(last);
            }
            out
        })
        .collect();
    Ok(output::json(StatusCode::OK, &out))
}

/// `ExtractIn`: `evidence_sha256` (64 lower-case hex digits) or `note_id` (at most 26
/// characters), exactly one of them.
fn read_extract_in(raw: &RawBody) -> Result<(Option<String>, Option<String>), Problem> {
    let body = || LocPart::from("body");
    let object: Map<String, Value> = match raw {
        RawBody::Missing | RawBody::Json(Value::Null) => {
            return Err(Problem::invalid(vec![FieldError::new([body()], "Field required")]));
        }
        RawBody::Json(Value::Object(o)) => o.clone(),
        _ => {
            return Err(Problem::invalid(vec![FieldError::new(
                [body()],
                heimdall_http::body::NOT_AN_OBJECT,
            )]));
        }
    };
    let mut errors = Vec::new();
    let sha = match object.get("evidence_sha256") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if SHA256.is_match(s) => Some(s.clone()),
        Some(Value::String(_)) => {
            errors.push(FieldError::new(
                [body(), "evidence_sha256".into()],
                "String should match pattern '^[0-9a-f]{64}$'",
            ));
            None
        }
        Some(_) => {
            errors
                .push(FieldError::new([body(), "evidence_sha256".into()], "Input should be a valid string"));
            None
        }
    };
    let note = match object.get("note_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if pystr::len(s) <= 26 => Some(s.clone()),
        Some(Value::String(_)) => {
            errors.push(FieldError::new(
                [body(), "note_id".into()],
                "String should have at most 26 characters",
            ));
            None
        }
        Some(_) => {
            errors.push(FieldError::new([body(), "note_id".into()], "Input should be a valid string"));
            None
        }
    };
    if !errors.is_empty() {
        return Err(Problem::invalid(errors));
    }
    let given_sha = !matches!(object.get("evidence_sha256"), None | Some(Value::Null));
    let given_note = !matches!(object.get("note_id"), None | Some(Value::Null));
    if given_sha == given_note {
        return Err(Problem::invalid(vec![FieldError::new(
            [body()],
            "Value error, give evidence_sha256 or note_id, not both",
        )]));
    }
    Ok((sha, note))
}

/// Extracts entities from a text evidence item or a note: a job of one `ai_extract` run. A note
/// is first saved as text evidence, so every proposal cites the exact text the model read
/// (AI-002). The results are proposals.
pub(super) async fn extract_entities(
    State(state): State<JobsState>,
    path: PathParams,
    raw: RawBody,
) -> Answer {
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    let (sha, note_id) = read_extract_in(&raw)?;
    let mut tx = state.db.begin().await?;
    let policy = sqlx::query_scalar!(r#"SELECT llm_policy FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Problem::new(404, "case not found"))?;
    if !matches!(policy.as_str(), "hosted" | "local_only") {
        return Err(Problem::new(409, "AI is turned off for this case; change its LLM policy first").into());
    }
    let sha256 = if let Some(note_id) = note_id {
        let note = sqlx::query!("SELECT id, case_id, body_md FROM core.note WHERE id = $1", note_id)
            .fetch_optional(&mut *tx)
            .await?
            .filter(|n| n.case_id == case_id)
            .ok_or_else(|| Problem::new(404, "note not found"))?;
        if pystr::strip(&note.body_md).is_empty() {
            return Err(Problem::new(422, "the note is empty").into());
        }
        let provenance = Provenance {
            origin: "upload".to_owned(),
            actor: "operator".to_owned(),
            source_url: None,
            original_name: Some(format!("note-{}.md", note.id)),
            adapter: None,
            adapter_version: None,
            run_id: None,
            derived_from_sha256: None,
            transform: None,
        };
        let reference =
            evidence::capture_bytes(&mut tx, &state.store, &case_id, note.body_md.into_bytes(), &provenance)
                .await
                .map_err(|e| Fail::Internal(e.to_string()))?;
        reference.sha256.as_str().to_owned()
    } else {
        let sha = sha.unwrap_or_default();
        let item =
            evidence::get_item(&mut tx, &sha, &case_id).await.map_err(|e| Fail::Internal(e.to_string()))?;
        if item.is_none_or(|i| i.deleted_at.is_some()) {
            return Err(Problem::new(404, "evidence not found in this case").into());
        }
        sha
    };
    tx.commit().await?;
    let mut input = Map::new();
    input.insert("evidence_sha256".into(), json!(sha256));
    let req = JobRequest {
        case_id,
        adapters: vec![EXTRACT_ADAPTER.to_owned()],
        input,
        recipe: Some("entity_extraction".to_owned()),
        ..JobRequest::default()
    };
    let job =
        service::create_job(&state.db, &state.redis, state.enqueuer.as_ref(), &state.registry, &req).await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id, "evidence_sha256": sha256})))
}
