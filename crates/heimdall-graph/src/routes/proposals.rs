//! The AI proposals queue (the proposals part of `api/routes/ai.py`, AI-001, AI-002).

use std::collections::BTreeSet;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, Validator};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;

use super::graph::{OPERATOR, entity_detail};
use super::input::{AcceptIn, Body};
use super::output::{self, Pairs};
use super::{begin, commit, path_param, require_case};
use crate::models::Statement;
use crate::proposals::{self, MAX_PROPOSALS};

#[derive(Serialize)]
struct ProposedStatement<'a> {
    id: i64,
    prop: &'a str,
    prop_type: &'a str,
    value: &'a str,
    evidence_sha256: Option<&'a str>,
    #[serde(serialize_with = "output::real")]
    confidence: f32,
    #[serde(serialize_with = "output::opt_jsonb")]
    ai_meta: Option<Value>,
}

impl<'a> ProposedStatement<'a> {
    fn of(st: &'a Statement) -> Self {
        Self {
            id: st.id,
            prop: &st.prop,
            prop_type: &st.prop_type,
            value: &st.value,
            evidence_sha256: st.evidence_sha256.as_deref(),
            confidence: st.confidence,
            ai_meta: st.ai_meta.clone(),
        }
    }
}

#[derive(Serialize)]
struct ProposalOut<'a> {
    id: &'a str,
    run_id: &'a str,
    entity_id: &'a str,
    entity_schema: &'a str,
    caption: &'a str,
    entity_live: bool,
    adapter: Option<&'a str>,
    model: Option<&'a str>,
    prompt: Option<&'a str>,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
    statements: Vec<ProposedStatement<'a>>,
    targets: Pairs<'a, String>,
}

#[derive(Serialize)]
struct ProposalPage<'a> {
    items: Vec<ProposalOut<'a>>,
}

/// A `str | None` field filled from the first statement's `ai_meta`. A value that isn't text fails
/// the response model, which the Python app answers with a 500.
fn meta_text<'a>(meta: Option<&'a Value>, key: &str) -> Result<Option<&'a str>, Problem> {
    match meta.and_then(|m| m.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => {
            tracing::error!(key, "AI proposal metadata is not text");
            Err(Problem::new(500, "Internal Server Error"))
        }
    }
}

/// `GET /cases/{case_id}/ai/proposals`: open AI proposals, newest first, one per entity per
/// extraction run, each statement with the passage it cites.
pub(super) async fn list_proposals(
    State(db): State<Database>,
    path: PathParams,
    query: QueryParams,
) -> Result<Response, Problem> {
    let case_id = path_param(&path, "case_id");
    let max = i64::try_from(MAX_PROPOSALS).unwrap_or(i64::MAX);
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(max).ge(1).le(max));
    v.finish()?;
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let found = proposals::list_proposals(&mut tx, &case_id, usize::try_from(limit).unwrap_or(1)).await?;
    let ids: BTreeSet<String> = found.iter().map(|p| p.entity.id.clone()).collect();
    let live = proposals::live_entities(&mut tx, &ids).await?;
    commit(tx).await?;
    let mut items = Vec::with_capacity(found.len());
    for p in &found {
        let meta = p.statements.first().and_then(|st| st.ai_meta.as_ref()).filter(|m| m.is_object());
        items.push(ProposalOut {
            id: &p.id,
            run_id: &p.run_id,
            entity_id: &p.entity.id,
            entity_schema: &p.entity.schema,
            caption: &p.preview_caption,
            entity_live: live.contains(&p.entity.id),
            adapter: p.adapter.as_deref(),
            model: meta_text(meta, "model")?,
            prompt: meta_text(meta, "prompt")?,
            created_at: p.created_at,
            statements: p.statements.iter().map(ProposedStatement::of).collect(),
            targets: Pairs(&p.targets),
        });
    }
    Ok(output::json(StatusCode::OK, &ProposalPage { items }))
}

/// `POST /ai/proposals/{proposal_id}/accept`: accept a proposal, or the chosen statements of it with
/// edits; the rest is rejected. An edited value becomes the operator's statement, citing the same
/// evidence.
pub(super) async fn accept_proposal(
    State(db): State<Database>,
    path: PathParams,
    body: Body,
) -> Result<Response, Problem> {
    let proposal_id = path_param(&path, "proposal_id");
    let mut v = Validator::new();
    let input = AcceptIn::read(&mut v, &body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new())) };
    let mut tx = begin(&db).await?;
    let entity =
        proposals::accept(&mut tx, &proposal_id, input.statement_ids.as_deref(), &input.edits, OPERATOR)
            .await?;
    let response = entity_detail(&mut tx, &entity, StatusCode::OK).await?;
    commit(tx).await?;
    Ok(response)
}

#[derive(Serialize)]
struct RejectOut {
    rejected: usize,
}

/// `POST /ai/proposals/{proposal_id}/reject`: turn a proposal down. Its statements stay on record as
/// rejected.
pub(super) async fn reject_proposal(
    State(db): State<Database>,
    path: PathParams,
) -> Result<Response, Problem> {
    let proposal_id = path_param(&path, "proposal_id");
    let mut tx = begin(&db).await?;
    let rejected = proposals::reject(&mut tx, &proposal_id, OPERATOR).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::OK, &RejectOut { rejected }))
}
