//! `/nearby` (docs/07 §2): [`router`] is mounted by `heimdall-api` under `/api`, behind its operator
//! sign-in layer.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_adapter_sdk::Registry;
use heimdall_graph::routes::output;
use heimdall_http::body::RawBody;
use heimdall_http::{FieldError, PathParams, Problem, Validator};
use heimdall_jobs::JobError;
use heimdall_jobs::error::internal_error;
use heimdall_jobs::models::now;
use heimdall_jobs::queue::Enqueuer;
use heimdall_jobs::service::launch_job;
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use crate::ask::{self, SOURCES};
use crate::question::{Fault, Question, Raw};

/// What the routes need.
#[derive(Clone)]
pub struct NearbyState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    pub registry: Arc<Registry>,
    pub enqueuer: Arc<dyn Enqueuer>,
}

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: NearbyState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/nearby", post(search))
        .route("/nearby/{job_id}", get(read_job))
        .route("/cases/{case_id}/nearby", post(start))
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas), which `heimdall-api` merges.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

enum Fail {
    Problem(Problem),
    Internal(JobError),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<JobError> for Fail {
    fn from(error: JobError) -> Self {
        error.problem().map_or(Self::Internal(error), Self::Problem)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(problem) => problem.into_response(),
            Self::Internal(error) => {
                tracing::error!(module = "nearby", %error, "nearby.route_failed");
                internal_error()
            }
        }
    }
}

type Answer = Result<Response, Fail>;

/// One view of the database for everything an answer is put together from.
async fn snapshot(db: &Database) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    Ok(tx)
}

fn question(raw: Raw) -> Result<Question, Fail> {
    Question::read(raw, now()).map_err(|faults| {
        let errors: Vec<FieldError> = faults.into_iter().map(Fault::in_body).collect();
        Problem::invalid(errors).into()
    })
}

/// What Heimdall already holds about a place and a window, of every case (GEO-030). Asks nobody.
async fn search(State(state): State<NearbyState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<Raw>(&raw);
    v.finish()?;
    let q = question(input.ok_or_else(|| Problem::new(422, "Validation Error"))?)?;
    let mut tx = snapshot(&state.db).await?;
    let answer = crate::held(&mut tx, &q, None, now()).await?;
    Ok(output::json(StatusCode::OK, &answer))
}

/// Asks the outside sources, as one job of the case with a run for each (GEO-030).
async fn start(State(state): State<NearbyState>, path: PathParams, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<Raw>(&raw);
    v.finish()?;
    let input = input.ok_or_else(|| Problem::new(422, "Validation Error"))?;
    let chosen = input.sources.clone();
    let q = question(input)?;
    if let Some(chosen) = &chosen {
        let unknown = chosen.iter().find(|name| !SOURCES.iter().any(|(s, _)| s == name));
        let fault = match unknown {
            Some(name) => Some(format!("no such source: {name}")),
            None if chosen.is_empty() => Some("choose at least one".to_owned()),
            None => None,
        };
        if let Some(msg) = fault {
            return Err(Problem::invalid(vec![Fault::at("sources", msg).in_body()]).into());
        }
    }
    let case_id = path.get("case_id").unwrap_or_default();
    let mut tx = state.db.begin().await?;
    let staged = ask::stage(&mut tx, &state.registry, case_id, &q, chosen.as_deref(), now()).await?;
    let answer = ask::found(&mut tx, &staged.job.id, now()).await?;
    tx.commit().await?;
    launch_job(&state.redis, state.enqueuer.as_ref(), &staged).await?;
    Ok(output::json(StatusCode::ACCEPTED, &answer))
}

/// What the runs of such a job found so far, and how each source did.
async fn read_job(State(state): State<NearbyState>, path: PathParams) -> Answer {
    let mut tx = snapshot(&state.db).await?;
    let found = ask::found(&mut tx, path.get("job_id").unwrap_or_default(), now()).await?;
    let answer = found.ok_or_else(|| Problem::new(404, "no such search"))?;
    Ok(output::json(StatusCode::OK, &answer))
}
