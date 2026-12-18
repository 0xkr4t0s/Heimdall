//! The worker's wiring list (docs/02 §5.1 rule 4): what crates above `heimdall-jobs` plug into the
//! runner. Each is one line a later card changes.
//!
//! - **The geolocation agent runtime** (card R20, `heimdall-agent`): its post-run hook
//!   ([ADR-0033](../../../docs/adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md): the
//!   worker that ends a job starts the next round) and its sweep, which the ai worker runs at start
//!   and once a minute. Every worker gets the runtime as its hook; the sweep only runs on the ai
//!   worker (see `queues`).
//! - **The browser runtime** (card R25, `heimdall-browser`, ADR-0046): leased profiles for browser
//!   adapters, only in the browser worker. Until then browser runs fail `NotConfigured`
//!   ("browser adapters run only in the browser worker"), as they do in any worker without one.

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::registry::Registry;
use heimdall_agent::AgentRuntime;
use heimdall_core::Settings;
use heimdall_jobs::Enqueuer;
use heimdall_jobs::agent::{AgentHook, NoAgent};
use heimdall_jobs::runner::Browsers;
use heimdall_store::Database;
use redis::aio::ConnectionManager;

/// What the agent runtime is built on (the reference's `AgentRuntime(db, redis, enqueuer,
/// registry, settings)`, made on the worker's resources).
#[derive(Clone)]
pub struct AgentResources {
    pub db: Database,
    pub redis: ConnectionManager,
    pub enqueuer: Arc<dyn Enqueuer>,
    pub registry: Arc<Registry>,
    pub settings: Arc<Settings>,
}

/// `AgentRuntime.sweep()`: advances every investigation the agent has something in flight for, and
/// returns how many it looked at. A failure on one investigation is logged by the runtime and
/// doesn't stop the others; an error here is a failure to read the list.
#[async_trait]
pub trait Sweep: Send + Sync {
    async fn sweep(&self) -> Result<usize, String>;
}

/// The agent runtime as the worker holds it.
#[derive(Clone)]
pub struct AgentWiring {
    pub hook: Arc<dyn AgentHook>,
    /// Run by the ai worker at start and every minute; none: nothing to sweep.
    pub sweep: Option<Arc<dyn Sweep>>,
}

impl Default for AgentWiring {
    fn default() -> Self {
        Self { hook: Arc::new(NoAgent), sweep: None }
    }
}

#[async_trait]
impl Sweep for AgentRuntime {
    async fn sweep(&self) -> Result<usize, String> {
        AgentRuntime::sweep(self).await.map_err(|e| e.to_string())
    }
}

/// The agent runtime on this worker's resources (card R20).
pub fn agent(r: &AgentResources) -> AgentWiring {
    let runtime = Arc::new(AgentRuntime::new(
        r.db.clone(),
        r.redis.clone(),
        r.enqueuer.clone(),
        r.registry.clone(),
        r.settings.clone(),
    ));
    AgentWiring { hook: runtime.clone(), sweep: Some(runtime) }
}

/// The browser runtime of the browser worker (the reference: `BrowserRuntime(settings, redis) if
/// queue == "browser"`). Card R25 returns its runtime here for the browser queue.
pub fn browsers(
    _settings: &Arc<Settings>,
    _redis: &ConnectionManager,
    _queue: &str,
) -> Option<Arc<dyn Browsers>> {
    None
}
