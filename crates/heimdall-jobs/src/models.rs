//! The rows of `jobs.*` (03 §4, CORE-003/004) and the reads every part of the crate shares. Port
//! of `jobs/models.py`.

use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;
use sqlx::PgConnection;
use sqlx::types::Json;
use time::OffsetDateTime;
use ulid::{Generator, Ulid};

use crate::recipe::RecipeState;

pub const JOB_STATUSES: [&str; 6] = ["queued", "running", "succeeded", "partial", "failed", "cancelled"];
pub const RUN_STATUSES: [&str; 6] = ["queued", "running", "needs_human", "succeeded", "failed", "cancelled"];
pub const TERMINAL_RUN: [&str; 3] = ["succeeded", "failed", "cancelled"];
pub const TERMINAL_JOB: [&str; 4] = ["succeeded", "partial", "failed", "cancelled"];
/// Results whose text is also captured as evidence, where search finds it (CORE-007).
pub const TEXT_AS_EVIDENCE: [&str; 2] = ["OcrText", "Transcript"];

pub fn is_terminal_run(status: &str) -> bool {
    TERMINAL_RUN.contains(&status)
}

pub fn is_terminal_job(status: &str) -> bool {
    TERMINAL_JOB.contains(&status)
}

/// A new ULID. Unlike the reference's, ids made in the same millisecond sort in the order made, so
/// a job's runs (made in one transaction) list in the order the request named them.
pub fn new_id() -> String {
    static GENERATOR: LazyLock<Mutex<Generator>> = LazyLock::new(|| Mutex::new(Generator::new()));
    let mut generator = GENERATOR.lock().unwrap_or_else(PoisonError::into_inner);
    generator.generate().unwrap_or_else(|_| Ulid::generate()).to_string()
}

/// Now, to the microsecond (what Postgres keeps).
pub fn now() -> OffsetDateTime {
    let t = OffsetDateTime::now_utc();
    t.replace_nanosecond(t.nanosecond() / 1000 * 1000).unwrap_or(t)
}

/// A row of `jobs.job`.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: String,
    pub case_id: String,
    pub investigation_id: Option<String>,
    pub recipe: Option<String>,
    pub input: Value,
    pub status: String,
    pub cancel_requested: bool,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    /// A server-side recipe's steps (ADR-0039); null for every other job.
    pub recipe_state: Option<Json<RecipeState>>,
}

/// A row of `jobs.adapter_run` (without the run-claim columns, which only the queue reads).
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterRun {
    pub id: String,
    pub job_id: String,
    pub adapter: String,
    pub adapter_version: String,
    pub tool_version: Option<String>,
    pub config_hash: String,
    pub input: Value,
    pub status: String,
    pub error_class: Option<String>,
    pub error_message: Option<String>,
    pub egress_route: Option<String>,
    pub queue: String,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    pub attempts: i32,
}

/// A row of `jobs.run_event`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEvent {
    pub id: i64,
    pub job_id: String,
    pub run_id: Option<String>,
    pub ts: OffsetDateTime,
    pub event_type: String,
    pub payload: Value,
}

/// A row of `jobs.run_result`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub id: String,
    pub run_id: String,
    pub kind: String,
    pub payload: Value,
    pub created_at: OffsetDateTime,
}

pub async fn get_job(conn: &mut PgConnection, job_id: &str) -> Result<Option<Job>, sqlx::Error> {
    sqlx::query_as!(
        Job,
        r#"SELECT id, case_id, investigation_id, recipe, input, status, cancel_requested, created_at, started_at,
                  finished_at, recipe_state AS "recipe_state: Json<RecipeState>" FROM jobs.job WHERE id = $1"#,
        job_id
    )
    .fetch_optional(conn)
    .await
}

/// The job, row-locked `FOR NO KEY UPDATE` (SQLAlchemy's `with_for_update(key_share=True)`).
pub async fn lock_job(conn: &mut PgConnection, job_id: &str) -> Result<Option<Job>, sqlx::Error> {
    sqlx::query_as!(
        Job,
        r#"SELECT id, case_id, investigation_id, recipe, input, status, cancel_requested, created_at, started_at,
                  finished_at, recipe_state AS "recipe_state: Json<RecipeState>" FROM jobs.job WHERE id = $1 FOR NO KEY UPDATE"#,
        job_id
    )
    .fetch_optional(conn)
    .await
}

pub async fn get_run(conn: &mut PgConnection, run_id: &str) -> Result<Option<AdapterRun>, sqlx::Error> {
    sqlx::query_as!(
        AdapterRun,
        "SELECT id, job_id, adapter, adapter_version, tool_version, config_hash, input, status, error_class, \
         error_message, egress_route, queue, started_at, finished_at, attempts \
         FROM jobs.adapter_run WHERE id = $1",
        run_id
    )
    .fetch_optional(conn)
    .await
}

pub async fn lock_run(conn: &mut PgConnection, run_id: &str) -> Result<Option<AdapterRun>, sqlx::Error> {
    sqlx::query_as!(
        AdapterRun,
        "SELECT id, job_id, adapter, adapter_version, tool_version, config_hash, input, status, error_class, \
         error_message, egress_route, queue, started_at, finished_at, attempts \
         FROM jobs.adapter_run WHERE id = $1 FOR NO KEY UPDATE",
        run_id
    )
    .fetch_optional(conn)
    .await
}

/// A job's runs, by id (the order they were made).
pub async fn runs_of(conn: &mut PgConnection, job_id: &str) -> Result<Vec<AdapterRun>, sqlx::Error> {
    sqlx::query_as!(
        AdapterRun,
        "SELECT id, job_id, adapter, adapter_version, tool_version, config_hash, input, status, error_class, \
         error_message, egress_route, queue, started_at, finished_at, attempts \
         FROM jobs.adapter_run WHERE job_id = $1 ORDER BY id",
        job_id
    )
    .fetch_all(conn)
    .await
}

/// A job's runs, by id, each row-locked (the lock order of `cancel_job`: the job, then its runs).
pub async fn lock_runs_of(conn: &mut PgConnection, job_id: &str) -> Result<Vec<AdapterRun>, sqlx::Error> {
    sqlx::query_as!(
        AdapterRun,
        "SELECT id, job_id, adapter, adapter_version, tool_version, config_hash, input, status, error_class, \
         error_message, egress_route, queue, started_at, finished_at, attempts \
         FROM jobs.adapter_run WHERE job_id = $1 ORDER BY id FOR NO KEY UPDATE",
        job_id
    )
    .fetch_all(conn)
    .await
}

/// Writes every column of a run the runner changes.
pub async fn save_run(conn: &mut PgConnection, run: &AdapterRun) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE jobs.adapter_run SET tool_version = $2, status = $3, error_class = $4, error_message = $5, \
         started_at = $6, finished_at = $7, attempts = $8 WHERE id = $1",
        run.id,
        run.tool_version,
        run.status,
        run.error_class,
        run.error_message,
        run.started_at,
        run.finished_at,
        run.attempts,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes the columns of a job that change after it is made.
pub async fn save_job(conn: &mut PgConnection, job: &Job) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE jobs.job SET status = $2, cancel_requested = $3, started_at = $4, finished_at = $5, \
         recipe_state = $6 WHERE id = $1",
        job.id,
        job.status,
        job.cancel_requested,
        job.started_at,
        job.finished_at,
        job.recipe_state.as_ref() as Option<&Json<RecipeState>>,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Inserts a new run, queued.
pub async fn insert_run(conn: &mut PgConnection, run: &AdapterRun) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, \
         egress_route, queue, attempts) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0)",
        run.id,
        run.job_id,
        run.adapter,
        run.adapter_version,
        run.config_hash,
        run.input,
        run.status,
        run.egress_route,
        run.queue,
    )
    .execute(conn)
    .await?;
    Ok(())
}

impl AdapterRun {
    /// A queued run of `job_id` (what `stage_job` and `add_thumbs_run` make).
    #[allow(clippy::too_many_arguments)]
    pub fn queued(
        job_id: &str,
        adapter: &str,
        adapter_version: &str,
        config_hash: &str,
        input: Value,
        queue: &str,
        egress_route: Option<String>,
    ) -> Self {
        Self {
            id: new_id(),
            job_id: job_id.to_owned(),
            adapter: adapter.to_owned(),
            adapter_version: adapter_version.to_owned(),
            tool_version: None,
            config_hash: config_hash.to_owned(),
            input,
            status: "queued".to_owned(),
            error_class: None,
            error_message: None,
            egress_route,
            queue: queue.to_owned(),
            started_at: None,
            finished_at: None,
            attempts: 0,
        }
    }
}
