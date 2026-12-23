//! Decisions on AI proposals (UI-014): several at once, the ones that stand, and undoing one.

use axum::extract::State;
use axum::http::StatusCode;
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, Validator};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;

use super::graph::OPERATOR;
use super::input::{Body, DecideIn};
use super::output::{self, Pairs};
use super::proposals::meta_text;
use super::{Answer, Fail, begin, commit, path_param, require_case};
use crate::decisions::{self, Decided, Decision, MAX_DECISIONS};

#[derive(Serialize)]
struct DecidedStatement<'a> {
    id: i64,
    prop: &'a str,
    prop_type: &'a str,
    value: &'a str,
    evidence_sha256: Option<&'a str>,
    #[serde(serialize_with = "output::real")]
    confidence: f32,
    #[serde(serialize_with = "output::opt_jsonb")]
    ai_meta: Option<Value>,
    accepted: bool,
    /// The operator's value in its place.
    edited_to: Option<&'a str>,
}

/// As `ProposalOut`, with what became of it.
#[derive(Serialize)]
struct DecidedOut<'a> {
    id: &'a str,
    run_id: &'a str,
    entity_id: &'a str,
    entity_schema: &'a str,
    caption: &'a str,
    adapter: Option<&'a str>,
    model: Option<&'a str>,
    prompt: Option<&'a str>,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
    came_along: bool,
    brought_in: bool,
    statements: Vec<DecidedStatement<'a>>,
    targets: Pairs<'a, String>,
}

impl<'a> DecidedOut<'a> {
    fn of(d: &'a Decided) -> Result<Self, Fail> {
        let p = &d.proposal;
        let meta = p.statements.first().and_then(|st| st.ai_meta.as_ref()).filter(|m| m.is_object());
        Ok(Self {
            id: &p.id,
            run_id: &p.run_id,
            entity_id: &p.entity.id,
            entity_schema: &p.entity.schema,
            caption: &p.preview_caption,
            adapter: p.adapter.as_deref(),
            model: meta_text(meta, "model")?,
            prompt: meta_text(meta, "prompt")?,
            created_at: p.created_at,
            came_along: d.came_along,
            brought_in: d.brought_in,
            statements: p
                .statements
                .iter()
                .map(|st| DecidedStatement {
                    id: st.id,
                    prop: &st.prop,
                    prop_type: &st.prop_type,
                    value: &st.value,
                    evidence_sha256: st.evidence_sha256.as_deref(),
                    confidence: st.confidence,
                    ai_meta: st.ai_meta.clone(),
                    accepted: st.ai_status.as_deref() == Some("accepted"),
                    edited_to: d.edits.get(&st.id).map(String::as_str),
                })
                .collect(),
            targets: Pairs(&p.targets),
        })
    }
}

#[derive(Serialize)]
struct DecisionOut<'a> {
    id: &'a str,
    action: &'static str,
    #[serde(serialize_with = "output::time")]
    decided_at: OffsetDateTime,
    merged: usize,
    proposals: Vec<DecidedOut<'a>>,
}

impl<'a> DecisionOut<'a> {
    fn of(d: &'a Decision) -> Result<Self, Fail> {
        Ok(Self {
            id: &d.id,
            action: d.action.as_str(),
            decided_at: d.decided_at,
            merged: d.merged,
            proposals: d.proposals.iter().map(DecidedOut::of).collect::<Result<_, _>>()?,
        })
    }
}

#[derive(Serialize)]
struct DecisionList<'a> {
    items: Vec<DecisionOut<'a>>,
}

/// `GET /cases/{case_id}/ai/decisions`: the decisions on the case's proposals that stand, newest first.
pub(super) async fn list_decisions(
    State(db): State<Database>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let case_id = path_param(&path, "case_id");
    let max = i64::try_from(MAX_DECISIONS).unwrap_or(i64::MAX);
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(max));
    v.finish()?;
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let found = decisions::list(&mut tx, &case_id, usize::try_from(limit).unwrap_or(1)).await?;
    commit(tx).await?;
    let items = found.iter().map(DecisionOut::of).collect::<Result<_, _>>()?;
    Ok(output::json(StatusCode::OK, &DecisionList { items }))
}

#[derive(Serialize)]
struct RefusedOut<'a> {
    id: &'a str,
    detail: &'a str,
}

#[derive(Serialize)]
struct DecideOut<'a> {
    decision: DecisionOut<'a>,
    refused: Vec<RefusedOut<'a>>,
}

/// `POST /cases/{case_id}/ai/decisions`: accept or reject proposals as one decision. Those that can't be
/// decided stay open and are named; when none can, the answer is the first one's problem.
pub(super) async fn decide_proposals(State(db): State<Database>, path: PathParams, body: Body) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let input = DecideIn::read(&mut v, &body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let (decision, refused) =
        decisions::decide(&mut tx, &case_id, input.action, &input.proposals, OPERATOR).await?;
    commit(tx).await?;
    let refused = refused.iter().map(|r| RefusedOut { id: &r.proposal_id, detail: &r.detail }).collect();
    Ok(output::json(StatusCode::OK, &DecideOut { decision: DecisionOut::of(&decision)?, refused }))
}

#[derive(Serialize)]
struct UndoneOut<'a> {
    id: &'a str,
    proposal_ids: &'a [String],
    unmerged: usize,
}

/// `POST /ai/decisions/{decision_id}/undo`: take a decision back. 409 with the reason once something was
/// built on it.
pub(super) async fn undo_decision(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = begin(&db).await?;
    let done = decisions::undo(&mut tx, &path_param(&path, "decision_id"), OPERATOR).await?;
    commit(tx).await?;
    let out = UndoneOut { id: &done.decision_id, proposal_ids: &done.proposal_ids, unmerged: done.unmerged };
    Ok(output::json(StatusCode::OK, &out))
}
