//! Queues of runs, claimed from Postgres (ADR-0044; replaces arq and ADR-0006).
//!
//! The reference enqueued one arq job per run attempt on Redis. Here a queued run is claimable
//! from `jobs.adapter_run` itself once its `available_at` has passed (migration 0021). The job
//! code says when a run may next be taken through an [`Enqueuer`], as it called arq: the run, its
//! queue, the attempt and a delay. [`PgEnqueuer`] writes that to the run's row and wakes idle
//! workers with `NOTIFY heimdall_runs, '<queue>'`; [`claim_next`] is what a worker calls.
//!
//! Because the state of record and the queue are now the same row, a crash between a job's commit
//! and its enqueue no longer loses runs: a queued run is claimable from the moment it is inserted
//! (`available_at` defaults to now). [`crate::runner::recover_orphans`] still requeues runs whose
//! worker died while `running`.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use heimdall_store::Database;
use serde::Serialize;
use sqlx::PgConnection;

/// The channel idle workers `LISTEN` on; the payload is the queue's name.
pub const CHANNEL: &str = "heimdall_runs";

/// The reference's queue names (`QUEUES` in `adapters/base.py`).
pub const QUEUES: [&str; 4] = ["default", "browser", "media", "ai"];

/// One enqueue: what `arq.enqueue_job` was given.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Enqueued {
    pub run_id: String,
    pub queue: String,
    pub attempt: i32,
    pub defer_s: f64,
}

/// Makes a run claimable: now, or after `defer_s` (a retry's delay).
#[async_trait]
pub trait Enqueuer: Send + Sync {
    async fn enqueue(&self, run_id: &str, queue: &str, attempt: i32, defer_s: f64)
    -> Result<(), sqlx::Error>;
}

/// The production enqueuer: the run's row says when it may be claimed.
#[derive(Clone)]
pub struct PgEnqueuer {
    db: Database,
}

impl PgEnqueuer {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

#[async_trait]
impl Enqueuer for PgEnqueuer {
    async fn enqueue(
        &self,
        run_id: &str,
        queue: &str,
        attempt: i32,
        defer_s: f64,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin().await?;
        make_claimable(&mut tx, run_id, attempt, defer_s).await?;
        notify(&mut tx, queue).await?;
        tx.commit().await
    }
}

/// Sets when the run may next be claimed, and which attempt that is. A run a worker holds for
/// this same attempt is left alone: arq deduplicated by job id `{run}:{attempt}`, and a run is
/// claimable from its insert, so the job code's enqueue after its commit can find it already
/// claimed. A claim that must be taken back (a dead worker's) is cleared first, as
/// [`crate::runner::recover_orphans`] does.
pub async fn make_claimable(
    conn: &mut PgConnection,
    run_id: &str,
    attempt: i32,
    defer_s: f64,
) -> Result<(), sqlx::Error> {
    let defer = if defer_s.is_finite() && defer_s > 0.0 { defer_s } else { 0.0 };
    sqlx::query!(
        "UPDATE jobs.adapter_run SET available_at = now() + make_interval(secs => $2), claim_attempt = $3, \
         claimed_by = NULL, claimed_at = NULL WHERE id = $1 AND (claimed_at IS NULL OR claim_attempt <> $3)",
        run_id,
        defer,
        attempt,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// `NOTIFY heimdall_runs, '<queue>'`, delivered when the caller's transaction commits.
pub async fn notify(conn: &mut PgConnection, queue: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("SELECT pg_notify($1, $2)", CHANNEL, queue).execute(conn).await?;
    Ok(())
}

/// A claimed run: its id and the attempt it was queued as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub run_id: String,
    pub queue: String,
    pub attempt: i32,
}

/// Takes the oldest claimable run of `queues` for `worker`, or None. Runs claimed by another
/// worker's open transaction are skipped (`FOR UPDATE SKIP LOCKED`). The claim pushes the run's
/// `available_at` far out, so no other worker takes it while it runs; ending, requeueing or
/// recovering the run sets it again.
pub async fn claim_next(
    conn: &mut PgConnection,
    queues: &[String],
    worker: &str,
) -> Result<Option<Claim>, sqlx::Error> {
    let row = sqlx::query!(
        "WITH next AS (
             SELECT id FROM jobs.adapter_run
             WHERE status = 'queued' AND queue = ANY($1::varchar[]) AND available_at <= now()
             ORDER BY available_at, id
             LIMIT 1
             FOR UPDATE SKIP LOCKED
         )
         UPDATE jobs.adapter_run r SET claimed_by = $2, claimed_at = now(), available_at = 'infinity'
         FROM next WHERE r.id = next.id
         RETURNING r.id, r.queue, r.claim_attempt",
        queues,
        worker,
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| Claim { run_id: r.id, queue: r.queue, attempt: r.claim_attempt }))
}

/// Records each call instead of acting on it (tests; the parity fixtures record arq's calls).
#[derive(Debug, Clone, Default)]
pub struct RecordingEnqueuer {
    calls: Arc<Mutex<Vec<Enqueued>>>,
}

impl RecordingEnqueuer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The calls since the last `take`.
    pub fn take(&self) -> Vec<Enqueued> {
        std::mem::take(&mut *self.calls.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[async_trait]
impl Enqueuer for RecordingEnqueuer {
    async fn enqueue(
        &self,
        run_id: &str,
        queue: &str,
        attempt: i32,
        defer_s: f64,
    ) -> Result<(), sqlx::Error> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(Enqueued {
            run_id: run_id.to_owned(),
            queue: queue.to_owned(),
            attempt,
            defer_s,
        });
        Ok(())
    }
}
