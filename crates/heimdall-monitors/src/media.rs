//! What happens to the photos and videos of new posts (CORE-015, ADR-0042). A check that finds a new
//! post puts its media in `monitors.media`; the engine starts the `new_video` recipe on them, the
//! longest waiting first and one at a time, so that a busy channel never crowds out the operator.
//!
//! This crate doesn't know the recipes, which are its neighbours: the worker hands the engine a
//! [`MediaRecipe`].

use async_trait::async_trait;
use heimdall_jobs::models::new_id;
use heimdall_jobs::service::StagedJob;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::Result;
use crate::watch::Found;

/// What a monitor does with new photos and videos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Media {
    /// They are evidence, and that is all. What a monitor does unless the operator chose otherwise.
    Keep,
    /// Reverse search on every engine.
    Search,
    /// Reverse search, and a geolocation opened on each.
    Geolocate,
}

impl Media {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Search => "search",
            Self::Geolocate => "geolocate",
        }
    }
}

/// Starts the recipe for one photo or video.
#[async_trait]
pub trait MediaRecipe: Send + Sync {
    /// Writes the job in the caller's transaction, which is rolled back on a refusal. `input` is what
    /// the recipe starts from: `evidence_sha256` or `url`.
    async fn stage(
        &self,
        conn: &mut PgConnection,
        case_id: &str,
        input: Map<String, Value>,
        geolocate: bool,
    ) -> Result<StagedJob>;
}

/// The key of the one alert that a monitor's media couldn't be started on.
pub fn media_key(monitor_id: &str) -> String {
    format!("monitor:{monitor_id}:media")
}

/// Puts the media of new results in the queue, the oldest result first (a source gives the newest
/// first). What any monitor of the case has queued before is left out: a repost is no news.
pub(crate) async fn queue(
    conn: &mut PgConnection,
    monitor_id: &str,
    case_id: &str,
    new: &[&Found],
    now: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    let mut media: Vec<(&Found, &Value)> = Vec::new();
    for found in new.iter().rev() {
        media.extend(found.media.iter().map(|input| (*found, input)));
    }
    let mut at = now;
    for (found, input) in media {
        sqlx::query!(
            "INSERT INTO monitors.media (id, monitor_id, title, url, input, found_at) \
             SELECT $1, $2, $3, $4, $5, $6 WHERE NOT EXISTS \
               (SELECT 1 FROM monitors.media q JOIN monitors.monitor m ON m.id = q.monitor_id \
                WHERE m.case_id = $7 AND q.input = $5) \
             ON CONFLICT (monitor_id, input) DO NOTHING",
            new_id(),
            monitor_id,
            found.title,
            found.url,
            input,
            at,
            case_id
        )
        .execute(&mut *conn)
        .await?;
        // They wait in this order.
        at += Duration::microseconds(1);
    }
    Ok(())
}

/// What couldn't be started waits again: the operator changed something.
pub(crate) async fn retry(conn: &mut PgConnection, monitor_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE monitors.media SET error = NULL WHERE monitor_id = $1 AND started_at IS NULL",
        monitor_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Nothing waits any more. The files stay in the case.
pub(crate) async fn drop_waiting(conn: &mut PgConnection, monitor_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM monitors.media WHERE monitor_id = $1 AND started_at IS NULL", monitor_id)
        .execute(conn)
        .await?;
    Ok(())
}
