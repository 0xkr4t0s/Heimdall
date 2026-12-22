//! Case summaries and next-step suggestions (AI-003, AI-004), ported from `api/routes/ai.py`:
//! `POST` starts the job of one `ai_summary` or `ai_suggest` run, `GET` gives the newest result and
//! a job still under way.
//!
//! They live here and not in a domain crate because they read the results as the adapters' own types
//! (docs/02 §5.1): a stored result that doesn't read as one is a 500, as it was in Python.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::pystr;
use heimdall_adapters::ai_suggest::{PivotSuggestions, Suggestion};
use heimdall_adapters::ai_summary::CaseSummary;
use heimdall_graph::routes::output;
use heimdall_http::body::NOT_AN_OBJECT;
use heimdall_http::{FieldError, PathParams, Problem, RawBody};
use heimdall_jobs::adapter_state::adapter_state;
use heimdall_jobs::error::JobError;
use heimdall_jobs::findings::covers;
use heimdall_jobs::service::{self, JobRequest};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::state::AppState;

/// The adapter a summary job runs, and the kind of its result.
const SUMMARY: (&str, &str) = ("ai_summary", "CaseSummary");
/// The adapter a suggestions job runs, and the kind of its result.
const SUGGEST: (&str, &str) = ("ai_suggest", "PivotSuggestions");

/// The four routes, without `/api`; the caller puts them behind the operator check.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/cases/{case_id}/ai/summary", post(summarise_case).get(latest_summary))
        .route("/cases/{case_id}/ai/suggestions", post(suggest_next_steps).get(latest_suggestions))
}

/// A route's failure: a problem, or a job operation's refusal or failure.
enum Fail {
    Problem(Problem),
    Job(JobError),
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<JobError> for Fail {
    fn from(e: JobError) -> Self {
        Self::Job(e)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self::Job(e.into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Job(e) => e.into_response(),
        }
    }
}

type Answer = Result<Response, Fail>;

fn case_id(path: &PathParams) -> String {
    path.get("case_id").unwrap_or_default().to_owned()
}

/// `body: CaseInput | None = None`: no body and `null` are the defaults.
fn read_case_input(raw: &RawBody) -> Result<CaseInput, Problem> {
    let object = match raw {
        RawBody::Missing | RawBody::Json(Value::Null) => return Ok(CaseInput::default()),
        RawBody::Json(Value::Object(object)) => object,
        _ => return Err(Problem::invalid(vec![FieldError::new(["body"], NOT_AN_OBJECT)])),
    };
    let refused = |msg: &str| Problem::invalid(vec![FieldError::new(["body", "focus"], msg)]);
    match object.get("focus") {
        None => Ok(CaseInput::default()),
        Some(Value::String(s)) if pystr::len(s) <= 500 => Ok(CaseInput { focus: s.clone() }),
        Some(Value::String(_)) => Err(refused("String should have at most 500 characters")),
        Some(_) => Err(refused("Input should be a valid string")),
    }
}

// ---------- starting a job ----------

async fn start(state: &AppState, case_id: String, adapter: &str, recipe: &str, input: CaseInput) -> Answer {
    let policy = {
        let mut conn = state.db.acquire().await?;
        sqlx::query_scalar!(r#"SELECT llm_policy FROM core."case" WHERE id = $1"#, case_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| Problem::new(404, "case not found"))?
    };
    if !matches!(policy.as_str(), "hosted" | "local_only") {
        return Err(Problem::new(409, "AI is turned off for this case; change its LLM policy first").into());
    }
    let req = JobRequest {
        case_id,
        adapters: vec![adapter.to_owned()],
        input: Map::from_iter([("focus".to_owned(), json!(input.focus))]),
        recipe: Some(recipe.to_owned()),
        ..JobRequest::default()
    };
    let job =
        service::create_job(&state.db, &state.redis, state.enqueuer.as_ref(), &state.registry, &req).await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id})))
}

/// Summarises the case's current findings: a job of one `ai_summary` run (recipe `case_summary`).
/// Every point cites the statements and notes behind it (AI-002). 409 when the case's `llm_policy`
/// is `disabled`.
async fn summarise_case(State(state): State<AppState>, path: PathParams, raw: RawBody) -> Answer {
    start(&state, case_id(&path), SUMMARY.0, "case_summary", read_case_input(&raw)?).await
}

/// Suggests the next adapter runs: a job of one `ai_suggest` run (recipe `pivot_suggestions`). The
/// model chooses among the case's pivots that haven't run yet.
async fn suggest_next_steps(State(state): State<AppState>, path: PathParams, raw: RawBody) -> Answer {
    start(&state, case_id(&path), SUGGEST.0, "pivot_suggestions", read_case_input(&raw)?).await
}

// ---------- the newest result ----------

/// A generated result with the run that made it (`Generated` and the adapter's result).
#[derive(Serialize)]
struct Generated<T> {
    job_id: String,
    run_id: String,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
    #[serde(flatten)]
    result: T,
}

/// `LatestSummary` and `LatestSuggestions`.
#[derive(Serialize)]
struct Latest<T> {
    latest: Option<Generated<T>>,
    pending_job_id: Option<String>,
}

async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<(), Fail> {
    sqlx::query_scalar!(r#"SELECT id FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Problem::new(404, "case not found"))?;
    Ok(())
}

/// The newest result of `kind` an adapter's run left in the case.
async fn newest<T: DeserializeOwned>(
    conn: &mut PgConnection,
    case_id: &str,
    (adapter, kind): (&str, &str),
) -> Result<Option<Generated<T>>, Fail> {
    let row = sqlx::query!(
        "SELECT r.payload, r.run_id, r.created_at, a.job_id
         FROM jobs.run_result r
         JOIN jobs.adapter_run a ON a.id = r.run_id
         JOIN jobs.job j ON j.id = a.job_id
         WHERE j.case_id = $1 AND a.adapter = $2 AND r.kind = $3
         ORDER BY r.created_at DESC, r.id DESC
         LIMIT 1",
        case_id,
        adapter,
        kind,
    )
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let result = serde_json::from_value(row.payload)
        .map_err(|e| JobError::Internal(format!("run {}: stored {kind} can't be read: {e}", row.run_id)))?;
    Ok(Some(Generated { job_id: row.job_id, run_id: row.run_id, created_at: row.created_at, result }))
}

/// The newest job of this adapter in the case that is still queued or running.
async fn pending(conn: &mut PgConnection, case_id: &str, adapter: &str) -> Result<Option<String>, Fail> {
    Ok(sqlx::query_scalar!(
        "SELECT j.id FROM jobs.job j
         JOIN jobs.adapter_run a ON a.job_id = j.id
         WHERE j.case_id = $1 AND a.adapter = $2 AND a.status IN ('queued', 'running')
         ORDER BY j.created_at DESC
         LIMIT 1",
        case_id,
        adapter,
    )
    .fetch_optional(conn)
    .await?)
}

/// The newest case summary, and a summary job still running, if any.
async fn latest_summary(State(state): State<AppState>, path: PathParams) -> Answer {
    let case_id = case_id(&path);
    let mut conn = state.db.acquire().await?;
    case_exists(&mut conn, &case_id).await?;
    let latest = newest::<CaseSummary>(&mut conn, &case_id, SUMMARY).await?;
    let pending_job_id = pending(&mut conn, &case_id, SUMMARY.0).await?;
    Ok(output::json(StatusCode::OK, &Latest { latest, pending_job_id }))
}

/// `NextStepOut`: a suggestion, whether its adapter is on now, and the job started from it since.
#[derive(Serialize)]
struct NextStep {
    #[serde(flatten)]
    suggestion: Suggestion,
    enabled: bool,
    off_reason: Option<String>,
    started_job_id: Option<String>,
    started_status: Option<String>,
}

/// `GeneratedSuggestions`' own part: the stored result with its suggestions as [`NextStep`]s.
#[derive(Serialize)]
struct NextSteps {
    provider: Option<String>,
    model: Option<String>,
    prompt: Option<String>,
    focus: String,
    options: usize,
    entities: usize,
    entities_total: i64,
    notes: usize,
    notes_total: i64,
    truncated: bool,
    suggestions: Vec<NextStep>,
    dropped: Vec<String>,
}

/// The newest suggestions, each with whether its adapter is on now and the job started from it
/// since, if any; and a suggestions job still running.
async fn latest_suggestions(State(state): State<AppState>, path: PathParams) -> Answer {
    let case_id = case_id(&path);
    let mut conn = state.db.acquire().await?;
    case_exists(&mut conn, &case_id).await?;
    let pending_job_id = pending(&mut conn, &case_id, SUGGEST.0).await?;
    let latest = match newest::<PivotSuggestions>(&mut conn, &case_id, SUGGEST).await? {
        None => None,
        Some(Generated { job_id, run_id, created_at, result }) => {
            let result = next_steps(&mut conn, &state, &case_id, created_at, result).await?;
            Some(Generated { job_id, run_id, created_at, result })
        }
    };
    Ok(output::json(StatusCode::OK, &Latest { latest, pending_job_id }))
}

async fn next_steps(
    conn: &mut PgConnection,
    state: &AppState,
    case_id: &str,
    since: OffsetDateTime,
    made: PivotSuggestions,
) -> Result<NextSteps, Fail> {
    let adapters: Vec<String> = made.suggestions.iter().map(|s| s.adapter.clone()).collect();
    let runs = sqlx::query!(
        "SELECT a.adapter, a.input, a.status, j.id AS job_id
         FROM jobs.adapter_run a
         JOIN jobs.job j ON j.id = a.job_id
         WHERE j.case_id = $1 AND j.created_at >= $2 AND a.adapter = ANY($3)
         ORDER BY j.created_at DESC",
        case_id,
        since,
        &adapters,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut suggestions = Vec::with_capacity(made.suggestions.len());
    for suggestion in made.suggestions {
        let on = match state.registry.get(&suggestion.adapter) {
            Some(reg) => Some(adapter_state(&mut *conn, reg).await?),
            None => None,
        };
        let started = runs.iter().find(|r| {
            r.adapter == suggestion.adapter
                && r.input.as_object().is_some_and(|input| covers(input, &suggestion.input))
        });
        suggestions.push(NextStep {
            enabled: on.as_ref().is_some_and(|s| s.enabled),
            off_reason: on.map_or_else(|| Some("no such adapter any more".to_owned()), |s| s.reason),
            started_job_id: started.map(|r| r.job_id.clone()),
            started_status: started.map(|r| r.status.clone()),
            suggestion,
        });
    }
    Ok(NextSteps {
        provider: made.provider,
        model: made.model,
        prompt: made.prompt,
        focus: made.focus,
        options: made.options,
        entities: made.entities,
        entities_total: made.entities_total,
        notes: made.notes,
        notes_total: made.notes_total,
        truncated: made.truncated,
        suggestions,
        dropped: made.dropped,
    })
}
