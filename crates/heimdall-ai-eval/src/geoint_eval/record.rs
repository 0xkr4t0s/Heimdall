//! The full record of one photo's run: everything the scratch database knows about it, written to a
//! file before the database is dropped, so a wrong answer can be traced to where it went wrong without
//! paying for the run again.

use std::path::Path;

use heimdall_geoint_types::GeointState;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::bench::{BenchError, stop};
use super::score::Photo;

/// What a record file holds.
#[derive(Debug, Serialize)]
pub struct RunRecord<'a> {
    /// The photo's line of the report.
    pub photo: &'a Photo,
    /// The investigation: clues, candidates with their scores, and every step of the trail, the model's
    /// reasoning, the tool results and the challenges included.
    pub investigation: &'a GeointState,
    /// Every call of a model, in order, with what it cost.
    pub model_calls: Vec<Value>,
    /// Every run of an adapter, in order, with its input and how it ended.
    pub runs: Vec<Value>,
    /// The messages of a session as they were stored: pictures by name only.
    pub messages: Vec<Value>,
}

impl<'a> RunRecord<'a> {
    pub async fn read(
        conn: &mut PgConnection,
        case_id: &str,
        photo: &'a Photo,
        investigation: &'a GeointState,
    ) -> Result<Self, sqlx::Error> {
        let model_calls = sqlx::query!(
            "SELECT run_id, model, prompt, images, input_tokens, output_tokens, cost_micros
             FROM core.ai_usage WHERE case_id = $1 ORDER BY id",
            case_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| {
            json!({"run_id": r.run_id, "model": r.model, "prompt": r.prompt, "images": r.images,
                   "input_tokens": r.input_tokens, "output_tokens": r.output_tokens,
                   "cost_micros": r.cost_micros})
        })
        .collect();
        let runs = sqlx::query!(
            r#"SELECT r.id, r.adapter, r.input, r.status, r.error_class, r.error_message, r.attempts,
                      extract(epoch FROM r.finished_at - r.started_at)::float8 AS seconds
               FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id
               WHERE j.case_id = $1 ORDER BY r.started_at, r.id"#,
            case_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| {
            json!({"id": r.id, "adapter": r.adapter, "input": r.input, "status": r.status,
                   "error_class": r.error_class, "error": r.error_message, "attempts": r.attempts,
                   "seconds": r.seconds})
        })
        .collect();
        let messages = sqlx::query_scalar!(
            "SELECT m.message FROM geoint.session s JOIN geoint.session_message m ON m.session_id = s.id
             WHERE s.investigation_id = $1 ORDER BY s.created_at, s.id, m.seq",
            investigation.investigation.id
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(Self { photo, investigation, model_calls, runs, messages })
    }

    /// Writes `<photo id>.json` into `dir`.
    pub fn write(&self, dir: &Path) -> Result<(), BenchError> {
        let path = dir.join(format!("{}.json", self.photo.id));
        let text = serde_json::to_string_pretty(self).map_err(stop)? + "\n";
        std::fs::write(&path, text).map_err(|e| BenchError(format!("record: {}: {e}", path.display())))
    }
}
