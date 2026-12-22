//! Finding a session's run whose worker died.
//!
//! The job runner notices such a run only when a worker starts, and only once the run is past its
//! timeout. A session's run may take long and shows that it is alive as it goes, so it can be told
//! sooner: the sweep in the `ai` worker queues it again when it has been still for [`STILL_S`].

use sqlx::PgConnection;

use crate::runtime::{AgentRuntime, Result, internal};

/// Several beats of a run, so that a slow database isn't taken for a dead worker. A run that was alive
/// after all can't write over the new one: each message has one number, and only one of them gets it.
pub const STILL_S: f64 = 120.0;

/// Queues again every session's run that has been still too long. Returns how many.
pub async fn requeue(runtime: &AgentRuntime) -> Result<usize> {
    let mut tx = runtime.db.begin().await?;
    let runs = still(&mut tx).await?;
    tx.commit().await?;
    for (run_id, queue, attempt) in &runs {
        tracing::warn!(run_id, attempt, "session.run_requeued");
        runtime.enqueuer.enqueue(run_id, queue, *attempt, 0.0).await.map_err(internal)?;
    }
    Ok(runs.len())
}

/// Takes the runs back from their workers: `(run, queue, the attempt it will be)`.
async fn still(conn: &mut PgConnection) -> Result<Vec<(String, String, i32)>> {
    let rows = sqlx::query!(
        r#"UPDATE jobs.adapter_run r SET status = 'queued', claimed_by = NULL, claimed_at = NULL
           FROM geoint.session s JOIN geoint.investigation i ON i.id = s.investigation_id
           WHERE s.ended_at IS NULL AND s.seen_at < now() - make_interval(secs => $1)
             AND i.agent->>'phase' = 'round' AND r.job_id = i.agent->>'round_job_id'
             AND r.status = 'running' AND r.started_at < now() - make_interval(secs => $1)
           RETURNING r.id, r.queue, r.attempts"#,
        STILL_S
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.queue, r.attempts + 1)).collect())
}
