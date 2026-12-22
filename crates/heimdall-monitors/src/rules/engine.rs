//! The default worker's look at new alerts: what each rule does with each, once (CORE-016).
//!
//! Every pair of rule and alert ends as one row of `rule_start`, whatever comes of it, written in the
//! transaction that starts the work and holds the rule's row lock. So two workers never start twice, a
//! crash starts either all of it or nothing, and the limits are read with every earlier start in them.

use std::collections::{BTreeMap, HashSet};

use heimdall_core::config::AlertSeverity;
use heimdall_jobs::models::new_id;
use heimdall_jobs::queue::Enqueuer;
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::types::Json;
use sqlx::{Connection, PgConnection};
use time::{Duration, OffsetDateTime};

use super::store::{Today, record, state_key, today};
use super::values::{Taken, take};
use super::{Action, Begun, Starter, Work, usd};
use crate::alerts::{self, AlertKind, NewAlert, raise};
use crate::engine::launch;
use crate::looks::{self, LOOKERS};
use crate::{Error, Result};

/// An alert older than this starts nothing: after a longer stop its news is no longer new.
const MAX_AGE: Duration = Duration::hours(24);
/// Pairs one tick works through; the rest wait for the next.
const MAX_PAIRS: i64 = 200;
/// The most characters of a refusal that are kept.
const MAX_REASON: usize = 500;

/// What a tick did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tick {
    pub started: usize,
    /// Alerts that had nothing for the rule.
    pub skipped: usize,
    /// Over a daily limit, or refused.
    pub held: usize,
}

/// What the rules work with.
pub struct Rules<'a> {
    pub db: &'a Database,
    pub redis: &'a ConnectionManager,
    pub enqueuer: &'a dyn Enqueuer,
    pub starter: &'a dyn Starter,
}

/// A rule's row, locked.
struct Row {
    id: String,
    case_id: String,
    name: String,
    recipe: Option<String>,
    changes: Vec<String>,
    input: Value,
    take: Json<BTreeMap<String, String>>,
    run_micros: i64,
    day_starts: i32,
    day_micros: i64,
}

/// What came of one pair.
enum Outcome {
    Started(Box<Begun>),
    Skipped(String),
    Limit(String),
    Failed(String),
}

impl Outcome {
    fn name(&self) -> &'static str {
        match self {
            Self::Started(_) => "started",
            Self::Skipped(_) => "skipped",
            Self::Limit(_) => "limit",
            Self::Failed(_) => "failed",
        }
    }

    fn reason(&self) -> Option<&str> {
        match self {
            Self::Started(_) => None,
            Self::Skipped(why) | Self::Limit(why) | Self::Failed(why) => Some(why),
        }
    }
}

impl Rules<'_> {
    /// Gives every rule that is on the alerts it hasn't seen, oldest first. One that fails doesn't stop
    /// the others, and is tried again at the next tick.
    pub async fn tick(&self, now: OffsetDateTime) -> Result<Tick> {
        let mut tick = Tick::default();
        for (rule, alert) in self.pairs(now).await? {
            match self.meet(&rule, &alert, now).await {
                Ok(Some(Outcome::Started(begun))) => {
                    tick.started += 1;
                    launch(self.redis, self.enqueuer, &begun.staged).await;
                }
                Ok(Some(Outcome::Skipped(_))) => tick.skipped += 1,
                Ok(Some(Outcome::Limit(_) | Outcome::Failed(_))) => tick.held += 1,
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(module = "monitors", rule_id = %rule, alert_id = %alert, %error, "rule.failed");
                }
            }
        }
        Ok(tick)
    }

    async fn pairs(&self, now: OffsetDateTime) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query!(
            r#"SELECT r.id AS rule, a.id AS alert
               FROM monitors.rule r JOIN core."case" c ON c.id = r.case_id AND c.status = 'open'
               JOIN monitors.alert a ON a.case_id = r.case_id AND a.kind = r.alert_kind
                    AND (r.monitor_id IS NULL OR a.monitor_id = r.monitor_id)
               WHERE r.active AND a.ts >= r.active_since AND a.ts > $1 AND a.rule_start_id IS NULL
                 AND NOT EXISTS (SELECT 1 FROM monitors.rule_start s WHERE s.rule_id = r.id AND s.alert_id = a.id)
               ORDER BY a.ts, a.id, r.id LIMIT $2"#,
            now - MAX_AGE,
            MAX_PAIRS
        )
        .fetch_all(self.db.pool())
        .await?;
        Ok(rows.into_iter().map(|r| (r.rule, r.alert)).collect())
    }

    /// Settles one pair; `None` when it is no longer there to settle.
    async fn meet(&self, rule_id: &str, alert_id: &str, now: OffsetDateTime) -> Result<Option<Outcome>> {
        let mut tx = self.db.begin().await?;
        let rule = sqlx::query_as!(
            Row,
            r#"SELECT r.id, r.case_id, r.name, r.recipe, r.changes AS "changes: Vec<String>", r.input,
                      r.take AS "take: Json<BTreeMap<String, String>>", r.run_micros, r.day_starts, r.day_micros
               FROM monitors.rule r JOIN core."case" c ON c.id = r.case_id
               WHERE r.id = $1 AND r.active AND c.status = 'open' FOR UPDATE OF r"#,
            rule_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(rule) = rule else { return Ok(None) };
        // Read after the lock, so that another worker's start is seen.
        let alert = sqlx::query!(
            r#"SELECT a.payload, m.input AS "monitor_input?"
               FROM monitors.alert a LEFT JOIN monitors.monitor m ON m.id = a.monitor_id
               WHERE a.id = $1 AND a.rule_start_id IS NULL
                 AND NOT EXISTS (SELECT 1 FROM monitors.rule_start s WHERE s.rule_id = $2 AND s.alert_id = a.id)"#,
            alert_id,
            rule.id
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(alert) = alert else { return Ok(None) };
        let monitor_input = alert.monitor_input.and_then(|v| v.as_object().cloned()).unwrap_or_default();

        let mut input = Map::new();
        let mut left_out = 0;
        let located = match rule.recipe {
            None => located(&mut tx, &rule.case_id).await?,
            Some(_) => HashSet::new(),
        };
        let outcome = match take(&alert.payload, &monitor_input, &rule.changes, &rule.take, &located) {
            Err(why) => Outcome::Skipped(why),
            Ok(Taken { values, left_out: others }) => {
                left_out = others;
                input = rule.input.as_object().cloned().unwrap_or_default();
                input.extend(values);
                match over(&rule, today(&mut tx, &rule.id, now).await?) {
                    Some(why) => Outcome::Limit(why),
                    None => self.start(&mut tx, &rule, input.clone()).await?,
                }
            }
        };
        let started = match &outcome {
            Outcome::Started(begun) => Some(begun.as_ref()),
            _ => None,
        };
        let job_id = started.map(|b| b.staged.job.id.as_str());
        let investigation_id = started.and_then(|b| b.investigation_id.as_deref());
        // Whether the operator has been told so today, and neither changed the rule nor saw it work since.
        let told = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM monitors.rule_start s JOIN monitors.rule r ON r.id = s.rule_id
                 WHERE s.rule_id = $1 AND s.outcome = $2 AND s.reason IS NOT DISTINCT FROM $3
                   AND s.ts >= greatest(date_trunc('day', $4::timestamptz, 'UTC'), r.updated_at)
                   AND NOT EXISTS (SELECT 1 FROM monitors.rule_start w
                                   WHERE w.rule_id = s.rule_id AND w.outcome = 'started' AND w.ts > s.ts)
               ) AS "told!""#,
            rule.id,
            outcome.name(),
            outcome.reason(),
            now
        )
        .fetch_one(&mut *tx)
        .await?;
        let start_id = new_id();
        sqlx::query!(
            "INSERT INTO monitors.rule_start (id, rule_id, rule_name, case_id, alert_id, outcome, reason, input, left_out, \
                                              job_id, investigation_id, max_micros, ts) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
            start_id,
            rule.id,
            rule.name,
            rule.case_id,
            alert_id,
            outcome.name(),
            outcome.reason(),
            Value::Object(input),
            left_out,
            job_id,
            investigation_id,
            rule.run_micros,
            now
        )
        .execute(&mut *tx)
        .await?;
        match &outcome {
            Outcome::Started(_) => {
                alerts::clear(&mut tx, &state_key(&rule.id)).await?;
                let details = json!({"alert_id": alert_id, "start_id": start_id, "job_id": job_id,
                    "investigation_id": investigation_id, "max_usd": usd(rule.run_micros)});
                record(&mut tx, "system", "rule.start", &rule.case_id, &rule.id, details).await?;
            }
            // Said nowhere but in the rule's own list.
            Outcome::Skipped(_) if rule.recipe.as_deref().is_some_and(|r| LOOKERS.contains(&r)) => {
                looks::release(&mut tx, alert_id).await?;
            }
            Outcome::Limit(why) | Outcome::Failed(why) if !told => tell(&mut tx, &rule, why).await?,
            _ => {}
        }
        tx.commit().await?;
        tracing::info!(module = "monitors", rule_id = %rule.id, alert_id, outcome = outcome.name(), "rule.met");
        Ok(Some(outcome))
    }

    /// Stages the work in a savepoint, so that refused work leaves nothing behind.
    async fn start(&self, tx: &mut PgConnection, rule: &Row, input: Map<String, Value>) -> Result<Outcome> {
        let work = Work {
            case_id: rule.case_id.clone(),
            name: rule.name.clone(),
            action: rule.recipe.clone().map_or(Action::Agent, Action::Recipe),
            input,
            max_usd: usd(rule.run_micros),
        };
        let mut inner = tx.begin().await?;
        match self.starter.stage(&mut inner, &work).await {
            Ok(begun) => {
                if begun.investigation_id.is_none() {
                    sqlx::query!(
                        "UPDATE jobs.job SET max_cost_micros = $2 WHERE id = $1",
                        begun.staged.job.id,
                        rule.run_micros
                    )
                    .execute(&mut *inner)
                    .await?;
                }
                inner.commit().await?;
                Ok(Outcome::Started(Box::new(begun)))
            }
            Err(Error::Refused { detail, errors, .. }) => {
                inner.rollback().await?;
                let why = errors.first().map_or(detail.clone(), |e| format!("{detail}: {}", e.msg));
                Ok(Outcome::Failed(why.chars().take(MAX_REASON).collect()))
            }
            Err(error) => Err(error),
        }
    }
}

/// The pictures of the case that a rule has started the agent on, whatever came of it: channels repost, and
/// placing the same photo again would only cost again. Two rules of a case take turns here, so that they
/// don't both take the same one.
async fn located(conn: &mut PgConnection, case_id: &str) -> Result<HashSet<String>> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended('rule-photos:' || $1, 0))", case_id)
        .execute(&mut *conn)
        .await?;
    let taken = sqlx::query_scalar!(
        r#"SELECT DISTINCT input ->> 'subject_sha256' AS "sha256!" FROM monitors.rule_start
           WHERE case_id = $1 AND outcome = 'started' AND input ? 'subject_sha256'"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    Ok(taken.into_iter().collect())
}

/// Which of its daily limits another start would cross.
fn over(rule: &Row, today: Today) -> Option<String> {
    if today.starts >= i64::from(rule.day_starts) {
        return Some(format!("its limit of {} a day is reached (UTC)", rule.day_starts));
    }
    (today.micros + rule.run_micros > rule.day_micros).then(|| {
        format!(
            "another start may spend ${:.2}, and ${:.2} of today's ${:.2} is taken",
            usd(rule.run_micros),
            usd(today.micros),
            usd(rule.day_micros)
        )
    })
}

/// Says that a rule doesn't do what it should. One alert at a time, renewed.
async fn tell(conn: &mut PgConnection, rule: &Row, why: &str) -> Result<()> {
    raise(
        conn,
        NewAlert {
            kind: AlertKind::Rule,
            severity: AlertSeverity::Warning,
            title: format!("{}: an alert came in and nothing was started", rule.name),
            payload: json!({"rule": rule.name, "rule_id": rule.id, "error": why}),
            monitor_id: None,
            case_id: Some(&rule.case_id),
            dedupe_key: Some(&state_key(&rule.id)),
        },
    )
    .await?;
    Ok(())
}
