//! What a server-side recipe keeps on its job, and the hook that moves it along (07 §3, ADR-0039,
//! CORE-013).
//!
//! A recipe is one job whose runs are added step by step. Its state is `jobs.job.recipe_state`
//! (migration 0016). When a job's last run ends, the runner asks the [`RecipeHook`] for what comes
//! next in the same transaction, so a chain can't be left between two steps: either the run's end
//! and the next step's runs are both committed, or neither is.
//!
//! The recipes themselves are `heimdall-recipes` (layer 5), above this crate; it plugs in here.
//! [`NoRecipes`] is what a process without them gets.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::error::{JobError, Result};
use crate::models::{AdapterRun, Job, is_terminal_job};
use crate::service::Staged;

/// Where the chain is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// A step's runs are queued or running.
    Running,
    /// It waits for the operator's choice. No run is in flight, so nothing holds a worker.
    Waiting,
    /// Every step has ended.
    Done,
    /// The operator cancelled the job before the last step ended.
    Cancelled,
    /// The next step could not be worked out (a fault in Heimdall, not in a source).
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Waiting,
    Done,
    /// None of its runs succeeded.
    Failed,
    /// There was nothing for it to do; its notes say why.
    Skipped,
    Cancelled,
}

impl StepStatus {
    pub fn ended(self) -> bool {
        !matches!(self, Self::Pending | Self::Running | Self::Waiting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub key: String,
    pub title: String,
    pub status: StepStatus,
    /// The runs the step started, in the order they were made.
    #[serde(default)]
    pub runs: Vec<String>,
    /// Why it was skipped, or what it left out.
    #[serde(default)]
    pub notes: Vec<String>,
    /// What was chosen, by the operator or by the recipe itself.
    #[serde(default)]
    pub chosen: Vec<String>,
    /// The geolocation investigation the step opened.
    #[serde(default)]
    pub investigation_id: Option<String>,
}

/// One thing the operator can choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// The SHA-256 of an image of the case.
    pub value: String,
    pub label: String,
}

/// What a waiting recipe asks: pick between `min` and `max` images.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// The key of the step that asks.
    pub step: String,
    pub prompt: String,
    pub min: usize,
    pub max: usize,
    pub options: Vec<Choice>,
}

/// `jobs.job.recipe_state`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeState {
    pub phase: Phase,
    /// The recipe's input, with defaults, and with what the operator changed while it waited.
    pub input: Map<String, Value>,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub question: Option<Question>,
}

impl RecipeState {
    /// More steps may follow.
    pub fn is_open(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Waiting)
    }

    /// Ends the chain where it stands: steps that haven't ended get `status`.
    pub fn close(&mut self, phase: Phase, status: StepStatus) {
        self.phase = phase;
        self.question = None;
        for step in self.steps.iter_mut().filter(|s| !s.status.ended()) {
            step.status = status;
        }
    }

    /// The job's status, given what its runs alone say (`from_runs`): a job whose chain has more to
    /// come isn't finished though every run has ended, and doesn't fall back to `queued` between two
    /// steps. A cancel closes the chain.
    pub fn job_status(&mut self, from_runs: &'static str, cancelled: bool, started: bool) -> &'static str {
        if !is_terminal_job(from_runs) {
            return if started && from_runs == "queued" { "running" } else { from_runs };
        }
        match self.phase {
            Phase::Running | Phase::Waiting if cancelled => {
                self.close(Phase::Cancelled, StepStatus::Cancelled);
                "cancelled"
            }
            Phase::Running | Phase::Waiting => "running",
            // The runs did their work, the chain did not.
            Phase::Failed if from_runs == "succeeded" => "partial",
            Phase::Done | Phase::Cancelled | Phase::Failed => from_runs,
        }
    }

    /// The state as `JobOut` carries it: without the question's options, of which there can be
    /// hundreds (`GET /jobs/{job_id}/recipe` has them).
    pub fn brief(&self) -> Value {
        json!({
            "phase": self.phase,
            "steps": self.steps,
            "question": self.question.as_ref().map(|q| json!({
                "step": q.step,
                "prompt": q.prompt,
                "min": q.min,
                "max": q.max,
            })),
        })
    }
}

/// What a step added, staged in the caller's transaction.
#[derive(Debug, Default)]
pub struct Advanced {
    /// To enqueue after the commit.
    pub runs: Vec<AdapterRun>,
    /// To publish after the commit.
    pub events: Staged,
}

#[async_trait]
pub trait RecipeHook: Send + Sync {
    /// Every run of the recipe's job has ended (the job is locked): end the step that ran, and
    /// stage what comes next. `job.recipe_state` is updated; the caller saves the job.
    async fn next(&self, conn: &mut PgConnection, job: &mut Job) -> Result<Advanced>;
}

/// No recipes in this process: a chain that reaches it ends where it is.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRecipes;

#[async_trait]
impl RecipeHook for NoRecipes {
    async fn next(&self, _conn: &mut PgConnection, _job: &mut Job) -> Result<Advanced> {
        Err(JobError::Internal("this worker has no recipes".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(phase: Phase) -> RecipeState {
        let step = |key: &str, status| Step {
            key: key.to_owned(),
            title: key.to_owned(),
            status,
            runs: Vec::new(),
            notes: Vec::new(),
            chosen: Vec::new(),
            investigation_id: None,
        };
        RecipeState {
            phase,
            input: Map::new(),
            steps: vec![step("a", StepStatus::Done), step("b", StepStatus::Waiting)],
            question: None,
        }
    }

    #[test]
    fn core013_a_job_with_steps_to_come_is_not_finished() {
        for phase in [Phase::Running, Phase::Waiting] {
            assert_eq!(state(phase).job_status("succeeded", false, true), "running");
            assert_eq!(state(phase).job_status("failed", false, true), "running");
            // Between two steps nothing runs yet; the job doesn't go back to queued.
            assert_eq!(state(phase).job_status("queued", false, true), "running");
            assert_eq!(state(phase).job_status("queued", false, false), "queued");
        }
        assert_eq!(state(Phase::Done).job_status("partial", false, true), "partial");
        assert_eq!(state(Phase::Failed).job_status("succeeded", false, true), "partial");
        assert_eq!(state(Phase::Failed).job_status("failed", false, true), "failed");
    }

    #[test]
    fn core013_a_cancel_ends_the_chain_even_when_every_run_succeeded() {
        let mut s = state(Phase::Waiting);
        assert_eq!(s.job_status("succeeded", true, true), "cancelled");
        assert_eq!(s.phase, Phase::Cancelled);
        assert_eq!(s.steps[0].status, StepStatus::Done);
        assert_eq!(s.steps[1].status, StepStatus::Cancelled);
        // A cancel while a run is still going leaves the job as its runs say.
        assert_eq!(state(Phase::Running).job_status("running", true, true), "running");
    }

    #[test]
    fn core013_a_stored_state_reads_back_and_old_rows_may_lack_fields() {
        let s = state(Phase::Waiting);
        let back: RecipeState = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let bare =
            json!({"phase": "done", "input": {}, "steps": [{"key": "a", "title": "A", "status": "skipped"}]});
        assert_eq!(serde_json::from_value::<RecipeState>(bare).unwrap().steps[0].notes, Vec::<String>::new());
    }
}
