//! The geolocation routes that act as the operator on an investigation (GEO-010, 13 §3, §7), ported
//! from `api/routes/geoint.py`: open, list, read, change, the trail, the candidate space, feedback,
//! clues, decisions and candidates.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python router's `RequireOperator`), security headers and fallbacks. Each request runs in one
//! transaction, committed when the handler succeeds and rolled back on any error. Errors are problem
//! details with the Python texts; an unexpected failure is Starlette's plain-text 500.
//!
//! The agent's control routes (`run`, `next`, `pause`, `resume`, `cancel`, `outside-tools/*`,
//! `tools`) belong to the agent runtime (`heimdall-agent`, card R20), which adds them to its own
//! router. Two routes here hand over to it through [`AgentHook`]: closing an investigation whose
//! agent is busy, and confirming a candidate, ask the agent to advance (stop) once the change is
//! committed.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use heimdall_evidence::FilesystemBlobStore;
use heimdall_geoint_types::{Budget, CandidateIn, ClueIn, Phase, lax};
use heimdall_graph::routes::output;
use heimdall_http::problem::LocPart;
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, StrRule, Validator};
use heimdall_store::Database;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use crate::bundle::{self, BundleRequest};
use crate::check::{self, MarkIn};
use crate::input::{self, Body, to_value};
use crate::service::{self, Confirmation, GeointError, InvestigationChanges, NewInvestigation, Writer};

/// What the routes ask of the agent runtime (card R20): advance the investigation's agent after a
/// change that stops it. The reference's `AgentRuntime.advance` does nothing unless the agent was
/// running.
pub trait AgentHook: Send + Sync + 'static {
    fn advance<'a>(
        &'a self,
        investigation_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), GeointError>> + Send + 'a>>;
}

/// No agent runtime: advancing does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAgent;

impl AgentHook for NoAgent {
    fn advance<'a>(
        &'a self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), GeointError>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

/// What the routes need from the application state.
#[derive(Clone)]
pub struct GeointRoutes {
    /// The runtime role's pool.
    pub db: Database,
    /// Where a verification bundle's parts are read from and stored.
    pub store: FilesystemBlobStore,
    /// A new investigation's budget when the request names none (`HEIMDALL_GEOINT__*`).
    pub default_budget: Budget,
    pub agent: Arc<dyn AgentHook>,
}

impl GeointRoutes {
    /// The default budget from the settings.
    pub fn budget_of(settings: &heimdall_core::config::GeointSettings) -> Budget {
        Budget {
            max_rounds: i64::from(settings.max_rounds),
            max_tool_calls: i64::from(settings.max_tool_calls),
            max_input_tokens: i64::try_from(settings.max_input_tokens).unwrap_or(i64::MAX),
        }
    }
}

/// The routes, for a state that holds [`GeointRoutes`].
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    GeointRoutes: FromRef<S>,
{
    Router::new()
        .route("/cases/{case_id}/geoint/investigations", post(create_investigation).get(list_investigations))
        .route(
            "/geoint/investigations/{investigation_id}",
            get(get_investigation).patch(update_investigation),
        )
        .route("/geoint/investigations/{investigation_id}/steps", get(list_steps))
        .route("/geoint/investigations/{investigation_id}/space", get(get_space))
        .route("/geoint/investigations/{investigation_id}/feedback", post(add_feedback))
        .route("/geoint/investigations/{investigation_id}/clues", post(add_clue))
        .route("/geoint/clues/{clue_id}/decide", post(decide_clue))
        .route("/geoint/investigations/{investigation_id}/candidates", post(add_candidate))
        .route("/geoint/candidates/{candidate_id}/confirm", post(confirm_candidate))
        .route("/geoint/candidates/{candidate_id}/confirm-with-bundle", post(confirm_with_bundle))
        .route("/geoint/candidates/{candidate_id}/marks", get(list_marks))
        .route("/geoint/candidates/{candidate_id}/marks/{clue_id}", put(save_mark))
        .route("/geoint/candidates/{candidate_id}/reject", post(reject_candidate))
}

/// The OpenAPI part of these routes, as the frozen document (`frontend/src/api/openapi.json`) has
/// it: their paths and the schemas they use.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// The part for the marks of a check and for confirming with a verification bundle, which
/// `heimdall-api` merges.
pub fn openapi_added() -> Value {
    serde_json::from_str(include_str!("../data/openapi_added.json")).unwrap_or(Value::Null)
}

/// Why a route failed.
#[derive(Debug)]
enum Fail {
    Problem(Problem),
    Internal,
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<GeointError> for Fail {
    fn from(err: GeointError) -> Self {
        match err {
            GeointError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => {
                tracing::error!(error = %other, "geoint route failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(err: sqlx::Error) -> Self {
        GeointError::from(err).into()
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Internal Server Error",
            )
                .into_response(),
        }
    }
}

type Answer = Result<Response, Fail>;

async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>, Fail> {
    Ok(db.begin().await?)
}

fn param(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

fn sha256_query(v: &mut Validator, query: &QueryParams, name: &str) -> Option<String> {
    let value = v.opt_string(query.param(name), StrRule::any())?;
    if !(value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) {
        v.error(
            vec![LocPart::from("query"), LocPart::from(name)],
            "String should match pattern '^[0-9a-f]{64}$'",
        );
        return None;
    }
    Some(value)
}

fn default_mode() -> String {
    "autopilot".to_owned()
}

/// `InvestigationIn`, once checked.
#[derive(Deserialize)]
struct InvestigationIn {
    subject_sha256: String,
    #[serde(default)]
    subject_kind: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    budget: Option<Budget>,
}

/// `POST /cases/{case_id}/geoint/investigations`.
async fn create_investigation(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let case_id = param(&path, "case_id");
    let (body, _) = body.read::<InvestigationIn>(input::investigation_in)?;
    let new = NewInvestigation {
        subject_sha256: body.subject_sha256,
        subject_kind: body.subject_kind,
        title: body.title,
        mode: body.mode,
        budget: body.budget,
    };
    let mut tx = begin(&st.db).await?;
    let inv = service::create_investigation(&mut tx, &case_id, &new, &st.default_budget).await?;
    let view = inv.view()?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &view))
}

/// `GET /cases/{case_id}/geoint/investigations`: most recently changed first.
async fn list_investigations(State(st): State<GeointRoutes>, path: PathParams, query: QueryParams) -> Answer {
    let case_id = param(&path, "case_id");
    let mut v = Validator::new();
    let subject = sha256_query(&mut v, &query, "subject_sha256");
    v.finish()?;
    let mut tx = begin(&st.db).await?;
    let rows = service::list_investigations(&mut tx, &case_id, subject.as_deref()).await?;
    let items = rows.iter().map(service::Investigation::view).collect::<Result<Vec<_>, _>>()?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &json!({ "items": items })))
}

/// `GET /geoint/investigations/{investigation_id}`.
async fn get_investigation(State(st): State<GeointRoutes>, path: PathParams, query: QueryParams) -> Answer {
    let id = param(&path, "investigation_id");
    let mut v = Validator::new();
    let max_steps = v.int(query.param("max_steps"), IntRule::with_default(200).ge(0).le(1000));
    v.finish()?;
    let mut tx = begin(&st.db).await?;
    let state = service::read_state(&mut tx, &id, None, max_steps).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &state))
}

/// `InvestigationPatch`, once checked (null is left out, as `exclude_none` does).
#[derive(Deserialize)]
struct InvestigationPatch {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    budget: Option<Budget>,
    #[serde(default)]
    status: Option<String>,
}

/// `PATCH /geoint/investigations/{investigation_id}`: closing stops the agent.
async fn update_investigation(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "investigation_id");
    let (body, _) = body.read::<InvestigationPatch>(input::investigation_patch)?;
    let changes =
        InvestigationChanges { title: body.title, mode: body.mode, budget: body.budget, status: body.status };
    let mut tx = begin(&st.db).await?;
    let inv = service::update_investigation(&mut tx, &id, &changes).await?;
    let mut view = inv.view()?;
    tx.commit().await?;
    if view.status == "closed" && view.agent.phase != Phase::Idle {
        st.agent.advance(&id).await?;
        let mut conn = st.db.acquire().await?;
        view = service::get_investigation(&mut conn, &id).await?.view()?;
    }
    Ok(output::json(StatusCode::OK, &view))
}

/// `GET /geoint/investigations/{investigation_id}/steps`: oldest first, after `after_seq`.
async fn list_steps(State(st): State<GeointRoutes>, path: PathParams, query: QueryParams) -> Answer {
    let id = param(&path, "investigation_id");
    let mut v = Validator::new();
    let after_seq = v.int(query.param("after_seq"), IntRule::with_default(0).ge(0));
    let limit = v.int(query.param("limit"), IntRule::with_default(200).ge(1).le(1000));
    v.finish()?;
    let mut tx = begin(&st.db).await?;
    service::get_investigation(&mut tx, &id).await?;
    let items = service::list_steps(&mut tx, &id, after_seq, limit).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &json!({ "items": items })))
}

/// `GET /geoint/investigations/{investigation_id}/space`: the solver's pass with the space drawn.
async fn get_space(State(st): State<GeointRoutes>, path: PathParams) -> Answer {
    let id = param(&path, "investigation_id");
    let mut tx = begin(&st.db).await?;
    let (summary, geometry) = service::candidate_space(&mut tx, &id).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &json!({ "solver": summary, "geometry": geometry })))
}

#[derive(Deserialize)]
struct FeedbackIn {
    text: String,
}

/// `POST /geoint/investigations/{investigation_id}/feedback`.
async fn add_feedback(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "investigation_id");
    let (body, _) = body.read::<FeedbackIn>(input::feedback_in)?;
    let mut tx = begin(&st.db).await?;
    let step = service::add_feedback(&mut tx, &id, &body.text).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &step))
}

/// `POST /geoint/investigations/{investigation_id}/clues`: accepted as it is added.
async fn add_clue(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "investigation_id");
    let (clue, _) = body.read::<ClueIn>(input::clue_in)?;
    let mut tx = begin(&st.db).await?;
    let mut clues =
        service::add_clues(&mut tx, &id, std::slice::from_ref(&clue), &Writer::operator(), None).await?;
    tx.commit().await?;
    let clue = clues.pop().ok_or(Fail::Internal)?;
    Ok(output::json(StatusCode::CREATED, &clue))
}

/// The edit fields of `ClueDecision`, in its field order.
const EDIT_FIELDS: [&str; 6] = ["type", "value", "summary", "bbox", "confidence", "constraints"];

#[derive(Deserialize)]
struct ClueDecision {
    status: String,
}

/// `POST /geoint/clues/{clue_id}/decide`.
async fn decide_clue(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let clue_id = param(&path, "clue_id");
    let (decision, tree) = body.read::<ClueDecision>(input::clue_decision)?;
    let sent = to_value(&tree);
    let edits: Vec<(String, Value)> = EDIT_FIELDS
        .iter()
        .filter_map(|name| sent.get(*name).filter(|v| !v.is_null()).map(|v| ((*name).to_owned(), v.clone())))
        .collect();
    let mut tx = begin(&st.db).await?;
    let clue = service::decide_clue(&mut tx, &clue_id, &decision.status, &edits).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &clue))
}

/// `POST /geoint/investigations/{investigation_id}/candidates`.
async fn add_candidate(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "investigation_id");
    let (cand, _) = body.read::<CandidateIn>(input::candidate_in)?;
    let mut tx = begin(&st.db).await?;
    let mut cands =
        service::add_candidates(&mut tx, &id, std::slice::from_ref(&cand), &Writer::operator(), None, None)
            .await?;
    tx.commit().await?;
    let cand = cands.pop().ok_or(Fail::Internal)?;
    Ok(output::json(StatusCode::CREATED, &cand))
}

#[derive(Deserialize)]
struct CandidateConfirm {
    #[serde(default)]
    evidence_sha256: Option<String>,
    #[serde(default, deserialize_with = "lax::de_opt_f64")]
    accuracy_m: Option<f64>,
    #[serde(default)]
    label: Option<String>,
}

/// `POST /geoint/candidates/{candidate_id}/confirm`: the location enters the graph and the agent
/// stops.
async fn confirm_candidate(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "candidate_id");
    let (body, _) = body.read::<CandidateConfirm>(input::candidate_confirm)?;
    let how = Confirmation {
        evidence_sha256: body.evidence_sha256,
        accuracy_m: body.accuracy_m,
        label: body.label,
        ..Confirmation::default()
    };
    let mut tx = begin(&st.db).await?;
    let cand = service::confirm_candidate(&mut tx, &id, &how).await?;
    tx.commit().await?;
    st.agent.advance(&cand.investigation_id).await?;
    Ok(output::json(StatusCode::OK, &cand))
}

/// `BundleConfirm`, once checked.
#[derive(Deserialize)]
struct BundleConfirm {
    #[serde(default, deserialize_with = "lax::de_opt_f64")]
    accuracy_m: Option<f64>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    subject_frame_sha256: Option<String>,
    #[serde(default, deserialize_with = "lax::de_opt_vec_f64")]
    subject_box: Option<Vec<f64>>,
    #[serde(default)]
    reference_sha256: Option<String>,
    #[serde(default, deserialize_with = "lax::de_opt_vec_f64")]
    reference_box: Option<Vec<f64>>,
    #[serde(default)]
    note: String,
}

/// `POST /geoint/candidates/{candidate_id}/confirm-with-bundle`: the verification bundle is built and
/// captured, the location enters the graph citing it, and the agent stops.
async fn confirm_with_bundle(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "candidate_id");
    let (body, _) = body.read::<BundleConfirm>(input::bundle_confirm)?;
    let region = |r: Option<Vec<f64>>| r.and_then(|r| r.try_into().ok());
    let request = BundleRequest {
        accuracy_m: body.accuracy_m,
        label: body.label,
        subject_frame_sha256: body.subject_frame_sha256,
        subject_box: region(body.subject_box),
        reference_sha256: body.reference_sha256,
        reference_box: region(body.reference_box),
        note: body.note,
    };
    let (candidate, bundle) = bundle::confirm_with_bundle(&st.db, &st.store, &id, &request).await?;
    st.agent.advance(&candidate.investigation_id).await?;
    Ok(output::json(StatusCode::OK, &json!({ "candidate": candidate, "bundle": bundle })))
}

/// `GET /geoint/candidates/{candidate_id}/marks`: what the operator marked on a place so far.
async fn list_marks(State(st): State<GeointRoutes>, path: PathParams) -> Answer {
    let id = param(&path, "candidate_id");
    let mut conn = st.db.acquire().await?;
    let items = check::list_marks(&mut conn, &id).await?;
    Ok(output::json(StatusCode::OK, &json!({ "items": items })))
}

/// `PUT /geoint/candidates/{candidate_id}/marks/{clue_id}`: replaces what is marked for one clue.
async fn save_mark(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let (id, clue_id) = (param(&path, "candidate_id"), param(&path, "clue_id"));
    let (mark, _) = body.read::<MarkIn>(input::mark_in)?;
    let mut tx = begin(&st.db).await?;
    let mark = check::save_mark(&mut tx, &id, &clue_id, &mark).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &mark))
}

#[derive(Deserialize)]
struct CandidateReject {
    #[serde(default)]
    reason: String,
}

/// `POST /geoint/candidates/{candidate_id}/reject`.
async fn reject_candidate(State(st): State<GeointRoutes>, path: PathParams, body: Body) -> Answer {
    let id = param(&path, "candidate_id");
    let (body, _) = body.read::<CandidateReject>(input::candidate_reject)?;
    let mut tx = begin(&st.db).await?;
    let cand = service::reject_candidate(&mut tx, &id, &body.reason).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &cand))
}
