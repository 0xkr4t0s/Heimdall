//! The graph's HTTP routes (docs/07 §2), ported from `api/routes/graph.py`, `api/routes/resolution.py`
//! and the proposals part of `api/routes/ai.py`.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python routers' `RequireOperator`), security headers and fallbacks; it needs only the database
//! from the state. Each request runs in one transaction, committed when the handler succeeds and
//! rolled back on any error (`api/deps.py`). Errors are problem details with the Python texts; an
//! unexpected failure is Starlette's plain-text 500.
//!
//! [`stream_router`] adds the routes of entity streams (GRAPH-008) and of imports (GRAPH-010), which the
//! Python API never had.
//! It also needs [`EvidenceFiles`] from the state. The routes of decisions on proposals (UI-014) are new
//! in Rust too; they need only the database, so they are in [`router`].
//!
//! Left to later cards: `GET /entities/{entity_id}/pivots` needs the adapter registry and the job
//! rules (`heimdall-jobs`, card R18), so it is added with them.

mod decisions;
mod graph;
pub mod input;
pub mod output;
mod proposals;
mod resolution;
mod stream;

use axum::Router;
use axum::extract::FromRef;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_http::Problem;
use heimdall_store::Database;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::error::GraphError;

pub use stream::{EvidenceFiles, import_out, importable};

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/cases/{case_id}/entities", get(graph::list_entities).post(graph::create_entity))
        // `/entities/merge` is its own route; Starlette tries routes in order, so a GET or PATCH of
        // it reaches the entity routes with `merge` as the id.
        .route(
            "/entities/merge",
            post(resolution::merge_entities)
                .get(graph::get_entity_named_merge)
                .patch(graph::update_entity_named_merge),
        )
        .route("/entities/{entity_id}", get(graph::get_entity).patch(graph::update_entity))
        .route("/cases/{case_id}/graph", get(graph::get_graph))
        .route("/cases/{case_id}/graph/facets", get(graph::get_graph_facets))
        .route("/cases/{case_id}/merge-suggestions", get(resolution::list_merge_suggestions))
        .route(
            "/cases/{case_id}/merge-suggestions/{suggestion_id}/accept",
            post(resolution::accept_merge_suggestion),
        )
        .route(
            "/cases/{case_id}/merge-suggestions/{suggestion_id}/reject",
            post(resolution::reject_merge_suggestion),
        )
        .route("/entities/{entity_id}/split", post(resolution::split_entity))
        .route("/entities/{entity_id}/merges", get(resolution::list_merges))
        .route("/merges/{merge_id}/undo", post(resolution::undo_merge))
        .route("/cases/{case_id}/cross-case-matches", get(resolution::list_cross_case_matches))
        .route("/entities/{entity_id}/cross-case-matches", get(resolution::list_entity_cross_case_matches))
        .route("/cases/{case_id}/ai/proposals", get(proposals::list_proposals))
        .route("/ai/proposals/{proposal_id}/accept", post(proposals::accept_proposal))
        .route("/ai/proposals/{proposal_id}/reject", post(proposals::reject_proposal))
        .route(
            "/cases/{case_id}/ai/decisions",
            get(decisions::list_decisions).post(decisions::decide_proposals),
        )
        .route("/ai/decisions/{decision_id}/undo", post(decisions::undo_decision))
}

/// Entity stream export and import (GRAPH-008), and the list and undo of imports (GRAPH-010), for a state that also holds the case's evidence
/// files.
pub fn stream_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
    EvidenceFiles: FromRef<S>,
{
    Router::new()
        .route("/cases/{case_id}/graph/export", get(stream::export_graph))
        .route("/cases/{case_id}/graph/import", post(stream::import_graph))
        .route("/cases/{case_id}/imports", get(stream::list_imports))
        .route("/imports/{import_id}", get(stream::get_import))
        .route("/imports/{import_id}/undo", post(stream::undo_import))
}

/// The OpenAPI part of [`stream_router`] and of the decisions on proposals. `heimdall-api` holds the part of
/// [`router`]'s other routes.
pub fn openapi() -> serde_json::Value {
    serde_json::from_str(include_str!("../../data/openapi.json")).unwrap_or(serde_json::Value::Null)
}

/// Why a route failed: a problem with the Python text, or an unexpected failure, which the Python
/// app answers with Starlette's plain-text 500 (its exception middleware) after logging it.
#[derive(Debug)]
pub(crate) enum Fail {
    Problem(Problem),
    Internal,
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<GraphError> for Fail {
    fn from(err: GraphError) -> Self {
        match err {
            GraphError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => {
                tracing::error!(error = %other, "graph route failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(err: sqlx::Error) -> Self {
        GraphError::from(err).into()
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Internal Server Error",
            )
                .into_response(),
        }
    }
}

/// What a route handler returns.
type Answer = Result<Response, Fail>;

/// The request's transaction.
async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>, Fail> {
    Ok(db.begin().await?)
}

/// Keep the request's work.
async fn commit(tx: Transaction<'static, Postgres>) -> Result<(), Fail> {
    Ok(tx.commit().await?)
}

/// 404 `case not found` unless the case exists.
async fn require_case(conn: &mut PgConnection, case_id: &str) -> Result<(), Fail> {
    let found = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    match found {
        Some(_) => Ok(()),
        None => Err(Problem::new(404, "case not found").into()),
    }
}

/// A path parameter the route always has.
fn path_param(path: &heimdall_http::PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}
