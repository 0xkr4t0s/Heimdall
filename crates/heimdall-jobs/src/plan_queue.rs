//! What the API asks the `ai` worker to do for the operator's subscriptions (AI-014): finish a sign-in,
//! end a session, list a plan's models. The API contacts no provider, so [`RedisPlanDesk`] pushes a
//! request, the worker pops it with [`next_request`] and writes its answer with [`answer`].
//!
//! Like the imagery tile requests ([`crate::tile_queue`]) it lives on Redis, but nothing is shared
//! between requesters: each request has its own id. No code, token or key passes through here.

use std::time::Duration;

use async_trait::async_trait;
use heimdall_ai::plans::{PlanAnswer, PlanDesk, PlanTask};
use heimdall_core::{AdapterError, ErrorClass};
use redis::AsyncCommands;
use redis::aio::ConnectionLike;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::tile_queue::{POLL, now_ms};

pub const PLAN_QUEUE: &str = "heimdall:ai-plans";
/// How long an answer waits to be read.
const ANSWER_KEEP_S: u64 = 60;
/// How long the API waits: the provider's own time limits and the worker's queue.
pub const WAIT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRequest {
    pub id: String,
    pub task: PlanTask,
    /// Unix milliseconds after which nobody waits for it any more.
    pub expires_at_ms: i64,
}

fn answer_key(id: &str) -> String {
    format!("heimdall:ai-plans:answer:{id}")
}

/// Asks the `ai` worker (the API's side).
#[derive(Clone)]
pub struct RedisPlanDesk<C> {
    redis: C,
    wait: Duration,
}

impl<C> RedisPlanDesk<C> {
    pub fn new(redis: C) -> Self {
        Self { redis, wait: WAIT }
    }

    /// Wait this long for an answer (tests).
    #[must_use]
    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }
}

fn redis_failed(e: redis::RedisError) -> AdapterError {
    tracing::warn!(error = %e, "plans.ask_failed");
    AdapterError::new(
        ErrorClass::SourceUnavailable,
        "Redis can't be reached, so the AI worker can't be asked",
    )
}

#[async_trait]
impl<C> PlanDesk for RedisPlanDesk<C>
where
    C: ConnectionLike + Clone + Send + Sync + 'static,
{
    async fn ask(&self, task: PlanTask) -> Result<PlanAnswer, AdapterError> {
        let mut conn = self.redis.clone();
        let started = tokio::time::Instant::now();
        let wait_ms = i64::try_from(self.wait.as_millis()).unwrap_or(i64::MAX);
        let request = PlanRequest {
            id: Ulid::generate().to_string(),
            task,
            expires_at_ms: now_ms().saturating_add(wait_ms),
        };
        let unreadable =
            |_| AdapterError::new(ErrorClass::ParseError, "the AI worker's answer can't be read");
        let body = serde_json::to_string(&request).map_err(unreadable)?;
        let _: i64 = conn.rpush(PLAN_QUEUE, body).await.map_err(redis_failed)?;
        loop {
            let raw: Option<String> = conn.get(answer_key(&request.id)).await.map_err(redis_failed)?;
            if let Some(raw) = raw {
                return serde_json::from_str(&raw).map_err(unreadable);
            }
            if started.elapsed() >= self.wait {
                return Err(AdapterError::new(
                    ErrorClass::Timeout,
                    "the AI worker didn't answer; check that ai-worker is running",
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Waits up to `wait` for the next request (the worker's side), on a connection of its own. One that
/// can't be read, or that nobody waits for any more, is skipped.
pub async fn next_request<C>(conn: &mut C, wait: Duration) -> Result<Option<PlanRequest>, redis::RedisError>
where
    C: ConnectionLike + Send + Sync,
{
    let popped: Option<(String, String)> =
        redis::cmd("BLPOP").arg(PLAN_QUEUE).arg(wait.as_secs_f64()).query_async(conn).await?;
    let Some((_, body)) = popped else { return Ok(None) };
    match serde_json::from_str::<PlanRequest>(&body) {
        Ok(request) => Ok(Some(request).filter(|r| now_ms() <= r.expires_at_ms)),
        Err(e) => {
            tracing::warn!(error = %e, "plans.bad_request");
            Ok(None)
        }
    }
}

pub async fn answer<C>(
    conn: &mut C,
    request: &PlanRequest,
    answer: &PlanAnswer,
) -> Result<(), redis::RedisError>
where
    C: ConnectionLike + Send + Sync,
{
    let body = serde_json::to_string(answer).unwrap_or_default();
    conn.set_ex(answer_key(&request.id), body, ANSWER_KEEP_S).await
}
