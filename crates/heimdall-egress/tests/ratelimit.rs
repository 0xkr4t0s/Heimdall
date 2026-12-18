//! The Python tests of `core/ratelimit.py` (`tests/integration/test_ratelimit.py`), ported, and
//! the concurrency leases. They need the Redis of `deploy/docker-compose.test.yml`
//! (`HEIMDALL_TEST_REDIS_URL`, default `redis://127.0.0.1:56379/0`), as the Python tests do.
//!
//! Each test uses source keys of its own, so tests of other crates can share the server.
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use heimdall_core::{ErrorClass, new_id};
use heimdall_egress::{ConcurrencyLimiter, LimitError, RateLimit, RateLimiter};
use redis::aio::MultiplexedConnection;

async fn redis() -> MultiplexedConnection {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url).unwrap();
    client
        .get_multiplexed_async_connection()
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

/// A source key no other test or run uses.
fn source(name: &str) -> String {
    format!("test-{name}-{}", new_id())
}

fn timeout_message(err: LimitError) -> String {
    match err {
        LimitError::Timeout(err) => {
            assert_eq!(err.class, ErrorClass::Timeout);
            err.message
        }
        other => panic!("expected a timeout, got {other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nfr005_concurrent_jobs_never_exceed_the_bucket_rate() {
    // 2 tokens per second, burst 1: grants must be >= 0.5 s apart, even across 4 competing workers.
    let limit = RateLimit { rate: 2.0, per_seconds: 1.0, burst: 1 };
    let key = source("rate");
    let mut workers = Vec::new();
    for _ in 0..4 {
        let mut limiter = RateLimiter::new(redis().await, &key, limit);
        workers.push(tokio::spawn(async move {
            let mut grants = Vec::new();
            for _ in 0..2 {
                limiter.acquire().await.unwrap();
                grants.push(Instant::now());
            }
            grants
        }));
    }
    let mut grants = Vec::new();
    for worker in workers {
        grants.extend(worker.await.unwrap());
    }
    grants.sort();
    assert_eq!(grants.len(), 8);
    let gaps: Vec<Duration> = grants.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(gaps.iter().min().unwrap() >= &Duration::from_millis(450), "{gaps:?}");
}

#[tokio::test]
async fn separate_sources_have_separate_buckets() {
    let limit = RateLimit { rate: 1.0, per_seconds: 60.0, burst: 1 };
    let (a, b) = (source("a"), source("b"));
    assert_eq!(RateLimiter::new(redis().await, &a, limit).try_acquire().await.unwrap(), Duration::ZERO);
    assert_eq!(RateLimiter::new(redis().await, &b, limit).try_acquire().await.unwrap(), Duration::ZERO);
    let wait = RateLimiter::new(redis().await, &a, limit).try_acquire().await.unwrap();
    assert!(wait > Duration::from_secs(50) && wait <= Duration::from_secs(60), "{wait:?}");
}

#[tokio::test]
async fn nfr005_burst_is_the_most_a_bucket_saves_up() {
    let limit = RateLimit { rate: 1.0, per_seconds: 60.0, burst: 3 };
    let mut limiter = RateLimiter::new(redis().await, &source("burst"), limit);
    for _ in 0..3 {
        assert_eq!(limiter.try_acquire().await.unwrap(), Duration::ZERO);
    }
    assert!(limiter.try_acquire().await.unwrap() > Duration::ZERO);
}

#[tokio::test]
async fn nfr005_a_wait_past_the_deadline_is_a_timeout() {
    let limit = RateLimit { rate: 1.0, per_seconds: 60.0, burst: 1 };
    let key = source("deadline");
    let mut limiter = RateLimiter::new(redis().await, &key, limit).with_max_wait(Duration::from_millis(2500));
    limiter.acquire().await.unwrap();
    let started = Instant::now();
    let message = timeout_message(limiter.acquire().await.unwrap_err());
    // It gives up at once rather than sleeping toward a token it can't get in time.
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(message, format!("rate limit wait for ratelimit:{key} exceeded 2.5s"));
}

#[tokio::test]
async fn bucket_expires_after_its_ttl() {
    let limit = RateLimit { rate: 1.0, per_seconds: 15.4, burst: 1 };
    let key = source("ttl");
    let mut conn = redis().await;
    RateLimiter::new(conn.clone(), &key, limit).try_acquire().await.unwrap();
    let ttl: i64 = redis::cmd("TTL").arg(format!("ratelimit:{key}")).query_async(&mut conn).await.unwrap();
    assert!((60..=61).contains(&ttl), "{ttl}");
}

#[tokio::test]
async fn concurrency_slots_are_held_renewed_and_released() {
    let key = source("slots");
    let mut slots = ConcurrencyLimiter::new(redis().await, &key, 2, Duration::from_secs(30));
    assert!(slots.try_acquire("run-1").await.unwrap());
    assert!(slots.try_acquire("run-2").await.unwrap());
    assert!(!slots.try_acquire("run-3").await.unwrap());
    // A holder renews its own slot without taking a second one.
    assert!(slots.try_acquire("run-1").await.unwrap());
    assert!(!slots.try_acquire("run-3").await.unwrap());
    slots.release("run-2").await.unwrap();
    assert!(slots.try_acquire("run-3").await.unwrap());
    slots.release("unknown-holder").await.unwrap();
}

#[tokio::test]
async fn concurrency_slot_of_a_crashed_holder_frees_itself_after_the_lease() {
    let key = source("lease");
    let mut slots = ConcurrencyLimiter::new(redis().await, &key, 1, Duration::from_millis(300));
    assert!(slots.try_acquire("crashed").await.unwrap());
    assert!(!slots.try_acquire("next").await.unwrap());
    slots.acquire("next", Duration::from_millis(50), Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn concurrency_wait_past_the_deadline_is_a_timeout() {
    let key = source("busy");
    let mut slots = ConcurrencyLimiter::new(redis().await, &key, 1, Duration::from_secs(30));
    slots
        .acquire("holder", ConcurrencyLimiter::<MultiplexedConnection>::DEFAULT_POLL, Duration::ZERO)
        .await
        .unwrap();
    let err = slots.acquire("other", Duration::from_millis(10), Duration::ZERO).await.unwrap_err();
    assert_eq!(timeout_message(err), format!("waited 0.0s for a free concurrency:{key} slot"));
}
