//! `heimdall collector`: the long-running process (02 §3). It writes its heartbeat, tracks flights and
//! ships and looks after the position series.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heimdall_core::canonical::py_float_repr;
use heimdall_core::config::Settings;
use heimdall_core::timeutil::utcnow;
use heimdall_core::{AdapterError, logging};
use heimdall_egress::LimitError;
use heimdall_store::Database;
use heimdall_store::audit::AuditError;
use redis::AsyncCommands;
use redis::aio::ConnectionLike;

use crate::flights::Flights;
use crate::ships::Ships;
use crate::store;

/// The heartbeat, in Unix seconds.
pub const HEARTBEAT_KEY: &str = "collector:heartbeat";
/// How often the heartbeat is written; it expires after four of these.
pub const INTERVAL: Duration = Duration::from_secs(30);
/// How often old positions are dropped and settled ones compressed.
const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);
/// A day's positions are compressed once the day has been over for this long.
const SETTLED: time::Duration = time::Duration::days(2);

/// Why the collector, or one of its rounds, failed.
#[derive(Debug, thiserror::Error)]
pub enum CollectorError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    #[error(transparent)]
    Limit(#[from] LimitError),
    #[error(transparent)]
    Audit(#[from] AuditError),
    /// The egress route is down or not configured.
    #[error(transparent)]
    Egress(#[from] AdapterError),
}

/// `str(time.time())`, as the Python collector wrote it.
fn now_text() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    py_float_repr(now)
}

/// Writes the heartbeat every `interval`. A Redis that is away for a while is only logged.
pub async fn heartbeat<C: ConnectionLike + Send + Sync>(mut redis: C, interval: Duration) {
    // `int(interval_s * 4)`.
    let ttl = (interval.as_secs() * 4).max(1);
    loop {
        if let Err(error) = redis.set_ex::<_, _, ()>(HEARTBEAT_KEY, now_text(), ttl).await {
            tracing::warn!(module = "collector", %error, "collector.heartbeat_failed");
        }
        tokio::time::sleep(interval).await;
    }
}

/// Rounds of flight tracking, `poll_s` apart from start to start. A failed round is logged and the
/// next one comes at its time.
async fn track<C: ConnectionLike + Clone + Send + Sync>(mut flights: Flights<C>, every: Duration) {
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        match flights.round().await {
            Ok(round) if round.questions > 0 => tracing::info!(
                module = "collector",
                questions = round.questions,
                answered = round.answered,
                stored = round.stored,
                "collector.round"
            ),
            Ok(_) => {}
            Err(error) => tracing::warn!(module = "collector", %error, "collector.round_failed"),
        }
    }
}

/// Drops positions past the retention period and compresses settled chunks (NFR-010). Returns what
/// went: chunks, or rows where the series is a plain table.
pub async fn maintain(db: &Database, retention_days: u32) -> Result<i64, CollectorError> {
    let now = utcnow();
    let mut conn = db.acquire().await?;
    let dropped =
        store::drop_positions_before(&mut conn, now - time::Duration::days(i64::from(retention_days)))
            .await?;
    while store::compress_next_chunk(&mut conn, now - SETTLED).await? {}
    Ok(dropped)
}

async fn look_after(db: Database, retention_days: u32) {
    loop {
        match maintain(&db, retention_days).await {
            Ok(0) => {}
            Ok(dropped) => tracing::info!(module = "collector", dropped, "collector.old_positions_dropped"),
            Err(error) => tracing::warn!(module = "collector", %error, "collector.maintenance_failed"),
        }
        tokio::time::sleep(MAINTENANCE_EVERY).await;
    }
}

/// `heimdall collector`, until `shutdown` resolves. What a round hasn't stored by then is lost; the
/// next start asks again.
pub async fn run_collector(
    settings: Settings,
    shutdown: impl Future<Output = ()>,
) -> Result<(), CollectorError> {
    let _ = logging::init(&settings.log_level, settings.log_json);
    let db = Database::runtime(&settings.db)?;
    let client = redis::Client::open(settings.redis_url.expose())?;
    let redis = redis::aio::ConnectionManager::new(client).await?;
    let settings = Arc::new(settings);
    let collector = &settings.collector;
    tracing::info!(
        module = "collector",
        sources = ?collector.flight_sources.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        poll_s = collector.poll_s,
        ships = !collector.ais_url.is_empty(),
        "collector.started"
    );
    let work = async {
        tokio::join!(
            heartbeat(redis.clone(), INTERVAL),
            track(
                Flights::new(db.clone(), redis.clone(), settings.clone()),
                Duration::from_secs(u64::from(collector.poll_s))
            ),
            async { Ships::new(db.clone(), redis.clone(), settings.clone()).run().await },
            look_after(db.clone(), collector.retention_days),
        )
    };
    tokio::select! {
        () = shutdown => {}
        _ = work => {}
    }
    db.close().await;
    Ok(())
}
