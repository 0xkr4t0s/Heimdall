//! The export routes (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind its
//! operator sign-in layer. The files themselves are evidence and are fetched as such.

use std::sync::Arc;

use ::time::OffsetDateTime;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_adapter_sdk::adapter::LocPart as InputLoc;
use heimdall_adapter_sdk::{AdapterInput, InputError, Registry};
use heimdall_core::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::file_response::internal_error;
use heimdall_graph::routes::output::{self, opt_time, time};
use heimdall_http::problem::LocPart;
use heimdall_http::{FieldError, PathParams, Problem, RawBody};
use heimdall_jobs::service::{self, JobRequest};
use heimdall_jobs::{Enqueuer, JobError};
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::dossier;
use crate::draft::DraftNarrative;
use crate::gather::{self, GatherError};
use crate::input::{DraftInput, ExportInput};
use crate::narrative::{self, DRAFTER, KIND, ReportNarrative};
use crate::run::{ADAPTER, ExportCase};

/// Exports listed for a case; older ones stay in its evidence and jobs.
const MAX_LISTED: i64 = 100;

/// What the routes need.
#[derive(Clone)]
pub struct ReportState {
    pub db: Database,
    pub redis: ConnectionManager,
    pub store: FilesystemBlobStore,
    pub settings: Arc<Settings>,
    pub enqueuer: Arc<dyn Enqueuer>,
}

#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) db: Database,
    pub(crate) store: FilesystemBlobStore,
    redis: ConnectionManager,
    enqueuer: Arc<dyn Enqueuer>,
    /// Holds the export and the drafting of its narrative: the API's own registry offers neither.
    registry: Arc<Registry>,
}

/// The routes, for any outer state.
pub fn router<S: Clone + Send + Sync + 'static>(state: ReportState) -> Router<S> {
    let ReportState { db, redis, store, settings, enqueuer } = state;
    let draft = DraftNarrative::new(db.clone(), store.clone());
    let export = ExportCase::new(db.clone(), store.clone(), settings);
    // Their names differ, which is all that could be wrong with it.
    let registry = Arc::new(Registry::new(vec![Arc::new(export), Arc::new(draft)], &[]).unwrap_or_default());
    Router::new()
        .route("/cases/{case_id}/export", post(start_export))
        .route("/cases/{case_id}/export/narrative", post(draft_narrative).get(latest_narrative))
        .route("/cases/{case_id}/exports", get(list_exports))
        .merge(dossier::routes::router())
        .with_state(Shared { db, store, redis, enqueuer, registry })
}

/// These routes' part of the API's OpenAPI document.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

pub(crate) fn failed(error: impl std::fmt::Display) -> Response {
    tracing::error!(module = "report", %error, "report.route_failed");
    internal_error()
}

fn refused(errors: Vec<FieldError>) -> Response {
    Problem::invalid(errors).into_response()
}

/// The input is the body itself, not a field of it as in `POST /cases/{case_id}/jobs`.
fn in_body(error: &InputError) -> FieldError {
    let parts = error.loc.iter().map(|part| match part {
        InputLoc::Field(name) => LocPart::from(name.as_str()),
        InputLoc::Index(index) => LocPart::from(*index),
    });
    FieldError::new(std::iter::once(LocPart::from("body")).chain(parts), error.msg.clone())
}

fn read_input<I: AdapterInput>(raw: &RawBody) -> Result<I, Vec<FieldError>> {
    let empty = Value::Object(Map::new());
    let value = match raw {
        // Every field has a default.
        RawBody::Missing | RawBody::Json(Value::Null) => &empty,
        RawBody::Json(value) => value,
        _ => return Err(vec![FieldError::new(["body"], heimdall_http::body::NOT_AN_OBJECT)]),
    };
    if value.get("dossier").is_some() {
        let msg = "a dossier is exported by POST /dossiers/{dossier_id}/export";
        return Err(vec![FieldError::new(["body", "dossier"], msg)]);
    }
    I::validate(value).map_err(|errors| errors.iter().map(in_body).collect())
}

/// Starts an export (CORE-011). What was chosen is looked up first, so a wrong id is a 422 here and
/// not a failed job.
async fn start_export(State(state): State<Shared>, path: PathParams, raw: RawBody) -> Response {
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    let input: ExportInput = match read_input(&raw) {
        Ok(input) => input,
        Err(errors) => return refused(errors),
    };
    let checked = match state.db.acquire().await {
        Ok(mut conn) => match gather::check(&mut conn, &case_id, &input).await {
            Ok(_) => narrative::check(&mut conn, &case_id, &input).await.map(|_| ()),
            Err(e) => Err(e),
        },
        Err(e) => return failed(e),
    };
    match checked {
        Ok(()) => start(&state, case_id, ADAPTER, input.dump()).await,
        Err(e) => not_checked(e),
    }
}

fn not_checked(e: GatherError) -> Response {
    match e {
        GatherError::NoCase => Problem::new(404, "case not found").into_response(),
        GatherError::Refused { field, message } => refused(vec![FieldError::new(["body", field], message)]),
        e => failed(e),
    }
}

/// Starts a job of one run; its recipe has the run's name.
pub(crate) async fn start(state: &Shared, case_id: String, adapter: &str, input: Option<Value>) -> Response {
    let request = JobRequest {
        case_id,
        adapters: vec![adapter.to_owned()],
        input: match input {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        },
        recipe: Some(adapter.to_owned()),
        ..JobRequest::default()
    };
    match service::create_job(&state.db, &state.redis, state.enqueuer.as_ref(), &state.registry, &request)
        .await
    {
        Ok(job) => output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id})),
        Err(e) => problem(&e),
    }
}

/// Drafts a narrative of what an export of this choice would hold (AI-003). 409 when the case's LLM
/// policy is `disabled`.
async fn draft_narrative(State(state): State<Shared>, path: PathParams, raw: RawBody) -> Response {
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    let input: DraftInput = match read_input(&raw) {
        Ok(input) => input,
        Err(errors) => return refused(errors),
    };
    let policy = match state.db.acquire().await {
        Ok(mut conn) => match gather::check(&mut conn, &case_id, &input.choice).await {
            Ok(_) => {
                sqlx::query_scalar!(r#"SELECT llm_policy FROM core."case" WHERE id = $1"#, case_id)
                    .fetch_optional(&mut *conn)
                    .await
            }
            Err(e) => return not_checked(e),
        },
        Err(e) => return failed(e),
    };
    match policy {
        Ok(Some(policy)) if matches!(policy.as_str(), "hosted" | "local_only") => {
            start(&state, case_id, DRAFTER, input.dump()).await
        }
        Ok(_) => {
            Problem::new(409, "AI is turned off for this case; change its LLM policy first").into_response()
        }
        Err(e) => failed(e),
    }
}

/// A draft with the run that made it.
#[derive(Serialize)]
struct DraftOut {
    job_id: String,
    run_id: String,
    #[serde(serialize_with = "time")]
    created_at: OffsetDateTime,
    #[serde(flatten)]
    narrative: ReportNarrative,
}

#[derive(Serialize)]
struct LatestNarrative {
    latest: Option<DraftOut>,
    /// A draft still being written.
    pending_job_id: Option<String>,
    /// Why the newest attempt failed.
    error: Option<String>,
}

/// The case's newest draft, and how the newest attempt is doing.
async fn latest_narrative(State(state): State<Shared>, path: PathParams) -> Response {
    let case_id = path.get("case_id").unwrap_or_default();
    match read_latest(&state.db, case_id).await {
        Ok(Some(latest)) => output::json(StatusCode::OK, &latest),
        Ok(None) => Problem::new(404, "case not found").into_response(),
        Err(e) => failed(e),
    }
}

async fn read_latest(db: &Database, case_id: &str) -> Result<Option<LatestNarrative>, sqlx::Error> {
    let mut conn = db.acquire().await?;
    let case = sqlx::query_scalar!(r#"SELECT id FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    if case.is_none() {
        return Ok(None);
    }
    let draft = sqlx::query!(
        "SELECT x.payload, x.run_id, x.created_at, r.job_id FROM jobs.run_result x \
         JOIN jobs.adapter_run r ON r.id = x.run_id JOIN jobs.job j ON j.id = r.job_id \
         WHERE j.case_id = $1 AND r.adapter = $2 AND x.kind = $3 \
         ORDER BY x.created_at DESC, x.id DESC LIMIT 1",
        case_id,
        DRAFTER,
        KIND,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let newest = sqlx::query!(
        "SELECT r.job_id, r.status, r.error_message FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id \
         WHERE j.case_id = $1 AND r.adapter = $2 ORDER BY j.created_at DESC, j.id DESC LIMIT 1",
        case_id,
        DRAFTER,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let latest = draft.and_then(|row| match serde_json::from_value(row.payload) {
        Ok(narrative) => {
            Some(DraftOut { job_id: row.job_id, run_id: row.run_id, created_at: row.created_at, narrative })
        }
        // A draft can be made again; it isn't worth the page.
        Err(error) => {
            tracing::error!(module = "report", run_id = row.run_id, %error, "report.draft_unreadable");
            None
        }
    });
    let (pending_job_id, error) = match newest {
        Some(run) if matches!(run.status.as_str(), "queued" | "running") => (Some(run.job_id), None),
        Some(run) if run.status == "failed" => {
            (None, Some(run.error_message.unwrap_or_else(|| "The draft failed".to_owned())))
        }
        _ => (None, None),
    };
    Ok(Some(LatestNarrative { latest, pending_job_id, error }))
}

fn problem(e: &JobError) -> Response {
    e.problem().map_or_else(|| failed(e), IntoResponse::into_response)
}

#[derive(Serialize)]
struct ExportOut {
    job_id: String,
    status: String,
    title: String,
    #[serde(serialize_with = "time")]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "opt_time")]
    finished_at: Option<OffsetDateTime>,
    /// Why it failed.
    error: Option<String>,
    /// The dossier it is of, also before it is done.
    dossier_id: Option<String>,
    /// The run's `CaseExport`; none until it is done.
    result: Option<Value>,
    /// The files are still evidence of the case (the operator can delete them).
    report_available: bool,
    zip_available: bool,
}

/// The case's exports, newest first.
async fn list_exports(State(state): State<Shared>, path: PathParams) -> Response {
    let case_id = path.get("case_id").unwrap_or_default();
    match read_exports(&state.db, case_id).await {
        Ok(Some(exports)) => output::json(StatusCode::OK, &exports),
        Ok(None) => Problem::new(404, "case not found").into_response(),
        Err(e) => failed(e),
    }
}

async fn read_exports(db: &Database, case_id: &str) -> Result<Option<Vec<ExportOut>>, sqlx::Error> {
    let mut conn = db.acquire().await?;
    let title = sqlx::query_scalar!(r#"SELECT title FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(case_title) = title else { return Ok(None) };
    let rows = sqlx::query!(
        r#"SELECT j.id, j.status, j.input->>'title' AS title,
                  j.input->'dossier'->>'id' AS dossier_id, j.created_at, j.finished_at,
                  r.error_message AS "error_message?", x.payload AS "payload?",
                  EXISTS (SELECT 1 FROM evidence.item i WHERE i.case_id = j.case_id AND i.deleted_at IS NULL
                            AND i.sha256 = x.payload->>'report_sha256') AS "report_available!",
                  EXISTS (SELECT 1 FROM evidence.item i WHERE i.case_id = j.case_id AND i.deleted_at IS NULL
                            AND i.sha256 = x.payload->>'zip_sha256') AS "zip_available!"
           FROM jobs.job j
           LEFT JOIN jobs.adapter_run r ON r.job_id = j.id
           LEFT JOIN jobs.run_result x ON x.run_id = r.id AND x.kind = 'CaseExport'
           WHERE j.case_id = $1 AND j.recipe = $2
           ORDER BY j.created_at DESC, j.id DESC LIMIT $3"#,
        case_id,
        ADAPTER,
        MAX_LISTED,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(
        rows.into_iter()
            .map(|row| ExportOut {
                job_id: row.id,
                status: row.status,
                title: row.title.filter(|t| !t.is_empty()).unwrap_or_else(|| case_title.clone()),
                created_at: row.created_at,
                finished_at: row.finished_at,
                error: row.error_message,
                dossier_id: row.dossier_id,
                result: row.payload,
                report_available: row.report_available,
                zip_available: row.zip_available,
            })
            .collect(),
    ))
}
