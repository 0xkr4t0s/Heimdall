//! The default worker's minute tick (CORE-008): it settles the checks that ended, then starts the
//! ones that are due.
//!
//! A check is a job like any other, so the runner gives it the source's shared rate limit and
//! concurrency slot, the egress route, retries and evidence. The engine only decides when to start
//! one, and holds back so that monitors never crowd out the operator: one check at a time per source,
//! and [`slots`] at a time per queue. What isn't started stays due, the longest waiting first. New
//! photos and videos of a followed channel go to the `new_video` recipe the same way, one at a time.

use std::collections::{HashMap, HashSet};

use heimdall_adapter_sdk::Registry;
use heimdall_core::config::AlertSeverity;
use heimdall_jobs::models::{self, AdapterRun};
use heimdall_jobs::queue::Enqueuer;
use heimdall_jobs::service::{StagedJob, launch_job, stage_job};
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;

use crate::alerts::{self, AlertKind, NewAlert, raise};
use crate::diff::{Change, ChangeKind, Known, diff, distinct, in_words};
use crate::looks;
use crate::media::{self, Media, MediaRecipe, media_key};
use crate::schedule::{ALERT_AFTER, backoff, next_due, pauses};
use crate::store::{check_request, record, state_key};
use crate::watch::{Found, LATE, Watch, watch_of};
use crate::{Error, Result};

/// Held while a check is started, so that two workers never start one too many ("HEMO").
const LOCK_KEY: i64 = 0x4845_4D4F;
/// The most changes an alert names; its counts cover all of them.
const MAX_CHANGES: usize = 50;
/// How many photos and videos a tick tries when the first can't be started.
const MEDIA_TRIES: usize = 5;
/// The most characters of a failure that are kept.
const MAX_ERROR: usize = 500;

/// How many checks may be in flight in a queue. The browser worker does one run at a time.
fn slots(queue: &str) -> usize {
    if queue == "browser" { 1 } else { 2 }
}

/// What a tick did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tick {
    pub settled: usize,
    pub started: usize,
    /// Paused because the check couldn't be started.
    pub refused: usize,
    /// Recipes started on new photos and videos.
    pub media: usize,
}

/// What the engine works with.
pub struct Engine<'a> {
    pub db: &'a Database,
    pub redis: &'a ConnectionManager,
    pub registry: &'a Registry,
    pub enqueuer: &'a dyn Enqueuer,
    /// What new photos and videos go through; without it they wait.
    pub media: Option<&'a dyn MediaRecipe>,
}

/// A monitor's row, as far as a check needs it.
struct Row {
    id: String,
    case_id: String,
    name: String,
    adapter: String,
    severity: String,
    media: String,
    active: bool,
    every_s: i32,
    next_run_at: OffsetDateTime,
    last_ok_at: Option<OffsetDateTime>,
    failures: i32,
}

enum Start {
    Started(Box<StagedJob>),
    Refused,
}

impl Engine<'_> {
    /// Settles and starts what there is. One monitor that fails doesn't stop the others.
    pub async fn tick(&self, now: OffsetDateTime) -> Result<Tick> {
        let mut tick = Tick::default();
        let ended = sqlx::query_scalar!(
            "SELECT m.id FROM monitors.monitor m JOIN jobs.job j ON j.id = m.job_id \
             WHERE j.status IN ('succeeded', 'partial', 'failed', 'cancelled') ORDER BY j.finished_at, m.id"
        )
        .fetch_all(self.db.pool())
        .await?;
        for id in ended {
            match self.settle(&id, now).await {
                Ok(done) => tick.settled += usize::from(done),
                Err(error) => {
                    tracing::error!(module = "monitors", monitor_id = %id, %error, "monitor.settle_failed");
                }
            }
        }
        let mut skip = HashSet::new();
        while let Some(id) = self.next(now, &skip).await? {
            match self.start(&id, now).await {
                Ok(Some(Start::Started(staged))) => {
                    tick.started += 1;
                    self.launch(&staged).await;
                }
                Ok(Some(Start::Refused)) => tick.refused += 1,
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(module = "monitors", monitor_id = %id, %error, "monitor.start_failed");
                }
            }
            // Once per tick, whatever came of it.
            skip.insert(id);
        }
        // One that can't be started makes room for the next.
        for _ in 0..MEDIA_TRIES {
            match self.start_media(now).await {
                Ok(Some(Start::Started(staged))) => {
                    tick.media += 1;
                    self.launch(&staged).await;
                    break;
                }
                Ok(Some(Start::Refused)) => {}
                Ok(None) => break,
                Err(error) => {
                    tracing::error!(module = "monitors", %error, "monitor.media_failed");
                    break;
                }
            }
        }
        Ok(tick)
    }

    /// The monitor that has been due longest among those whose source and queue have room.
    async fn next(&self, now: OffsetDateTime, skip: &HashSet<String>) -> Result<Option<String>> {
        let busy = self.busy(&mut *self.db.acquire().await?).await?;
        let due = sqlx::query!(
            r#"SELECT m.id, m.adapter FROM monitors.monitor m JOIN core."case" c ON c.id = m.case_id
               WHERE m.active AND m.job_id IS NULL AND m.next_run_at <= $1 AND c.status = 'open'
               ORDER BY m.next_run_at, m.id"#,
            now
        )
        .fetch_all(self.db.pool())
        .await?;
        Ok(due.into_iter().find(|m| !skip.contains(&m.id) && self.has_room(&busy, &m.adapter)).map(|m| m.id))
    }

    /// The adapters of the checks in flight.
    async fn busy(&self, conn: &mut PgConnection) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar!("SELECT adapter FROM monitors.monitor WHERE job_id IS NOT NULL")
            .fetch_all(conn)
            .await?)
    }

    fn has_room(&self, busy: &[String], adapter: &str) -> bool {
        let of = |name: &str| self.registry.get(name).map(|r| r.adapter.meta());
        // An adapter that is gone starts nothing: its monitor is paused.
        let Some(meta) = of(adapter) else { return true };
        let running = busy.iter().filter_map(|name| of(name));
        let same_source = running.clone().any(|m| m.source_key == meta.source_key);
        let same_queue = running.filter(|m| m.queue_name() == meta.queue_name()).count();
        !same_source && same_queue < slots(meta.queue_name())
    }

    /// Stages the monitor's check; `None` when it is no longer due or has no room any more.
    async fn start(&self, id: &str, now: OffsetDateTime) -> Result<Option<Start>> {
        let mut tx = self.db.begin().await?;
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *tx).await?;
        let row = sqlx::query!(
            r#"SELECT m.input FROM monitors.monitor m JOIN core."case" c ON c.id = m.case_id
               WHERE m.id = $1 AND m.active AND m.job_id IS NULL AND m.next_run_at <= $2 AND c.status = 'open'
               FOR UPDATE OF m FOR SHARE OF c"#,
            id,
            now
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { return Ok(None) };
        let m = lock(&mut tx, id).await?;
        if !self.has_room(&self.busy(&mut tx).await?, &m.adapter) {
            return Ok(None);
        }
        let input = match row.input {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        // In a savepoint, so that a refused job leaves nothing behind.
        let mut inner = tx.begin().await?;
        let staged =
            match stage_job(&mut inner, self.registry, &check_request(&m.case_id, &m.adapter, input)).await {
                Ok(staged) => {
                    inner.commit().await?;
                    staged
                }
                Err(Error::Refused { detail, errors, .. }) => {
                    inner.rollback().await?;
                    let why = errors.first().map_or(detail.clone(), |e| format!("{detail}: {}", e.msg));
                    pause(&mut tx, &m, None, "InvalidInput", &why).await?;
                    tx.commit().await?;
                    return Ok(Some(Start::Refused));
                }
                Err(error) => return Err(error),
            };
        sqlx::query!(
            "UPDATE monitors.monitor SET job_id = $2, last_run_at = $3, next_run_at = $4, updated_at = now() \
             WHERE id = $1",
            m.id,
            staged.job.id,
            now,
            next_due(m.next_run_at, m.every_s, now)
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Start::Started(Box::new(staged))))
    }

    /// Stages the recipe on the photo or video that has waited longest; `None` when none waits or one
    /// is under way. A monitor the operator paused holds its own back, as an archived case does.
    async fn start_media(&self, now: OffsetDateTime) -> Result<Option<Start>> {
        let Some(recipe) = self.media else { return Ok(None) };
        let mut tx = self.db.begin().await?;
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *tx).await?;
        let next = sqlx::query!(
            r#"SELECT q.id, q.monitor_id
               FROM monitors.media q JOIN monitors.monitor m ON m.id = q.monitor_id
                 JOIN core."case" c ON c.id = m.case_id
               WHERE q.started_at IS NULL AND q.error IS NULL AND m.media <> 'keep' AND c.status = 'open'
                 AND (m.active OR m.paused_by = 'system')
                 AND NOT EXISTS (SELECT 1 FROM monitors.media r JOIN jobs.job j ON j.id = r.job_id
                                 WHERE j.status IN ('queued', 'running'))
               ORDER BY q.found_at, q.id LIMIT 1"#
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(next) = next else { return Ok(None) };
        // The monitor first, as a change to it does, so that the two never wait for each other. What the
        // change dropped is then gone.
        let Some(m) = lock_opt(&mut tx, &next.monitor_id).await? else { return Ok(None) };
        let waiting = sqlx::query!(
            r#"SELECT q.title, q.input
               FROM monitors.media q JOIN monitors.monitor m ON m.id = q.monitor_id
                 JOIN core."case" c ON c.id = m.case_id
               WHERE q.id = $1 AND q.started_at IS NULL AND q.error IS NULL AND c.status = 'open'
               FOR UPDATE OF q FOR SHARE OF c"#,
            next.id
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(waiting) = waiting else { return Ok(None) };
        let input = match waiting.input {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let mut inner = tx.begin().await?;
        match recipe.stage(&mut inner, &m.case_id, input, m.media == Media::Geolocate.as_str()).await {
            Ok(staged) => {
                inner.commit().await?;
                sqlx::query!(
                    "UPDATE monitors.media SET job_id = $2, started_at = $3 WHERE id = $1",
                    next.id,
                    staged.job.id,
                    now
                )
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                Ok(Some(Start::Started(Box::new(staged))))
            }
            Err(Error::Refused { detail, errors, .. }) => {
                inner.rollback().await?;
                let why = errors.first().map_or(detail.clone(), |e| format!("{detail}: {}", e.msg));
                let why = cut(&why);
                sqlx::query!("UPDATE monitors.media SET error = $2 WHERE id = $1", next.id, why)
                    .execute(&mut *tx)
                    .await?;
                raise(
                    &mut tx,
                    NewAlert {
                        kind: AlertKind::Monitor,
                        severity: AlertSeverity::Warning.max(severity(&m.severity)),
                        title: format!("{}: a photo or video couldn't be searched", m.name),
                        payload: json!({
                            "monitor": m.name,
                            "adapter": m.adapter,
                            "job_id": null,
                            "error_class": "InvalidInput",
                            "error": format!("{}: {why}", waiting.title),
                        }),
                        monitor_id: Some(&m.id),
                        case_id: Some(&m.case_id),
                        dedupe_key: Some(&media_key(&m.id)),
                    },
                )
                .await?;
                tx.commit().await?;
                Ok(Some(Start::Refused))
            }
            Err(error) => Err(error),
        }
    }

    /// Hands a committed check to the workers. Announcing it on Redis may fail; the run is still made
    /// claimable, so the monitor doesn't wait for a job nobody runs.
    pub async fn launch(&self, staged: &StagedJob) {
        launch(self.redis, self.enqueuer, staged).await;
    }

    /// Reads what an ended check found and raises its alert. False when another worker did.
    async fn settle(&self, id: &str, now: OffsetDateTime) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        let job_id = sqlx::query_scalar!(
            "SELECT job_id FROM monitors.monitor WHERE id = $1 FOR UPDATE SKIP LOCKED",
            id
        )
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        let Some(job_id) = job_id else { return Ok(false) };
        let m = lock(&mut tx, id).await?;
        let run = models::runs_of(&mut tx, &job_id).await?.into_iter().next();
        sqlx::query!(
            "UPDATE monitors.monitor SET job_id = NULL, last_job_id = $2, updated_at = now() WHERE id = $1",
            id,
            job_id
        )
        .execute(&mut *tx)
        .await?;
        match run {
            Some(run) if run.status == "succeeded" => match watch_of(&m.adapter) {
                Some(watch) => succeeded(&mut tx, &m, watch, &run, now).await?,
                None => {
                    pause(&mut tx, &m, Some(&job_id), "InvalidInput", "this tool can no longer be watched")
                        .await?;
                }
            },
            Some(run) if run.status == "failed" => failed(&mut tx, &m, &run, now).await?,
            // Cancelled by the operator: no answer, and no failure either.
            _ => {}
        }
        tx.commit().await?;
        Ok(true)
    }
}

/// [`Engine::launch`], also for what a rule started.
pub(crate) async fn launch(redis: &ConnectionManager, enqueuer: &dyn Enqueuer, staged: &StagedJob) {
    let Err(error) = launch_job(redis, enqueuer, staged).await else { return };
    tracing::warn!(module = "monitors", job_id = %staged.job.id, %error, "monitor.announce_failed");
    for run in &staged.runs {
        if let Err(error) = enqueuer.enqueue(&run.id, &run.queue, 1, 0.0).await {
            tracing::error!(module = "monitors", run_id = %run.id, %error, "monitor.enqueue_failed");
        }
    }
}

async fn lock(conn: &mut PgConnection, id: &str) -> Result<Row, sqlx::Error> {
    lock_opt(conn, id).await?.ok_or(sqlx::Error::RowNotFound)
}

/// `None` when the monitor has been deleted.
async fn lock_opt(conn: &mut PgConnection, id: &str) -> Result<Option<Row>, sqlx::Error> {
    sqlx::query_as!(
        Row,
        "SELECT id, case_id, name, adapter, severity, media, active, every_s, next_run_at, last_ok_at, failures \
         FROM monitors.monitor WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(conn)
    .await
}

pub(crate) fn severity(name: &str) -> AlertSeverity {
    match name {
        "critical" => AlertSeverity::Critical,
        "warning" => AlertSeverity::Warning,
        _ => AlertSeverity::Info,
    }
}

/// Compares the check with what the monitor knows, and remembers what it found. The first check that
/// succeeds only records: what was there before anyone looked is no news.
async fn succeeded(
    conn: &mut PgConnection,
    m: &Row,
    watch: &Watch,
    run: &AdapterRun,
    now: OffsetDateTime,
) -> Result<()> {
    let payloads = sqlx::query_scalar!(
        "SELECT payload FROM jobs.run_result WHERE run_id = $1 AND kind = $2 ORDER BY id",
        run.id,
        watch.result
    )
    .fetch_all(&mut *conn)
    .await?;
    let found = distinct(payloads.iter().filter_map(|p| watch.read(p)).collect());
    let known: HashMap<String, Known> = sqlx::query!(
        "SELECT key, title, url, watched, gone_at FROM monitors.item WHERE monitor_id = $1",
        m.id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| {
        let watched = match r.watched {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        (r.key, Known { title: r.title, url: r.url, watched, gone: r.gone_at.is_some() })
    })
    .collect();
    let news = diff(watch, &known, &found, m.last_ok_at.map(|at| at - LATE));
    if m.last_ok_at.is_some() && m.media != Media::Keep.as_str() {
        let new: Vec<&Found> =
            found.iter().filter(|f| known.get(&f.key).is_none_or(|before| before.gone)).collect();
        media::queue(conn, &m.id, &m.case_id, &new, now).await?;
    }
    remember(conn, &m.id, &found, &news.gone, now).await?;
    sqlx::query!(
        "UPDATE monitors.monitor SET last_ok_at = $2, failures = 0, error_class = NULL, last_error = NULL \
         WHERE id = $1",
        m.id,
        now
    )
    .execute(&mut *conn)
    .await?;
    if m.active {
        // It works again, so an alert that it was failing is over.
        alerts::clear(conn, &state_key(&m.id)).await?;
    }
    if m.last_ok_at.is_some() && !news.changes.is_empty() {
        let alert = raise(
            &mut *conn,
            NewAlert {
                kind: AlertKind::Changes,
                severity: severity(&m.severity),
                title: format!("{}: {}", m.name, in_words(watch, &news.changes)),
                payload: payload(m, &run.job_id, &news.changes),
                monitor_id: Some(&m.id),
                case_id: Some(&m.case_id),
                dedupe_key: None,
            },
        )
        .await?;
        looks::hold(conn, &m.id, alert).await?;
    }
    Ok(())
}

fn payload(m: &Row, job_id: &str, changes: &[Change]) -> Value {
    let count = |kind| changes.iter().filter(|c| c.change == kind).count();
    let mut payload = json!({
        "monitor": m.name,
        "adapter": m.adapter,
        "job_id": job_id,
        "counts": {
            "new": count(ChangeKind::New),
            "changed": count(ChangeKind::Changed),
            "gone": count(ChangeKind::Gone),
        },
        "changes": &changes[..changes.len().min(MAX_CHANGES)],
    });
    // Of all of them, as the counts are.
    let photos: usize = changes.iter().map(|c| c.photos.len()).sum();
    if photos > 0 {
        payload["photos"] = json!(photos);
    }
    payload
}

async fn remember(
    conn: &mut PgConnection,
    monitor_id: &str,
    found: &[Found],
    gone: &[String],
    now: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    let keys: Vec<String> = found.iter().map(|f| f.key.clone()).collect();
    let titles: Vec<String> = found.iter().map(|f| f.title.clone()).collect();
    let urls: Vec<Option<String>> = found.iter().map(|f| f.url.clone()).collect();
    let watched: Vec<Value> = found.iter().map(|f| Value::Object(f.watched.clone())).collect();
    sqlx::query!(
        "INSERT INTO monitors.item (monitor_id, key, title, url, watched, first_seen, last_seen) \
         SELECT $1, f.key, f.title, f.url, f.watched, $6, $6 \
         FROM unnest($2::text[], $3::text[], $4::text[], $5::jsonb[]) AS f(key, title, url, watched) \
         ON CONFLICT (monitor_id, key) DO UPDATE SET title = EXCLUDED.title, url = EXCLUDED.url, \
           watched = EXCLUDED.watched, last_seen = EXCLUDED.last_seen, gone_at = NULL",
        monitor_id,
        &keys,
        &titles,
        &urls as &[Option<String>],
        &watched,
        now
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE monitors.item SET gone_at = $3 WHERE monitor_id = $1 AND key = ANY($2::text[])",
        monitor_id,
        gone,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A failed check: pause where trying again can't help, else wait longer each time.
async fn failed(conn: &mut PgConnection, m: &Row, run: &AdapterRun, now: OffsetDateTime) -> Result<()> {
    let class = run.error_class.as_deref().unwrap_or("InternalError");
    let error = run.error_message.as_deref().unwrap_or_default();
    if pauses(class) {
        return pause(conn, m, Some(&run.job_id), class, error).await;
    }
    let failures = m.failures + 1;
    let next =
        if failures > 1 { m.next_run_at.max(now + backoff(m.every_s, failures)) } else { m.next_run_at };
    sqlx::query!(
        "UPDATE monitors.monitor SET failures = $2, next_run_at = $3, error_class = $4, last_error = $5 WHERE id = $1",
        m.id,
        failures,
        next,
        class,
        cut(error)
    )
    .execute(&mut *conn)
    .await?;
    if failures == ALERT_AFTER && m.active {
        let title = format!("{}: the last {failures} checks failed", m.name);
        raise_state(conn, m, Some(&run.job_id), title, class, error).await?;
    }
    Ok(())
}

/// Stops a monitor until the operator resumes it, and says so. One the operator has paused stays
/// theirs and raises nothing.
async fn pause(
    conn: &mut PgConnection,
    m: &Row,
    job_id: Option<&str>,
    class: &str,
    error: &str,
) -> Result<()> {
    sqlx::query!(
        "UPDATE monitors.monitor SET active = false, paused_by = coalesce(paused_by, 'system'), \
           failures = failures + 1, error_class = $2, last_error = $3, updated_at = now() WHERE id = $1",
        m.id,
        class,
        cut(error)
    )
    .execute(&mut *conn)
    .await?;
    if !m.active {
        return Ok(());
    }
    raise_state(conn, m, job_id, format!("{}: paused, its check can't go on", m.name), class, error).await?;
    record(conn, "system", "monitor.pause", &m.case_id, &m.id, json!({"error_class": class})).await
}

async fn raise_state(
    conn: &mut PgConnection,
    m: &Row,
    job_id: Option<&str>,
    title: String,
    class: &str,
    error: &str,
) -> Result<(), sqlx::Error> {
    raise(
        conn,
        NewAlert {
            kind: AlertKind::Monitor,
            severity: AlertSeverity::Warning.max(severity(&m.severity)),
            title,
            payload: json!({
                "monitor": m.name,
                "adapter": m.adapter,
                "job_id": job_id,
                "error_class": class,
                "error": cut(error),
            }),
            monitor_id: Some(&m.id),
            case_id: Some(&m.case_id),
            dedupe_key: Some(&state_key(&m.id)),
        },
    )
    .await?;
    Ok(())
}

fn cut(text: &str) -> String {
    text.chars().take(MAX_ERROR).collect()
}
