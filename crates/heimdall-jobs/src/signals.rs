//! Redis keys the API sets and running workers poll: cancellation (CORE-005) and the hand-off
//! resume (UI-003). Port of `jobs/signals.py`; Redis keeps them (ADR-0044 moves only the queues).

use redis::AsyncCommands;
use redis::aio::ConnectionManager;

pub const TTL_S: u64 = 24 * 3600;

pub fn cancel_key(job_id: &str) -> String {
    format!("cancel:job:{job_id}")
}

pub fn resume_key(run_id: &str) -> String {
    format!("resume:run:{run_id}")
}

pub async fn request_cancel(redis: &ConnectionManager, job_id: &str) -> redis::RedisResult<()> {
    let mut conn = redis.clone();
    conn.set_ex::<_, _, ()>(cancel_key(job_id), "1", TTL_S).await
}

pub async fn is_cancelled(redis: &ConnectionManager, job_id: &str) -> redis::RedisResult<bool> {
    let mut conn = redis.clone();
    let n: i64 = conn.exists(cancel_key(job_id)).await?;
    Ok(n > 0)
}

pub async fn request_resume(redis: &ConnectionManager, run_id: &str) -> redis::RedisResult<()> {
    let mut conn = redis.clone();
    conn.set_ex::<_, _, ()>(resume_key(run_id), "1", TTL_S).await
}

/// True (and the signal consumed) when the operator asked to resume the run.
pub async fn take_resume(redis: &ConnectionManager, run_id: &str) -> redis::RedisResult<bool> {
    let mut conn = redis.clone();
    let n: i64 = conn.del(resume_key(run_id)).await?;
    Ok(n > 0)
}
