//! `/monitors`, `/monitor-kinds` and `/alerts` (docs/07 §2); [`rules`] has the rules' own, [`areas`] those of the area alerts. [`router`] is mounted by `heimdall-api`
//! under `/api`, behind its operator sign-in layer. The routes never start a check themselves beyond
//! staging it as a job; the workers do the rest.

mod areas;
mod rules;

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use heimdall_adapter_sdk::Registry;
use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::input::datetime;
use heimdall_graph::routes::output::{self, pydantic_time};
use heimdall_http::body::{RawBody, lax};
use heimdall_http::problem::LocPart;
use heimdall_http::{IntRule, Page, PathParams, Problem, QueryParams, StrRule, Validator};
use heimdall_http::{decode_cursor, encode_cursor};
use heimdall_jobs::error::internal_error;
use heimdall_jobs::models::now;
use heimdall_jobs::queue::Enqueuer;
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::alerts::{self, Alert, Filter};
use crate::engine::Engine;
use crate::media::Media;
use crate::rules::CheckRecipe;
use crate::schedule::{MAX_EVERY_S, MIN_EVERY_S};
use crate::store::{self, Monitor, MonitorPatch, NewMonitor};
use crate::watch::WATCHES;
use crate::{Error, Result};

/// Alerts one request can mark as seen.
const MAX_IDS: usize = 200;

/// What the routes need.
#[derive(Clone)]
pub struct MonitorsState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    pub registry: Arc<Registry>,
    pub enqueuer: Arc<dyn Enqueuer>,
    /// Checks what a rule would start a recipe with.
    pub check_recipe: CheckRecipe,
}

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: MonitorsState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/monitors", get(list_monitors).post(create_monitor))
        .route("/monitors/{monitor_id}", patch(update_monitor).delete(delete_monitor))
        .route("/monitors/{monitor_id}/check", post(check_monitor))
        .route("/monitor-kinds", get(list_monitor_kinds))
        .route("/alerts", get(list_alerts))
        .route("/alerts/seen", post(mark_alerts_seen))
        .merge(areas::router())
        .merge(rules::router())
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas), which `heimdall-api` merges.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

enum Fail {
    Problem(Problem),
    Internal(Error),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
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
                tracing::error!(module = "monitors", %error, "monitors.route_failed");
                internal_error()
            }
        }
    }
}

type Answer = Result<Response, Fail>;

fn monitor_id(path: &PathParams) -> String {
    path.get("monitor_id").unwrap_or_default().to_owned()
}

#[derive(Serialize)]
struct MonitorsOut {
    items: Vec<Monitor>,
}

/// The monitors of every case, or of one (CORE-008).
async fn list_monitors(State(state): State<MonitorsState>, query: QueryParams) -> Answer {
    let mut conn = state.db.acquire().await?;
    let items = store::list(&mut conn, query.get("case_id")).await?;
    Ok(output::json(StatusCode::OK, &MonitorsOut { items }))
}

fn check_name(v: &mut Validator, name: &str) {
    v.check(&["body", "name"], StrRule::any().min_length(1).max_length(200).check(name.trim()));
}

fn check_every(v: &mut Validator, every_s: i64) -> i32 {
    let rule = IntRule::required().ge(i64::from(MIN_EVERY_S)).le(i64::from(MAX_EVERY_S));
    let checked = v.check(&["body", "every_s"], rule.check(&every_s.to_string()));
    checked.and_then(|n| i32::try_from(n).ok()).unwrap_or(MIN_EVERY_S)
}

#[derive(Deserialize)]
struct MonitorIn {
    case_id: String,
    name: String,
    adapter: String,
    input: Map<String, Value>,
    #[serde(deserialize_with = "lax::int")]
    every_s: i64,
    #[serde(default)]
    severity: AlertSeverity,
    #[serde(default)]
    media: Option<Media>,
}

/// Watches something: its first check starts at once and records what is there now (CORE-008).
async fn create_monitor(State(state): State<MonitorsState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<MonitorIn>(&raw);
    let every_s = input.as_ref().map(|input| {
        check_name(&mut v, &input.name);
        check_every(&mut v, input.every_s)
    });
    v.finish()?;
    let (Some(input), Some(every_s)) = (input, every_s) else {
        return Err(Problem::invalid(Vec::new()).into());
    };
    let new = NewMonitor {
        case_id: input.case_id,
        name: input.name.trim().to_owned(),
        adapter: input.adapter,
        input: input.input,
        every_s,
        severity: input.severity,
        media: input.media,
    };
    let mut tx = state.db.begin().await?;
    let (id, staged) = store::create(&mut tx, &state.registry, new, now()).await?;
    tx.commit().await?;
    let engine = Engine {
        db: &state.db,
        redis: &state.redis,
        registry: &state.registry,
        enqueuer: state.enqueuer.as_ref(),
        // Only the worker's tick starts recipes.
        media: None,
    };
    engine.launch(&staged).await;
    show(&state, &id, StatusCode::CREATED).await
}

async fn show(state: &MonitorsState, id: &str, status: StatusCode) -> Answer {
    let monitor = store::get(&mut *state.db.acquire().await?, id).await?;
    Ok(output::json(status, &monitor))
}

#[derive(Deserialize)]
struct MonitorPatchIn {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "lax::opt_int")]
    every_s: Option<i64>,
    #[serde(default)]
    severity: Option<AlertSeverity>,
    #[serde(default)]
    media: Option<Media>,
    #[serde(default)]
    active: Option<bool>,
}

/// Renames, reschedules, pauses or resumes a monitor. A resumed one is checked at once.
async fn update_monitor(State(state): State<MonitorsState>, path: PathParams, raw: RawBody) -> Answer {
    let id = monitor_id(&path);
    let mut v = Validator::new();
    let mut change = MonitorPatch::default();
    if let Some(input) = v.body::<MonitorPatchIn>(&raw) {
        if let Some(name) = &input.name {
            check_name(&mut v, name);
        }
        change = MonitorPatch {
            name: input.name.map(|n| n.trim().to_owned()),
            every_s: input.every_s.map(|s| check_every(&mut v, s)),
            severity: input.severity,
            media: input.media,
            active: input.active,
        };
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    store::update(&mut tx, &id, &change, now()).await?;
    tx.commit().await?;
    show(&state, &id, StatusCode::OK).await
}

/// Deletes a monitor. Its alerts and the jobs of its checks stay in the case.
async fn delete_monitor(State(state): State<MonitorsState>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    store::delete(&mut tx, &monitor_id(&path)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Makes a monitor due now; the worker starts the check within a minute.
async fn check_monitor(State(state): State<MonitorsState>, path: PathParams) -> Answer {
    let id = monitor_id(&path);
    let mut tx = state.db.begin().await?;
    store::check_now(&mut tx, &id, now()).await?;
    tx.commit().await?;
    show(&state, &id, StatusCode::ACCEPTED).await
}

#[derive(Serialize)]
struct MonitorKind {
    adapter: &'static str,
    /// What one result is called, and several.
    noun: &'static str,
    nouns: &'static str,
    new: bool,
    changed: bool,
    gone: bool,
    /// The fields whose change is reported.
    watched: &'static [&'static str],
    /// The fields of the tool's input that a check doesn't use.
    unused: &'static [&'static str],
    /// Its results have photos and videos, which can be searched and geolocated.
    media: bool,
}

#[derive(Serialize)]
struct MonitorKindsOut {
    items: Vec<MonitorKind>,
    min_every_s: i32,
    max_every_s: i32,
}

/// Which tools can be watched, and what a monitor on each reports.
async fn list_monitor_kinds(State(state): State<MonitorsState>) -> Response {
    let items = WATCHES
        .iter()
        .filter(|w| state.registry.get(w.adapter).is_some())
        .map(|w| MonitorKind {
            adapter: w.adapter,
            noun: w.noun.0,
            nouns: w.noun.1,
            new: w.reports.new,
            changed: w.reports.changed,
            gone: w.reports.gone,
            watched: w.watched,
            unused: w.unused,
            media: w.media.is_some(),
        })
        .collect();
    output::json(
        StatusCode::OK,
        &MonitorKindsOut { items, min_every_s: MIN_EVERY_S, max_every_s: MAX_EVERY_S },
    )
}

#[derive(Serialize)]
struct AlertsOut {
    items: Vec<Alert>,
    next_cursor: Option<String>,
    /// In every case, whatever the filter.
    unseen_total: i64,
}

fn cursor_of(ts: OffsetDateTime, id: &str) -> String {
    encode_cursor(&(pydantic_time(ts), id))
}

/// The last row of the page before, from the `cursor` parameter.
fn after(query: &QueryParams) -> Result<Option<(OffsetDateTime, String)>, Problem> {
    let read = |text: &str| {
        let value = decode_cursor(text)?;
        Some((datetime(value.get(0)?.as_str()?).ok()?, value.get(1)?.as_str()?.to_owned()))
    };
    let Some(cursor) = query.get("cursor").filter(|c| !c.is_empty()) else { return Ok(None) };
    read(cursor).map(Some).ok_or_else(|| Problem::new(400, "invalid cursor"))
}

/// The alerts, newest first (CORE-009).
async fn list_alerts(State(state): State<MonitorsState>, query: QueryParams) -> Answer {
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
    let seen = v.opt_bool(query.param("seen"));
    v.finish()?;
    let after = after(&query)?;
    let filter = Filter {
        case_id: query.get("case_id").map(str::to_owned),
        monitor_id: query.get("monitor_id").map(str::to_owned),
        seen,
        after,
    };
    let mut conn = state.db.acquire().await?;
    let rows = alerts::list(&mut conn, &filter, limit + 1).await?;
    let unseen_total = alerts::unseen(&mut conn).await?;
    let page = Page::from_overfetch(rows, usize::try_from(limit).unwrap_or(0), |a| cursor_of(a.ts, &a.id));
    let out = AlertsOut { items: page.items, next_cursor: page.next_cursor, unseen_total };
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct SeenIn {
    ids: Vec<String>,
}

#[derive(Serialize)]
struct SeenOut {
    /// How many of them were unseen until now.
    seen: u64,
    unseen_total: i64,
}

/// Marks alerts as seen. Ids that don't exist, or were seen before, change nothing.
async fn mark_alerts_seen(State(state): State<MonitorsState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<SeenIn>(&raw);
    let ids = input.map(|i| i.ids).unwrap_or_default();
    if ids.len() > MAX_IDS {
        let msg = format!("List should have at most {MAX_IDS} items after validation, not {}", ids.len());
        v.error(vec![LocPart::from("body"), LocPart::from("ids")], msg);
    }
    v.finish()?;
    let mut conn = state.db.acquire().await?;
    let seen = alerts::mark_seen(&mut conn, &ids).await?;
    let unseen_total = alerts::unseen(&mut conn).await?;
    Ok(output::json(StatusCode::OK, &SeenOut { seen, unseen_total }))
}
