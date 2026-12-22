//! How many calls a token gets a minute, counted in Redis. Sources keep their own rates whoever
//! starts a run (docs/11); this keeps a runaway assistant from flooding the queue and the audit log.

use redis::aio::ConnectionManager;
use time::OffsetDateTime;

use crate::access::Client;

pub const CALLS_PER_MINUTE: i64 = 120;
/// Calls that start or stop a job. They count as calls too.
pub const RUNS_PER_MINUTE: i64 = 20;

const TOO_MANY_CALLS: &str = "too many calls: a token gets 120 a minute; wait a minute";
const TOO_MANY_RUNS: &str = "too many jobs: a token starts or stops 20 a minute; wait a minute";

#[derive(Debug, PartialEq, Eq)]
pub enum Limit {
    Free,
    Reached {
        /// The first call over the limit in this minute.
        first: bool,
        why: &'static str,
    },
}

/// Counts a call.
pub async fn take(redis: &ConnectionManager, client: &Client, run: bool) -> redis::RedisResult<Limit> {
    let minute = OffsetDateTime::now_utc().unix_timestamp() / 60;
    if let over @ Limit::Reached { .. } =
        count(redis, &client.id, "calls", minute, CALLS_PER_MINUTE, TOO_MANY_CALLS).await?
    {
        return Ok(over);
    }
    if run {
        return count(redis, &client.id, "runs", minute, RUNS_PER_MINUTE, TOO_MANY_RUNS).await;
    }
    Ok(Limit::Free)
}

async fn count(
    redis: &ConnectionManager,
    client: &str,
    what: &str,
    minute: i64,
    max: i64,
    why: &'static str,
) -> redis::RedisResult<Limit> {
    let key = format!("mcp:{what}:{client}:{minute}");
    let (n,): (i64,) = redis::pipe()
        .atomic()
        .cmd("INCR")
        .arg(&key)
        .cmd("EXPIRE")
        .arg(&key)
        .arg(120)
        .ignore()
        .query_async(&mut redis.clone())
        .await?;
    Ok(if n > max { Limit::Reached { first: n == max + 1, why } } else { Limit::Free })
}
