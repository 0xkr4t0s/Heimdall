//! The timeline and incident routes (docs/07 §2). [`router`] is mounted by `heimdall-api` under
//! `/api`, behind its operator sign-in layer, security headers and fallbacks; it needs only the
//! database from the state.

use ::time::OffsetDateTime;
use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use heimdall_core::timeutil::utcnow;
use heimdall_graph::GraphError;
use heimdall_graph::routes::output::{self, time};
use heimdall_http::body::{Json, RawBody};
use heimdall_http::problem::LocPart;
use heimdall_http::{PathParams, Problem, StrRule, Validator};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use crate::incident::{self, Incident, IncidentList};
use crate::store::{MediaTimeline, case_timeline};

/// Media items one request can add to an incident.
const MAX_MEDIA: usize = 200;

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/cases/{case_id}/timeline", get(get_timeline))
        .route("/cases/{case_id}/incidents", get(list_incidents).post(create_incident))
        .route("/cases/{case_id}/incidents/{event_id}", get(get_incident))
        .route("/cases/{case_id}/incidents/{event_id}/media", post(add_incident_media))
        .route("/cases/{case_id}/incidents/{event_id}/media/{sha256}", delete(remove_incident_media))
}

/// These routes' part of the API's OpenAPI document (paths and schemas). The Python API never had
/// them, so they aren't in the frozen document; `frontend/openapi-ts.config.ts` reads the same file.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// Why a route failed.
enum Fail {
    Problem(Problem),
    Internal(GraphError),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<GraphError> for Fail {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => Self::Internal(other),
        }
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
                tracing::error!(module = "timeline", %error, "timeline.route_failed");
                heimdall_evidence::file_response::internal_error()
            }
        }
    }
}

type Answer = Result<Response, Fail>;

/// One snapshot of the case, so a claim never cites a run or an item the other queries missed.
async fn snapshot(db: &Database) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    Ok(tx)
}

fn param(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

#[derive(Serialize)]
struct TimelineOut {
    case_id: String,
    items: Vec<MediaTimeline>,
    #[serde(serialize_with = "time")]
    computed_at: OffsetDateTime,
}

/// Every media item of the case with its time claims, sorted by best estimate (MV-018).
async fn get_timeline(State(db): State<Database>, path: PathParams) -> Answer {
    let case_id = param(&path, "case_id");
    let mut tx = snapshot(&db).await?;
    let found = case_timeline(&mut tx, &case_id).await?;
    tx.commit().await?;
    let items = found.ok_or_else(|| Problem::new(404, "case not found"))?;
    Ok(output::json(StatusCode::OK, &TimelineOut { case_id, items, computed_at: utcnow() }))
}

#[derive(Serialize)]
struct IncidentsOut {
    case_id: String,
    #[serde(flatten)]
    list: IncidentList,
}

/// The case's incidents: its `Event` entities, with how many images and videos each has (MV-019).
async fn list_incidents(State(db): State<Database>, path: PathParams) -> Answer {
    let case_id = param(&path, "case_id");
    let mut tx = snapshot(&db).await?;
    let found = incident::case_incidents(&mut tx, &case_id).await?;
    tx.commit().await?;
    let list = found.ok_or_else(|| Problem::new(404, "case not found"))?;
    Ok(output::json(StatusCode::OK, &IncidentsOut { case_id, list }))
}

#[derive(Serialize)]
struct IncidentOut {
    case_id: String,
    #[serde(flatten)]
    incident: Incident,
    #[serde(serialize_with = "time")]
    computed_at: OffsetDateTime,
}

/// The incident as the case has it now.
async fn show(db: &Database, case_id: String, event_id: &str, status: StatusCode) -> Answer {
    let mut tx = snapshot(db).await?;
    let found = incident::incident(&mut tx, &case_id, event_id).await?;
    tx.commit().await?;
    let incident = found.ok_or_else(|| Problem::new(404, "incident not found"))?;
    Ok(output::json(status, &IncidentOut { case_id, incident, computed_at: utcnow() }))
}

/// One incident: its images and videos with their confirmed locations and time claims (MV-019).
async fn get_incident(State(db): State<Database>, path: PathParams) -> Answer {
    show(&db, param(&path, "case_id"), &param(&path, "event_id"), StatusCode::OK).await
}

#[derive(Deserialize)]
struct IncidentIn {
    name: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    media: Vec<String>,
}

#[derive(Deserialize)]
struct IncidentMediaIn {
    media: Vec<String>,
}

fn check_media(v: &mut Validator, media: &[String]) {
    if media.len() > MAX_MEDIA {
        let msg = format!("List should have at most {MAX_MEDIA} items after validation, not {}", media.len());
        v.error(vec![LocPart::from("body"), LocPart::from("media")], msg);
    }
}

/// A new incident: an `Event` entity the operator states, with its first images and videos.
async fn create_incident(State(db): State<Database>, path: PathParams, raw: RawBody) -> Answer {
    let case_id = param(&path, "case_id");
    let mut v = Validator::new();
    let input = v.body::<IncidentIn>(&raw);
    if let Some(input) = &input {
        v.check(&["body", "name"], StrRule::any().min_length(1).max_length(300).check(input.name.trim()));
        let summary = input.summary.as_deref().unwrap_or_default();
        v.check(&["body", "summary"], StrRule::any().max_length(5000).check(summary));
        check_media(&mut v, &input.media);
    }
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };
    let summary = input.summary.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut tx = db.begin().await?;
    let event_id =
        incident::create_incident(&mut tx, &case_id, input.name.trim(), summary, &input.media).await?;
    tx.commit().await?;
    show(&db, case_id, &event_id, StatusCode::CREATED).await
}

/// Adds images and videos of the case to the incident.
async fn add_incident_media(
    State(db): State<Database>,
    path: PathParams,
    Json(input): Json<IncidentMediaIn>,
) -> Answer {
    let (case_id, event_id) = (param(&path, "case_id"), param(&path, "event_id"));
    let mut v = Validator::new();
    check_media(&mut v, &input.media);
    v.finish()?;
    let mut tx = db.begin().await?;
    incident::add_media(&mut tx, &case_id, &event_id, &input.media).await?;
    tx.commit().await?;
    show(&db, case_id, &event_id, StatusCode::OK).await
}

/// Takes an image or video off the incident. The item itself stays in the case.
async fn remove_incident_media(State(db): State<Database>, path: PathParams) -> Answer {
    let (case_id, event_id) = (param(&path, "case_id"), param(&path, "event_id"));
    let mut tx = db.begin().await?;
    incident::remove_media(&mut tx, &case_id, &event_id, &param(&path, "sha256")).await?;
    tx.commit().await?;
    show(&db, case_id, &event_id, StatusCode::OK).await
}
