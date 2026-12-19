//! `GET /api/health` (NFR-006), ported from `api/routes/health.py`: liveness and whether the
//! database and Redis answer. Public: the one route besides sign-in that needs no session.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use serde::Serialize;

use crate::state::AppState;

/// The version the API reports (`heimdall.__version__`, the workspace version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `Health` response model, fields in its order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Health {
    /// `ok` when both answer, else `degraded`.
    pub status: &'static str,
    pub version: &'static str,
    pub database: bool,
    pub redis: bool,
}

/// The route, with its state applied.
pub fn router(state: AppState) -> Router {
    Router::new().route("/api/health", get(health)).with_state(state)
}

/// How long each check may take. asyncpg and redis-py fail at once on a refused connection; the
/// Rust pool and connection manager retry until their own time-outs (30 s and more), so a check
/// that hasn't answered by then counts as down.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

async fn health(State(state): State<AppState>) -> Json<Health> {
    let (database, redis) = tokio::join!(
        tokio::time::timeout(CHECK_TIMEOUT, database_ok(&state)),
        tokio::time::timeout(CHECK_TIMEOUT, redis_ok(&state)),
    );
    let (database, redis) = (database.unwrap_or(false), redis.unwrap_or(false));
    Json(Health {
        status: if database && redis { "ok" } else { "degraded" },
        version: VERSION,
        database,
        redis,
    })
}

/// `SELECT 1` on a pooled connection; any failure is `false`.
async fn database_ok(state: &AppState) -> bool {
    use heimdall_store::sqlx::Executor;
    let Ok(mut conn) = state.db.acquire().await else { return false };
    conn.execute("SELECT 1").await.is_ok()
}

/// `PING`; any failure is `false`.
async fn redis_ok(state: &AppState) -> bool {
    let mut conn = state.redis.clone();
    redis::cmd("PING").query_async::<String>(&mut conn).await.is_ok()
}
