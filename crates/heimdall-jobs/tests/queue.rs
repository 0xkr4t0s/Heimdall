//! Runs claimed from Postgres (ADR-0044, migration 0021): what replaces arq's queues. A queued run
//! is claimable from its insert, a retry's delay holds it back, two workers never take the same
//! run, and only the worker's own queues are served.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, Registry, RunContext, RunSummary,
};
use heimdall_core::config::Settings;
use heimdall_evidence::blobstore::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::runner::{Deps, ORPHAN_GRACE_S, execute_run, recover_orphans};

use heimdall_jobs::queue::{CHANNEL, Enqueuer, PgEnqueuer, claim_next};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;

async fn seed(db: &TestDatabase, runs: &[(&str, &str)]) {
    let owner = db.owner();
    sqlx::raw_sql(
        r#"INSERT INTO core."case" (id, title, description, status, noisy_actions, llm_policy, created_at, updated_at)
           VALUES ('01JF0000000000000000000CA1', 'c', '', 'open', false, 'hosted', now(), now());
           INSERT INTO jobs.job (id, case_id, input, status, created_at)
           VALUES ('01JF000000000000000000JOB1', '01JF0000000000000000000CA1', '{}', 'queued', now())"#,
    )
    .execute(owner.pool())
    .await
    .unwrap();
    for (id, queue) in runs {
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue, attempts)
             VALUES ($1, '01JF000000000000000000JOB1', 't_echo', '1.0.0', '', '{}', 'queued', $2, 0)",
        )
        .bind(id)
        .bind(queue)
        .execute(owner.pool())
        .await
        .unwrap();
    }
}

async fn deps(db: &TestDatabase, store: &std::path::Path, registry: Arc<Registry>) -> Deps {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = redis::aio::ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    Deps {
        db: db.runtime().clone(),
        redis,
        store: FilesystemBlobStore::new(store).unwrap(),
        registry,
        settings: Arc::new(Settings::from_vars(Vec::<(String, String)>::new()).unwrap()),
        enqueuer: Arc::new(RecordingEnqueuer::new()),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    }
}

fn queues(names: &[&str]) -> Vec<String> {
    names.iter().map(|q| (*q).to_owned()).collect()
}

#[tokio::test]
async fn core003_claims_each_queued_run_once_in_order() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default"), ("RUN2", "default"), ("RUN3", "browser")]).await;
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();

    let first = claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().unwrap();
    assert_eq!((first.run_id.as_str(), first.queue.as_str(), first.attempt), ("RUN1", "default", 1));
    let second = claim_next(&mut conn, &queues(&["default"]), "w2").await.unwrap().unwrap();
    assert_eq!(second.run_id, "RUN2");
    // Claimed runs stay claimed; the browser queue's run is not this worker's.
    assert!(claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().is_none());
    let browser = claim_next(&mut conn, &queues(&["default", "browser"]), "w3").await.unwrap().unwrap();
    assert_eq!(browser.run_id, "RUN3");

    let (by, at): (Option<String>, Option<time::OffsetDateTime>) =
        sqlx::query_as("SELECT claimed_by, claimed_at FROM jobs.adapter_run WHERE id = 'RUN1'")
            .fetch_one(db.owner().pool())
            .await
            .unwrap();
    assert_eq!(by.as_deref(), Some("w1"));
    assert!(at.is_some());
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn core004_a_retry_waits_for_its_delay_and_carries_its_attempt() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default")]).await;
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();
    assert!(claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().is_some());

    // The runner requeues it for attempt 2 in an hour: not claimable yet.
    let enqueuer = PgEnqueuer::new(pool.clone());
    enqueuer.enqueue("RUN1", "default", 2, 3600.0).await.unwrap();
    assert!(claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().is_none());
    let (by,): (Option<String>,) =
        sqlx::query_as("SELECT claimed_by FROM jobs.adapter_run WHERE id = 'RUN1'")
            .fetch_one(db.owner().pool())
            .await
            .unwrap();
    assert_eq!(by, None);

    // Without a delay it is claimable at once, as that attempt.
    enqueuer.enqueue("RUN1", "default", 2, 0.0).await.unwrap();
    let claim = claim_next(&mut conn, &queues(&["default"]), "w2").await.unwrap().unwrap();
    assert_eq!((claim.run_id.as_str(), claim.attempt), ("RUN1", 2));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn core003_a_run_locked_by_another_claim_is_skipped_not_waited_for() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default"), ("RUN2", "default")]).await;
    let pool = db.runtime();
    let mut a = pool.begin().await.unwrap();
    let mut b = pool.acquire().await.unwrap();
    // Worker A's claim is not committed yet: B takes the next run instead of blocking.
    let first = claim_next(&mut a, &queues(&["default"]), "a").await.unwrap().unwrap();
    let second = claim_next(&mut b, &queues(&["default"]), "b").await.unwrap().unwrap();
    assert_eq!((first.run_id.as_str(), second.run_id.as_str()), ("RUN1", "RUN2"));
    // A rolls back (its worker died before committing): the run is claimable again.
    a.rollback().await.unwrap();
    let again = claim_next(&mut b, &queues(&["default"]), "b").await.unwrap().unwrap();
    assert_eq!(again.run_id, "RUN1");
    drop(b);
    db.drop().await;
}

#[tokio::test]
async fn core003_enqueue_wakes_listening_workers() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "browser")]).await;
    let pool = db.runtime();
    let mut listener = sqlx::postgres::PgListener::connect_with(pool.pool()).await.unwrap();
    listener.listen(CHANNEL).await.unwrap();
    PgEnqueuer::new(pool.clone()).enqueue("RUN1", "browser", 1, 0.0).await.unwrap();
    let note =
        tokio::time::timeout(std::time::Duration::from_secs(5), listener.recv()).await.unwrap().unwrap();
    assert_eq!(note.payload(), "browser");
    drop(listener);
    db.drop().await;
}

#[tokio::test]
async fn nfr003_recovery_leaves_a_fresh_claim_and_takes_back_a_stale_one() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default")]).await;
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();
    claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().unwrap();
    drop(conn);

    let store_dir = tempfile::tempdir().unwrap();
    let enqueuer = Arc::new(RecordingEnqueuer::new());
    let deps = Deps { enqueuer: enqueuer.clone(), ..deps(&db, store_dir.path(), common::registry()).await };
    // Another worker is about to start it: left alone (arq deduplicated this enqueue).
    assert_eq!(recover_orphans(&deps, &queues(&["default"]), ORPHAN_GRACE_S).await.unwrap(), 0);
    // That worker died an hour ago: the run is queued again as attempt 1.
    sqlx::query("UPDATE jobs.adapter_run SET claimed_at = now() - interval '1 hour' WHERE id = 'RUN1'")
        .execute(db.owner().pool())
        .await
        .unwrap();
    assert_eq!(recover_orphans(&deps, &queues(&["default"]), ORPHAN_GRACE_S).await.unwrap(), 1);
    let calls = enqueuer.take();
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].run_id.as_str(), calls[0].queue.as_str(), calls[0].attempt), ("RUN1", "default", 1));
    // The dead worker's claim is cleared, so the enqueue of the same attempt frees the run.
    let (by,): (Option<String>,) =
        sqlx::query_as("SELECT claimed_by FROM jobs.adapter_run WHERE id = 'RUN1'")
            .fetch_one(db.owner().pool())
            .await
            .unwrap();
    assert_eq!(by, None);
    PgEnqueuer::new(pool.clone()).enqueue("RUN1", "default", 1, 0.0).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert!(claim_next(&mut conn, &queues(&["default"]), "w2").await.unwrap().is_some());
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn core003_the_jobs_own_enqueue_does_not_free_a_run_already_claimed() {
    // A run is claimable from its insert, and the job code enqueues it after its commit: a worker
    // that polled in between has already claimed it. arq deduplicated by job id `{run}:{attempt}`,
    // so that enqueue must not hand the run to a second worker.
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default")]).await;
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();
    let first = claim_next(&mut conn, &queues(&["default"]), "w1").await.unwrap().unwrap();
    assert_eq!(first.run_id, "RUN1");
    PgEnqueuer::new(pool.clone()).enqueue("RUN1", "default", 1, 0.0).await.unwrap();
    assert!(claim_next(&mut conn, &queues(&["default"]), "w2").await.unwrap().is_none());
    let (by,): (Option<String>,) =
        sqlx::query_as("SELECT claimed_by FROM jobs.adapter_run WHERE id = 'RUN1'")
            .fetch_one(db.owner().pool())
            .await
            .unwrap();
    assert_eq!(by.as_deref(), Some("w1"));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn core003_concurrent_workers_and_enqueues_claim_each_run_once() {
    // Eight workers poll while the job code's enqueue of every run (attempt 1) lands in between.
    let Some(db) = TestDatabase::migrated().await else { return };
    let ids: Vec<String> = (0..60).map(|i| format!("RUN{i:02}")).collect();
    let runs: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "default")).collect();
    seed(&db, &runs).await;
    let pool = db.runtime();
    let enqueues = {
        let pool = pool.clone();
        let ids = ids.clone();
        tokio::spawn(async move {
            let enqueuer = PgEnqueuer::new(pool);
            for _ in 0..3 {
                for id in &ids {
                    enqueuer.enqueue(id, "default", 1, 0.0).await.unwrap();
                }
            }
        })
    };
    let mut workers = Vec::new();
    for w in 0..8 {
        let pool = pool.clone();
        workers.push(tokio::spawn(async move {
            let mut got = Vec::new();
            let mut idle = 0;
            while idle < 50 {
                let mut conn = pool.acquire().await.unwrap();
                match claim_next(&mut conn, &queues(&["default"]), &format!("w{w}")).await.unwrap() {
                    Some(c) => {
                        got.push(c.run_id);
                        idle = 0;
                    }
                    None => {
                        idle += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }
            }
            got
        }));
    }
    enqueues.await.unwrap();
    let mut claimed = Vec::new();
    for w in workers {
        claimed.extend(w.await.unwrap());
    }
    claimed.sort();
    assert_eq!(claimed, ids);
    db.drop().await;
}

/// Leaves a file in its cache and one in the run's scratch directory.
struct Hoarder(AdapterMeta);

struct Nothing;

impl AdapterInput for Nothing {
    fn validate(_: &serde_json::Value) -> Result<Self, Vec<InputError>> {
        Ok(Self)
    }

    fn json_schema() -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
}

#[async_trait]
impl Adapter for Hoarder {
    type Input = Nothing;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, ctx: &dyn RunContext, _: Nothing) -> Result<RunSummary, AdapterError> {
        let dir = ctx.cache_dir()?;
        std::fs::write(dir.join(ctx.run_id()), "public data").unwrap();
        std::fs::write(ctx.scratch_dir()?.join("work"), "in progress").unwrap();
        Ok(RunSummary::default())
    }
}

#[tokio::test]
async fn geo027_an_adapters_cache_outlives_its_runs() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default"), ("RUN2", "default")]).await;
    let meta = common::adapters()[0].meta().clone();
    assert_eq!(meta.name, "t_echo");
    let registry = Arc::new(Registry::new(vec![Arc::new(Hoarder(meta))], &[]).unwrap());
    let store = tempfile::tempdir().unwrap();
    let deps = deps(&db, store.path(), registry).await;
    for run in ["RUN1", "RUN2"] {
        assert_eq!(execute_run(&deps, run).await.unwrap(), "succeeded");
    }
    let mut kept: Vec<_> = std::fs::read_dir(store.path().join("cache/t_echo"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, ["RUN1", "RUN2"]);
    db.drop().await;
}

/// Captures a file with a transform and reads both it and a plain one back.
struct Rereader(AdapterMeta);

#[async_trait]
impl Adapter for Rereader {
    type Input = Nothing;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, ctx: &dyn RunContext, _: Nothing) -> Result<RunSummary, AdapterError> {
        let transform = serde_json::json!({"op": "drawn", "bbox": [1.5, 2.0, 3.0, 4.0]});
        for (data, transform) in [("drawn", transform.as_object().cloned()), ("plain", None)] {
            let options = CaptureOptions { transform: transform.clone(), ..CaptureOptions::default() };
            let saved = ctx.capture(data.as_bytes().to_vec().into(), options).await?;
            let read = ctx.read_evidence(&saved.sha256.to_string()).await?.unwrap();
            assert_eq!(read.transform, transform);
        }
        Ok(RunSummary::default())
    }
}

#[tokio::test]
async fn geo005_an_adapter_reads_what_a_capture_recorded() {
    let Some(db) = TestDatabase::migrated().await else { return };
    seed(&db, &[("RUN1", "default")]).await;
    let meta = common::adapters()[0].meta().clone();
    let registry = Arc::new(Registry::new(vec![Arc::new(Rereader(meta))], &[]).unwrap());
    let store = tempfile::tempdir().unwrap();
    let deps = deps(&db, store.path(), registry).await;
    assert_eq!(execute_run(&deps, "RUN1").await.unwrap(), "succeeded");
    db.drop().await;
}
