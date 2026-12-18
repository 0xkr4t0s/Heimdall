//! The imagery tile requests the API sends the default-queue worker (13 §8), in place of the
//! reference's arq task `fetch_tile` (`ArqTileRequester` in `jobs/queue.py`). Both ends live here so
//! they can't drift apart: the API holds a [`RedisTileRequester`] (heimdall-maps' `TileRequester`),
//! the worker (R19) pops requests with [`next_request`] and answers with [`answer`].
//!
//! On Redis, as arq was, because a tile request is as volatile as arq's job was:
//!
//! - The request id is arq's job id, `tile:{source}:{z}:{x}:{y}`, so concurrent misses for one tile
//!   share one fetch: the first requester sets `heimdall:tile:pending:{id}` (NX, expiring with its
//!   wait, as arq's `_expires`) and pushes the request on [`TILE_QUEUE`]; the others only wait.
//! - The worker writes the answer to `heimdall:tile:result:{id}` for [`RESULT_KEEP_S`] seconds
//!   (arq's `keep_result=10`) and drops the pending key. Every requester polls the answer every
//!   100 ms (arq's `poll_delay`) until its wait is over. A request asked again while an answer is
//!   kept gets that answer, as arq returned the kept result of the same job id.
//! - A request the worker pops after its wait has passed is dropped unanswered (arq skipped expired
//!   jobs); its requester has timed out by then.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use heimdall_core::{AdapterError, ErrorClass};
use heimdall_maps::MapError;
use heimdall_maps::routes::{TileRequestError, TileRequester};
use heimdall_maps::tiles::Tile;
use redis::AsyncCommands;
use redis::aio::ConnectionLike;
use serde::{Deserialize, Serialize};

/// The list the requests wait on (one worker queue: `default`).
pub const TILE_QUEUE: &str = "heimdall:tiles";
/// How long an answer is kept for other requesters of the same tile (arq's `keep_result=10`).
pub const RESULT_KEEP_S: u64 = 10;
/// How often a requester looks for the answer (arq's `poll_delay=0.1`).
pub const POLL: Duration = Duration::from_millis(100);

/// One tile the API wants fetched and cached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileRequest {
    pub source: String,
    pub z: i64,
    pub x: i64,
    pub y: i64,
    /// Unix milliseconds after which nobody waits for it any more.
    pub expires_at_ms: i64,
}

impl TileRequest {
    /// arq's job id for the tile.
    pub fn id(&self) -> String {
        tile_id(&self.source, self.z, self.x, self.y)
    }

    pub fn expired(&self, now_ms: i64) -> bool {
        now_ms > self.expires_at_ms
    }
}

/// What the worker answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TileAnswer {
    /// `true` once the tile is cached, `false` when the source has none there.
    Done { cached: bool },
    /// The tile service raised an adapter error.
    Adapter { class: String, message: String },
    /// Anything else, by the reference's exception class name.
    Failed { kind: String },
}

impl TileAnswer {
    /// The answer for what `TileService::get` returned (`fetch_tile_task`: `get(...) is not None`).
    pub fn from_result(result: &Result<Option<Tile>, MapError>) -> Self {
        match result {
            Ok(tile) => TileAnswer::Done { cached: tile.is_some() },
            Err(MapError::Adapter(e)) => {
                TileAnswer::Adapter { class: e.class.as_str().to_owned(), message: e.message.clone() }
            }
            Err(e) => TileAnswer::Failed { kind: map_error_kind(e).to_owned() },
        }
    }

    fn into_result(self) -> Result<bool, TileRequestError> {
        match self {
            TileAnswer::Done { cached } => Ok(cached),
            TileAnswer::Adapter { class, message } => match class.parse::<ErrorClass>() {
                Ok(class) => Err(TileRequestError::Adapter(AdapterError::new(class, message))),
                Err(_) => Err(TileRequestError::Other(class)),
            },
            TileAnswer::Failed { kind } => Err(TileRequestError::Other(kind)),
        }
    }
}

/// The Python exception a map error stands for.
fn map_error_kind(err: &MapError) -> &'static str {
    match err {
        MapError::Extract(_) => "ExtractError",
        MapError::Format(_) => "FormatError",
        MapError::Value(_) => "ValueError",
        MapError::Io(_) => "OSError",
        MapError::Adapter(_) | MapError::Other(_) => "MapError",
    }
}

pub fn tile_id(source: &str, z: i64, x: i64, y: i64) -> String {
    format!("tile:{source}:{z}:{x}:{y}")
}

fn pending_key(id: &str) -> String {
    format!("heimdall:tile:pending:{id}")
}

fn result_key(id: &str) -> String {
    format!("heimdall:tile:result:{id}")
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Asks the default-queue worker for tiles (the API's side; `ArqTileRequester`).
#[derive(Clone)]
pub struct RedisTileRequester<C> {
    redis: C,
}

impl<C> RedisTileRequester<C> {
    pub fn new(redis: C) -> Self {
        Self { redis }
    }
}

fn redis_failed(_: redis::RedisError) -> TileRequestError {
    TileRequestError::Other("RedisError".to_owned())
}

fn read_answer(raw: &str) -> Result<bool, TileRequestError> {
    serde_json::from_str::<TileAnswer>(raw)
        .map_err(|_| TileRequestError::Other("DeserializationError".to_owned()))?
        .into_result()
}

#[async_trait]
impl<C> TileRequester for RedisTileRequester<C>
where
    C: ConnectionLike + Clone + Send + Sync + 'static,
{
    async fn request(
        &self,
        source: &str,
        z: i64,
        x: i64,
        y: i64,
        timeout: Duration,
    ) -> Result<bool, TileRequestError> {
        let mut conn = self.redis.clone();
        let started = tokio::time::Instant::now();
        let wait_ms = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX).max(1);
        let request = TileRequest {
            source: source.to_owned(),
            z,
            x,
            y,
            expires_at_ms: now_ms().saturating_add(wait_ms),
        };
        let id = request.id();
        let kept: Option<String> = conn.get(result_key(&id)).await.map_err(redis_failed)?;
        if let Some(raw) = kept {
            return read_answer(&raw);
        }
        let first: bool = redis::cmd("SET")
            .arg(pending_key(&id))
            .arg(1)
            .arg("NX")
            .arg("PX")
            .arg(wait_ms)
            .query_async::<Option<String>>(&mut conn)
            .await
            .map_err(redis_failed)?
            .is_some();
        if first {
            let body =
                serde_json::to_string(&request).map_err(|_| TileRequestError::Other("TypeError".into()))?;
            let _: i64 = conn.rpush(TILE_QUEUE, body).await.map_err(redis_failed)?;
        }
        loop {
            let raw: Option<String> = conn.get(result_key(&id)).await.map_err(redis_failed)?;
            if let Some(raw) = raw {
                return read_answer(&raw);
            }
            if started.elapsed() >= timeout {
                return Err(TileRequestError::Timeout);
            }
            tokio::time::sleep(POLL.min(timeout.saturating_sub(started.elapsed()))).await;
        }
    }
}

/// Waits up to `wait` for the next request (the worker's side). The connection should be one of
/// its own, with no response timeout shorter than `wait` (`BLPOP` holds it). A request that can't
/// be read is logged and skipped.
pub async fn next_request<C>(conn: &mut C, wait: Duration) -> Result<Option<TileRequest>, redis::RedisError>
where
    C: ConnectionLike + Send,
{
    let popped: Option<(String, String)> =
        redis::cmd("BLPOP").arg(TILE_QUEUE).arg(wait.as_secs_f64()).query_async(conn).await?;
    let Some((_, body)) = popped else { return Ok(None) };
    match serde_json::from_str::<TileRequest>(&body) {
        Ok(request) => Ok(Some(request)),
        Err(e) => {
            tracing::warn!(error = %e, "tiles.bad_request");
            Ok(None)
        }
    }
}

/// Writes the answer for every requester of the tile and frees the tile for the next request.
pub async fn answer<C>(
    conn: &mut C,
    request: &TileRequest,
    answer: &TileAnswer,
) -> Result<(), redis::RedisError>
where
    C: ConnectionLike + Send,
{
    let id = request.id();
    let body =
        serde_json::to_string(answer).unwrap_or_else(|_| r#"{"outcome":"failed","kind":"TypeError"}"#.into());
    redis::pipe()
        .atomic()
        .set_ex(result_key(&id), body, RESULT_KEEP_S)
        .ignore()
        .del(pending_key(&id))
        .ignore()
        .query_async::<()>(conn)
        .await
}

/// Drops a request nobody waits for any more, so the next miss of the tile asks again.
pub async fn drop_expired<C>(conn: &mut C, request: &TileRequest) -> Result<(), redis::RedisError>
where
    C: ConnectionLike + Send,
{
    redis::cmd("DEL").arg(pending_key(&request.id())).query_async::<()>(conn).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_read_back_as_the_route_needs_them() {
        let cases = [
            (TileAnswer::Done { cached: true }, Ok(true)),
            (TileAnswer::Done { cached: false }, Ok(false)),
            (
                TileAnswer::Adapter {
                    class: "SourceUnavailable".into(),
                    message: "imagery sat: HTTP 502".into(),
                },
                Err(TileRequestError::Adapter(AdapterError::source_unavailable("imagery sat: HTTP 502"))),
            ),
            (TileAnswer::Failed { kind: "OSError".into() }, Err(TileRequestError::Other("OSError".into()))),
        ];
        for (answer, want) in cases {
            let raw = serde_json::to_string(&answer).unwrap_or_default();
            assert_eq!(read_answer(&raw), want, "{raw}");
        }
        assert_eq!(read_answer("nope"), Err(TileRequestError::Other("DeserializationError".into())));
    }

    #[test]
    fn map_errors_become_answers() {
        let err: Result<Option<Tile>, MapError> = Err(AdapterError::rate_limited("slow down", None).into());
        assert_eq!(
            TileAnswer::from_result(&err),
            TileAnswer::Adapter { class: "RateLimited".into(), message: "slow down".into() }
        );
        let err: Result<Option<Tile>, MapError> = Err(MapError::Value("bad".into()));
        assert_eq!(TileAnswer::from_result(&err), TileAnswer::Failed { kind: "ValueError".into() });
        assert_eq!(TileAnswer::from_result(&Ok(None)), TileAnswer::Done { cached: false });
    }

    #[test]
    fn ids_are_arqs_job_ids() {
        let r = TileRequest { source: "sat".into(), z: 5, x: 7, y: 9, expires_at_ms: 10 };
        assert_eq!(r.id(), "tile:sat:5:7:9");
        assert!(!r.expired(10));
        assert!(r.expired(11));
    }
}
