//! The process-wide resources of the API, ported from `AppState` (`api/state.py`) and the lifespan
//! of `create_app` (`api/app.py`).

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::FromRef;
use heimdall_adapter_sdk::Registry;
use heimdall_auth::{CurrentOperator, PgSessions};
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_geoint::GeointRoutes;
use heimdall_http::Sessions;
use heimdall_jobs::{Enqueuer, PgEnqueuer};
use heimdall_maps::{TileRequestError, TileRequester};
use heimdall_store::Database;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};

/// Why the API could not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The database URL can't be read (the URL is never repeated, NFR-008).
    #[error("the database settings can't be used: {0}")]
    Database(String),
    /// The Redis URL can't be read.
    #[error("the Redis URL can't be used: {0}")]
    Redis(String),
    #[error("the evidence directory can't be used: {0}")]
    Evidence(io::Error),
    /// Two compiled-in adapters share a name (the catalogue's tests keep this off `main`).
    #[error("{0}")]
    Registry(String),
}

/// Everything the routers are built from. Cloning is cheap: every part is shared.
#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<Settings>,
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    /// For the job event stream's subscriptions (a connection manager can't subscribe).
    pub pubsub: redis::Client,
    pub store: FilesystemBlobStore,
    pub registry: Arc<Registry>,
    pub enqueuer: Arc<dyn Enqueuer>,
    pub tiles: Arc<dyn TileRequester>,
    /// The session store every router's operator check reads (`current_operator` in `api/deps.py`).
    pub sessions: Sessions<CurrentOperator>,
    /// The geolocation agent runtime as the jobs routes see it (card R20 replaces [`heimdall_jobs::agent::NoAgent`]).
    pub jobs_agent: Arc<dyn heimdall_jobs::agent::AgentHook>,
    /// The geolocation agent runtime as the geoint routes see it (card R20 replaces [`heimdall_geoint::NoAgent`]).
    pub geoint_agent: Arc<dyn heimdall_geoint::AgentHook>,
}

impl AppState {
    /// The state `create_app`'s lifespan builds: the runtime pool and Redis connection (both
    /// connect on first use, so the API starts, and reports itself degraded, while either is down),
    /// the blob store, every compiled-in adapter with its config read from `environ`, runs queued in
    /// Postgres, and tile misses left to the worker ([`NoTileWorker`] until card R19).
    pub fn connect(settings: Settings, environ: &[(String, String)]) -> Result<Self, StartError> {
        let db = Database::runtime(&settings.db).map_err(|e| StartError::Database(e.to_string()))?;
        let client = redis::Client::open(settings.redis_url.expose())
            .map_err(|e| StartError::Redis(format!("{:?}", e.kind())))?;
        let redis = ConnectionManager::new_lazy_with_config(client.clone(), ConnectionManagerConfig::new())
            .map_err(|e| StartError::Redis(format!("{:?}", e.kind())))?;
        let store = FilesystemBlobStore::new(&settings.evidence_dir).map_err(StartError::Evidence)?;
        let registry =
            heimdall_adapters::registry(environ).map_err(|e| StartError::Registry(e.to_string()))?;
        let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
        let tiles: Arc<dyn TileRequester> = Arc::new(NoTileWorker);
        Ok(Self::new(settings, db, redis, client, store, registry, enqueuer, tiles))
    }

    /// A state from parts (tests, and the CLI when it has its own). The agent hooks start as the
    /// do-nothing ones; card R20 sets its own.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        settings: Settings,
        db: Database,
        redis: ConnectionManager,
        pubsub: redis::Client,
        store: FilesystemBlobStore,
        registry: Registry,
        enqueuer: Arc<dyn Enqueuer>,
        tiles: Arc<dyn TileRequester>,
    ) -> Self {
        let sessions = Sessions::new(PgSessions::new(db.clone(), settings.auth.session_idle_hours));
        Self {
            settings: Arc::new(settings),
            db,
            redis,
            pubsub,
            store,
            registry: Arc::new(registry),
            enqueuer,
            tiles,
            sessions,
            jobs_agent: Arc::new(heimdall_jobs::agent::NoAgent),
            geoint_agent: Arc::new(heimdall_geoint::NoAgent),
        }
    }
}

impl FromRef<AppState> for Database {
    fn from_ref(state: &AppState) -> Self {
        state.db.clone()
    }
}

impl FromRef<AppState> for GeointRoutes {
    fn from_ref(state: &AppState) -> Self {
        GeointRoutes {
            db: state.db.clone(),
            default_budget: GeointRoutes::budget_of(&state.settings.geoint),
            agent: state.geoint_agent.clone(),
        }
    }
}

impl FromRef<AppState> for Sessions<CurrentOperator> {
    fn from_ref(state: &AppState) -> Self {
        state.sessions.clone()
    }
}

/// The map route's tile requester until a worker can fetch tiles for the API.
///
/// On a cache miss the Python API handed the tile to the default worker as an arq job
/// (`ArqTileRequester`, one job per tile so concurrent misses shared a fetch) and waited up to
/// `map.tile_wait_s`; the API itself makes no outbound request (docs/07, 13 §8, ADR-0030). arq is not
/// ported (ADR-0044) and no Rust crate has a worker-side tile task yet, so this requester waits as
/// long as Python waited for a worker that never answers and then reports the time-out (the route's
/// 504). Card R19 (the worker) brings the tile task and the requester that reaches it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTileWorker;

#[async_trait]
impl TileRequester for NoTileWorker {
    async fn request(
        &self,
        _source: &str,
        _z: i64,
        _x: i64,
        _y: i64,
        timeout: Duration,
    ) -> Result<bool, TileRequestError> {
        tokio::time::sleep(timeout).await;
        Err(TileRequestError::Timeout)
    }
}
