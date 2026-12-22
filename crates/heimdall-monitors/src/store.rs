//! The monitors: create, list, change and delete. The caller holds the transaction.

use heimdall_adapter_sdk::Registry;
use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_http::problem::{FieldError, LocPart};
use heimdall_jobs::models::new_id;
use heimdall_jobs::service::{JobRequest, StagedJob, stage_job};
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::media::{self, Media, media_key};
use crate::schedule::next_due;
use crate::watch::{WATCHES, watch_of};
use crate::{Error, Result};
use crate::{alerts, rules};

/// `jobs.job.recipe` of every check.
pub const RECIPE: &str = "monitor";

/// A monitor as the API gives it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Monitor {
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub name: String,
    pub adapter: String,
    pub input: Value,
    pub every_s: i32,
    pub severity: String,
    /// `keep`, `search` or `geolocate`: what happens to new photos and videos.
    pub media: String,
    /// Photos and videos the recipe hasn't started on yet.
    pub media_waiting: i64,
    pub active: bool,
    /// `operator` or `system`; `None` while active.
    pub paused_by: Option<String>,
    #[serde(serialize_with = "time")]
    pub next_run_at: OffsetDateTime,
    /// The check in flight.
    pub job_id: Option<String>,
    pub last_job_id: Option<String>,
    #[serde(serialize_with = "opt_time")]
    pub last_run_at: Option<OffsetDateTime>,
    #[serde(serialize_with = "opt_time")]
    pub last_ok_at: Option<OffsetDateTime>,
    /// Checks that failed since the last one that succeeded.
    pub failures: i32,
    pub error_class: Option<String>,
    pub last_error: Option<String>,
    /// What it knows of now: results found and not gone.
    pub items: i64,
    pub unseen_alerts: i64,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
}

/// A monitor to create.
#[derive(Debug, Clone)]
pub struct NewMonitor {
    pub case_id: String,
    pub name: String,
    pub adapter: String,
    pub input: Map<String, Value>,
    pub every_s: i32,
    pub severity: AlertSeverity,
    /// `None` keeps them: they go to the search engines only when the operator chose that.
    pub media: Option<Media>,
}

/// What can be changed later. The adapter and its input can't: what it knows belongs to them.
#[derive(Debug, Clone, Default)]
pub struct MonitorPatch {
    pub name: Option<String>,
    pub every_s: Option<i32>,
    pub severity: Option<AlertSeverity>,
    pub media: Option<Media>,
    pub active: Option<bool>,
}

/// The key of the one alert about a monitor's own state (paused or failing).
pub fn state_key(monitor_id: &str) -> String {
    format!("monitor:{monitor_id}:state")
}

/// The request of a check: an ordinary job of one run, with the adapter's switches for a monitor.
pub(crate) fn check_request(case_id: &str, adapter: &str, mut input: Map<String, Value>) -> JobRequest {
    for switch in watch_of(adapter).map_or(&[][..], |w| w.switches) {
        input.insert((*switch).to_owned(), Value::Bool(true));
    }
    JobRequest {
        case_id: case_id.to_owned(),
        adapters: vec![adapter.to_owned()],
        input,
        recipe: Some(RECIPE.to_owned()),
        actor: Some("system".to_owned()),
        ..JobRequest::default()
    }
}

/// Creates a monitor and stages its first check, which refuses what a job would refuse: an adapter
/// that is off, a wrong input, a noisy one the case doesn't allow. The caller launches the job after
/// the commit.
pub async fn create(
    conn: &mut PgConnection,
    registry: &Registry,
    new: NewMonitor,
    now: OffsetDateTime,
) -> Result<(String, StagedJob)> {
    if watch_of(&new.adapter).is_none() {
        let can: Vec<&str> = WATCHES.iter().map(|w| w.adapter).collect();
        return Err(Error::with_errors(
            422,
            "this tool can't be watched",
            vec![FieldError {
                loc: vec![LocPart::from("body"), LocPart::from("adapter")],
                msg: format!("choose one of {}", can.join(", ")),
            }],
        ));
    }
    let media = new.media.unwrap_or(Media::Keep);
    check_media(&new.adapter, media)?;
    let request = check_request(&new.case_id, &new.adapter, new.input.clone());
    let staged = stage_job(&mut *conn, registry, &request).await?;
    let id = new_id();
    sqlx::query!(
        "INSERT INTO monitors.monitor (id, case_id, name, adapter, input, every_s, severity, media, next_run_at, \
                                       job_id, last_run_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        id,
        new.case_id,
        new.name,
        new.adapter,
        Value::Object(new.input),
        new.every_s,
        new.severity.as_str(),
        media.as_str(),
        next_due(now, new.every_s, now),
        staged.job.id,
        now
    )
    .execute(&mut *conn)
    .await?;
    let details = json!({"adapter": new.adapter, "every_s": new.every_s, "severity": new.severity.as_str(),
                         "media": media.as_str()});
    record(conn, "operator", "monitor.create", &new.case_id, &id, details).await?;
    Ok((id, staged))
}

/// Only a watch that finds photos and videos can do something with them.
fn check_media(adapter: &str, media: Media) -> Result<()> {
    if media == Media::Keep || watch_of(adapter).is_some_and(|w| w.media.is_some()) {
        return Ok(());
    }
    Err(Error::with_errors(
        422,
        "this tool finds no photos or videos",
        vec![FieldError {
            loc: vec![LocPart::from("body"), LocPart::from("media")],
            msg: "only keep is possible for this tool".to_owned(),
        }],
    ))
}

/// The monitors of one case or of every case, by name.
pub async fn list(conn: &mut PgConnection, case_id: Option<&str>) -> Result<Vec<Monitor>> {
    read(conn, case_id, None).await
}

pub async fn get(conn: &mut PgConnection, id: &str) -> Result<Monitor> {
    read(conn, None, Some(id)).await?.pop().ok_or_else(not_found)
}

async fn read(conn: &mut PgConnection, case_id: Option<&str>, id: Option<&str>) -> Result<Vec<Monitor>> {
    Ok(sqlx::query_as!(
        Monitor,
        r#"SELECT m.id, m.case_id, c.title AS case_title, m.name, m.adapter, m.input, m.every_s, m.severity, m.media, m.active,
                  m.paused_by, m.next_run_at, m.job_id, m.last_job_id, m.last_run_at, m.last_ok_at, m.failures,
                  m.error_class, m.last_error, m.created_at,
                  (SELECT count(*) FROM monitors.item i WHERE i.monitor_id = m.id AND i.gone_at IS NULL) AS "items!",
                  (SELECT count(*) FROM monitors.alert a WHERE a.monitor_id = m.id AND a.seen_at IS NULL)
                    AS "unseen_alerts!",
                  (SELECT count(*) FROM monitors.media q
                    WHERE q.monitor_id = m.id AND q.started_at IS NULL AND q.error IS NULL) AS "media_waiting!"
           FROM monitors.monitor m JOIN core."case" c ON c.id = m.case_id
           WHERE ($1::varchar IS NULL OR m.case_id = $1) AND ($2::varchar IS NULL OR m.id = $2)
           ORDER BY lower(m.name), m.id"#,
        case_id,
        id
    )
    .fetch_all(conn)
    .await?)
}

/// Changes a monitor. Resuming one forgets its failures and makes it due at once.
pub async fn update(
    conn: &mut PgConnection,
    id: &str,
    patch: &MonitorPatch,
    now: OffsetDateTime,
) -> Result<()> {
    let old = sqlx::query!(
        "SELECT case_id, name, adapter, every_s, severity, media, active, next_run_at, last_run_at, failures \
         FROM monitors.monitor WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    if let Some(media) = patch.media {
        check_media(&old.adapter, media)?;
    }
    let every_s = patch.every_s.unwrap_or(old.every_s);
    let active = patch.active.unwrap_or(old.active);
    let resumed = active && !old.active;
    let next_run_at = if resumed {
        now
    } else if every_s != old.every_s && old.failures == 0 {
        // From the last check on, so that a shorter time takes effect now.
        old.last_run_at.map_or(now, |last| (last + Duration::seconds(every_s.into())).max(now))
    } else {
        old.next_run_at
    };
    sqlx::query!(
        "UPDATE monitors.monitor SET name = $2, every_s = $3, severity = $4, active = $5, next_run_at = $6, \
           paused_by = CASE WHEN $5 THEN NULL ELSE coalesce(paused_by, 'operator') END, \
           failures = CASE WHEN $7 THEN 0 ELSE failures END, \
           error_class = CASE WHEN $7 THEN NULL ELSE error_class END, \
           last_error = CASE WHEN $7 THEN NULL ELSE last_error END, media = $8, updated_at = now() WHERE id = $1",
        id,
        patch.name.as_deref().unwrap_or(&old.name),
        every_s,
        patch.severity.map_or(old.severity.as_str(), |s| s.as_str()),
        active,
        next_run_at,
        resumed,
        patch.media.map_or(old.media.as_str(), |m| m.as_str())
    )
    .execute(&mut *conn)
    .await?;
    if patch.media == Some(Media::Keep) {
        media::drop_waiting(conn, id).await?;
    } else if resumed || patch.media.is_some_and(|m| m.as_str() != old.media) {
        media::retry(conn, id).await?;
    }
    if resumed || patch.media.is_some() {
        alerts::clear(conn, &media_key(id)).await?;
    }
    if resumed {
        alerts::clear(conn, &state_key(id)).await?;
    }
    let details = json!({
        "name": patch.name.is_some(),
        "every_s": patch.every_s,
        "severity": patch.severity.map(AlertSeverity::as_str),
        "media": patch.media.map(Media::as_str),
        "active": patch.active,
    });
    record(conn, "operator", "monitor.update", &old.case_id, id, details).await
}

/// Makes a monitor due now. The next one follows its own time after this one.
pub async fn check_now(conn: &mut PgConnection, id: &str, now: OffsetDateTime) -> Result<()> {
    let row = sqlx::query!(
        r#"SELECT m.active, m.job_id, c.status FROM monitors.monitor m JOIN core."case" c ON c.id = m.case_id
           WHERE m.id = $1 FOR UPDATE OF m"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    if row.status != "open" {
        return Err(Error::refused(409, "case is archived; reopen it to run checks"));
    }
    if !row.active {
        return Err(Error::refused(409, "monitor is paused; resume it to check"));
    }
    if row.job_id.is_some() {
        return Err(Error::refused(409, "a check is already running"));
    }
    sqlx::query!("UPDATE monitors.monitor SET next_run_at = $2, updated_at = now() WHERE id = $1", id, now)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes a monitor, what it knows and the rules that listen to it alone. Its alerts and the jobs of its
/// checks stay.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    // The monitor first, as a check does: what follows writes to the audit log.
    sqlx::query_scalar!("SELECT id FROM monitors.monitor WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    rules::store::delete_of_monitor(&mut *conn, id).await?;
    let case_id = sqlx::query_scalar!("DELETE FROM monitors.monitor WHERE id = $1 RETURNING case_id", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    alerts::clear(conn, &state_key(id)).await?;
    alerts::clear(conn, &media_key(id)).await?;
    record(conn, "operator", "monitor.delete", &case_id, id, json!({})).await
}

fn not_found() -> Error {
    Error::refused(404, "monitor not found")
}

/// An audit entry about a monitor. Last in a transaction: it takes the audit log's lock.
pub(crate) async fn record(
    conn: &mut PgConnection,
    actor: &str,
    action: &str,
    case_id: &str,
    id: &str,
    details: Value,
) -> Result<()> {
    let details = details.as_object().cloned().unwrap_or_default();
    audit::append(conn, Entry::new(actor, action).case(case_id).subject("monitor", id).details(details))
        .await?;
    Ok(())
}
