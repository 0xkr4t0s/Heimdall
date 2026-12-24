//! The worker on the test Postgres and Redis (`deploy/docker-compose.test.yml`): runs claimed and
//! run end to end with the compiled-in `demo_echo`, the wake on `NOTIFY`, the queue and concurrency
//! limits, orphan recovery at start, the API's tile requests, cron ticks across workers, the
//! integrity check. No network beyond loopback.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, Registry, RunContext, RunSummary,
};
use heimdall_core::Settings;
use heimdall_core::config::AlertSeverity;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::service::{JobRequest, create_job};
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Deps, Enqueuer, PgEnqueuer};
use heimdall_maps::{TileCache, TileRequestError, TileRequester, TileService};
use heimdall_monitors::Media;
use heimdall_monitors::alerts::{AlertKind, NewAlert, raise};
use heimdall_monitors::rules::store::{Limits, NewRule, RulePatch};
use heimdall_monitors::rules::{self, Action};
use heimdall_monitors::store::{self, NewMonitor};
use heimdall_store::audit::{Entry, append};
use heimdall_store::testing::TestDatabase;
use heimdall_worker::cron::CronSchedule;
use heimdall_worker::integrity::verify_integrity;
use heimdall_worker::queues::{CronJob, CronTask, QueueSpec, spec};
use heimdall_worker::wiring::Sweep;
use heimdall_worker::worker::health_line;
use heimdall_worker::{Worker, WorkerOptions};
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn redis_url() -> String {
    std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned())
}

async fn redis() -> (redis::Client, ConnectionManager) {
    let client = redis::Client::open(redis_url()).unwrap();
    let manager = ConnectionManager::new(client.clone())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    (client, manager)
}

fn settings(vars: &[(&str, String)]) -> Settings {
    // No worker of these tests installs the world map.
    let quiet = [("HEIMDALL_MAP__STREAM".to_owned(), "false".to_owned())];
    Settings::from_vars(quiet.into_iter().chain(vars.iter().map(|(k, v)| ((*k).to_owned(), v.clone()))))
        .unwrap()
}

struct Env {
    db: TestDatabase,
    deps: Deps,
    client: redis::Client,
    _dir: tempfile::TempDir,
}

async fn env(vars: &[(&str, String)]) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let (client, manager) = redis().await;
    let dir = tempfile::tempdir().unwrap();
    let mut vars = vars.to_vec();
    vars.push(("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence").to_string_lossy().into_owned()));
    vars.push(("HEIMDALL_MAP_DIR", dir.path().join("map").to_string_lossy().into_owned()));
    let settings = Arc::new(settings(&vars));
    let runtime = db.runtime();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(runtime.clone()));
    let deps = Deps {
        db: runtime,
        redis: manager,
        store: FilesystemBlobStore::new(dir.path().join("evidence")).unwrap(),
        registry: Arc::new(heimdall_adapters::registry(&[]).unwrap()),
        settings,
        enqueuer,
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    Some(Env { db, deps, client, _dir: dir })
}

fn fast() -> WorkerOptions {
    WorkerOptions {
        poll: Duration::from_millis(100),
        shutdown_grace: Duration::from_secs(5),
        health_interval: Duration::from_secs(3600),
        tile_wait: Duration::from_millis(200),
    }
}

/// A queue without its cron jobs, for a test that counts what the worker did: a tick that falls
/// inside the test (`stamp_evidence` has one every minute) counts as a finished job too.
fn runs_only(queue: &str) -> QueueSpec {
    QueueSpec { crons: Vec::new(), ..spec(queue).unwrap() }
}

/// A running worker and the way to stop it.
struct Running {
    stop: oneshot::Sender<()>,
    handle: JoinHandle<heimdall_worker::Result<heimdall_worker::worker::Counts>>,
}

impl Running {
    async fn stop(self) -> heimdall_worker::worker::Counts {
        let _ = self.stop.send(());
        self.handle.await.unwrap().unwrap()
    }
}

fn start(worker: Worker) -> Running {
    let (stop, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(worker.run(async move {
        let _ = rx.await;
    }));
    Running { stop, handle }
}

/// A worker of `spec` without the tile service (only the tile test serves tiles, so tests running
/// at once on one Redis don't take each other's requests).
fn worker(env: &Env, spec: QueueSpec, options: WorkerOptions) -> Worker {
    Worker::new(spec, env.deps.clone(), None, None, env.client.clone(), options)
}

async fn make_case(env: &Env) -> String {
    let id = heimdall_core::ids::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Worker test')"#)
        .bind(&id)
        .execute(env.deps.db.pool())
        .await
        .unwrap();
    id
}

fn object(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

async fn echo_job(env: &Env, case_id: &str, input: Value, each: Option<Vec<Value>>) -> String {
    let req = JobRequest {
        case_id: case_id.to_owned(),
        adapters: vec!["demo_echo".to_owned()],
        input: object(input),
        each: each.map(|items| items.into_iter().map(object).collect()),
        recipe: None,
        actor: None,
        investigation_id: None,
    };
    create_job(&env.deps.db, &env.deps.redis, env.deps.enqueuer.as_ref(), &env.deps.registry, &req)
        .await
        .unwrap()
        .id
}

async fn job_status(env: &Env, job_id: &str) -> String {
    sqlx::query_scalar("SELECT status FROM jobs.job WHERE id = $1")
        .bind(job_id)
        .fetch_one(env.deps.db.pool())
        .await
        .unwrap()
}

/// Waits until the job has ended; its status.
async fn wait_job(env: &Env, job_id: &str, within: Duration) -> String {
    let started = Instant::now();
    loop {
        let status = job_status(env, job_id).await;
        if !["queued", "running"].contains(&status.as_str()) || started.elapsed() > within {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn runs(env: &Env, job_id: &str) -> Vec<(String, String, i32, Option<String>)> {
    sqlx::query_as(
        "SELECT id, status, attempts, error_class FROM jobs.adapter_run WHERE job_id = $1 ORDER BY id",
    )
    .bind(job_id)
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap()
}

// ---------- runs ----------

#[tokio::test]
async fn core004_a_queued_job_runs_to_its_end_in_the_worker() {
    let Some(env) = env(&[]).await else { return };
    let w = worker(&env, runs_only("default"), fast());
    let stats = w.stats();
    let running = start(w);
    let case_id = make_case(&env).await;
    let job_id =
        echo_job(&env, &case_id, json!({"message": "hello worker", "steps": 3, "delay_s": 0}), None).await;
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(20)).await, "succeeded");
    let r = runs(&env, &job_id).await;
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].1.as_str(), r[0].2), ("succeeded", 1));
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs.run_result WHERE run_id = $1")
        .bind(&r[0].0)
        .fetch_one(env.deps.db.pool())
        .await
        .unwrap();
    assert_eq!(results, 3);
    let counts = running.stop().await;
    assert_eq!((counts.complete, counts.failed), (1, 0));
    assert_eq!(stats.counts(), counts);
    env.db.drop().await;
}

#[tokio::test]
async fn adr0044_notify_wakes_an_idle_worker_before_its_poll() {
    let Some(env) = env(&[]).await else { return };
    let options = WorkerOptions { poll: Duration::from_secs(60), ..fast() };
    let running = start(worker(&env, spec("default").unwrap(), options));
    // Let it find the queue empty and settle into its wait.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let case_id = make_case(&env).await;
    let started = Instant::now();
    let job_id =
        echo_job(&env, &case_id, json!({"message": "wake up", "steps": 1, "delay_s": 0}), None).await;
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(20)).await, "succeeded");
    assert!(started.elapsed() < Duration::from_secs(10), "woken by NOTIFY, not the 60 s poll");
    running.stop().await;
    env.db.drop().await;
}

#[tokio::test]
async fn adr0044_two_workers_share_a_queue_and_run_each_run_once() {
    let Some(env) = env(&[]).await else { return };
    let a = start(worker(&env, runs_only("default"), fast()));
    let b = start(worker(&env, runs_only("default"), fast()));
    let case_id = make_case(&env).await;
    let each: Vec<Value> = (0..16).map(|i| json!({"message": format!("item {i}")})).collect();
    let job_id = echo_job(&env, &case_id, json!({"steps": 2, "delay_s": 0.05}), Some(each)).await;
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(30)).await, "succeeded");
    let r = runs(&env, &job_id).await;
    assert_eq!(r.len(), 16);
    assert!(r.iter().all(|(_, status, attempts, _)| status == "succeeded" && *attempts == 1), "{r:?}");
    let started: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs.run_event WHERE job_id = $1 AND type = 'run_status' AND payload->>'status' = 'running'",
    )
    .bind(&job_id)
    .fetch_one(env.deps.db.pool())
    .await
    .unwrap();
    assert_eq!(started, 16, "every run started once");
    let (ca, cb) = (a.stop().await, b.stop().await);
    assert_eq!(ca.complete + cb.complete, 16);
    env.db.drop().await;
}

#[tokio::test]
async fn max_jobs_bounds_the_runs_at_once() {
    let Some(env) = env(&[]).await else { return };
    // As the browser worker runs: one at a time.
    let one = QueueSpec { max_jobs: spec("browser").unwrap().max_jobs, ..spec("default").unwrap() };
    assert_eq!(one.max_jobs, 1);
    let running = start(worker(&env, one, fast()));
    let case_id = make_case(&env).await;
    let each: Vec<Value> = (0..3).map(|i| json!({"message": format!("one at a time {i}")})).collect();
    let job_id = echo_job(&env, &case_id, json!({"steps": 2, "delay_s": 0.1}), Some(each)).await;
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(30)).await, "succeeded");
    let spans: Vec<(time::OffsetDateTime, time::OffsetDateTime)> = sqlx::query_as(
        "SELECT started_at, finished_at FROM jobs.adapter_run WHERE job_id = $1 ORDER BY started_at",
    )
    .bind(&job_id)
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap();
    for pair in spans.windows(2) {
        assert!(pair[1].0 >= pair[0].1, "runs overlapped: {spans:?}");
    }
    running.stop().await;
    env.db.drop().await;
}

#[tokio::test]
async fn a_worker_takes_only_its_own_queue() {
    let Some(env) = env(&[]).await else { return };
    let running = start(worker(&env, spec("media").unwrap(), fast()));
    let case_id = make_case(&env).await;
    let job_id =
        echo_job(&env, &case_id, json!({"message": "for the default queue", "delay_s": 0}), None).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(runs(&env, &job_id).await[0].1, "queued");
    running.stop().await;
    // The default worker takes it.
    let running = start(worker(&env, spec("default").unwrap(), fast()));
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(20)).await, "succeeded");
    running.stop().await;
    env.db.drop().await;
}

#[tokio::test]
async fn core004_orphans_are_recovered_when_a_worker_starts() {
    let Some(env) = env(&[]).await else { return };
    let case_id = make_case(&env).await;
    let job_id = echo_job(&env, &case_id, json!({"message": "orphan", "delay_s": 0}), None).await;
    // A worker claimed it an hour ago and died before starting it.
    sqlx::query(
        "UPDATE jobs.adapter_run SET claimed_by = 'dead', claimed_at = now() - interval '1 hour', \
         available_at = 'infinity' WHERE job_id = $1",
    )
    .bind(&job_id)
    .execute(env.db.owner().pool())
    .await
    .unwrap();
    let running = start(worker(&env, spec("default").unwrap(), fast()));
    assert_eq!(wait_job(&env, &job_id, Duration::from_secs(20)).await, "succeeded");
    running.stop().await;
    env.db.drop().await;
}

#[tokio::test]
async fn a_stopping_worker_lets_its_runs_finish() {
    let Some(env) = env(&[]).await else { return };
    let running = start(worker(&env, runs_only("default"), fast()));
    let case_id = make_case(&env).await;
    let job_id =
        echo_job(&env, &case_id, json!({"message": "finish me", "steps": 3, "delay_s": 0.3}), None).await;
    let started = Instant::now();
    while runs(&env, &job_id).await[0].1 != "running" {
        assert!(started.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let counts = running.stop().await;
    assert_eq!(counts.complete, 1);
    assert_eq!(job_status(&env, &job_id).await, "succeeded");
    env.db.drop().await;
}

#[tokio::test]
async fn the_health_line_is_written_at_start() {
    let Some(env) = env(&[]).await else { return };
    let mut s = spec("media").unwrap();
    s.health_check_key = format!("heimdall:health-check:test-{}", heimdall_core::ids::new_id());
    let key = s.health_check_key.clone();
    let running = start(worker(&env, s, fast()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut conn = env.deps.redis.clone();
    let line: String = conn.get(&key).await.unwrap();
    assert!(line.ends_with(" j_complete=0 j_failed=0 j_retried=0 j_ongoing=0 queued=0"), "{line}");
    let ttl: i64 = conn.ttl(&key).await.unwrap();
    assert!((3590..=3601).contains(&ttl), "{ttl}");
    running.stop().await;
    let _: () = conn.del(&key).await.unwrap();
    env.db.drop().await;
}

#[test]
fn health_lines_read_as_arqs() {
    let at = time::macros::datetime!(2026-12-08 03:04:05.6);
    let counts = heimdall_worker::worker::Counts { complete: 7, failed: 1, retried: 2 };
    assert_eq!(
        health_line(at, counts, 3, 12),
        "Dec-08 03:04:05 j_complete=7 j_failed=1 j_retried=2 j_ongoing=3 queued=12"
    );
}

// ---------- subscriptions ----------

/// AI-014: the API asks over Redis, the `ai` worker does the task and its answer comes back. With
/// nothing connected each task ends before any provider is contacted.
#[tokio::test]
async fn ai014_the_ai_worker_answers_for_the_subscriptions() {
    use heimdall_ai::plans::{PlanAnswer, PlanDesk, PlanId, PlanTask};
    use heimdall_jobs::plan_queue::RedisPlanDesk;
    let Some(env) = env(&[]).await else { return };
    let desk = RedisPlanDesk::new(env.deps.redis.clone()).with_wait(Duration::from_secs(10));
    let running = start(worker(&env, spec("ai").unwrap(), fast()));
    for task in [PlanTask::SignIn, PlanTask::Models { plan: PlanId::Kimi }] {
        let answer = desk.ask(task.clone()).await.unwrap();
        assert!(
            matches!(&answer, PlanAnswer::Failed { class, .. } if class == "NotConfigured"),
            "{task:?}: {answer:?}"
        );
    }
    running.stop().await;
    env.db.drop().await;
}

// ---------- questions ----------

/// AI-015: a question that waits is answered by the `ai` worker, with the providers its runs get too.
#[tokio::test]
async fn ai015_the_ai_worker_answers_a_question() {
    use heimdall_ai::testing::{FakeProvider, ScriptedTurn, fixed_providers};
    use serde_json::json;
    let Some(mut env) = env(&[]).await else { return };
    let answer = json!({"status": "not_held", "sentences": [], "missing": "everything"});
    let model = Arc::new(FakeProvider::conversing([
        ScriptedTurn::calls([("list_cases", json!({}))]),
        ScriptedTurn::calls([("answer", answer)]),
    ]));
    env.deps.providers = Some(Arc::new(move || {
        let providers = fixed_providers(Some(model.clone()), None);
        Box::pin(async move { Ok(providers) })
    }));
    let mut tx = env.deps.db.begin().await.unwrap();
    sqlx::query(r#"INSERT INTO core."case" (id, title, llm_policy) VALUES ('q1', 'Port', 'hosted')"#)
        .execute(&mut *tx)
        .await
        .unwrap();
    let id = heimdall_ask::store::ask(&mut tx, "Who?", None).await.unwrap();
    tx.commit().await.unwrap();
    let mut conn = env.deps.db.acquire().await.unwrap();
    let running = start(worker(&env, spec("ai").unwrap(), fast()));
    let mut status = String::new();
    for _ in 0..200 {
        status = heimdall_ask::store::show(&mut conn, &id).await.unwrap().head.status;
        if status == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "done");
    running.stop().await;
    drop(conn);
    env.db.drop().await;
}

// ---------- tiles ----------

const JPEG: &[u8] =
    &[0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0xff, 0xd9];

/// The upstream imagery server, reached as egress reaches everything: as the route's HTTP proxy.
async fn upstream(answer: fn(&str) -> (u16, Vec<u8>)) -> (u16, Arc<Mutex<Vec<String>>>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let log = log.clone();
        async move {
            let url = req.uri().to_string();
            log.lock().unwrap().push(url.clone());
            // Slow enough that the second request arrives while the first is being fetched.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let (status, body) = answer(&url);
            let mut res = Response::new(Body::from(body));
            *res.status_mut() = StatusCode::from_u16(status).unwrap();
            res
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, seen)
}

#[tokio::test]
async fn geo003_the_api_asks_the_worker_and_two_misses_share_one_fetch() {
    let (port, seen) = upstream(|url| match url {
        "http://tiles.example.org/5/9/7.jpg" => (200, JPEG.to_vec()),
        "http://tiles.example.org/5/9/8.jpg" => (502, Vec::new()),
        _ => (404, Vec::new()),
    })
    .await;
    // A source of its own, so no other test's request for it can be in the queue.
    let source = format!("sat{}", heimdall_core::ids::new_id().to_lowercase());
    let imagery = format!(
        r#"{{"{source}": {{"url": "http://tiles.example.org/{{z}}/{{y}}/{{x}}.jpg", "route": "direct", "max_zoom": 18, "rate": 100, "burst": 100}}}}"#
    );
    let Some(mut env) = env(&[
        ("HEIMDALL_EGRESS__ROUTES", format!(r#"{{"direct": {{"proxy": "http://127.0.0.1:{port}"}}}}"#)),
        ("HEIMDALL_MAP__IMAGERY", imagery),
    ])
    .await
    else {
        return;
    };
    let tiles = Arc::new(TileService::new((*env.deps.settings).clone(), env.deps.redis.clone()));
    env.deps.tiles = Some(tiles.clone());
    let w = Worker::new(
        spec("default").unwrap(),
        env.deps.clone(),
        None,
        Some(tiles),
        env.client.clone(),
        fast(),
    );
    let requester = RedisTileRequester::new(env.deps.redis.clone());
    // Asked before any worker is there: both wait on one request.
    let (a, b) = (requester.clone(), requester.clone());
    let src = source.clone();
    let ask = tokio::spawn(async move { a.request(&src, 5, 7, 9, Duration::from_secs(10)).await });
    let src = source.clone();
    let twin = tokio::spawn(async move { b.request(&src, 5, 7, 9, Duration::from_secs(10)).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let running = start(w);
    assert_eq!(ask.await.unwrap(), Ok(true));
    assert_eq!(twin.await.unwrap(), Ok(true));
    assert_eq!(seen.lock().unwrap().clone(), ["http://tiles.example.org/5/9/7.jpg"]);
    let cache = TileCache::new(env.deps.settings.map_dir().join("tiles"));
    assert!(matches!(cache.get(&source, 5, 7, 9, 60.0).unwrap(), heimdall_maps::tiles::Cached::Tile(_)));
    // The kept answer serves a third ask without a fetch.
    assert_eq!(requester.request(&source, 5, 7, 9, Duration::from_secs(5)).await, Ok(true));
    assert_eq!(seen.lock().unwrap().len(), 1);
    // No such tile: false. The source failing: its adapter error.
    assert_eq!(requester.request(&source, 5, 1, 1, Duration::from_secs(10)).await, Ok(false));
    let err = requester.request(&source, 5, 8, 9, Duration::from_secs(10)).await.unwrap_err();
    match err {
        TileRequestError::Adapter(e) => assert!(e.message.contains("502"), "{e}"),
        other => panic!("{other:?}"),
    }
    running.stop().await;
    // Nobody serving: the wait runs out.
    let started = Instant::now();
    let err = requester.request(&source, 6, 1, 1, Duration::from_millis(300)).await.unwrap_err();
    assert_eq!(err, TileRequestError::Timeout);
    assert!(started.elapsed() < Duration::from_secs(2));
    env.db.drop().await;
}

// ---------- cron ----------

#[derive(Default)]
struct CountingSweep(AtomicUsize);

#[async_trait]
impl Sweep for CountingSweep {
    async fn sweep(&self) -> Result<usize, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }
}

#[tokio::test]
async fn adr0033_each_sweep_tick_runs_once_across_the_ai_workers() {
    let Some(env) = env(&[]).await else { return };
    // Every second instead of every minute, under a name of its own for this run.
    let name: &'static str =
        Box::leak(format!("cron:test_sweep_{}", heimdall_core::ids::new_id()).into_boxed_str());
    let mut s = spec("ai").unwrap();
    s.crons = vec![CronJob {
        name,
        task: CronTask::AdvanceInvestigations,
        schedule: CronSchedule { second: None, microsecond: 0, ..CronSchedule::default() },
        run_at_startup: false,
        unique: true,
    }];
    let (one, two) = (Arc::new(CountingSweep::default()), Arc::new(CountingSweep::default()));
    let a =
        start(Worker::new(s.clone(), env.deps.clone(), Some(one.clone()), None, env.client.clone(), fast()));
    let b = start(Worker::new(s, env.deps.clone(), Some(two.clone()), None, env.client.clone(), fast()));
    let before = Instant::now();
    tokio::time::sleep(Duration::from_millis(3200)).await;
    a.stop().await;
    b.stop().await;
    let ticks = before.elapsed().as_secs();
    let swept = one.0.load(Ordering::SeqCst) + two.0.load(Ordering::SeqCst) - 2;
    assert!((2..=usize::try_from(ticks).unwrap() + 1).contains(&swept), "{swept} sweeps in {ticks} s");
    env.db.drop().await;
}

#[tokio::test]
async fn adr0033_only_the_ai_worker_sweeps_when_it_starts() {
    let Some(env) = env(&[]).await else { return };
    for (queue, want) in [("ai", 1), ("default", 0), ("media", 0)] {
        let sweep = Arc::new(CountingSweep::default());
        let mut s = spec(queue).unwrap();
        s.crons.clear();
        let running =
            start(Worker::new(s, env.deps.clone(), Some(sweep.clone()), None, env.client.clone(), fast()));
        tokio::time::sleep(Duration::from_millis(300)).await;
        running.stop().await;
        assert_eq!(sweep.0.load(Ordering::SeqCst), want, "{queue}");
    }
    env.db.drop().await;
}

#[tokio::test]
async fn evd005_the_integrity_check_reports_bad_blobs_and_a_broken_chain() {
    let Some(env) = env(&[]).await else { return };
    let case_id = make_case(&env).await;
    let mut tx = env.deps.db.begin().await.unwrap();
    let provenance = Provenance::new("upload", "operator");
    let good =
        capture_bytes(&mut tx, &env.deps.store, &case_id, b"good".to_vec(), &provenance).await.unwrap();
    let gone =
        capture_bytes(&mut tx, &env.deps.store, &case_id, b"gone".to_vec(), &provenance).await.unwrap();
    tx.commit().await.unwrap();
    let report = verify_integrity(&env.deps.db, &env.deps.store).await.unwrap();
    assert_eq!((report.checked, report.failed.len(), report.chain_ok), (2, 0, true));

    std::fs::remove_file(env.deps.store.path(gone.sha256.as_str()).unwrap()).unwrap();
    let mut tx = env.deps.db.begin().await.unwrap();
    let row =
        append(&mut tx, Entry::new("operator", "case.update").detail("title", "original")).await.unwrap();
    tx.commit().await.unwrap();
    let superuser = env.db.superuser();
    sqlx::query("ALTER TABLE core.audit_log DISABLE TRIGGER audit_log_no_update_delete")
        .execute(superuser.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE core.audit_log SET details = '{\"title\": \"forged\"}' WHERE id = $1")
        .bind(row.id)
        .execute(superuser.pool())
        .await
        .unwrap();
    let report = verify_integrity(&env.deps.db, &env.deps.store).await.unwrap();
    assert_eq!(report.checked, 2);
    assert_eq!(report.failed, [gone.sha256.as_str().to_owned()]);
    assert!(!report.chain_ok);
    assert_ne!(good.sha256, gone.sha256);
    // As the cron job runs it. Each failure has one alert, however often it is found (CORE-009).
    heimdall_worker::worker::run_cron_task(&env.deps, None, CronTask::VerifyIntegrity).await.unwrap();
    let alerts: Vec<(String, String, i32)> =
        sqlx::query_as("SELECT dedupe_key, severity, times FROM monitors.alert ORDER BY dedupe_key")
            .fetch_all(env.deps.db.pool())
            .await
            .unwrap();
    let critical = |key: &str| (key.to_owned(), "critical".to_owned(), 2);
    assert_eq!(alerts, [critical("integrity:blobs"), critical("integrity:chain")]);
    env.db.drop().await;
}

/// Stands in for the `web_search` tool: each run finds one page more than the one before.
struct Pages(AdapterMeta, AtomicUsize);

#[derive(Serialize, Deserialize)]
struct Query {
    query: String,
}

impl AdapterInput for Query {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        serde_json::from_value(raw.clone()).map_err(|e| vec![InputError::at("query", e.to_string())])
    }

    fn json_schema() -> Value {
        json!({"type": "object"})
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

#[async_trait]
impl Adapter for Pages {
    type Input = Query;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, ctx: &dyn RunContext, _: Query) -> Result<RunSummary, AdapterError> {
        for n in 0..=self.1.fetch_add(1, Ordering::SeqCst) {
            let url = format!("https://a.example/{n}");
            ctx.result_of("WebSearchHit", json!({"canonical_url": url, "url": url, "title": "A page"}))
                .await?;
        }
        Ok(RunSummary::default())
    }
}

#[tokio::test]
async fn core008_a_monitor_is_checked_by_the_worker_and_raises_an_alert() {
    let Some(mut env) = env(&[]).await else { return };
    let meta = AdapterMeta::from_toml(
        "name = 'web_search'\nversion = '1'\nkind = 'api'\ntitle = 'Pages'\ninputs = []\noutputs = []\n\
         source_key = 'pages'\nqueue = 'default'\n[egress]\ndefault_route = 'direct'\n",
    )
    .unwrap();
    let registry = Registry::new(vec![Arc::new(Pages(meta, AtomicUsize::new(0)))], &[]).unwrap();
    env.deps.registry = Arc::new(registry);
    let case_id = make_case(&env).await;
    let new = NewMonitor {
        case_id,
        name: "Quay".to_owned(),
        adapter: "web_search".to_owned(),
        input: object(json!({"query": "quay"})),
        every_s: 900,
        severity: AlertSeverity::Warning,
        media: None,
    };
    let mut tx = env.deps.db.begin().await.unwrap();
    let (_, staged) =
        store::create(&mut tx, &env.deps.registry, new, heimdall_jobs::models::now()).await.unwrap();
    tx.commit().await.unwrap();
    env.deps.enqueuer.enqueue(&staged.runs[0].id, "default", 1, 0.0).await.unwrap();

    let running = start(worker(&env, spec("default").unwrap(), fast()));
    let tick = async || {
        heimdall_worker::worker::run_cron_task(&env.deps, None, CronTask::RunMonitors).await.unwrap()
    };
    assert_eq!(wait_job(&env, &staged.job.id, Duration::from_secs(20)).await, "succeeded");
    tick().await;
    sqlx::query("UPDATE monitors.monitor SET next_run_at = now()").execute(env.deps.db.pool()).await.unwrap();
    tick().await;
    let second: String = sqlx::query_scalar("SELECT id FROM jobs.job WHERE id <> $1")
        .bind(&staged.job.id)
        .fetch_one(env.deps.db.pool())
        .await
        .unwrap();
    assert_eq!(wait_job(&env, &second, Duration::from_secs(20)).await, "succeeded");
    tick().await;
    running.stop().await;
    let alerts: Vec<(String, String)> = sqlx::query_as("SELECT title, severity FROM monitors.alert")
        .fetch_all(env.deps.db.pool())
        .await
        .unwrap();
    assert_eq!(alerts, [("Quay: 1 new page".to_owned(), "warning".to_owned())]);
    env.db.drop().await;
}

/// The real recipes, as far as their first runs: no worker takes those, so nothing leaves.
#[tokio::test]
async fn core016_a_rule_starts_a_recipe_on_what_an_alert_names() {
    let Some(env) = env(&[]).await else { return };
    let case_id = make_case(&env).await;
    let rule = NewRule {
        case_id: case_id.clone(),
        name: "New shops".to_owned(),
        alert_kind: "changes".to_owned(),
        monitor_id: None,
        changes: vec!["new".to_owned()],
        action: Action::Recipe("domain_pivot".to_owned()),
        input: object(json!({"max_subdomains": 3})),
        take: [("domain".to_owned(), "host".to_owned())].into(),
        limits: Limits { run_usd: 0.0, day_starts: 5, day_usd: 0.0 },
    };
    let mut tx = env.deps.db.begin().await.unwrap();
    let on = RulePatch { active: Some(true), ..RulePatch::default() };
    let id = rules::store::create(&mut tx, |_, _, _| Some(Vec::new()), rule).await.unwrap();
    rules::store::update(&mut tx, |_, _, _| Some(Vec::new()), &id, &on, heimdall_jobs::models::now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // None of the recipe's tools takes an IPv6 address for a domain, so the second starts nothing.
    for url in ["https://Shop.Example/quay?x=1", "http://[2001:db8::7]/"] {
        let changes = json!({"changes": [{"change": "new", "title": "A shop", "url": url}]});
        let alert = NewAlert {
            kind: AlertKind::Changes,
            severity: AlertSeverity::Info,
            title: "Found".to_owned(),
            payload: changes,
            monitor_id: None,
            case_id: Some(&case_id),
            dedupe_key: None,
        };
        raise(&mut env.deps.db.acquire().await.unwrap(), alert).await.unwrap();
    }
    for _ in 0..2 {
        heimdall_worker::worker::run_cron_task(&env.deps, None, CronTask::RunRules).await.unwrap();
    }
    let jobs: Vec<(String, Value, Option<i64>, String)> =
        sqlx::query_as("SELECT recipe, input, max_cost_micros, status FROM jobs.job")
            .fetch_all(env.deps.db.pool())
            .await
            .unwrap();
    let input = json!({"domain": "shop.example", "max_subdomains": 3});
    assert_eq!(jobs, [("domain_pivot".to_owned(), input, Some(0), "queued".to_owned())]);
    let runs: Vec<(String, String)> = sqlx::query_as(
        "SELECT adapter, input->>'domain' FROM jobs.adapter_run WHERE status = 'queued' ORDER BY adapter",
    )
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap();
    assert!(runs.len() >= 3 && runs.iter().all(|(_, domain)| domain == "shop.example"), "{runs:?}");
    let ends: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT outcome, reason FROM monitors.rule_start ORDER BY id")
            .fetch_all(env.deps.db.pool())
            .await
            .unwrap();
    assert_eq!((ends.len(), ends[0].0.as_str(), ends[1].0.as_str()), (2, "started", "failed"));
    assert!(ends[1].1.as_ref().unwrap().starts_with("input rejected by Domain pivot"), "{ends:?}");
    let actors: Vec<String> =
        sqlx::query_scalar("SELECT actor FROM core.audit_log WHERE action IN ('job.create', 'rule.start')")
            .fetch_all(env.deps.db.pool())
            .await
            .unwrap();
    assert_eq!(actors, ["system", "system"]);
    env.db.drop().await;
}
/// The newest post of the scripted Telegram channel; each post has one photo of its own.
static NEWEST_POST: AtomicUsize = AtomicUsize::new(2);

fn telegram(url: &str) -> (u16, Vec<u8>) {
    if let Some(n) = url.strip_prefix("http://cdn.example.org/").and_then(|n| n.strip_suffix(".jpg")) {
        return (200, [JPEG, n.as_bytes()].concat());
    }
    if !url.starts_with("http://t.me/s/harbour") {
        return (404, Vec::new());
    }
    let mut page = String::from(r#"<div class="tgme_channel_info"></div>"#);
    for n in 1..=NEWEST_POST.load(Ordering::SeqCst) {
        page.push_str(&format!(
            r#"<div class="tgme_widget_message" data-post="harbour/{n}"><a class="tgme_widget_message_photo_wrap" style="background-image:url('http://cdn.example.org/{n}.jpg')"></a></div>"#
        ));
    }
    (200, page.into_bytes())
}

/// The whole way of a followed channel: the real adapter, monitor, recipe and rule on a scripted Telegram.
#[tokio::test]
async fn core015_a_new_post_is_saved_once_and_its_photo_goes_to_the_recipe() {
    let (port, asked) = upstream(telegram).await;
    let routes = format!(r#"{{"vpn": {{"proxy": "http://127.0.0.1:{port}"}}}}"#);
    let price = r#"{"fake-model": {"input": 1, "output": 1}}"#.to_owned();
    let vars = [
        ("HEIMDALL_EGRESS__ROUTES", routes),
        ("HEIMDALL_AI__PRICES", price),
        ("HEIMDALL_AI__MODEL", "fake-model".to_owned()),
    ];
    let Some(mut env) = env(&vars).await else { return };
    let config = [("HEIMDALL_ADAPTER__CAPTURE_CHANNEL__TELEGRAM_URL".to_owned(), "http://t.me".to_owned())];
    env.deps.registry = Arc::new(Registry::new(heimdall_adapters::adapters(), &config).unwrap());
    let case_id = make_case(&env).await;
    let new = NewMonitor {
        case_id: case_id.clone(),
        name: "Harbour".to_owned(),
        adapter: "capture_channel".to_owned(),
        input: object(json!({"channel": "@harbour"})),
        every_s: 900,
        severity: AlertSeverity::Info,
        media: Some(Media::Geolocate),
    };
    let mut tx = env.deps.db.begin().await.unwrap();
    let (monitor_id, staged) =
        store::create(&mut tx, &env.deps.registry, new, heimdall_jobs::models::now()).await.unwrap();
    // CORE-016: the agent on the new photos of this channel.
    let rule = NewRule {
        case_id,
        name: "Locate the photos".to_owned(),
        alert_kind: "changes".to_owned(),
        monitor_id: Some(monitor_id),
        changes: vec!["new".to_owned()],
        action: Action::Agent,
        input: Map::new(),
        take: [(rules::SUBJECT.to_owned(), rules::values::PHOTO.to_owned())].into(),
        limits: Limits { run_usd: 1.0, day_starts: 5, day_usd: 5.0 },
    };
    let on = RulePatch { active: Some(true), ..RulePatch::default() };
    let rule = rules::store::create(&mut tx, |_, _, _| None, rule).await.unwrap();
    rules::store::update(&mut tx, |_, _, _| None, &rule, &on, heimdall_jobs::models::now()).await.unwrap();
    tx.commit().await.unwrap();
    env.deps.enqueuer.enqueue(&staged.runs[0].id, "default", 1, 0.0).await.unwrap();

    let tick = async || {
        heimdall_worker::worker::run_cron_task(&env.deps, None, CronTask::RunMonitors).await.unwrap()
    };
    let evidence = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM evidence.item").fetch_one(env.deps.db.pool()).await.unwrap()
    };
    let mut job = staged.job.id.clone();
    // The first check, one that finds nothing new, and one that finds the third post.
    for (newest, saved) in [(2, 3), (2, 3), (3, 5)] {
        NEWEST_POST.store(newest, Ordering::SeqCst);
        let running = start(worker(&env, spec("default").unwrap(), fast()));
        assert_eq!(wait_job(&env, &job, Duration::from_secs(20)).await, "succeeded");
        running.stop().await;
        assert_eq!(evidence().await, saved, "with {newest} posts");
        sqlx::query("UPDATE monitors.monitor SET next_run_at = now()")
            .execute(env.deps.db.pool())
            .await
            .unwrap();
        tick().await;
        job = sqlx::query_scalar("SELECT job_id FROM monitors.monitor")
            .fetch_one(env.deps.db.pool())
            .await
            .unwrap();
    }
    let photos = asked.lock().unwrap().iter().filter(|u| u.contains("cdn.")).count();
    assert_eq!(photos, 3, "each photo once");

    let recipes: Vec<Value> = sqlx::query_scalar("SELECT input FROM jobs.job WHERE recipe = 'new_video'")
        .fetch_all(env.deps.db.pool())
        .await
        .unwrap();
    let photo: String =
        sqlx::query_scalar("SELECT sha256 FROM evidence.item WHERE source_url = 'https://t.me/harbour/3'")
            .fetch_one(env.deps.db.pool())
            .await
            .unwrap();
    assert_eq!(recipes, [json!({"evidence_sha256": photo, "frames": "auto", "geolocate": true})]);
    // The rule places the third post's photo, and none of those that were there before.
    heimdall_worker::worker::run_cron_task(&env.deps, None, CronTask::RunRules).await.unwrap();
    let placed: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT i.subject_sha256, i.title, i.status FROM geoint.investigation i \
         JOIN monitors.rule_start s ON s.investigation_id = i.id",
    )
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap();
    assert_eq!(placed, [(photo, "Locate the photos".to_owned(), "running".to_owned())]);
    env.db.drop().await;
}
#[tokio::test]
async fn evd006_the_timestamp_task_is_off_until_configured_and_then_reports_what_is_missing() {
    let Some(mut env) = env(&[]).await else { return };
    let run =
        async |deps: &Deps| heimdall_worker::worker::run_cron_task(deps, None, CronTask::StampEvidence).await;
    run(&env.deps).await.unwrap();
    let mut settings = (*env.deps.settings).clone();
    settings.timestamp.url = Some("https://tsa.example/tsr".to_owned());
    env.deps.settings = Arc::new(settings);
    let err = run(&env.deps).await.unwrap_err().to_string();
    assert!(err.contains("HEIMDALL_TIMESTAMP__CA_FILE"), "{err}");
    env.db.drop().await;
}

/// Nothing is loaded, so nothing is due: no request goes out (the route points nowhere).
#[tokio::test]
async fn inv006_the_sanctions_task_waits_for_the_first_load() {
    let Some(mut env) = env(&[]).await else { return };
    let run = async |deps: &Deps| {
        heimdall_worker::worker::run_cron_task(deps, None, CronTask::RefreshSanctions).await
    };
    let mut settings = (*env.deps.settings).clone();
    settings.egress_routes.get_mut("direct").unwrap().proxy = Some("http://127.0.0.1:9".to_owned());
    env.deps.settings = Arc::new(settings);
    run(&env.deps).await.unwrap();
    let row = async || -> Option<(String, Option<String>)> {
        sqlx::query_as("SELECT version, last_error FROM sanctions.dataset")
            .fetch_optional(env.deps.db.pool())
            .await
            .unwrap()
    };
    assert_eq!(row().await, None);

    // A due one is tried; it fails with the route and keeps what it had.
    sqlx::query(
        "INSERT INTO sanctions.dataset (name, title, version, checksum, layout, entities, listings, loaded_at, checked_at) \
         VALUES ('sanctions', 'Sanctions', 'v1', '', 1, 0, 0, now(), now() - interval '2 days')",
    )
    .execute(env.deps.db.pool())
    .await
    .unwrap();
    run(&env.deps).await.unwrap();
    let (version, error) = row().await.unwrap();
    assert_eq!(version, "v1");
    assert!(error.is_some());

    // The reference shelf goes with it, week by week, and its failure is its own (INV-011).
    let shelved = "INSERT INTO reference.dataset \
                   (name, title, version, file_url, checksum, layout, records, links, loaded_at, checked_at) \
                   VALUES ('icij_offshoreleaks', 'Leaks', 'v1', '', '', 1, 0, 0, now(), now() - interval '8 days')";
    sqlx::query(shelved).execute(env.deps.db.pool()).await.unwrap();
    run(&env.deps).await.unwrap();
    let error: Option<String> = sqlx::query_scalar("SELECT last_error FROM reference.dataset")
        .fetch_one(env.deps.db.pool())
        .await
        .unwrap();
    assert!(error.is_some());
    env.db.drop().await;
}

#[tokio::test]
async fn an_unknown_queue_is_refused_before_anything_starts() {
    let err = match Worker::from_settings("nope", settings(&[])).await {
        Ok(_) => panic!("started"),
        Err(e) => e,
    };
    assert_eq!(err.to_string(), "queue must be one of default, media, ai, browser");
}
