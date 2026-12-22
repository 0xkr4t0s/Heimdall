//! What each queue's worker runs: `worker_settings(queue)` of the reference, without arq's own
//! options (queue names, result keeping) that no longer exist (ADR-0044).

use std::time::Duration;

use crate::cron::CronSchedule;

/// The queues, in the order the reference names them in its error.
pub const QUEUES: [&str; 4] = ["default", "media", "ai", "browser"];
/// arq's `job_timeout`: only catches a wedged run, since the runner enforces each adapter's timeout.
pub const JOB_TIMEOUT: Duration = Duration::from_secs(4 * 3600);

/// A queue the worker doesn't know.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("queue must be one of default, media, ai, browser")]
pub struct UnknownQueue(pub String);

/// What a cron job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CronTask {
    /// `verify_integrity_task`: every blob and the audit chain (EVD-005).
    VerifyIntegrity,
    /// Trusted timestamps for new capture manifests (EVD-006). Not in the reference.
    StampEvidence,
    /// The loaded sanctions and PEP collections and the reference shelf brought up to date (INV-006,
    /// INV-011). Not in the reference.
    RefreshSanctions,
    /// Settles the monitors' checks that ended and starts the ones that are due (CORE-008).
    RunMonitors,
    /// Reads the new positions for the alerts on areas (GEO-007).
    WatchAreas,
    /// Starts what the operator's rules start on new alerts (CORE-016).
    RunRules,
    /// Sends new alerts to the webhook, when one is set (CORE-009).
    PushAlerts,
    /// `advance_investigations_task`: ADR-0033's safety net for geolocation investigations.
    AdvanceInvestigations,
}

/// A cron job, with the options the reference gave `arq.cron.cron` (`max_tries=1`, `unique`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronJob {
    /// arq's name, `cron:<function>`; with the tick it is the key that keeps a tick to one run
    /// across workers of the queue.
    pub name: &'static str,
    pub task: CronTask,
    pub schedule: CronSchedule,
    pub run_at_startup: bool,
    pub unique: bool,
}

/// What a worker of one queue runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSpec {
    pub queue: String,
    /// Runs (and tile requests and cron jobs) at the same time: 1 in the browser worker, else 10.
    pub max_jobs: usize,
    /// Serves the API's imagery tile requests (the default queue).
    pub tiles: bool,
    /// Does what the API asks for the operator's subscriptions (the ai queue).
    pub plans: bool,
    /// Answers the operator's questions in plain words (the ai queue).
    pub questions: bool,
    pub crons: Vec<CronJob>,
    pub job_timeout: Duration,
    /// Where the health line is written (arq's `health_check_key` was `arq:health-check:<queue>`).
    pub health_check_key: String,
}

/// `worker_settings(queue)`.
pub fn spec(queue: &str) -> Result<QueueSpec, UnknownQueue> {
    if !QUEUES.contains(&queue) {
        return Err(UnknownQueue(queue.to_owned()));
    }
    let crons = match queue {
        "default" => vec![
            CronJob {
                name: "cron:verify_integrity_task",
                task: CronTask::VerifyIntegrity,
                schedule: CronSchedule {
                    weekday: Some(6),
                    hour: Some(3),
                    minute: Some(0),
                    ..CronSchedule::default()
                },
                run_at_startup: false,
                unique: true,
            },
            // Every minute, so that a token's time is close to the capture's. Without a configured
            // authority it does nothing.
            CronJob {
                name: "cron:stamp_evidence",
                task: CronTask::StampEvidence,
                schedule: CronSchedule { second: Some(40), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
            // Off the hour, when bulk downloads crowd. Nothing is due until the operator has loaded a
            // collection.
            CronJob {
                name: "cron:refresh_sanctions",
                task: CronTask::RefreshSanctions,
                schedule: CronSchedule { hour: Some(4), minute: Some(23), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
            CronJob {
                name: "cron:run_monitors",
                task: CronTask::RunMonitors,
                schedule: CronSchedule { second: Some(10), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
            // Apart from the monitors: it reads what the collector stored and starts nothing.
            CronJob {
                name: "cron:watch_areas",
                task: CronTask::WatchAreas,
                schedule: CronSchedule { second: Some(5), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
            // Soon after the monitors, whose alerts it reads, and apart from them: a rule that can't
            // start anything doesn't hold up a check.
            CronJob {
                name: "cron:run_rules",
                task: CronTask::RunRules,
                schedule: CronSchedule { second: Some(15), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
            // Apart from the monitors: a slow webhook doesn't hold up a check.
            CronJob {
                name: "cron:push_alerts",
                task: CronTask::PushAlerts,
                schedule: CronSchedule { second: Some(25), ..CronSchedule::default() },
                run_at_startup: false,
                unique: true,
            },
        ],
        // Rounds run here; one worker sweeping is enough.
        "ai" => vec![CronJob {
            name: "cron:advance_investigations_task",
            task: CronTask::AdvanceInvestigations,
            schedule: CronSchedule { second: Some(20), ..CronSchedule::default() },
            run_at_startup: false,
            unique: true,
        }],
        _ => Vec::new(),
    };
    Ok(QueueSpec {
        queue: queue.to_owned(),
        max_jobs: if queue == "browser" { 1 } else { 10 },
        tiles: queue == "default",
        plans: queue == "ai",
        questions: queue == "ai",
        crons,
        job_timeout: JOB_TIMEOUT,
        health_check_key: format!("heimdall:health-check:{queue}"),
    })
}
