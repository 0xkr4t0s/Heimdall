//! The verdict of a site watch on the alert that started it (GEO-031, card Q10b): `heimdall-recipes` runs
//! the comparison and `heimdall-monitors` holds the alert, and neither can see the other.

use async_trait::async_trait;
use heimdall_jobs::error::Result;
use heimdall_jobs::models::{Job, runs_of};
use heimdall_jobs::recipe::{Advanced, Phase, RecipeHook, RecipeState};
use heimdall_monitors::looks::{self, Look, Verdict};
use heimdall_recipes::Recipes;
use heimdall_recipes::site_watch::{CHANGE, NAME, Outcome, outcome};
use serde_json::Value;
use sqlx::PgConnection;

/// The recipes, with the end of each site watch told to the alert.
pub struct Told(pub Recipes);

#[async_trait]
impl RecipeHook for Told {
    /// In the transaction that ends the chain, so the verdict can't be lost between the two.
    async fn next(&self, conn: &mut PgConnection, job: &mut Job) -> Result<Advanced> {
        let advanced = self.0.next(&mut *conn, job).await?;
        if job.recipe.as_deref() == Some(NAME)
            && let Some(state) = job.recipe_state.as_ref().filter(|s| s.phase == Phase::Done)
        {
            let look = look(&mut *conn, &job.id, state).await?;
            looks::write(conn, &look).await?;
        }
        Ok(advanced)
    }
}

async fn look(conn: &mut PgConnection, job_id: &str, state: &RecipeState) -> Result<Look> {
    let change = sqlx::query_scalar!(
        "SELECT r.payload FROM jobs.run_result r JOIN jobs.adapter_run a ON a.id = r.run_id \
         WHERE a.job_id = $1 AND r.kind = $2 ORDER BY r.id DESC LIMIT 1",
        job_id,
        CHANGE
    )
    .fetch_optional(&mut *conn)
    .await?;
    let change = change.unwrap_or_default();
    let text = |value: &Value| value.as_str().map(str::to_owned);
    // A search that failed can look like a place without a clear picture.
    let error = runs_of(&mut *conn, job_id)
        .await?
        .into_iter()
        .filter(|r| r.status == "failed")
        .find_map(|r| r.error_message.or(r.error_class));
    let (verdict, summary) = match (outcome(state, change.is_object()), error) {
        (Outcome::Compared, _) => {
            let verdict = match change["verdict"].as_str() {
                Some("changed") => Verdict::Changed,
                Some("no_visible_change") => Verdict::NoVisibleChange,
                _ => Verdict::CantTell,
            };
            (verdict, text(&change["summary"]).unwrap_or_default())
        }
        (Outcome::NothingClear, None) => (Verdict::First, String::new()),
        (Outcome::NothingClear | Outcome::Failed { .. }, Some(error)) => (Verdict::Failed, error),
        (Outcome::Failed { why }, None) => (Verdict::Failed, why),
    };
    Ok(Look { verdict, summary, job_id: job_id.to_owned(), since: text(&change["before"]["acquired_at"]) })
}
