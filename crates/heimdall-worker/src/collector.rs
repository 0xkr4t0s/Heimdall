//! The collector process (GEO-001/002; `workers/collector.py`). Its ingest loops come with M5; until
//! then it only says it is alive.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heimdall_core::canonical::py_float_repr;
use redis::AsyncCommands;
use redis::aio::ConnectionLike;

use crate::Result;

pub const HEARTBEAT_KEY: &str = "collector:heartbeat";
/// How often the heartbeat is written; it expires after four of these.
pub const INTERVAL: Duration = Duration::from_secs(30);

/// `str(time.time())`, as the reference wrote it.
fn now_text() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    py_float_repr(now)
}

/// Writes the heartbeat every `interval` until `shutdown` resolves.
pub async fn heartbeat<C, F>(mut redis: C, interval: Duration, shutdown: F) -> Result<()>
where
    C: ConnectionLike + Send + Sync,
    F: Future<Output = ()>,
{
    // `int(interval_s * 4)`.
    let ttl = (interval.as_secs_f64() * 4.0).trunc().max(1.0) as u64;
    tracing::info!(module = "collector", loops = 0, "collector.started");
    tokio::pin!(shutdown);
    loop {
        let _: () = redis.set_ex(HEARTBEAT_KEY, now_text(), ttl).await?;
        tokio::select! {
            () = &mut shutdown => return Ok(()),
            () = tokio::time::sleep(interval) => {}
        }
    }
}

/// `heimdall collector`: the heartbeat on the configured Redis until a signal.
pub async fn run_collector(settings: heimdall_core::Settings) -> Result<()> {
    let _ = heimdall_core::logging::init(&settings.log_level, settings.log_json);
    let client = redis::Client::open(settings.redis_url.expose())?;
    let redis = redis::aio::ConnectionManager::new(client).await?;
    heartbeat(redis, INTERVAL, crate::worker::shutdown_signal()).await
}
