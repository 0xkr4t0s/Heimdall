//! What the operator sees of a session and sets on it. Running, pausing, cancelling, the approval for
//! outside tools and notes are the investigation's own routes.

use heimdall_geoint::service::{self, Live};
use heimdall_geoint_types::Phase;
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::runtime::{AgentRuntime, Result, parse_agent, refused};
use crate::session::budget;

const OPERATOR: &str = "operator";
const MAX_USD: f64 = 10_000.0;
const MAX_MINUTES: i64 = 100_000;

/// `GET .../session`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionView {
    /// The newest session, open or ended; null when the investigation has had none.
    pub session: Option<SessionInfo>,
    pub budget: SessionBudgetView,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub model: String,
    /// Messages in the conversation, the model's and those to it.
    pub messages: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
    /// `context_full`, `model_changed`, `unreadable`, `evidence_deleted` or `operator`.
    pub ended_why: Option<String>,
}

/// What the investigation's sessions have used and may use.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionBudgetView {
    pub used_usd: f64,
    pub max_usd: f64,
    pub used_minutes: f64,
    pub max_minutes: i64,
    /// Set when nothing more runs: why.
    pub exhausted: Option<String>,
}

/// `PATCH .../session`: a field left out stays as it is, null goes back to the setting.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BudgetIn {
    pub max_usd: Option<Option<f64>>,
    pub max_minutes: Option<Option<i64>>,
}

impl BudgetIn {
    /// Reads a request body; the error says what is wrong with it.
    pub fn read(body: &[u8]) -> std::result::Result<Self, String> {
        let body: Map<String, Value> =
            serde_json::from_slice(body).map_err(|_| "the body has to be a JSON object".to_owned())?;
        let mut out = Self::default();
        for (name, value) in &body {
            match name.as_str() {
                "max_usd" => {
                    let usd = value.as_f64().filter(|v| (0.0..=MAX_USD).contains(v));
                    if usd.is_none() && !value.is_null() {
                        return Err(format!("max_usd: expected an amount from 0 to {MAX_USD}, or null"));
                    }
                    out.max_usd = Some(usd);
                }
                "max_minutes" => {
                    let minutes = value.as_i64().filter(|v| (0..=MAX_MINUTES).contains(v));
                    if minutes.is_none() && !value.is_null() {
                        return Err(format!(
                            "max_minutes: expected a whole number from 0 to {MAX_MINUTES}, or null"
                        ));
                    }
                    out.max_minutes = Some(minutes);
                }
                other => return Err(format!("{other}: a session's budget has no such field")),
            }
        }
        Ok(out)
    }
}

impl AgentRuntime {
    pub async fn session(&self, investigation_id: &str) -> Result<SessionView> {
        let mut conn = self.db.acquire().await?;
        service::get_investigation(&mut conn, investigation_id).await?;
        self.session_view(&mut conn, investigation_id).await
    }

    async fn session_view(&self, conn: &mut PgConnection, investigation_id: &str) -> Result<SessionView> {
        let session = sqlx::query!(
            r#"SELECT s.id, s.model, s.created_at, s.ended_at, s.ended_why,
                      (SELECT count(*) FROM geoint.session_message m WHERE m.session_id = s.id) AS "messages!"
               FROM geoint.session s WHERE s.investigation_id = $1 ORDER BY s.id DESC LIMIT 1"#,
            investigation_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|s| SessionInfo {
            id: s.id,
            model: s.model,
            messages: s.messages,
            created_at: s.created_at,
            ended_at: s.ended_at,
            ended_why: s.ended_why,
        });
        // Before the first session the default model stands for its price only: nothing is refused yet.
        let model = session.as_ref().map_or(self.settings.ai.model.as_str(), |s| s.model.as_str());
        let spend = budget::spend(conn, &self.settings, investigation_id, model).await?;
        Ok(SessionView {
            session,
            budget: SessionBudgetView {
                used_usd: spend.usd,
                max_usd: spend.max_usd,
                used_minutes: spend.minutes,
                max_minutes: spend.max_minutes.into(),
                exhausted: spend.exhausted().map(|(_, why)| why),
            },
        })
    }

    /// Sets what the investigation's sessions may spend. It holds from the next turn on.
    pub async fn set_session_budget(&self, investigation_id: &str, budget: BudgetIn) -> Result<SessionView> {
        let mut tx = self.db.begin().await?;
        let mut inv = service::locked(&mut tx, investigation_id).await?;
        if inv.status == "closed" {
            return Err(refused(409, "the investigation is closed; reopen it first"));
        }
        let minutes = budget.max_minutes.map(|m| m.and_then(|m| i32::try_from(m).ok()));
        let mut details = Map::new();
        if let Some(usd) = budget.max_usd {
            details.insert("max_usd".into(), json!(usd));
        }
        if let Some(minutes) = minutes {
            details.insert("max_minutes".into(), json!(minutes));
        }
        if !details.is_empty() {
            sqlx::query!(
                "INSERT INTO geoint.session_budget (investigation_id, max_usd, max_minutes) VALUES ($1, $2, $3)
                 ON CONFLICT (investigation_id) DO UPDATE SET
                     max_usd = CASE WHEN $4 THEN EXCLUDED.max_usd ELSE session_budget.max_usd END,
                     max_minutes = CASE WHEN $5 THEN EXCLUDED.max_minutes ELSE session_budget.max_minutes END",
                investigation_id,
                budget.max_usd.flatten(),
                minutes.flatten(),
                budget.max_usd.is_some(),
                minutes.is_some(),
            )
            .execute(&mut *tx)
            .await?;
            decided(&mut tx, &mut inv, "session.budget", details).await?;
        }
        let view = self.session_view(&mut tx, investigation_id).await?;
        tx.commit().await?;
        Ok(view)
    }

    /// Ends the open session: the next run opens a new conversation, which knows only what the
    /// investigation has on record. For one that has gone wrong in a way that repeats.
    pub async fn end_session(&self, investigation_id: &str) -> Result<SessionView> {
        let mut tx = self.db.begin().await?;
        let mut inv = service::locked(&mut tx, investigation_id).await?;
        if parse_agent(&inv.agent)?.phase != Phase::Idle {
            return Err(refused(409, "the agent is running; cancel it first"));
        }
        let ended = sqlx::query_scalar!(
            "UPDATE geoint.session SET ended_at = now(), ended_why = 'operator'
             WHERE investigation_id = $1 AND ended_at IS NULL RETURNING id",
            investigation_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if ended.is_none() {
            return Err(refused(409, "the investigation has no open session"));
        }
        decided(&mut tx, &mut inv, "session.end", Map::new()).await?;
        let view = self.session_view(&mut tx, investigation_id).await?;
        tx.commit().await?;
        Ok(view)
    }
}

/// A decision of the operator's: audited, and an `operator` step in the trail.
async fn decided(
    conn: &mut PgConnection,
    inv: &mut service::Investigation,
    action: &str,
    details: Map<String, Value>,
) -> Result<()> {
    let mut payload = Map::new();
    payload.insert("action".into(), json!(action));
    payload.extend(details.clone());
    let live = Live { clues: &[], candidates: &[] };
    service::add_step(conn, inv, "operator", payload, None, None, &live).await?;
    audit::append(
        conn,
        Entry::new(OPERATOR, format!("geoint.{action}"))
            .case(&inv.case_id)
            .subject("investigation", &inv.id)
            .details(details),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai012_a_budget_is_read_strictly() {
        let read = |body: &str| BudgetIn::read(body.as_bytes());
        assert_eq!(read("{}"), Ok(BudgetIn::default()));
        assert_eq!(
            read(r#"{"max_usd": 2.5, "max_minutes": null}"#),
            Ok(BudgetIn { max_usd: Some(Some(2.5)), max_minutes: Some(None) })
        );
        for bad in [
            "",
            "[]",
            r#"{"max_usd": -1}"#,
            r#"{"max_usd": "5"}"#,
            r#"{"max_minutes": 1.5}"#,
            r#"{"max_minutes": 100001}"#,
            r#"{"max_rounds": 3}"#,
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
