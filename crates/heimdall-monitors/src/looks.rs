//! What a rule's work found about the alert that started it, written on that alert (GEO-031).
//!
//! That there is a new satellite picture of a place is no news by itself; what is on it may be. So when a
//! rule on the monitor has a recipe that looks at each new result ([`LOOKERS`]), the monitor's alert is
//! raised as seen: the rule hears it, and the operator neither finds it in the inbox nor gets it pushed.
//! When the recipe has ended, [`write`] puts its verdict on the alert, and brings it up as new if it is news.
//! The rest stays in the list of what the monitor found.

use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;

use crate::alerts::mark_seen;

/// The recipes that say what they saw of each alert.
pub const LOOKERS: &[&str] = &["site_watch"];

/// What the work came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Changed,
    NoVisibleChange,
    CantTell,
    /// There was nothing to compare with yet.
    First,
    /// It couldn't look, so the operator has to know.
    Failed,
}

impl Verdict {
    /// Whether the operator is told.
    pub const fn is_news(self) -> bool {
        matches!(self, Self::Changed | Self::Failed)
    }
}

/// A verdict on an alert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Look {
    pub verdict: Verdict,
    /// What was seen, or why it couldn't look.
    pub summary: String,
    /// The recipe's job.
    pub job_id: String,
    /// When the picture it was compared with was taken.
    pub since: Option<String>,
}

impl Look {
    /// What the alert's title says after the monitor's name.
    fn title(&self) -> String {
        let since = self.since.as_deref().and_then(|s| s.get(..10));
        let since = since.map(|day| format!(" since {day}")).unwrap_or_default();
        match self.verdict {
            Verdict::Changed => format!("something changed{since}"),
            Verdict::NoVisibleChange => format!("no visible change{since}"),
            Verdict::CantTell => format!("can't tell what changed{since}"),
            Verdict::First => "a new picture, and nothing clear to compare it with yet".to_owned(),
            Verdict::Failed => "a new picture couldn't be compared".to_owned(),
        }
    }
}

/// Raises nothing with the operator for now when a rule that is on will look at the alert. Only a rule on
/// this very monitor counts: another may not find in the alert what it needs.
pub(crate) async fn hold(
    conn: &mut PgConnection,
    monitor_id: &str,
    alert_id: String,
) -> Result<(), sqlx::Error> {
    let lookers: Vec<String> = LOOKERS.iter().map(|r| (*r).to_owned()).collect();
    let looked_at = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM monitors.rule
                          WHERE monitor_id = $1 AND active AND recipe = ANY($2::varchar[]) AND 'new' = ANY(changes)
                         ) AS "looked_at!""#,
        monitor_id,
        &lookers
    )
    .fetch_one(&mut *conn)
    .await?;
    if looked_at {
        mark_seen(conn, &[alert_id]).await?;
    }
    Ok(())
}

/// The rule that was to look can't take from the alert what it needs, so the operator gets it after all.
pub(crate) async fn release(conn: &mut PgConnection, alert_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE monitors.alert SET seen_at = NULL, push_after = clock_timestamp() \
         WHERE id = $1 AND seen_at IS NOT NULL AND payload->'look' IS NULL",
        alert_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes what the job of a rule found on the alert that started it. Returns the alert's id, or None when no
/// alert did. An alert that has been told as changed stays as it is: another rule's look can't take it back.
pub async fn write(conn: &mut PgConnection, look: &Look) -> Result<Option<String>, sqlx::Error> {
    let id = sqlx::query_scalar!(
        "UPDATE monitors.alert a SET \
           title = coalesce((a.payload->>'monitor') || ': ', '') || $2, \
           payload = a.payload || $3, \
           severity = CASE WHEN $4 AND a.severity = 'info' THEN 'warning' ELSE a.severity END, \
           rule_start_id = coalesce(a.rule_start_id, s.id), \
           seen_at = CASE WHEN $5 THEN NULL ELSE a.seen_at END, \
           ts = CASE WHEN $5 THEN clock_timestamp() ELSE a.ts END, \
           pushed_at = CASE WHEN $5 THEN NULL ELSE a.pushed_at END, \
           push_attempts = CASE WHEN $5 THEN 0 ELSE a.push_attempts END, \
           push_after = CASE WHEN $5 THEN clock_timestamp() ELSE a.push_after END, \
           push_error = CASE WHEN $5 THEN NULL ELSE a.push_error END \
         FROM monitors.rule_start s \
         WHERE s.job_id = $1 AND a.id = s.alert_id \
           AND a.payload->'look'->>'verdict' IS DISTINCT FROM 'changed' \
         RETURNING a.id",
        look.job_id,
        look.title(),
        json!({"look": look}),
        look.verdict == Verdict::Failed,
        look.verdict.is_news(),
    )
    .fetch_optional(conn)
    .await?;
    if let Some(alert_id) = &id {
        tracing::info!(module = "monitors", %alert_id, job_id = %look.job_id, verdict = ?look.verdict, "alert.looked_at");
    }
    Ok(id)
}
