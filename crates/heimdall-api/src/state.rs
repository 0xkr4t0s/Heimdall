//! The process-wide resources of the API, ported from `AppState` (`api/state.py`) and the lifespan
//! of `create_app` (`api/app.py`).

use std::io;
use std::sync::Arc;

use axum::extract::FromRef;
use heimdall_adapter_sdk::Registry;
use heimdall_agent::{AgentRoutes, AgentRuntime};
use heimdall_auth::{CurrentOperator, PgSessions};
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::blobstore::BlobError;
use heimdall_geoint::GeointRoutes;
use heimdall_graph::routes::EvidenceFiles;
use heimdall_helper_link::{CodeDesk, Hub, SignInDesk};
use heimdall_http::Sessions;
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Enqueuer, PgEnqueuer};
use heimdall_maps::TileRequester;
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
    /// The geolocation agent runtime (`heimdall-agent`): its control routes, and the hook the jobs
    /// and geoint routes call (a cancelled job or a closed investigation stops the agent).
    pub agent: Arc<AgentRuntime>,
    /// The operator's local helper: its connection ends in this process (NFR-013, ADR-0062).
    pub helper: Hub,
    /// The coding session on that computer, one per process (AI-016).
    pub code: CodeDesk,
    /// The sign-in to a subscription on that computer, one per process (AI-014).
    pub sign_in: SignInDesk,
}

impl AppState {
    /// The state `create_app`'s lifespan builds: the runtime pool and Redis connection (both
    /// connect on first use, so the API starts, and reports itself degraded, while either is down),
    /// the blob store, every compiled-in adapter with its config read from `environ`, runs queued in
    /// Postgres, and tile misses asked of the default-queue worker through Redis
    /// ([`RedisTileRequester`], as `ArqTileRequester` asked through arq).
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
        let tiles: Arc<dyn TileRequester> = Arc::new(RedisTileRequester::new(redis.clone()));
        Ok(Self::new(settings, db, redis, client, store, registry, enqueuer, tiles))
    }

    /// A state from parts (tests, and the CLI when it has its own). The agent runtime is built on
    /// the same parts.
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
        let settings = Arc::new(settings);
        let registry = Arc::new(registry);
        let agent = Arc::new(AgentRuntime::new(
            db.clone(),
            redis.clone(),
            enqueuer.clone(),
            registry.clone(),
            settings.clone(),
        ));
        let helper = Hub::new(db.clone(), settings.secrets_key.clone());
        let code = CodeDesk::new(helper.clone());
        let sign_in = SignInDesk::new(helper.clone());
        Self {
            settings,
            db,
            redis,
            pubsub,
            store,
            registry,
            enqueuer,
            tiles,
            sessions,
            agent,
            helper,
            code,
            sign_in,
        }
    }
}

impl FromRef<AppState> for Database {
    fn from_ref(state: &AppState) -> Self {
        state.db.clone()
    }
}

/// The files entity streams are imported from (`heimdall-graph` can't reach the blob store itself).
impl FromRef<AppState> for EvidenceFiles {
    fn from_ref(state: &AppState) -> Self {
        let store = state.store.clone();
        Self::new(move |sha256| {
            store.open(sha256).map_err(|err| match err {
                BlobError::Io(err) => err,
                other => io::Error::other(other),
            })
        })
    }
}

impl FromRef<AppState> for GeointRoutes {
    fn from_ref(state: &AppState) -> Self {
        GeointRoutes {
            db: state.db.clone(),
            store: state.store.clone(),
            default_budget: GeointRoutes::budget_of(&state.settings.geoint),
            agent: state.agent.clone(),
        }
    }
}

impl FromRef<AppState> for AgentRoutes {
    fn from_ref(state: &AppState) -> Self {
        AgentRoutes { runtime: state.agent.clone() }
    }
}

impl FromRef<AppState> for Sessions<CurrentOperator> {
    fn from_ref(state: &AppState) -> Self {
        state.sessions.clone()
    }
}
