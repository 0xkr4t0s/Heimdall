//! The worker's wiring list (docs/02 §5.1 rule 4): what crates above `heimdall-jobs` plug into the
//! runner. Each is one line a later card changes.
//!
//! - **The geolocation agent runtime** (card R20, `heimdall-agent`): its post-run hook
//!   ([ADR-0033](../../../docs/adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md): the
//!   worker that ends a job starts the next round) and its sweep, which the ai worker runs at start
//!   and once a minute. Until R20 is on `main` every worker gets [`NoAgent`] and no sweep.
//! - **The browser runtime** (card R25, `heimdall-browser`,
//!   [ADR-0046](../../../docs/adr/0046-browser-runtime-playwright-rs.md)): leased profiles for
//!   browser adapters, only in the browser worker. In any other worker browser runs fail
//!   `NotConfigured` ("browser adapters run only in the browser worker").

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::registry::Registry;
use heimdall_adapter_sdk::{AdapterError, BrowserSession};
use heimdall_browser::BrowserRuntime;
use heimdall_core::Settings;
use heimdall_jobs::Enqueuer;
use heimdall_jobs::agent::{AgentHook, NoAgent};
use heimdall_jobs::runner::{BrowserLease, BrowserStart, Browsers};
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

/// The agent runtime on this worker's resources. Card R20 replaces the body with its runtime.
pub fn agent(_resources: &AgentResources) -> AgentWiring {
    AgentWiring::default()
}

/// The browser runtime of the browser worker (the reference: `BrowserRuntime(settings, redis) if
/// queue == "browser"`).
pub fn browsers(
    settings: &Arc<Settings>,
    redis: &ConnectionManager,
    queue: &str,
) -> Option<Arc<dyn Browsers>> {
    (queue == "browser")
        .then(|| Arc::new(Runtime(BrowserRuntime::new(settings, redis.clone()))) as Arc<dyn Browsers>)
}

/// [`BrowserRuntime`] as the runner holds it: `heimdall-browser` sits below `heimdall-jobs`, so the
/// runner's traits are implemented here.
pub struct Runtime(pub BrowserRuntime);

#[async_trait]
impl Browsers for Runtime {
    async fn start(&self, start: BrowserStart) -> Result<Box<dyn BrowserLease>, AdapterError> {
        let lease = self
            .0
            .start(heimdall_browser::BrowserStart {
                source_key: &start.source_key,
                min_profiles: start.min_profiles,
                route: &start.route,
                run_id: &start.run_id,
                run_s: start.run_s,
            })
            .await?;
        Ok(Box::new(Lease { lease, runtime: self.0.clone() }))
    }
}

struct Lease {
    lease: heimdall_browser::BrowserLease,
    runtime: BrowserRuntime,
}

#[async_trait]
impl BrowserLease for Lease {
    fn session(&self) -> Arc<dyn BrowserSession> {
        self.lease.session.clone()
    }

    async fn finish(self: Box<Self>, ok: bool, error_class: Option<String>, record: bool) {
        let run_id = self.lease.holder.clone();
        if let Err(e) = self.runtime.finish(self.lease, ok, error_class.as_deref(), record).await {
            // The reference raises past the run here; the run's outcome is already decided.
            tracing::warn!(module = "browser", run_id = %run_id, error = %e, "browser.finish_failed");
        }
    }
}
