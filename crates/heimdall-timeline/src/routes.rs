//! The timeline route (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind its
//! operator sign-in layer, security headers and fallbacks; it needs only the database from the state.

use ::time::OffsetDateTime;
use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_core::timeutil::utcnow;
use heimdall_graph::routes::output::{self, time};
use heimdall_http::{PathParams, Problem};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;

use crate::store::{MediaTimeline, case_timeline};

/// The route, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new().route("/cases/{case_id}/timeline", get(get_timeline))
}

/// This route's part of the API's OpenAPI document (paths and schemas). The Python API never had
/// it, so it isn't in the frozen document; `frontend/openapi-ts.config.ts` reads the same file.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

#[derive(Serialize)]
struct TimelineOut {
    case_id: String,
    items: Vec<MediaTimeline>,
    #[serde(serialize_with = "time")]
    computed_at: OffsetDateTime,
}

/// Every media item of the case with its time claims, sorted by best estimate (MV-018).
async fn get_timeline(State(db): State<Database>, path: PathParams) -> Response {
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    match read(&db, &case_id).await {
        Ok(Some(items)) => {
            output::json(StatusCode::OK, &TimelineOut { case_id, items, computed_at: utcnow() })
        }
        Ok(None) => Problem::new(404, "case not found").into_response(),
        Err(error) => {
            tracing::error!(module = "timeline", %error, "timeline.route_failed");
            heimdall_evidence::file_response::internal_error()
        }
    }
}

/// One snapshot of the case, so a claim never cites a run or an item the other queries missed.
async fn read(db: &Database, case_id: &str) -> Result<Option<Vec<MediaTimeline>>, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let found = case_timeline(&mut tx, case_id).await?;
    tx.commit().await?;
    Ok(found)
}
