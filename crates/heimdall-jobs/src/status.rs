//! A job's status from its runs (CORE-004). Port of `jobs/status.py`.

use crate::models::is_terminal_run;

/// The job status that its runs' statuses give.
pub fn job_status<S: AsRef<str>>(run_statuses: &[S], cancel_requested: bool) -> &'static str {
    let statuses: Vec<&str> = run_statuses.iter().map(AsRef::as_ref).collect();
    if statuses.is_empty() {
        return if cancel_requested { "cancelled" } else { "queued" };
    }
    if statuses.iter().any(|s| !is_terminal_run(s)) {
        return if statuses.iter().any(|s| matches!(*s, "running" | "needs_human")) {
            "running"
        } else {
            "queued"
        };
    }
    let succeeded = statuses.iter().filter(|s| **s == "succeeded").count();
    let failed = statuses.iter().filter(|s| **s == "failed").count();
    if cancel_requested && succeeded < statuses.len() {
        return "cancelled";
    }
    if succeeded == statuses.len() {
        return "succeeded";
    }
    if succeeded > 0 {
        // With failures, or with the rest cancelled one by one.
        return "partial";
    }
    if failed > 0 { "failed" } else { "cancelled" }
}
