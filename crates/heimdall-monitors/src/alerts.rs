//! Alerts (CORE-009): what the operator is told, kept until they have seen it.
//!
//! [`raise`] is for every crate above this one: call it in the transaction that writes what the alert
//! is about. The webhook ([`crate::push`]) and the rules ([`crate::rules`]) pick new alerts up by
//! themselves.
//!
//! **An alert that a job raised names it in its payload, as `job_id`.** That is how an alert raised by work
//! a rule started is recognised, so that it starts nothing in its turn (CORE-016).

use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_jobs::models::new_id;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;

/// What an alert is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// A monitor found something new, changed or gone.
    Changes,
    /// A monitor is paused by Heimdall, or keeps failing.
    Monitor,
    /// A stored file is missing or no longer has its hash (EVD-005).
    Integrity,
    /// The audit log's hash chain is broken (CORE-006).
    Audit,
    /// A rule is over its limits for the day, or can't start what it should (CORE-016).
    Rule,
    /// An aircraft or ship entered or left an area, went dark or loiters in it (GEO-007).
    Area,
}

impl AlertKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Changes => "changes",
            Self::Monitor => "monitor",
            Self::Integrity => "integrity",
            Self::Audit => "audit",
            Self::Rule => "rule",
            Self::Area => "area",
        }
    }
}

/// An alert to raise.
#[derive(Debug, Clone)]
pub struct NewAlert<'a> {
    pub kind: AlertKind,
    pub severity: AlertSeverity,
    pub title: String,
    pub payload: Value,
    pub monitor_id: Option<&'a str>,
    pub case_id: Option<&'a str>,
    /// For a condition that lasts: while its alert is unseen, raising it again renews that alert and
    /// counts it (`times`) instead of adding another. At most 120 characters.
    pub dedupe_key: Option<&'a str>,
}

/// Raises an alert and returns its id.
pub async fn raise(conn: &mut PgConnection, alert: NewAlert<'_>) -> Result<String, sqlx::Error> {
    let id = sqlx::query_scalar!(
        "INSERT INTO monitors.alert AS a (id, monitor_id, case_id, kind, severity, title, payload, dedupe_key, ts, \
                                          push_after, rule_start_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, clock_timestamp(), clock_timestamp(), \
                 (SELECT s.id FROM monitors.rule_start s LEFT JOIN jobs.job j ON j.id = $7::jsonb->>'job_id' \
                  WHERE s.job_id = $7::jsonb->>'job_id' OR s.investigation_id = j.investigation_id \
                  ORDER BY s.id LIMIT 1)) \
         ON CONFLICT (dedupe_key) WHERE seen_at IS NULL DO UPDATE SET \
           ts = EXCLUDED.ts, title = EXCLUDED.title, payload = EXCLUDED.payload, severity = EXCLUDED.severity, \
           times = a.times + 1, pushed_at = NULL, push_attempts = 0, push_after = EXCLUDED.push_after, \
           push_error = NULL, rule_start_id = coalesce(EXCLUDED.rule_start_id, a.rule_start_id) \
         RETURNING id",
        new_id(),
        alert.monitor_id,
        alert.case_id,
        alert.kind.as_str(),
        alert.severity.as_str(),
        alert.title,
        alert.payload,
        alert.dedupe_key,
    )
    .fetch_one(conn)
    .await?;
    tracing::info!(module = "monitors", alert_id = %id, kind = alert.kind.as_str(), severity = alert.severity.as_str(), "alert.raised");
    Ok(id)
}

/// The condition is over: its alert needs nobody any more.
pub async fn clear(conn: &mut PgConnection, dedupe_key: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE monitors.alert SET seen_at = now() WHERE dedupe_key = $1 AND seen_at IS NULL",
        dedupe_key
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// An alert as the API gives it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alert {
    pub id: String,
    /// `None` when no monitor raised it, or that monitor is deleted.
    pub monitor_id: Option<String>,
    pub case_id: Option<String>,
    pub case_title: Option<String>,
    pub kind: String,
    pub severity: String,
    pub title: String,
    pub payload: Value,
    pub times: i32,
    #[serde(serialize_with = "time")]
    pub ts: OffsetDateTime,
    #[serde(serialize_with = "opt_time")]
    pub seen_at: Option<OffsetDateTime>,
    #[serde(serialize_with = "opt_time")]
    pub pushed_at: Option<OffsetDateTime>,
    pub push_error: Option<String>,
    /// The start of a rule whose work raised it. Such an alert starts nothing.
    pub rule_start_id: Option<String>,
}

/// Which alerts to list. `None` is any.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub case_id: Option<String>,
    pub monitor_id: Option<String>,
    pub seen: Option<bool>,
    /// The last alert of the page before.
    pub after: Option<(OffsetDateTime, String)>,
}

/// The newest alerts first, `limit` at most.
pub async fn list(conn: &mut PgConnection, filter: &Filter, limit: i64) -> Result<Vec<Alert>, sqlx::Error> {
    let (after_ts, after_id) = filter.after.clone().unzip();
    sqlx::query_as!(
        Alert,
        r#"SELECT a.id, a.monitor_id, a.case_id, c.title AS "case_title?", a.kind, a.severity, a.title, a.payload,
                  a.times, a.ts, a.seen_at, a.pushed_at, a.push_error, a.rule_start_id
           FROM monitors.alert a LEFT JOIN core."case" c ON c.id = a.case_id
           WHERE ($1::varchar IS NULL OR a.case_id = $1)
             AND ($2::varchar IS NULL OR a.monitor_id = $2)
             AND ($3::boolean IS NULL OR (a.seen_at IS NOT NULL) = $3)
             AND ($4::timestamptz IS NULL OR (a.ts, a.id) < ($4, $5::varchar))
           ORDER BY a.ts DESC, a.id DESC LIMIT $6"#,
        filter.case_id,
        filter.monitor_id,
        filter.seen,
        after_ts,
        after_id,
        limit
    )
    .fetch_all(conn)
    .await
}

/// How many alerts nobody has seen, in every case.
pub async fn unseen(conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM monitors.alert WHERE seen_at IS NULL"#)
        .fetch_one(conn)
        .await
}

/// Marks alerts as seen; returns how many were unseen until now.
pub async fn mark_seen(conn: &mut PgConnection, ids: &[String]) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE monitors.alert SET seen_at = now() WHERE id = ANY($1::varchar[]) AND seen_at IS NULL",
        ids
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}
