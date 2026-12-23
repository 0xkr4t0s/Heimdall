//! The jobs, captures, adapters, pivots and extraction routes, ported from `api/routes/jobs.py`,
//! `api/routes/adapters.py`, `GET /entities/{id}/pivots` of `api/routes/graph.py` and
//! `POST /cases/{id}/ai/extract` of `api/routes/ai.py` (07 §2, §4). `GET /evidence/{sha256}/tools`
//! (UI-011) is new in Rust.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python routers' `RequireOperator`), security headers and fallbacks. Errors are problem details
//! with the Python texts; an unexpected failure is Starlette's plain-text 500.

mod adapters;
mod evidence;
mod extract;
mod jobs;

pub use extract::EXTRACT_ADAPTER;
pub use jobs::job_out;

use std::sync::Arc;

use axum::Router;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use heimdall_adapter_sdk::Registry;
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_http::Problem;
use heimdall_store::Database;
use redis::aio::ConnectionManager;

use crate::agent::AgentHook;
use crate::error::{JobError, internal_error};
use crate::queue::Enqueuer;

/// What the routes need.
#[derive(Clone)]
pub struct JobsState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    /// For the event stream's subscriptions (a connection manager can't subscribe).
    pub pubsub: redis::Client,
    pub enqueuer: Arc<dyn Enqueuer>,
    pub registry: Arc<Registry>,
    pub settings: Arc<Settings>,
    /// Where a note's snapshot is stored when it is extracted from.
    pub store: FilesystemBlobStore,
    /// The geolocation agent runtime, told when a cancel ends an investigation's job.
    pub agent: Arc<dyn AgentHook>,
}

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: JobsState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/cases/{case_id}/jobs", post(jobs::create_job).get(jobs::list_jobs))
        .route("/cases/{case_id}/captures", post(jobs::create_capture))
        .route("/jobs/{job_id}", get(jobs::get_job))
        .route("/jobs/{job_id}/cancel", post(jobs::cancel_job))
        .route("/runs/{run_id}/resume", post(jobs::resume_run))
        .route("/jobs/{job_id}/results", get(jobs::job_results))
        .route("/jobs/{job_id}/events", get(jobs::job_events))
        .route("/adapters", get(adapters::list_adapters))
        .route("/adapters/{name}", patch(adapters::update_adapter))
        .route("/entities/{entity_id}/pivots", get(extract::list_pivots))
        .route("/evidence/{sha256}/tools", get(evidence::list_evidence_tools))
        .route("/cases/{case_id}/ai/extract", post(extract::extract_entities))
        .with_state(state)
}

/// A route's failure: a problem, or a plain 500.
pub(crate) enum Fail {
    Problem(Problem),
    Internal(String),
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<JobError> for Fail {
    fn from(err: JobError) -> Self {
        match err.problem() {
            Some(p) => Self::Problem(p),
            None => Self::Internal(err.to_string()),
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<redis::RedisError> for Fail {
    fn from(err: redis::RedisError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal(message) => {
                tracing::error!(module = "jobs.routes", error = %message, "jobs.route_failed");
                internal_error()
            }
        }
    }
}

pub(crate) type Answer = Result<Response, Fail>;
