//! The agent's control routes (GEO-011, GEO-014; 13 §4, §6), ported from the agent section of
//! `api/routes/geoint.py`: run, next round, pause, resume, cancel, allow and withdraw outside tools,
//! and the tools on offer. New in Rust: an investigation's session and its budget (AI-012), and the
//! release of calls held for private details of the case (AI-013), and case investigations with the
//! decision on their plan (AI-009, GEO-026).
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer, security
//! headers and fallbacks, beside `heimdall_geoint::router`. Each operation is one transaction of the
//! runtime. Errors are problem details with the Python texts; an unexpected failure is Starlette's
//! plain-text 500.

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRef, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_geoint::service::{GeointError, NewCaseInvestigation};
use heimdall_geoint_types::{MAX_CALLS_PER_ROUND, Mode};
use heimdall_graph::routes::output;
use heimdall_http::{PathParams, Problem};
use serde_json::{Value, json};

use crate::runtime::{AgentRuntime, PlanDecision};
use crate::session::control::BudgetIn;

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
        .route("/geoint/investigations/{investigation_id}/held/release", post(release_held))
        .route("/geoint/investigations/{investigation_id}/plan/approve", post(approve_plan))
        .route("/geoint/investigations/{investigation_id}/plan/send-back", post(send_back_plan))
        .route("/cases/{case_id}/investigations", get(list_investigations).post(open_investigation))
        .route("/geoint/investigations/{investigation_id}/tools", get(agent_tools))
        .route(
            "/geoint/investigations/{investigation_id}/session",
            get(get_session).patch(update_session_budget).delete(end_session),
        )
}

/// The OpenAPI part of these routes, as the frozen document (`frontend/src/api/openapi.json`) has
/// it: their paths and the schemas they use.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// The part for the routes the Python API never had: the session, the release of held calls, and case
/// investigations.
pub fn openapi_added() -> Value {
    serde_json::from_str(include_str!("../data/openapi_added.json")).unwrap_or(Value::Null)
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

/// What a release names.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseIn {
    calls: Vec<String>,
}

/// `POST .../held/release`: let calls send the private details of the case they are held for.
async fn release_held(State(st): State<AgentRoutes>, path: PathParams, body: Bytes) -> Response {
    match serde_json::from_slice::<ReleaseIn>(&body) {
        Ok(ReleaseIn { calls }) if (1..=MAX_CALLS_PER_ROUND).contains(&calls.len()) => {
            answer(st.runtime.release_held(&id(&path), calls).await)
        }
        Ok(_) => Problem::new(422, format!("calls names 1 to {MAX_CALLS_PER_ROUND} calls")).into_response(),
        Err(why) => Problem::new(422, why.to_string()).into_response(),
    }
}

/// The most the operator writes in a goal or with a decision, in characters.
const WORDS: usize = 4000;
const TITLE: usize = 200;

/// What an approval names.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanApprovalIn {
    plan: String,
    #[serde(default)]
    leave_out: Vec<usize>,
    #[serde(default)]
    note: String,
}

/// What a plan that is sent back comes with.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanReturnIn {
    plan: String,
    note: String,
}

fn wrong(why: impl Into<String>) -> Response {
    Problem::new(422, why).into_response()
}

fn too_long(name: &str, text: &str, most: usize) -> Option<Response> {
    (text.chars().count() > most).then(|| wrong(format!("{name} has at most {most} characters")))
}

/// `POST .../plan/approve`: run the plan, without the steps left out.
async fn approve_plan(State(st): State<AgentRoutes>, path: PathParams, body: Bytes) -> Response {
    match serde_json::from_slice::<PlanApprovalIn>(&body) {
        Ok(PlanApprovalIn { plan, leave_out, note }) => match too_long("note", &note, WORDS) {
            Some(refused) => refused,
            None => {
                let decision = PlanDecision::Approve { plan, leave_out, note };
                answer(st.runtime.decide_plan(&id(&path), decision).await)
            }
        },
        Err(why) => wrong(why.to_string()),
    }
}

/// `POST .../plan/send-back`: ask for another plan.
async fn send_back_plan(State(st): State<AgentRoutes>, path: PathParams, body: Bytes) -> Response {
    match serde_json::from_slice::<PlanReturnIn>(&body) {
        Ok(PlanReturnIn { note, .. }) if note.trim().is_empty() => wrong("note says what to do differently"),
        Ok(PlanReturnIn { plan, note }) => match too_long("note", &note, WORDS) {
            Some(refused) => refused,
            None => answer(st.runtime.decide_plan(&id(&path), PlanDecision::SendBack { plan, note }).await),
        },
        Err(why) => wrong(why.to_string()),
    }
}

/// What a case investigation is opened with.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseInvestigationIn {
    #[serde(default)]
    goal: String,
    #[serde(default)]
    subject_sha256: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    mode: Option<String>,
}

/// `POST /cases/{case_id}/investigations`: an investigation of a goal or a text. Nothing runs yet.
async fn open_investigation(State(st): State<AgentRoutes>, path: PathParams, body: Bytes) -> Response {
    let given: CaseInvestigationIn = match serde_json::from_slice(&body) {
        Ok(given) => given,
        Err(why) => return wrong(why.to_string()),
    };
    if let Some(refused) =
        too_long("goal", &given.goal, WORDS).or_else(|| too_long("title", &given.title, TITLE))
    {
        return refused;
    }
    let mode = given.mode.unwrap_or_else(|| "autopilot".to_owned());
    if mode.parse::<Mode>().is_err() {
        return wrong("mode is step or autopilot");
    }
    let new = NewCaseInvestigation {
        goal: given.goal,
        subject_sha256: given.subject_sha256,
        title: given.title,
        mode,
    };
    let case_id = path.get("case_id").unwrap_or_default();
    match st.runtime.open_case_investigation(case_id, &new).await {
        Ok(view) => output::json(StatusCode::CREATED, &view),
        Err(why) => answer::<()>(Err(why)),
    }
}

/// `GET /cases/{case_id}/investigations`: most recently changed first.
async fn list_investigations(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    let items = st.runtime.case_investigations(path.get("case_id").unwrap_or_default()).await;
    answer(items.map(|items| json!({ "items": items })))
}

/// `GET .../tools`: what the agent is offered now and what is left of the budget.
async fn agent_tools(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.tools(&id(&path), None).await)
}

/// `GET .../session`: the newest session, and what the investigation's sessions have used.
async fn get_session(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.session(&id(&path)).await)
}

/// `PATCH .../session`: what the investigation's sessions may spend.
async fn update_session_budget(State(st): State<AgentRoutes>, path: PathParams, body: Bytes) -> Response {
    match BudgetIn::read(&body) {
        Ok(budget) => answer(st.runtime.set_session_budget(&id(&path), budget).await),
        Err(why) => Problem::new(422, why).into_response(),
    }
}

/// `DELETE .../session`: the next run opens a new conversation.
async fn end_session(State(st): State<AgentRoutes>, path: PathParams) -> Response {
    answer(st.runtime.end_session(&id(&path)).await)
}
