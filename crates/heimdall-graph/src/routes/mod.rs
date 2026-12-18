//! The graph's HTTP routes (docs/07 §2), ported from `api/routes/graph.py`, `api/routes/resolution.py`
//! and the proposals part of `api/routes/ai.py`.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python routers' `RequireOperator`), security headers and fallbacks; it needs only the database
//! from the state. Each request runs in one transaction, committed when the handler succeeds and
//! rolled back on any error (`api/deps.py`). Errors are problem details with the Python texts.
//!
//! Left to later cards: `GET /entities/{entity_id}/pivots` needs the adapter registry and the job
//! rules (`heimdall-jobs`, card R18), so it is added with them.

mod graph;
pub mod input;
pub mod output;
mod proposals;
mod resolution;

use axum::Router;
use axum::extract::FromRef;
use axum::routing::{get, post};
use heimdall_http::Problem;
use heimdall_store::Database;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::error::GraphError;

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
}

/// The request's transaction.
async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>, Problem> {
    db.begin().await.map_err(|e| Problem::from(GraphError::from(e)))
}

/// Keep the request's work.
async fn commit(tx: Transaction<'static, Postgres>) -> Result<(), Problem> {
    tx.commit().await.map_err(|e| Problem::from(GraphError::from(e)))
}

/// 404 `case not found` unless the case exists.
async fn require_case(conn: &mut PgConnection, case_id: &str) -> Result<(), Problem> {
    let found = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| Problem::from(GraphError::from(e)))?;
    match found {
        Some(_) => Ok(()),
        None => Err(Problem::new(404, "case not found")),
    }
}

/// A path parameter the route always has.
fn path_param(path: &heimdall_http::PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}
