//! Executes one adapter run in a worker (02 §6.1; CORE-003/004/005, NFR-003/005). Port of
//! `jobs/runner.py`.
//!
//! Flow: mark running → check the egress route (fail closed) → take a concurrency slot → run the
//! adapter under a supervisor that enforces cancellation and the timeout → record the outcome →
//! retry or finish → recompute the job status.

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    AdapterKind, BrowserSession, DynAdapter, RegisteredAdapter, Registry, RunSummary,
};
use heimdall_ai::plans::HelperCaller;
use heimdall_core::config::Settings;
use heimdall_core::{AdapterError, ErrorClass};
use heimdall_egress::ratelimit::LimitError;
use heimdall_egress::{ConcurrencyLimiter, ROUTE_CHECK_TIMEOUT, ResolvedRoute, ensure_route_up, route_for};
use heimdall_evidence::FilesystemBlobStore;
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::{Connection, PgConnection};

use crate::agent::AgentHook;
use crate::avatars;
use crate::context::{ContextParts, Failure, Tiles, WorkerRate, WorkerRunContext};
use crate::error::Result;
use crate::events::{add_event, publish_all};
use crate::geoint::{GeointRun, WorkerGeoint};
use crate::helper_queue;
use crate::llm::{LlmRun, ProvidersFn, WorkerLlm};
use crate::models::{self, AdapterRun, Job, RunEvent, is_terminal_job, is_terminal_run, now};
use crate::plate_keys;
use crate::queue::Enqueuer;
use crate::recipe::{Advanced, Phase, RecipeHook, StepStatus};
use crate::service::{Staged, finalize_job};
use crate::signals;
use crate::skills::{SkillLoader, WorkerSkills};
use crate::thumbs::add_thumbs_run;

/// Cooperative stop window before the adapter task is aborted (CORE-005: ≤10 s).
pub const CANCEL_GRACE: Duration = Duration::from_secs(3);
pub const POLL: Duration = Duration::from_millis(250);
/// A running run is an orphan once it is this far past its timeout.
pub const ORPHAN_GRACE_S: f64 = 120.0;

/// A browser for a browser adapter's run (04 §5): the browser worker's runtime (R25) plugs in here.
#[async_trait]
pub trait Browsers: Send + Sync {
    async fn start(&self, start: BrowserStart) -> std::result::Result<Box<dyn BrowserLease>, AdapterError>;
}

/// What a run's browser is started with.
#[derive(Debug, Clone)]
pub struct BrowserStart {
    pub source_key: String,
    pub min_profiles: i64,
    pub route: ResolvedRoute,
    pub run_id: String,
    pub run_s: f64,
}

/// A browser leased for one run.
#[async_trait]
pub trait BrowserLease: Send + Sync {
    fn session(&self) -> Arc<dyn BrowserSession>;
    /// Closes the browser and applies the profile recycle policy; `record` is false for a run
    /// that was cancelled (it doesn't count).
    async fn finish(self: Box<Self>, ok: bool, error_class: Option<String>, record: bool);
}

/// What a worker runs with.
#[derive(Clone)]
pub struct Deps {
    pub db: Database,
    pub redis: ConnectionManager,
    pub store: FilesystemBlobStore,
    pub registry: Arc<Registry>,
    pub settings: Arc<Settings>,
    pub enqueuer: Arc<dyn Enqueuer>,
    /// Only in the browser worker.
    pub browsers: Option<Arc<dyn Browsers>>,
    /// LLMs for ai adapters; default: the settings, with the key stored in Settings.
    pub providers: Option<ProvidersFn>,
    /// The imagery tile service (13 §8), for `ctx.map_tile`.
    pub tiles: Option<Arc<dyn Tiles>>,
    /// Geolocation skills for `ctx.skills` (13 §5); none: an empty catalogue.
    pub skills: Option<SkillLoader>,
    /// The geolocation agent runtime (13 §4).
    pub agent: Arc<dyn AgentHook>,
    /// The server-side recipes (07 §3), asked for the next step when a recipe's job runs dry.
    pub recipes: Arc<dyn RecipeHook>,
}

impl Deps {
    /// How this process gets its models; `caller` is who asks the local helper, for the subscriptions it
    /// runs.
    pub fn providers(&self, caller: HelperCaller) -> ProvidersFn {
        if let Some(p) = &self.providers {
            return p.clone();
        }
        let (db, settings) = (self.db.clone(), self.settings.clone());
        Arc::new(move || {
            let (db, settings, caller) = (db.clone(), settings.clone(), caller.clone());
            Box::pin(async move {
                let environ: Vec<(String, String)> = std::env::vars().collect();
                let helper = helper_queue::access(&settings, caller);
                heimdall_ai::policy::load_providers(&db, &settings, environ, &helper)
                    .await
                    .map_err(|e| e.to_string())
            })
        })
    }
}

/// How a run attempt ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// `succeeded`, `failed`, `cancelled` or `retry`.
    pub status: &'static str,
    pub error_class: Option<String>,
    pub error_message: Option<String>,
    pub summary: Option<RunSummary>,
    pub retry_in_s: f64,
    /// E.g. the Chromium version of a browser run (NFR-012).
    pub tool_version: Option<String>,
}

impl Outcome {
    fn new(status: &'static str) -> Self {
        Self {
            status,
            error_class: None,
            error_message: None,
            summary: None,
            retry_in_s: 0.0,
            tool_version: None,
        }
    }

    fn failed(class: impl Into<String>, message: impl Into<String>) -> Self {
        Self { error_class: Some(class.into()), error_message: Some(message.into()), ..Self::new("failed") }
    }
}

/// Runs one adapter run to a terminal state, or requeues it for a retry. Returns the outcome's
/// status, or `skipped` for a run that has already ended (or doesn't exist).
pub async fn execute_run(deps: &Deps, run_id: &str) -> Result<String> {
    let Some((run, job_id, case_id)) = start(deps, run_id).await? else { return Ok("skipped".to_owned()) };
    let reg = deps.registry.get(&run.adapter).cloned();
    let mut lease: Option<Box<dyn BrowserLease>> = None;
    let mut outcome = attempt(deps, &run, &job_id, &case_id, reg.as_ref(), &mut lease).await;
    if let Some(lease) = lease {
        // Close the browser and apply the profile recycle policy. Cancelled runs don't count.
        let version = lease.session().browser_version().map(str::to_owned);
        if outcome.status == "cancelled" {
            lease.finish(true, None, false).await;
        } else {
            lease.finish(outcome.status == "succeeded", outcome.error_class.clone(), true).await;
        }
        outcome.tool_version = version;
    }
    if outcome.status == "succeeded" && run.adapter == avatars::ADAPTER {
        let linked = avatars::link_accounts(deps, &run, &job_id, &case_id).await;
        let note = match linked {
            Ok(note) => note,
            Err(e) => {
                tracing::error!(module = "jobs.avatars", run_id, error = %e, "avatars.link_failed");
                Some("the accounts could not be compared; run the search again".to_owned())
            }
        };
        if let (Some(note), Some(summary)) = (note, &mut outcome.summary) {
            summary.message = format!("{}; {note}", summary.message);
        }
    }
    finish(deps, run_id, &outcome).await?;
    Ok(outcome.status.to_owned())
}

/// Everything between starting and finishing: the outcome, whatever happens.
async fn attempt(
    deps: &Deps,
    run: &AdapterRun,
    job_id: &str,
    case_id: &str,
    reg: Option<&RegisteredAdapter>,
    lease: &mut Option<Box<dyn BrowserLease>>,
) -> Outcome {
    let Some(reg) = reg else {
        return classify(
            &AdapterError::not_configured(format!("adapter {} is not installed in this worker", run.adapter)),
            None,
            None,
            run.attempts,
        );
    };
    let failure = Arc::new(Failure::default());
    let meta = reg.adapter.meta();
    let route_name = run
        .egress_route
        .clone()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| meta.egress.default_route.clone());
    let route = match route_for(&deps.settings, &route_name) {
        Ok(route) => route,
        Err(e) => return classify(&e, None, Some(reg), run.attempts),
    };
    // 06 §2: fail closed, never fall back to direct.
    if let Err(e) = ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await {
        return classify(&e, None, Some(reg), run.attempts);
    }
    let config = match plate_keys::run_config(&deps.db, deps.settings.secrets_key.as_ref(), reg).await {
        Ok(config) => config,
        Err(e) => return Outcome::failed("InternalError", format!("DatabaseError: {e}")),
    };
    let lease_s = meta.timeouts.run_s + 120.0;
    let mut slot = ConcurrencyLimiter::new(
        deps.redis.clone(),
        &meta.source_key,
        u32::try_from(meta.rate_limit.concurrency).unwrap_or(1),
        Duration::from_secs_f64(lease_s.max(0.0)),
    );
    match slot
        .acquire(
            &run.id,
            ConcurrencyLimiter::<ConnectionManager>::DEFAULT_POLL,
            ConcurrencyLimiter::<ConnectionManager>::DEFAULT_MAX_WAIT,
        )
        .await
    {
        Ok(()) => {}
        Err(LimitError::Timeout(e)) => return classify(&e, None, Some(reg), run.attempts),
        Err(e) => return Outcome::failed("InternalError", format!("RedisError: {e}")),
    }
    let ctx = Arc::new(context(deps, reg, config, run, (job_id, case_id), route.clone(), failure.clone()));
    let outcome = supervised(deps, reg, run, job_id, ctx.clone(), lease).await;
    ctx.aclose().await;
    if let Err(e) = slot.release(&run.id).await {
        tracing::warn!(module = "jobs.runner", run_id = %run.id, error = %e, "run.slot_release_failed");
    }
    outcome
}

async fn supervised(
    deps: &Deps,
    reg: &RegisteredAdapter,
    run: &AdapterRun,
    job_id: &str,
    ctx: Arc<WorkerRunContext>,
    lease: &mut Option<Box<dyn BrowserLease>>,
) -> Outcome {
    let meta = reg.adapter.meta();
    let input = match reg.adapter.validate_input(&run.input) {
        Ok(input) => input,
        Err(errors) => {
            let first = errors.first().map(ToString::to_string).unwrap_or_default();
            return Outcome::failed("InternalError", format!("ValidationError: {first}"));
        }
    };
    if meta.kind == AdapterKind::Browser {
        let Some(browsers) = &deps.browsers else {
            return classify(
                &AdapterError::not_configured("browser adapters run only in the browser worker"),
                None,
                Some(reg),
                run.attempts,
            );
        };
        let mut profiles = meta;
        if let Some(borrowed) = reg.adapter.browser_of(&input) {
            match deps.registry.get(&borrowed).filter(|t| t.adapter.meta().kind == AdapterKind::Browser) {
                Some(target) => profiles = target.adapter.meta(),
                None => {
                    let e = AdapterError::not_configured(format!(
                        "no browser adapter {}",
                        heimdall_adapter_sdk::pystr::repr(&borrowed)
                    ));
                    return classify(&e, None, Some(reg), run.attempts);
                }
            }
        }
        let start = BrowserStart {
            source_key: profiles.source_key.clone(),
            min_profiles: profiles.rate_limit.concurrency,
            route: heimdall_adapter_sdk::RunContext::egress(&*ctx).clone(),
            run_id: run.id.clone(),
            run_s: meta.timeouts.run_s,
        };
        match browsers.start(start).await {
            Ok(l) => {
                ctx.attach_browser(l.session());
                *lease = Some(l);
            }
            Err(e) => return classify(&e, Some(&ctx.failure), Some(reg), run.attempts),
        }
    }
    let adapter: Arc<dyn DynAdapter> = reg.adapter.clone();
    let task_ctx = ctx.clone();
    let task = tokio::spawn(async move { adapter.run(&*task_ctx, input).await });
    match supervise(&deps.redis, &ctx, task, job_id, meta.timeouts.run_s).await {
        Supervised::Done(Ok(summary)) => match ctx.failure.internal_message() {
            Some(message) => Outcome::failed("InternalError", message),
            None => Outcome { summary: Some(summary), ..Outcome::new("succeeded") },
        },
        Supervised::Done(Err(e)) => classify(&e, Some(&ctx.failure), Some(reg), run.attempts),
        Supervised::Cancelled => Outcome::new("cancelled"),
        Supervised::TimedOut(e) => classify(&e, None, Some(reg), run.attempts),
        Supervised::Crashed(message) => {
            tracing::error!(module = "jobs.runner", run_id = %run.id, error = %message, "run.crashed");
            Outcome::failed("InternalError", message)
        }
    }
}

fn context(
    deps: &Deps,
    reg: &RegisteredAdapter,
    config: Map<String, Value>,
    run: &AdapterRun,
    (job_id, case_id): (&str, &str),
    route: ResolvedRoute,
    failure: Arc<Failure>,
) -> WorkerRunContext {
    let meta = reg.adapter.meta().clone();
    let rate: Arc<dyn heimdall_adapter_sdk::RateGate> = Arc::new(WorkerRate::new(
        deps.redis.clone(),
        &meta.source_key,
        meta.rate_limit.limit(),
        failure.clone(),
    ));
    let llm = (meta.kind == AdapterKind::Ai).then(|| {
        WorkerLlm::new(
            deps.db.clone(),
            LlmRun {
                case_id: case_id.to_owned(),
                adapter: meta.name.clone(),
                job_id: job_id.to_owned(),
                run_id: run.id.clone(),
            },
            deps.settings.ai.clone(),
            rate.clone(),
            deps.providers(HelperCaller {
                actor: format!("adapter:{}", meta.name),
                case_id: Some(case_id.to_owned()),
            }),
            failure.clone(),
        )
    });
    let geoint = WorkerGeoint::new(
        deps.db.clone(),
        deps.redis.clone(),
        GeointRun {
            adapter: meta.name.clone(),
            case_id: case_id.to_owned(),
            run_id: run.id.clone(),
            job_id: job_id.to_owned(),
        },
        deps.agent.clone(),
        failure.clone(),
    );
    WorkerRunContext::new(ContextParts {
        db: deps.db.clone(),
        redis: deps.redis.clone(),
        store: deps.store.clone(),
        config,
        meta,
        run_id: run.id.clone(),
        job_id: job_id.to_owned(),
        case_id: case_id.to_owned(),
        route,
        rate,
        registry: deps.registry.clone(),
        tiles: deps.tiles.clone(),
        llm,
        geoint,
        skills: WorkerSkills::new(deps.skills.clone()),
        failure,
    })
}

enum Supervised {
    Done(std::result::Result<RunSummary, AdapterError>),
    Cancelled,
    TimedOut(AdapterError),
    Crashed(String),
}

/// The message of a panicked adapter task: a panic stands for the reference's unexpected
/// exception, whose stored message is `"<Type>: <message>"`; the panic's own text is kept as is.
fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(s) => *s,
        Err(payload) => {
            payload.downcast::<&'static str>().map(|s| (*s).to_owned()).unwrap_or_else(|_| "panic".to_owned())
        }
    }
}

/// Python's `f"{x:g}"` for a timeout in seconds.
fn seconds_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.0}")
    } else {
        heimdall_core::canonical::py_float_repr(x)
    }
}

/// Runs the adapter; stops it on cancellation (CORE-005) or when its active time exceeds `run_s`
/// (NFR-003). Time spent waiting for a human hand-off does not count towards the timeout.
async fn supervise(
    redis: &ConnectionManager,
    ctx: &WorkerRunContext,
    mut task: tokio::task::JoinHandle<std::result::Result<RunSummary, AdapterError>>,
    job_id: &str,
    run_s: f64,
) -> Supervised {
    let t0 = Instant::now();
    let mut cancel_seen_at: Option<Instant> = None;
    let finished = |joined: std::result::Result<_, tokio::task::JoinError>| match joined {
        Ok(result) => Supervised::Done(result),
        Err(e) if e.is_panic() => Supervised::Crashed(panic_message(e.into_panic())),
        Err(e) => Supervised::Crashed(format!("CancelledError: {e}")),
    };
    loop {
        if let Ok(joined) = tokio::time::timeout(POLL, &mut task).await {
            if cancel_seen_at.is_some() {
                return Supervised::Cancelled;
            }
            return finished(joined);
        }
        let now = Instant::now();
        if cancel_seen_at.is_none() && signals::is_cancelled(redis, job_id).await.unwrap_or(false) {
            heimdall_adapter_sdk::RunContext::cancelled(ctx).set();
            cancel_seen_at = Some(now);
        }
        if let Some(seen) = cancel_seen_at
            && now - seen > CANCEL_GRACE
        {
            task.abort();
            return Supervised::Cancelled;
        }
        let active = (now - t0).saturating_sub(ctx.human_wait());
        if active.as_secs_f64() > run_s {
            task.abort();
            return Supervised::TimedOut(AdapterError::timeout(format!(
                "run exceeded its {}s timeout",
                seconds_g(run_s)
            )));
        }
    }
}

/// The outcome of an adapter error: a retry when the adapter retries its class and attempts are
/// left (after `retry_after`, or `min(60, 2^attempts)` seconds), else a failure. `failure` names
/// the AI class an error stood for.
pub fn classify(
    err: &AdapterError,
    failure: Option<&Failure>,
    reg: Option<&RegisteredAdapter>,
    attempts: i32,
) -> Outcome {
    let class = failure.map_or_else(|| err.error_class().to_owned(), |f| f.class_of(err));
    if let Some(message) = failure.and_then(Failure::internal_message) {
        return Outcome::failed("InternalError", message);
    }
    if let Some(reg) = reg {
        let retry = &reg.adapter.meta().retry;
        if retry.on.contains(&class) && i64::from(attempts) < retry.max_attempts {
            let delay = err
                .retry_after
                .map(|d| d.as_secs_f64())
                .filter(|d| *d != 0.0)
                .unwrap_or_else(|| 60f64.min(2f64.powi(attempts)));
            return Outcome {
                error_class: Some(class),
                error_message: Some(err.message.clone()),
                retry_in_s: delay,
                ..Outcome::new("retry")
            };
        }
    }
    Outcome::failed(class, err.message.clone())
}

/// The run and its job, both row-locked, the job first: every transaction that locks both takes
/// them in that order (and the audit log's lock after), so a cancel and a finishing run can't
/// deadlock. `FOR NO KEY UPDATE`: status changes are serialised without blocking a sibling run
/// that inserts an event or evidence referring to the job.
async fn lock_job_and_run(conn: &mut PgConnection, run_id: &str) -> Result<Option<(Job, AdapterRun)>> {
    let job_id = sqlx::query_scalar!("SELECT job_id FROM jobs.adapter_run WHERE id = $1", run_id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(job_id) = job_id else { return Ok(None) };
    let job = models::lock_job(&mut *conn, &job_id).await?;
    let run = models::lock_run(&mut *conn, run_id).await?;
    Ok(job.zip(run))
}

/// The job's investigation, once the job has ended: its runtime decides what happens next.
fn investigation_to_advance(job: &Job) -> Option<String> {
    if is_terminal_job(&job.status) { job.investigation_id.clone() } else { None }
}

/// ADR-0033: the worker that ends an investigation's job moves the investigation along. A failure
/// here is logged, not raised: the run itself is done, and the sweep tries again.
async fn advance_investigation(deps: &Deps, investigation_id: Option<String>) {
    let Some(id) = investigation_id else { return };
    if let Err(e) = deps.agent.advance(&id).await {
        tracing::error!(module = "jobs.runner", investigation_id = %id, error = %e, "investigation.advance_failed");
    }
}

async fn status_event(
    conn: &mut PgConnection,
    run: &AdapterRun,
    status: &str,
    extra: &[(&str, Value)],
) -> Result<RunEvent> {
    let mut payload = Map::new();
    payload.insert("status".into(), json!(status));
    for (k, v) in extra {
        if !v.is_null() {
            payload.insert((*k).to_owned(), v.clone());
        }
    }
    add_event(conn, &run.job_id, Some(&run.id), "run_status", Value::Object(payload)).await
}

async fn start(deps: &Deps, run_id: &str) -> Result<Option<(AdapterRun, String, String)>> {
    let mut events: Staged = Vec::new();
    let mut tx = deps.db.begin().await?;
    let Some((mut job, mut run)) = lock_job_and_run(&mut tx, run_id).await? else { return Ok(None) };
    if is_terminal_run(&run.status) {
        return Ok(None);
    }
    let started;
    let settled;
    if job.cancel_requested {
        run.status = "cancelled".to_owned();
        run.finished_at = Some(now());
        models::save_run(&mut tx, &run).await?;
        events.push((status_event(&mut tx, &run, "cancelled", &[]).await?, Some(run.adapter.clone())));
        events.extend(finalize_job(&mut tx, &mut job).await?);
        started = None;
        settled = investigation_to_advance(&job);
    } else {
        run.status = "running".to_owned();
        run.started_at = Some(now());
        run.attempts += 1;
        run.error_class = None;
        run.error_message = None;
        models::save_run(&mut tx, &run).await?;
        let mut details = Map::new();
        details.insert("adapter".into(), json!(run.adapter));
        details.insert("adapter_version".into(), json!(run.adapter_version));
        details.insert("config_hash".into(), json!(run.config_hash));
        details.insert("egress_route".into(), json!(run.egress_route));
        details.insert("attempt".into(), json!(run.attempts));
        audit::append(
            &mut tx,
            Entry::new("system", "adapter_run.start")
                .case(&job.case_id)
                .subject("run", &run.id)
                .details(details),
        )
        .await?;
        events.push((
            status_event(&mut tx, &run, "running", &[("attempt", json!(run.attempts))]).await?,
            Some(run.adapter.clone()),
        ));
        events.extend(finalize_job(&mut tx, &mut job).await?);
        started = Some((run, job.id.clone(), job.case_id.clone()));
        settled = None;
    }
    tx.commit().await?;
    publish_all(&deps.redis, &events).await?;
    advance_investigation(deps, settled).await;
    Ok(started)
}

async fn finish(deps: &Deps, run_id: &str, outcome: &Outcome) -> Result<()> {
    let mut events: Staged = Vec::new();
    let mut added: Vec<AdapterRun> = Vec::new();
    let mut tx = deps.db.begin().await?;
    let (mut job, mut run) = lock_job_and_run(&mut tx, run_id)
        .await?
        .ok_or_else(|| crate::JobError::Internal(format!("run {run_id} vanished while it ran")))?;
    run.error_class.clone_from(&outcome.error_class);
    run.error_message.clone_from(&outcome.error_message);
    if let Some(version) =
        outcome.summary.as_ref().and_then(|s| s.tool_version.clone()).filter(|v| !v.is_empty())
    {
        run.tool_version = Some(version);
    } else if let Some(version) = outcome.tool_version.clone().filter(|v| !v.is_empty()) {
        run.tool_version = Some(version);
    }
    if outcome.status == "retry" && !job.cancel_requested {
        run.status = "queued".to_owned();
        models::save_run(&mut tx, &run).await?;
        let extra = [("retry_in_s", json!(outcome.retry_in_s)), ("error_class", json!(outcome.error_class))];
        events.push((status_event(&mut tx, &run, "queued", &extra).await?, Some(run.adapter.clone())));
    } else {
        let status = if outcome.status == "retry" { "cancelled" } else { outcome.status };
        run.status = status.to_owned();
        run.finished_at = Some(now());
        models::save_run(&mut tx, &run).await?;
        let mut details = Map::new();
        details.insert("status".into(), json!(status));
        details.insert("error_class".into(), json!(outcome.error_class));
        details.insert("adapter_version".into(), json!(run.adapter_version));
        details.insert("tool_version".into(), json!(run.tool_version));
        details.insert("attempts".into(), json!(run.attempts));
        audit::append(
            &mut tx,
            Entry::new("system", "adapter_run.finish")
                .case(&job.case_id)
                .subject("run", &run.id)
                .details(details),
        )
        .await?;
        let mut extra = vec![
            ("error_class", json!(outcome.error_class)),
            ("error_message", json!(outcome.error_message)),
        ];
        if let Some(summary) = &outcome.summary {
            extra.push(("summary", json!(summary.message)));
        }
        events.push((status_event(&mut tx, &run, status, &extra).await?, Some(run.adapter.clone())));
        if status == "succeeded" {
            // Fusion needs its hits' thumbnails (M1.9).
            added.extend(add_thumbs_run(&mut tx, &deps.registry, &job, &run).await?);
            // The avatars of the accounts it found (INV-003).
            added.extend(avatars::add_avatar_runs(&mut tx, &deps.registry, &job, &run).await?);
            for t in &added {
                events.push((status_event(&mut tx, t, "queued", &[]).await?, Some(t.adapter.clone())));
            }
        }
    }
    let mut advanced = advance_recipe(deps, &mut tx, &mut job).await?;
    events.append(&mut advanced.events);
    events.extend(finalize_job(&mut tx, &mut job).await?);
    let requeue = run.status == "queued";
    let (attempt, queue) = (run.attempts + 1, run.queue.clone());
    let settled = investigation_to_advance(&job);
    tx.commit().await?;
    publish_all(&deps.redis, &events).await?;
    if requeue {
        deps.enqueuer.enqueue(run_id, &queue, attempt, outcome.retry_in_s).await?;
    }
    for r in added.iter().chain(&advanced.runs) {
        deps.enqueuer.enqueue(&r.id, &r.queue, 1, 0.0).await?;
    }
    advance_investigation(deps, settled).await;
    tracing::info!(
        module = "jobs.runner",
        run_id,
        status = outcome.status,
        error_class = outcome.error_class.as_deref(),
        error_message = outcome.error_message.as_deref(),
        "run.finished"
    );
    Ok(())
}

/// Once every run of a recipe's job has ended, stages its next step in the same transaction
/// (ADR-0039). The job is locked, so of two runs that end together only the later one gets here.
/// A fault in the recipe ends the chain, never the run that has just finished.
async fn advance_recipe(deps: &Deps, tx: &mut PgConnection, job: &mut Job) -> Result<Advanced> {
    if job.cancel_requested || !job.recipe_state.as_ref().is_some_and(|r| r.is_open()) {
        return Ok(Advanced::default());
    }
    let going = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM jobs.adapter_run
                          WHERE job_id = $1 AND status IN ('queued', 'running', 'needs_human')) AS "going!""#,
        job.id
    )
    .fetch_one(&mut *tx)
    .await?;
    if going {
        return Ok(Advanced::default());
    }
    let before = job.recipe_state.clone();
    let mut savepoint = tx.begin().await?;
    let advanced = match deps.recipes.next(&mut savepoint, job).await {
        Ok(advanced) => {
            savepoint.commit().await?;
            advanced
        }
        Err(e) => {
            savepoint.rollback().await?;
            tracing::error!(module = "jobs.runner", job_id = %job.id, error = %e, "recipe.next_failed");
            job.recipe_state = before;
            if let Some(recipe) = &mut job.recipe_state {
                if let Some(step) = recipe.steps.iter_mut().find(|s| !s.status.ended()) {
                    step.notes
                        .push("the next step could not be worked out; the worker's log says why".to_owned());
                }
                recipe.close(Phase::Failed, StepStatus::Failed);
            }
            Advanced::default()
        }
    };
    models::save_job(&mut *tx, job).await?;
    Ok(advanced)
}

/// On worker start: makes claimable again the runs that are still queued (but not one a worker
/// claimed less than `grace_s` ago), and the runs stuck in `running` well past their timeout
/// (their worker died). Returns how many.
pub async fn recover_orphans(deps: &Deps, queues: &[String], grace_s: f64) -> Result<usize> {
    let mut to_enqueue: Vec<(String, String, i32)> = Vec::new();
    {
        let mut tx = deps.db.begin().await?;
        let rows = sqlx::query!(
            "SELECT id, adapter, queue, status, started_at, attempts, claimed_at FROM jobs.adapter_run \
             WHERE queue = ANY($1::varchar[]) AND status IN ('queued', 'running') ORDER BY id FOR UPDATE",
            queues,
        )
        .fetch_all(&mut *tx)
        .await?;
        let at = now();
        for row in rows {
            if row.status == "running" {
                let run_s =
                    deps.registry.get(&row.adapter).map_or(300.0, |r| r.adapter.meta().timeouts.run_s);
                let limit = run_s + grace_s;
                let fresh = row.started_at.is_none_or(|s| (at - s).as_seconds_f64() < limit);
                if fresh {
                    continue;
                }
                sqlx::query!("UPDATE jobs.adapter_run SET status = 'queued' WHERE id = $1", row.id)
                    .execute(&mut *tx)
                    .await?;
            } else if row.claimed_at.is_some_and(|c| (at - c).as_seconds_f64() < grace_s) {
                // Claimed by a worker that is about to start it. arq deduplicated this enqueue
                // (same job id while the first was pending); a claim older than the grace is a
                // worker that died before starting the run.
                continue;
            }
            // The dead worker's claim is taken back, so the enqueue below doesn't take it for a
            // live claim of the same attempt.
            sqlx::query!(
                "UPDATE jobs.adapter_run SET claimed_by = NULL, claimed_at = NULL WHERE id = $1",
                row.id
            )
            .execute(&mut *tx)
            .await?;
            to_enqueue.push((row.id, row.queue, row.attempts + 1));
        }
        tx.commit().await?;
    }
    for (run_id, queue, attempt) in &to_enqueue {
        deps.enqueuer.enqueue(run_id, queue, *attempt, 0.0).await?;
    }
    Ok(to_enqueue.len())
}

/// Runs the outcome of an error through [`classify`] for a stored class name (the parity tests).
pub fn classify_class(
    class: &str,
    message: &str,
    retry_after: Option<f64>,
    reg: Option<&RegisteredAdapter>,
    attempts: i32,
) -> Outcome {
    let class = ErrorClass::ALL.iter().copied().find(|c| c.as_str() == class).unwrap_or(ErrorClass::Blocked);
    let mut err = AdapterError::new(class, message);
    err.retry_after = retry_after.map(Duration::from_secs_f64);
    classify(&err, None, reg, attempts)
}
