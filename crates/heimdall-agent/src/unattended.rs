//! An investigation nobody at the screen started: a rule of the operator's did (CORE-016, ADR-0058).
//!
//! It is one like any other. It asks before outside tools (13 §6) and before private details of the case
//! leave (AI-013), and it keeps to its budget. What set the rule off is told to nobody here: text from
//! outside belongs in neither the title nor a note, because both reach the model as the operator's words.

use heimdall_geoint::GeointRoutes;
use heimdall_geoint::service::{NewInvestigation, Writer, open_investigation};
use heimdall_jobs::service::StagedJob;
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, json};
use sqlx::PgConnection;

use crate::runtime::{AgentRuntime, Result};

const SYSTEM: &str = "system";

/// What to look at, and for how much.
#[derive(Debug, Clone, PartialEq)]
pub struct Unattended {
    pub case_id: String,
    /// A picture or a video of the case.
    pub subject_sha256: String,
    /// The operator's own words.
    pub title: String,
    pub max_usd: f64,
}

impl AgentRuntime {
    /// Opens an investigation with this budget and starts the agent on it, in the caller's transaction,
    /// which must be rolled back on a refusal. Returns its id and its first round, to launch after the
    /// commit.
    pub async fn stage_unattended(
        &self,
        conn: &mut PgConnection,
        start: &Unattended,
    ) -> Result<(String, StagedJob)> {
        let new = NewInvestigation {
            subject_sha256: start.subject_sha256.clone(),
            subject_kind: None,
            title: start.title.clone(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let writer = Writer { actor: SYSTEM.to_owned(), run_id: None, job_id: None, ai_meta: None };
        let limits = GeointRoutes::budget_of(&self.settings.geoint);
        let id = open_investigation(&mut *conn, &start.case_id, &new, &limits, &writer).await?.id;
        sqlx::query!(
            "INSERT INTO geoint.session_budget (investigation_id, max_usd) VALUES ($1, $2)",
            id,
            start.max_usd
        )
        .execute(&mut *conn)
        .await?;
        let staged = self.start_unattended(&mut *conn, &id).await?;
        let mut details = Map::new();
        details.insert("max_usd".into(), json!(start.max_usd));
        details.insert("job_id".into(), json!(staged.job.id));
        audit::append(
            conn,
            Entry::new(SYSTEM, "geoint.agent.start")
                .case(&start.case_id)
                .subject("investigation", &id)
                .details(details),
        )
        .await?;
        Ok((id, staged))
    }
}
