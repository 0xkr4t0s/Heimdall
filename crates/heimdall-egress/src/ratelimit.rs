//! Central token-bucket rate limiter in Redis, one bucket per source key (NFR-005).
//!
//! All workers share the bucket, so parallel jobs can never exceed a source's rate. The scripts
//! and key names are the Python reference's, so both backends can share a Redis.

use std::time::Duration;

use heimdall_core::AdapterError;
use heimdall_core::canonical::py_float_repr;
use redis::Script;
use redis::aio::ConnectionLike;
use tokio::time::Instant;

/// KEYS[1] bucket key. ARGV: capacity, refill tokens/sec, ttl (s). Uses Redis's clock, so worker
/// clock skew cannot loosen the limit.
/// Returns 0 if a token was taken, otherwise the seconds to wait for the next token.
pub const TAKE_SCRIPT: &str = "
local capacity = tonumber(ARGV[1])
local rate = tonumber(ARGV[2])
local ttl = tonumber(ARGV[3])
local t = redis.call('TIME')
local now = tonumber(t[1]) + tonumber(t[2]) / 1000000
local state = redis.call('HMGET', KEYS[1], 'tokens', 'ts')
local tokens = tonumber(state[1])
local ts = tonumber(state[2])
if tokens == nil then tokens = capacity; ts = now end
tokens = math.min(capacity, tokens + (now - ts) * rate)
local wait = 0
if tokens >= 1 then
  tokens = tokens - 1
else
  wait = (1 - tokens) / rate
end
redis.call('HSET', KEYS[1], 'tokens', tokens, 'ts', now)
redis.call('EXPIRE', KEYS[1], ttl)
return tostring(wait)
";

/// KEYS[1] lease set. ARGV: member, limit, lease seconds. Expired leases are dropped first, so a
/// crashed worker's slot frees itself after the lease instead of leaking forever.
pub const LEASE_SCRIPT: &str = "
local t = redis.call('TIME')
local now = tonumber(t[1]) + tonumber(t[2]) / 1000000
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
if redis.call('ZSCORE', KEYS[1], ARGV[1]) then
  redis.call('ZADD', KEYS[1], now + tonumber(ARGV[3]), ARGV[1])
  return 1
end
if redis.call('ZCARD', KEYS[1]) < tonumber(ARGV[2]) then
  redis.call('ZADD', KEYS[1], now + tonumber(ARGV[3]), ARGV[1])
  redis.call('EXPIRE', KEYS[1], math.ceil(tonumber(ARGV[3])) + 60)
  return 1
end
return 0
";

/// A limiter gave up waiting, or Redis failed.
#[derive(Debug, thiserror::Error)]
pub enum LimitError {
    /// Class `Timeout`: the wait would pass the limiter's deadline.
    #[error(transparent)]
    Timeout(AdapterError),
    #[error("rate limit store: {0}")]
    Redis(#[from] redis::RedisError),
}

/// A source's rate: `rate` tokens added per `per_seconds`, and at most `burst` saved up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateLimit {
    pub rate: f64,
    pub per_seconds: f64,
    pub burst: u32,
}

impl RateLimit {
    pub fn new(rate: f64, per_seconds: f64) -> Self {
        Self { rate, per_seconds, burst: 1 }
    }

    pub fn tokens_per_second(&self) -> f64 {
        self.rate / self.per_seconds
    }

    /// The Redis key of a source's bucket.
    pub fn bucket_key(&self, source_key: &str) -> String {
        format!("ratelimit:{source_key}")
    }

    /// The bucket's lifetime in Redis after its last use, in whole seconds.
    pub fn ttl_s(&self) -> i64 {
        // `int(max(60.0, per_seconds * 4))`: truncated toward zero.
        (self.per_seconds * 4.0).max(60.0) as i64
    }
}

/// The token bucket of one source key, shared through Redis.
#[derive(Debug, Clone)]
pub struct RateLimiter<C> {
    redis: C,
    key: String,
    limit: RateLimit,
    max_wait: Duration,
    script: Script,
}

impl<C: ConnectionLike + Send> RateLimiter<C> {
    /// How long [`RateLimiter::acquire`] waits by default.
    pub const DEFAULT_MAX_WAIT: Duration = Duration::from_secs(600);

    pub fn new(redis: C, source_key: &str, limit: RateLimit) -> Self {
        Self {
            redis,
            key: limit.bucket_key(source_key),
            limit,
            max_wait: Self::DEFAULT_MAX_WAIT,
            script: Script::new(TAKE_SCRIPT),
        }
    }

    pub fn with_max_wait(mut self, max_wait: Duration) -> Self {
        self.max_wait = max_wait;
        self
    }

    /// Takes a token if one is free. Returns zero on success, else the time until one is.
    pub async fn try_acquire(&mut self) -> Result<Duration, LimitError> {
        let wait: String = self
            .script
            .key(&self.key)
            .arg(self.limit.burst)
            .arg(self.limit.tokens_per_second())
            .arg(self.limit.ttl_s())
            .invoke_async(&mut self.redis)
            .await?;
        let seconds: f64 = wait.parse().map_err(|_| {
            redis::RedisError::from((
                redis::ErrorKind::Parse,
                "rate limit script returned no number",
                wait.clone(),
            ))
        })?;
        // A wait is never negative; anything else the script could return counts as none.
        Ok(Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO))
    }

    /// Waits for a token. Gives up with `Timeout` as soon as the next wait would pass the deadline.
    pub async fn acquire(&mut self) -> Result<(), LimitError> {
        let deadline = Instant::now() + self.max_wait;
        loop {
            let wait = self.try_acquire().await?;
            if wait.is_zero() {
                return Ok(());
            }
            if Instant::now() + wait > deadline {
                return Err(LimitError::Timeout(AdapterError::timeout(format!(
                    "rate limit wait for {} exceeded {}s",
                    self.key,
                    py_float_repr(self.max_wait.as_secs_f64())
                ))));
            }
            tokio::time::sleep(wait).await;
        }
    }
}

/// At most `limit` simultaneous runs per source key, across all workers (adapter.toml concurrency).
#[derive(Debug, Clone)]
pub struct ConcurrencyLimiter<C> {
    redis: C,
    key: String,
    limit: u32,
    lease: Duration,
    script: Script,
}

impl<C: ConnectionLike + Send> ConcurrencyLimiter<C> {
    /// How often [`ConcurrencyLimiter::acquire`] asks again, and how long it waits, by default.
    pub const DEFAULT_POLL: Duration = Duration::from_millis(500);
    pub const DEFAULT_MAX_WAIT: Duration = Duration::from_secs(3600);

    /// A holder that neither renews (by acquiring again) nor releases loses its slot after `lease`.
    pub fn new(redis: C, source_key: &str, limit: u32, lease: Duration) -> Self {
        Self {
            redis,
            key: format!("concurrency:{source_key}"),
            limit,
            lease,
            script: Script::new(LEASE_SCRIPT),
        }
    }

    /// Takes a slot for `holder`, or renews the one it holds. `false` when all slots are taken.
    pub async fn try_acquire(&mut self, holder: &str) -> Result<bool, LimitError> {
        let taken: i64 = self
            .script
            .key(&self.key)
            .arg(holder)
            .arg(self.limit)
            .arg(self.lease.as_secs_f64())
            .invoke_async(&mut self.redis)
            .await?;
        Ok(taken == 1)
    }

    /// Waits for a slot, asking every `poll`. Gives up with `Timeout` after `max_wait`.
    pub async fn acquire(
        &mut self,
        holder: &str,
        poll: Duration,
        max_wait: Duration,
    ) -> Result<(), LimitError> {
        let deadline = Instant::now() + max_wait;
        while !self.try_acquire(holder).await? {
            if Instant::now() > deadline {
                return Err(LimitError::Timeout(AdapterError::timeout(format!(
                    "waited {}s for a free {} slot",
                    py_float_repr(max_wait.as_secs_f64()),
                    self.key
                ))));
            }
            tokio::time::sleep(poll).await;
        }
        Ok(())
    }

    pub async fn release(&mut self, holder: &str) -> Result<(), LimitError> {
        let _removed: i64 =
            redis::cmd("ZREM").arg(&self.key).arg(holder).query_async(&mut self.redis).await?;
        Ok(())
    }
}
