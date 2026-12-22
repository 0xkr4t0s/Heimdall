//! The worker's wiring list (docs/02 §5.1 rule 4): what crates above `heimdall-jobs` plug into the
//! runner. Each is one line a later card changes.
//!
//! - **The geolocation agent runtime** (card R20, `heimdall-agent`): its post-run hook
//!   ([ADR-0033](../../../docs/adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md): the
//!   worker that ends a job starts the next round) and its sweep, which the ai worker runs at start
//!   and once a minute. Every worker gets the runtime as its hook; the sweep only runs on the ai
//!   worker (see `queues`).
//! - **The browser runtime** (card R25, `heimdall-browser`,
//!   [ADR-0046](../../../docs/adr/0046-browser-runtime-playwright-rs.md)): leased profiles for
//!   browser adapters, only in the browser worker. In any other worker browser runs fail
//!   `NotConfigured` ("browser adapters run only in the browser worker").
//! - **The case export and its narrative** (cards W1.1 and W1.2, `heimdall-report`): runs of the
//!   platform that need the database, added to the compiled-in adapters here and nowhere else.
//! - **The recipes** (card W2.4, `heimdall-recipes`,
//!   [ADR-0039](../../../docs/adr/0039-recipes-are-one-job-the-worker-moves-along.md)): every worker
//!   moves the recipe of a job along when it ends the job's last run. The default worker's monitors
//!   start `new_video` on the photos and videos of followed channels (card W3.8).
//! - **What the operator's rules start** (card Q7a, `heimdall-monitors`,
//!   [ADR-0058](../../../docs/adr/0058-a-rule-starts-once-per-alert-within-its-own-limits.md)): a recipe
//!   or the agent, on the same resources ([`Starts`]).

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::registry::Registry;
use heimdall_adapter_sdk::{AdapterError, BrowserSession};
use heimdall_agent::{AgentRuntime, Unattended};
use heimdall_browser::BrowserRuntime;
use heimdall_core::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_geoint::GeointError;
use heimdall_jobs::agent::{AgentHook, NoAgent};
use heimdall_jobs::recipe::RecipeHook;
use heimdall_jobs::runner::{BrowserLease, BrowserStart, Browsers};
use heimdall_jobs::service::StagedJob;
use heimdall_jobs::{Deps, Enqueuer, JobError};
use heimdall_monitors::MediaRecipe;
use heimdall_monitors::rules::{Action, Begun, SUBJECT, Starter, Work};
use heimdall_recipes::{Recipes, Start};
use heimdall_report::{DraftNarrative, ExportCase};
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::error::{Result, WorkerError};
use crate::site_watch::Told;

/// What this process can run: every compiled-in adapter, with its config read from `environ`, the
/// case export and the drafting of its narrative.
pub fn registry(
    environ: &[(String, String)],
    db: &Database,
    store: &FilesystemBlobStore,
    settings: &Arc<Settings>,
) -> Result<Registry> {
    let mut runs = heimdall_adapters::adapters();
    runs.push(heimdall_adapters::erase(ExportCase::new(db.clone(), store.clone(), settings.clone())));
    runs.push(heimdall_adapters::erase(DraftNarrative::new(db.clone(), store.clone())));
    Registry::new(runs, environ).map_err(|e| WorkerError::Setup(e.to_string()))
}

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

/// The recipes on this worker's adapters (card W2.4), a site watch's verdict on its alert (card Q10b).
pub fn recipes(registry: &Arc<Registry>, settings: &Settings) -> Arc<dyn RecipeHook> {
    Arc::new(Told(Recipes::new(registry.clone(), &settings.geoint)))
}

/// Starts what the operator's rules start (card Q7a).
pub struct Starts {
    recipes: Recipes,
    agent: AgentRuntime,
}

impl Starts {
    pub fn new(deps: &Deps) -> Self {
        Self {
            recipes: Recipes::new(deps.registry.clone(), &deps.settings.geoint),
            agent: AgentRuntime::new(
                deps.db.clone(),
                deps.redis.clone(),
                deps.enqueuer.clone(),
                deps.registry.clone(),
                deps.settings.clone(),
            ),
        }
    }
}

#[async_trait]
impl Starter for Starts {
    async fn stage(&self, conn: &mut PgConnection, work: &Work) -> Result<Begun, JobError> {
        match &work.action {
            Action::Recipe(recipe) => {
                let start = Start {
                    case_id: work.case_id.clone(),
                    recipe: recipe.clone(),
                    input: work.input.clone(),
                    actor: Some("system".to_owned()),
                    investigation_id: None,
                };
                let staged = self.recipes.stage(conn, &start).await?;
                Ok(Begun { staged, investigation_id: None })
            }
            Action::Agent => {
                let subject = work.input.get(SUBJECT).and_then(|v| v.as_str()).unwrap_or_default();
                let start = Unattended {
                    case_id: work.case_id.clone(),
                    subject_sha256: subject.to_owned(),
                    title: work.name.clone(),
                    max_usd: work.max_usd,
                };
                let (id, staged) = self.agent.stage_unattended(conn, &start).await.map_err(refusal)?;
                Ok(Begun { staged, investigation_id: Some(id) })
            }
        }
    }
}

fn refusal(error: GeointError) -> JobError {
    match error {
        GeointError::Refused { status, detail } => JobError::refused(status, detail),
        GeointError::Database(e) => JobError::Database(e),
        GeointError::Audit(e) => JobError::Audit(e),
        other => JobError::Internal(other.to_string()),
    }
}

/// The `new_video` recipe for the photos and videos of followed channels (card W3.8): `heimdall-monitors`
/// can't call its neighbour `heimdall-recipes`, so its hook is implemented here.
pub struct ChannelMedia(Recipes);

impl ChannelMedia {
    pub fn new(registry: &Arc<Registry>, settings: &Settings) -> Self {
        Self(Recipes::new(registry.clone(), &settings.geoint))
    }
}

#[async_trait]
impl MediaRecipe for ChannelMedia {
    async fn stage(
        &self,
        conn: &mut PgConnection,
        case_id: &str,
        mut input: Map<String, Value>,
        geolocate: bool,
    ) -> Result<StagedJob, JobError> {
        // Nobody is there to pick the frames.
        input.insert("frames".to_owned(), json!("auto"));
        input.insert("geolocate".to_owned(), json!(geolocate));
        let start = Start {
            case_id: case_id.to_owned(),
            recipe: "new_video".to_owned(),
            input,
            actor: Some("system".to_owned()),
            ..Start::default()
        };
        self.0.stage(conn, &start).await
    }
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
