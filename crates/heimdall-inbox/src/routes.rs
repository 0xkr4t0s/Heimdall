//! `GET /inbox` (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind its
//! operator sign-in layer; it needs only the database from the state.

use ::time::{Duration, OffsetDateTime};
use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_core::timeutil::utcnow;
use heimdall_graph::routes::input::datetime;
use heimdall_graph::routes::output::{self, time};
use heimdall_http::{Problem, QueryParams, Validator};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;

use crate::store::{self, Finished, Running, Waiting};

/// How far back `finished` goes when the request doesn't say.
const DEFAULT_SINCE: Duration = Duration::hours(24);

/// The route, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new().route("/inbox", get(get_inbox))
}

/// This route's part of the API's OpenAPI document (paths and schemas). The Python API never had it;
/// `frontend/openapi-ts.config.ts` reads the same file.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

#[derive(Serialize)]
struct InboxOut {
    waiting: Vec<Waiting>,
    waiting_total: i64,
    running: Vec<Running>,
    running_total: i64,
    finished: Vec<Finished>,
    finished_total: i64,
    #[serde(serialize_with = "time")]
    since: OffsetDateTime,
    #[serde(serialize_with = "time")]
    computed_at: OffsetDateTime,
}

/// What waits for the operator in every case, what is running, and what ended since `since` (UI-007).
async fn get_inbox(State(db): State<Database>, query: QueryParams) -> Result<Response, Problem> {
    let now = utcnow();
    let mut v = Validator::new();
    let since = query.get("since").and_then(|text| v.check(&["query", "since"], datetime(text)));
    v.finish()?;
    match read(&db, since.unwrap_or(now - DEFAULT_SINCE), now).await {
        Ok(inbox) => Ok(output::json(StatusCode::OK, &inbox)),
        Err(error) => {
            tracing::error!(module = "inbox", %error, "inbox.route_failed");
            Ok(heimdall_evidence::file_response::internal_error().into_response())
        }
    }
}

/// One snapshot, so that work which moves on while it is read isn't listed twice or missed.
async fn read(db: &Database, since: OffsetDateTime, now: OffsetDateTime) -> Result<InboxOut, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let waiting = store::waiting(&mut tx).await?;
    let running = store::running(&mut tx).await?;
    let finished = store::finished(&mut tx, since).await?;
    tx.commit().await?;
    Ok(InboxOut {
        waiting: waiting.items,
        waiting_total: waiting.total,
        running: running.items,
        running_total: running.total,
        finished: finished.items,
        finished_total: finished.total,
        since,
        computed_at: now,
    })
}
