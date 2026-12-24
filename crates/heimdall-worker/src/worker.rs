//! The worker of one queue: the reference's arq worker (`worker_settings(queue)` run by
//! `arq.run_worker`), on runs claimed from Postgres (ADR-0044).
//!
//! What a running [`Worker`] does:
//! - At start, `recover_orphans` for its queue; the ai worker also sweeps geolocation
//!   investigations (ADR-0033). Then it logs `worker.started` with the adapter count.
//! - Claims the oldest claimable run of its queue (`claim_next`) whenever it has a free slot, and
//!   runs it with `execute_run` under the job timeout. It wakes on `NOTIFY heimdall_runs` for its
//!   queue and polls every half second (arq's `poll_delay`), so a lost notification only delays a
//!   run. At most `max_jobs` runs, tile requests and cron jobs run at once.
//! - The default worker answers the API's imagery tile requests
//!   ([`heimdall_jobs::tile_queue`]), runs the integrity check on Sundays at 03:00, brings the loaded
//!   sanctions lists and reference datasets up to date at 04:23 (INV-006, INV-011) and, when an
//!   authority is configured, gets trusted timestamps for new captures every minute (EVD-006); the ai
//!   worker runs the agent sweep every minute at :20, and answers the operator's questions in plain words
//!   (AI-015). A cron tick runs once across the workers of a queue (arq's `unique`).
//! - Writes a health line (arq's format) to its health key at start and hourly.
//! - On a signal it stops taking work, waits up to [`WorkerOptions::shutdown_grace`] for what is
//!   running, and returns. A run still going then stays `running` until a worker recovers it, as a
//!   run did when arq's worker was killed.

use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use heimdall_adapter_sdk::registry::Registry;
use heimdall_ai::plans::HelperCaller;
use heimdall_ask::{Desk, Pace};
use heimdall_core::Settings;
use heimdall_evidence::{FilesystemBlobStore, timestamp};
use heimdall_geoint::registry::{SkillRegistry, load_for_settings};
use heimdall_jobs::models::now;
use heimdall_jobs::plan_queue::{self, PlanRequest};
use heimdall_jobs::queue::{CHANNEL, claim_next};
use heimdall_jobs::runner::ORPHAN_GRACE_S;
use heimdall_jobs::skills::SkillLoader;
use heimdall_jobs::tile_queue::{self, TileAnswer, TileRequest};
use heimdall_jobs::{Deps, Enqueuer, PgEnqueuer, execute_run, recover_orphans};
use heimdall_maps::TileService;
use heimdall_maps::streaming::{install_world, installed, streaming};
use heimdall_monitors::Engine;
use heimdall_monitors::areas::Areas;
use heimdall_monitors::push::push_alerts;
use heimdall_monitors::rules::Rules;
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use sqlx::postgres::PgListener;
use time::{OffsetDateTime, PrimitiveDateTime};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;

use crate::cron::next_cron;
use crate::integrity::verify_integrity;
use crate::queues::{CronJob, CronTask, QueueSpec, spec};
use crate::wiring::{self, AgentResources, ChannelMedia, Sweep};
use crate::{Result, WorkerError};

/// Timings a test can shorten.
#[derive(Debug, Clone)]
pub struct WorkerOptions {
    /// How often the queue is polled when no notification came (arq's `poll_delay`).
    pub poll: Duration,
    /// How long a stopping worker waits for what it is running.
    pub shutdown_grace: Duration,
    /// How often the health line is written (arq's `health_check_interval`).
    pub health_interval: Duration,
    /// How long one wait for a tile request lasts before the worker checks whether to stop.
    pub tile_wait: Duration,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(500),
            shutdown_grace: Duration::from_secs(8),
            health_interval: Duration::from_secs(3600),
            tile_wait: Duration::from_secs(1),
        }
    }
}

/// What a worker did, counted as arq counted it for its health line.
#[derive(Debug, Default)]
pub struct Stats {
    /// Runs and other work that ended without an error (a run that will be retried included).
    pub complete: AtomicU64,
    /// Work that ended in an error or hit the job timeout.
    pub failed: AtomicU64,
    /// Runs that ended as `retry` (queued again for their next attempt).
    pub retried: AtomicU64,
}

/// A snapshot of [`Stats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub complete: u64,
    pub failed: u64,
    pub retried: u64,
}

impl Stats {
    pub fn counts(&self) -> Counts {
        Counts {
            complete: self.complete.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            retried: self.retried.load(Ordering::Relaxed),
        }
    }
}

/// A worker of one queue, ready to run.
pub struct Worker {
    spec: QueueSpec,
    deps: Deps,
    sweep: Option<Arc<dyn Sweep>>,
    tiles: Option<Arc<TileService<ConnectionManager>>>,
    redis_client: redis::Client,
    id: String,
    options: WorkerOptions,
    stats: Arc<Stats>,
}

/// Shared by the worker's loops.
struct Shared {
    spec: QueueSpec,
    deps: Deps,
    sweep: Option<Arc<dyn Sweep>>,
    tiles: Option<Arc<TileService<ConnectionManager>>>,
    redis_client: redis::Client,
    id: String,
    options: WorkerOptions,
    stats: Arc<Stats>,
    slots: Arc<Semaphore>,
    /// Work running now (arq's `j_ongoing`).
    ongoing: AtomicUsize,
}

/// Counts one piece of work as running while it lives, and holds its slot.
struct Busy {
    shared: Arc<Shared>,
    _slot: OwnedSemaphorePermit,
}

impl Busy {
    fn new(shared: Arc<Shared>, slot: OwnedSemaphorePermit) -> Self {
        shared.ongoing.fetch_add(1, Ordering::Relaxed);
        Self { shared, _slot: slot }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.shared.ongoing.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Worker {
    /// A worker over resources the caller built (tests, or a process that builds its own).
    /// `tiles` is the tile service the default worker answers requests with; `redis_client` opens
    /// the connection it waits for them on.
    pub fn new(
        spec: QueueSpec,
        deps: Deps,
        sweep: Option<Arc<dyn Sweep>>,
        tiles: Option<Arc<TileService<ConnectionManager>>>,
        redis_client: redis::Client,
        options: WorkerOptions,
    ) -> Self {
        let id = format!("{}@{}:{}", spec.queue, host_name(), std::process::id());
        Self { spec, deps, sweep, tiles, redis_client, id, options, stats: Arc::default() }
    }

    /// The worker the reference's `startup` built: the runtime database, Redis, the blob store,
    /// every compiled-in adapter and the case export, the Postgres enqueuer, the tile service, the
    /// operator's skill
    /// pack and what [`wiring`] plugs in.
    pub async fn from_settings(queue: &str, settings: Settings) -> Result<Self> {
        let spec = spec(queue)?;
        let settings = Arc::new(settings);
        let db = Database::runtime(&settings.db)?;
        let redis_client = redis::Client::open(settings.redis_url.expose())?;
        let redis = ConnectionManager::new(redis_client.clone()).await?;
        let store = FilesystemBlobStore::new(&settings.evidence_dir)?;
        let environ: Vec<(String, String)> = std::env::vars().collect();
        let registry: Arc<Registry> = Arc::new(wiring::registry(&environ, &db, &store, &settings)?);
        let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
        let agent = wiring::agent(&AgentResources {
            db: db.clone(),
            redis: redis.clone(),
            enqueuer: enqueuer.clone(),
            registry: registry.clone(),
            settings: settings.clone(),
        });
        let recipes = wiring::recipes(&registry, &settings);
        let tiles = Arc::new(TileService::new((*settings).clone(), redis.clone()));
        let deps = Deps {
            db,
            redis: redis.clone(),
            store,
            registry,
            settings: settings.clone(),
            enqueuer,
            browsers: wiring::browsers(&settings, &redis, queue),
            providers: None,
            tiles: Some(tiles.clone()),
            skills: Some(skill_loader(&settings)),
            agent: agent.hook,
            recipes,
        };
        Ok(Self::new(spec, deps, agent.sweep, Some(tiles), redis_client, WorkerOptions::default()))
    }

    /// The name it claims runs under (`claimed_by`).
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    /// Starts up, then works until `shutdown` resolves (see the module docs). Errors only when it
    /// can't start: a failure later is logged and the worker carries on.
    pub async fn run<F: Future<Output = ()>>(self, shutdown: F) -> Result<Counts> {
        let shared = Arc::new(Shared {
            slots: Arc::new(Semaphore::new(self.spec.max_jobs)),
            spec: self.spec,
            deps: self.deps,
            sweep: self.sweep,
            tiles: self.tiles,
            redis_client: self.redis_client,
            id: self.id,
            options: self.options,
            stats: self.stats,
            ongoing: AtomicUsize::new(0),
        });
        shared.start_up().await?;
        let (stop_tx, stop_rx) = watch::channel(false);
        let wake = Arc::new(Notify::new());
        let mut loops = JoinSet::new();
        loops.spawn(listen(shared.clone(), wake.clone(), stop_rx.clone()));
        if shared.spec.tiles && shared.tiles.is_some() {
            loops.spawn(serve_tiles(shared.clone(), stop_rx.clone()));
            loops.spawn(install_map(shared.clone(), stop_rx.clone()));
        }
        if shared.spec.plans {
            loops.spawn(serve_plans(shared.clone(), stop_rx.clone()));
        }
        if shared.spec.questions {
            loops.spawn(answer_questions(shared.clone(), stop_rx.clone()));
        }
        for job in shared.spec.crons.clone() {
            loops.spawn(run_cron(shared.clone(), job, stop_rx.clone()));
        }
        loops.spawn(write_health(shared.clone(), stop_rx.clone()));

        tokio::pin!(shutdown);
        tokio::select! {
            () = &mut shutdown => {}
            () = claim_loop(shared.clone(), wake) => {}
        }
        let _ = stop_tx.send(true);
        while loops.join_next().await.is_some() {}
        let max = u32::try_from(shared.spec.max_jobs).unwrap_or(u32::MAX);
        let drained =
            tokio::time::timeout(shared.options.shutdown_grace, shared.slots.acquire_many(max)).await;
        if drained.is_err() {
            tracing::warn!(queue = %shared.spec.queue, running = shared.running(), "worker.stopped_while_running");
        }
        if let Some(tiles) = &shared.tiles {
            tiles.close();
        }
        tracing::info!(queue = %shared.spec.queue, "worker.stopped");
        Ok(shared.stats.counts())
    }
}

impl Shared {
    async fn start_up(&self) -> Result<()> {
        let queues = vec![self.spec.queue.clone()];
        let recovered = recover_orphans(&self.deps, &queues, ORPHAN_GRACE_S).await?;
        if self.spec.queue == "ai"
            && let Some(sweep) = &self.sweep
        {
            sweep.sweep().await.map_err(|e| WorkerError::Setup(format!("agent sweep: {e}")))?;
        }
        tracing::info!(
            module = "worker",
            queue = %self.spec.queue,
            adapters = self.deps.registry.len(),
            recovered,
            "worker.started"
        );
        Ok(())
    }

    fn running(&self) -> usize {
        self.ongoing.load(Ordering::Relaxed)
    }

    fn done(&self, ok: bool) {
        let counter = if ok { &self.stats.complete } else { &self.stats.failed };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Until the worker stops: whether it has been told to.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    while !*stop.borrow() {
        if stop.changed().await.is_err() {
            return;
        }
    }
}

// ---------- runs ----------

async fn claim_loop(shared: Arc<Shared>, wake: Arc<Notify>) {
    let queues = vec![shared.spec.queue.clone()];
    loop {
        let Ok(slot) = shared.slots.clone().acquire_owned().await else { return };
        let claimed = match shared.deps.db.acquire().await {
            Ok(mut conn) => claim_next(&mut conn, &queues, &shared.id).await,
            Err(e) => Err(e),
        };
        match claimed {
            Ok(Some(claim)) => {
                let shared = shared.clone();
                let busy = Busy::new(shared.clone(), slot);
                tokio::spawn(async move { run_one(shared, claim.run_id, busy).await });
            }
            Ok(None) => {
                drop(slot);
                tokio::select! {
                    () = wake.notified() => {}
                    () = tokio::time::sleep(shared.options.poll) => {}
                }
            }
            Err(e) => {
                drop(slot);
                tracing::error!(queue = %shared.spec.queue, error = %e, "worker.claim_failed");
                tokio::time::sleep(shared.options.poll).await;
            }
        }
    }
}

/// `execute_run_task`: one claimed run, under arq's job timeout.
async fn run_one(shared: Arc<Shared>, run_id: String, _busy: Busy) {
    match tokio::time::timeout(shared.spec.job_timeout, execute_run(&shared.deps, &run_id)).await {
        Ok(Ok(status)) => {
            if status == "retry" {
                shared.stats.retried.fetch_add(1, Ordering::Relaxed);
            }
            shared.done(true);
            tracing::debug!(run_id = %run_id, status = %status, "run.done");
        }
        Ok(Err(e)) => {
            shared.done(false);
            tracing::error!(run_id = %run_id, error = %e, "run.task_failed");
        }
        Err(_) => {
            shared.done(false);
            tracing::error!(run_id = %run_id, timeout_s = shared.spec.job_timeout.as_secs(), "run.job_timeout");
        }
    }
}

/// Wakes the claim loop on `NOTIFY heimdall_runs, '<queue>'`. A dropped connection is opened
/// again; what it missed the poll picks up.
async fn listen(shared: Arc<Shared>, wake: Arc<Notify>, mut stop: watch::Receiver<bool>) {
    loop {
        let mut listener = match PgListener::connect_with(shared.deps.db.pool()).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!(error = %e, "worker.listen_failed");
                tokio::select! {
                    () = stopped(&mut stop) => return,
                    () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                }
            }
        };
        if let Err(e) = listener.listen(CHANNEL).await {
            tracing::warn!(error = %e, "worker.listen_failed");
            tokio::select! {
                () = stopped(&mut stop) => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => continue,
            }
        }
        loop {
            tokio::select! {
                () = stopped(&mut stop) => return,
                message = listener.recv() => match message {
                    Ok(note) => {
                        if note.payload() == shared.spec.queue {
                            wake.notify_one();
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "worker.listen_failed");
                        break;
                    }
                },
            }
        }
    }
}

// ---------- imagery tiles ----------

/// `fetch_tile_task` for every request the API sends (the default worker).
async fn serve_tiles(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let Some(tiles) = shared.tiles.clone() else { return };
    // `BLPOP` holds the connection for its wait: a connection of its own, without the client's
    // default response timeout.
    let config = redis::AsyncConnectionConfig::new().set_response_timeout(None);
    loop {
        if *stop.borrow() {
            return;
        }
        let mut conn = match shared.redis_client.get_multiplexed_async_connection_with_config(&config).await {
            Ok(conn) => conn,
            Err(e) => {
                tracing::warn!(error = %e, "tiles.wait_failed");
                tokio::select! {
                    () = stopped(&mut stop) => return,
                    () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                }
            }
        };
        loop {
            if *stop.borrow() {
                return;
            }
            let request = match tile_queue::next_request(&mut conn, shared.options.tile_wait).await {
                Ok(Some(request)) => request,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(error = %e, "tiles.wait_failed");
                    break;
                }
            };
            let mut redis = shared.deps.redis.clone();
            if request.expired(tile_queue::now_ms()) {
                if let Err(e) = tile_queue::drop_expired(&mut redis, &request).await {
                    tracing::warn!(error = %e, "tiles.answer_failed");
                }
                continue;
            }
            let Ok(slot) = shared.slots.clone().acquire_owned().await else { return };
            let (shared, tiles) = (shared.clone(), tiles.clone());
            let busy = Busy::new(shared.clone(), slot);
            tokio::spawn(async move { fetch_tile(shared, tiles, request, redis, busy).await });
        }
    }
}

async fn fetch_tile(
    shared: Arc<Shared>,
    tiles: Arc<TileService<ConnectionManager>>,
    request: TileRequest,
    mut redis: ConnectionManager,
    _busy: Busy,
) {
    let result = tiles.request(&request.source, request.z, request.x, request.y).await;
    let answer = TileAnswer::from_result(&result);
    shared.done(matches!(answer, TileAnswer::Done { .. }));
    if let Err(e) = tile_queue::answer(&mut redis, &request, &answer).await {
        tracing::warn!(error = %e, "tiles.answer_failed");
    }
}

/// Installs the world map while the map streams and there is none (13 §8.2): at the first start, and
/// after streaming is switched on. Tried again after a minute, then less and less often.
async fn install_map(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    const LOCK: &str = "heimdall:map:install";
    const LOOK_AGAIN: Duration = Duration::from_secs(60);
    const LONGEST: Duration = Duration::from_secs(15 * 60);
    let settings = shared.deps.settings.clone();
    let mut redis = shared.deps.redis.clone();
    let mut wait = LOOK_AGAIN;
    loop {
        let mut pause = LOOK_AGAIN;
        if !installed(&settings) && streaming(&settings) {
            // One worker at a time; the lock runs out if that one dies.
            let mut lock = redis::cmd("SET");
            lock.arg(LOCK).arg(1).arg("NX").arg("EX").arg(1800);
            let mine = lock.query_async::<Option<String>>(&mut redis).await.is_ok_and(|set| set.is_some());
            if mine {
                let result = tokio::select! {
                    () = stopped(&mut stop) => None,
                    result = install_world(&settings) => Some(result),
                };
                if let Err(e) = redis::cmd("DEL").arg(LOCK).query_async::<()>(&mut redis).await {
                    tracing::warn!(error = %e, "map.install_unlock_failed");
                }
                match result {
                    None => return,
                    Some(Ok(_)) => wait = LOOK_AGAIN,
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "map.install_failed");
                        pause = wait;
                        wait = (wait * 2).min(LONGEST);
                    }
                }
            }
        }
        tokio::select! {
            () = stopped(&mut stop) => return,
            () = tokio::time::sleep(pause) => {}
        }
    }
}

// ---------- subscriptions ----------

/// What the API asks for the operator's subscriptions (AI-014), beside the runs. A
/// request waits for no run: a full worker would leave the operator looking at a sign-in that hangs.
async fn serve_plans(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let config = redis::AsyncConnectionConfig::new().set_response_timeout(None);
    let mut tasks = JoinSet::new();
    'connect: while !*stop.borrow() {
        let mut conn = match shared.redis_client.get_multiplexed_async_connection_with_config(&config).await {
            Ok(conn) => conn,
            Err(e) => {
                tracing::warn!(error = %e, "plans.wait_failed");
                tokio::select! {
                    () = stopped(&mut stop) => break,
                    () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                }
            }
        };
        while !*stop.borrow() {
            while tasks.try_join_next().is_some() {}
            match plan_queue::next_request(&mut conn, shared.options.tile_wait).await {
                Ok(Some(request)) => {
                    tasks.spawn(do_plan_task(shared.clone(), request));
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "plans.wait_failed");
                    continue 'connect;
                }
            }
        }
    }
    // A sign-in's code can be used once: let it finish.
    while tasks.join_next().await.is_some() {}
}

async fn do_plan_task(shared: Arc<Shared>, request: PlanRequest) {
    let environ: Vec<(String, String)> = std::env::vars().collect();
    let done =
        heimdall_ai::plans::desk::perform(&shared.deps.db, &shared.deps.settings, environ, &request.task)
            .await;
    let mut redis = shared.deps.redis.clone();
    if let Err(e) = plan_queue::answer(&mut redis, &request, &done).await {
        tracing::warn!(error = %e, "plans.answer_failed");
    }
}

// ---------- questions ----------

/// The operator's questions in plain words (AI-015). They aren't jobs: one can span cases, and a job has
/// one. A question that is being answered when the worker stops goes back in line.
async fn answer_questions(shared: Arc<Shared>, stop: watch::Receiver<bool>) {
    let deps = &shared.deps;
    let caller = HelperCaller { actor: "adapter:ask".to_owned(), case_id: None };
    let providers = deps.providers(caller);
    let desk = Desk::new(deps.db.clone(), deps.settings.clone(), providers, Pace::default());
    desk.serve(stop).await;
}

// ---------- cron ----------

fn utc_now() -> PrimitiveDateTime {
    let now = OffsetDateTime::now_utc();
    PrimitiveDateTime::new(now.date(), now.time())
}

fn unix_ms(at: PrimitiveDateTime) -> i128 {
    at.assume_utc().unix_timestamp_nanos() / 1_000_000
}

/// One cron job: waits for each tick, takes it unless another worker of the queue did (arq's
/// unique job id `{name}:{tick in ms}`), and runs it in a slot.
async fn run_cron(shared: Arc<Shared>, job: CronJob, mut stop: watch::Receiver<bool>) {
    let mut next = if job.run_at_startup { utc_now() } else { next_cron(utc_now(), &job.schedule) };
    loop {
        let wait = (next - utc_now()).max(time::Duration::ZERO);
        let wait = Duration::try_from(wait).unwrap_or(Duration::ZERO);
        tokio::select! {
            () = stopped(&mut stop) => return,
            () = tokio::time::sleep(wait) => {}
        }
        let tick = next;
        next = next_cron(tick, &job.schedule);
        if job.unique && !take_tick(&shared, &job, tick).await {
            continue;
        }
        let Ok(slot) = shared.slots.clone().acquire_owned().await else { return };
        let busy = Busy::new(shared.clone(), slot);
        let shared = shared.clone();
        tokio::spawn(async move { cron_task(shared, job.task, busy).await });
    }
}

/// Whether this worker takes the tick. Redis down: it runs, as a lone worker would.
async fn take_tick(shared: &Shared, job: &CronJob, tick: PrimitiveDateTime) -> bool {
    let key = format!("heimdall:cron:{}:{}", job.name, unix_ms(tick));
    let mut redis = shared.deps.redis.clone();
    match redis::cmd("SET")
        .arg(&key)
        .arg(&shared.id)
        .arg("NX")
        .arg("EX")
        .arg(3600)
        .query_async::<Option<String>>(&mut redis)
        .await
    {
        Ok(taken) => taken.is_some(),
        Err(e) => {
            tracing::warn!(error = %e, cron = job.name, "cron.unique_failed");
            true
        }
    }
}

/// Runs one cron job now (also what the tests call).
pub async fn run_cron_task(deps: &Deps, sweep: Option<&Arc<dyn Sweep>>, task: CronTask) -> Result<()> {
    match task {
        CronTask::VerifyIntegrity => {
            verify_integrity(&deps.db, &deps.store).await?;
        }
        CronTask::StampEvidence => {
            timestamp::sweep(&deps.db, &deps.store, &deps.settings).await?;
        }
        CronTask::RefreshSanctions => {
            use heimdall_sanctions::{Which, reference};
            // Each dataset's error is stored with it and logged; the others go on.
            let lists = heimdall_sanctions::refresh(&deps.db, &deps.settings, Which::Due, &|_| {}).await;
            let shelf = reference::refresh(&deps.db, &deps.settings, Which::Due, &|_| {}).await;
            for refreshed in lists.map_err(|e| WorkerError::Setup(e.to_string()))? {
                if let Err(e) = refreshed.outcome {
                    tracing::error!(module = "sanctions", dataset = refreshed.dataset, error = %e, "sanctions.refresh_failed");
                }
            }
            for refreshed in shelf.map_err(|e| WorkerError::Setup(e.to_string()))? {
                if let Err(e) = refreshed.outcome {
                    tracing::error!(module = "reference", dataset = refreshed.dataset, error = %e, "reference.refresh_failed");
                }
            }
        }
        CronTask::RunMonitors => {
            let media = ChannelMedia::new(&deps.registry, &deps.settings);
            let engine = Engine {
                db: &deps.db,
                redis: &deps.redis,
                registry: &deps.registry,
                enqueuer: deps.enqueuer.as_ref(),
                media: Some(&media),
            };
            engine.tick(now()).await?;
        }
        CronTask::WatchAreas => {
            Areas { db: &deps.db, redis: &deps.redis }.tick(now()).await?;
        }
        CronTask::RunRules => {
            let starter = wiring::Starts::new(deps);
            let rules = Rules {
                db: &deps.db,
                redis: &deps.redis,
                enqueuer: deps.enqueuer.as_ref(),
                starter: &starter,
            };
            rules.tick(now()).await?;
        }
        CronTask::PushAlerts => {
            push_alerts(&deps.db, &deps.settings, now()).await?;
        }
        CronTask::AdvanceInvestigations => {
            if let Some(sweep) = sweep {
                sweep.sweep().await.map_err(WorkerError::Setup)?;
            }
        }
    }
    Ok(())
}

async fn cron_task(shared: Arc<Shared>, task: CronTask, _busy: Busy) {
    let result = run_cron_task(&shared.deps, shared.sweep.as_ref(), task).await;
    if let Err(e) = &result {
        tracing::error!(task = ?task, error = %e, "cron.failed");
    }
    shared.done(result.is_ok());
}

// ---------- health ----------

/// arq's health line: `Dec-18 22:47:52 j_complete=0 j_failed=0 j_retried=0 j_ongoing=0 queued=0`.
pub fn health_line(at: PrimitiveDateTime, counts: Counts, ongoing: usize, queued: i64) -> String {
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        [usize::from(u8::from(at.month())) - 1];
    format!(
        "{month}-{:02} {:02}:{:02}:{:02} j_complete={} j_failed={} j_retried={} j_ongoing={ongoing} queued={queued}",
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        counts.complete,
        counts.failed,
        counts.retried,
    )
}

async fn write_health(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    loop {
        let queued = match shared.deps.db.acquire().await {
            Ok(mut conn) => sqlx::query_scalar!(
                "SELECT count(*) FROM jobs.adapter_run WHERE status = 'queued' AND queue = $1",
                shared.spec.queue,
            )
            .fetch_one(&mut *conn)
            .await
            .ok()
            .flatten()
            .unwrap_or(0),
            Err(_) => 0,
        };
        let line = health_line(utc_now(), shared.stats.counts(), shared.running(), queued);
        let ttl_ms = u64::try_from(shared.options.health_interval.as_millis())
            .unwrap_or(u64::MAX)
            .saturating_add(1000);
        let mut redis = shared.deps.redis.clone();
        if let Err(e) = redis::cmd("PSETEX")
            .arg(&shared.spec.health_check_key)
            .arg(ttl_ms)
            .arg(&line)
            .query_async::<()>(&mut redis)
            .await
        {
            tracing::warn!(error = %e, "worker.health_failed");
        }
        tokio::select! {
            () = stopped(&mut stop) => return,
            () = tokio::time::sleep(shared.options.health_interval) => {}
        }
    }
}

// ---------- process ----------

fn host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "worker".to_owned())
}

/// Skills bundled with the binary: none since the pack moved to the operator's private repository
/// (ADR-0029, ADR-0032); the reference's `geoint/skills/` is gone too.
const NO_BUILTIN_SKILLS: &str = "";

/// `get_registry()`: the operator's pack at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`, loaded once per
/// process (a failed load is tried again on the next run).
fn skill_loader(settings: &Settings) -> SkillLoader {
    static LOADED: OnceLock<SkillRegistry> = OnceLock::new();
    let extra = settings.geoint.extra_skills_dir.clone();
    Arc::new(move || {
        if let Some(registry) = LOADED.get() {
            return Ok(registry.clone());
        }
        let registry =
            load_for_settings(Path::new(NO_BUILTIN_SKILLS), extra.as_deref()).map_err(|e| e.to_string())?;
        Ok(LOADED.get_or_init(|| registry).clone())
    })
}

/// Resolves on Ctrl-C or SIGTERM (`docker stop`).
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// `heimdall worker --queue <queue>`: a worker of the queue on the configured services until a
/// signal.
pub async fn run(queue: &str, settings: Settings) -> Result<()> {
    let _ = heimdall_core::logging::init(&settings.log_level, settings.log_json);
    let worker = Worker::from_settings(queue, settings).await?;
    let db = worker.deps.db.clone();
    worker.run(shutdown_signal()).await?;
    db.close().await;
    Ok(())
}
