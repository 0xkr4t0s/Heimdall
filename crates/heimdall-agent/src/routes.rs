//! The agent's control routes (GEO-011, GEO-014; 13 §4, §6), ported from the agent section of
//! `api/routes/geoint.py`: run, next round, pause, resume, cancel, allow and withdraw outside tools,
//! and the tools on offer.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer, security
//! headers and fallbacks, beside `heimdall_geoint::router`. Each operation is one transaction of the
//! runtime. Errors are problem details with the Python texts; an unexpected failure is Starlette's
//! plain-text 500.

use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_geoint::service::GeointError;
use heimdall_graph::routes::output;
use heimdall_http::{PathParams, Problem};
use serde_json::Value;

use crate::runtime::AgentRuntime;

/// What the routes need from the application state.
#[derive(Clone)]
pub struct AgentRoutes {
    pub runtime: Arc<AgentRuntime>,
}

/// The routes, for a state that holds [`AgentRoutes`].
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AgentRoutes: FromRef<S>,
{
    Router::new()
        .route("/geoint/investigations/{investigation_id}/run", post(run_agent))
        .route("/geoint/investigations/{investigation_id}/next", post(next_round))
        .route("/geoint/investigations/{investigation_id}/pause", post(pause_agent))
        .route("/geoint/investigations/{investigation_id}/resume", post(resume_agent))
        .route("/geoint/investigations/{investigation_id}/cancel", post(cancel_agent))
        .route("/geoint/investigations/{investigation_id}/outside-tools/allow", post(allow_outside_tools))
        .route(
            "/geoint/investigations/{investigation_id}/outside-tools/withdraw",
            post(withdraw_outside_tools),
        )
        .route("/geoint/investigations/{investigation_id}/tools", get(agent_tools))
}

/// The OpenAPI part of these routes, as the frozen document (`frontend/src/api/openapi.json`) has
/// it: their paths and the schemas they use.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

fn answer<T: serde::Serialize>(result: Result<T, GeointError>) -> Response {
    match result {
        Ok(value) => output::json(StatusCode::OK, &value),
        Err(GeointError::Refused { status, detail }) => Problem::new(status, detail).into_response(),
        Err(other) => {
            tracing::error!(error = %other, "agent route failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Internal Server Error",
            )
                .into_response()
        }
    }
}

fn id(path: &PathParams) -> String {
    path.get("investigation_id").unwrap_or_default().to_owned()
}

/// `POST .../run`: start the agent in the investigation's mode. 409 when it is already running, a
/// budget is used up, or AI is off for the case.
async fn run_agent(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.start(&id(&path)).await)
}

/// `POST .../next`: exactly one more round, then wait.
async fn next_round(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.next_round(&id(&path)).await)
}

/// `POST .../pause`: start nothing new.
async fn pause_agent(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.pause(&id(&path)).await)
}

/// `POST .../resume`: carry on after a pause or a wait.
async fn resume_agent(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.resume(&id(&path)).await)
}

/// `POST .../cancel`: stop now.
async fn cancel_agent(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.cancel(&id(&path)).await)
}

/// `POST .../outside-tools/allow`: the one approval per investigation.
async fn allow_outside_tools(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.allow_outside_tools(&id(&path)).await)
}

/// `POST .../outside-tools/withdraw`: take the approval back.
async fn withdraw_outside_tools(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.withdraw_outside_tools(&id(&path)).await)
}

/// `GET .../tools`: what the agent is offered now and what is left of the budget.
async fn agent_tools(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.tools(&id(&path), None).await)
}
