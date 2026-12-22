//! The geolocation agent runtime (13 §4, §6; GEO-011, GEO-014; ADR-0033). Port of `jobs/agent.py`.
//!
//! An investigation runs in rounds. A round is one run of the agent adapter
//! (`HEIMDALL_GEOINT__AGENT_ADAPTER`), started here as an ordinary job. Through
//! `ctx.geoint.finish_round` the round says which tools it wants and whether it is done. When its
//! job has finished, each tool call is checked (tool list, installed and enabled, input, the
//! outside-tool gate, the budget) and becomes one more ordinary job; when those have finished,
//! their results go into the trail for the next round, and on autopilot the next round is queued.
//!
//! Who moves it along: [`AgentRuntime::advance`], which whoever sees a change calls. The worker
//! calls it when a job of an investigation ends (through `heimdall_jobs::agent::AgentHook`), the
//! API when the operator acts, and [`AgentRuntime::sweep`] in the worker for anything a crash left
//! behind. Every change happens in one transaction that holds the investigation's row lock and
//! reads the state fresh, so calling `advance` twice, or from two workers at once, does the work
//! once: no round is queued twice and no result is recorded twice.
//!
//! Lock order, the same everywhere so two transactions can't wait on each other: investigation row,
//! job rows, run rows, then the audit log's lock. A transaction that cancels jobs therefore locks
//! them before it writes its first audit entry ([`lock_jobs`]). Job and run rows are locked
//! `FOR NO KEY UPDATE`, which a run's own inserts (events, results, evidence referring to the job)
//! don't wait for.

use std::sync::Arc;

use heimdall_adapter_sdk::Registry;
use heimdall_core::config::Settings;
use heimdall_geoint::routes::GeointRoutes;
use heimdall_geoint::service::{self, GeointError, Investigation, Live, NewCaseInvestigation};
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::vocab::CASE_OUTSIDE_TOOLS;
use heimdall_geoint_types::{
    AgentState, Budget, CallState, InvestigationView, MAX_CALLS_PER_ROUND, OutsideTools, Phase, PrivateKind,
    PrivateValue, ReleasedValue, ToolApproval, ToolBox, ToolCall, ToolEvidence, ToolOffer, ToolResult,
    ToolStatus, Usage, Wait, WaitReason,
};
use heimdall_jobs::Enqueuer;
use heimdall_jobs::error::JobError;
use heimdall_jobs::models::{self, AdapterRun, Job, RunEvent, is_terminal_job};
use heimdall_jobs::service::{JobRequest, StagedJob, launch_job, stage_cancel, stage_job};
use heimdall_jobs::{adapter_state::adapter_state, events, signals};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::{Acquire, PgConnection};

use crate::guard::private::Private;
use crate::guard::{self, case};
use crate::rules::{self, DETAIL_CHARS, EVIDENCE_MAX, RESULTS_MAX, cut};
use crate::session::budget::{self, Spend};
use crate::session::recover;

mod plan;

pub use plan::PlanDecision;

/// A round's job recipe.
pub const ROUND_RECIPE: &str = "geolocate_round";
/// A tool call's job recipe.
pub const TOOL_RECIPE: &str = "geolocate_tool";
const OPERATOR: &str = "operator";
/// Autopilot: the runtime itself queued it.
const SYSTEM: &str = "system";

pub type Result<T, E = GeointError> = std::result::Result<T, E>;

pub(crate) fn refused(status: u16, detail: impl Into<String>) -> GeointError {
    GeointError::new(status, detail)
}

pub(crate) fn internal(e: impl std::fmt::Display) -> GeointError {
    GeointError::Internal(e.to_string())
}

/// The agent no longer runs on these (13 §7).
pub(crate) fn is_final(status: &str) -> bool {
    status == "confirmed" || status == "closed"
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn to_map<T: serde::Serialize>(value: &T) -> Result<Map<String, Value>> {
    Ok(object(serde_json::to_value(value).map_err(internal)?))
}

fn now() -> PyDateTime {
    PyDateTime::from_offset(models::now())
}

/// A job refusal as the reference words it (`_why`): the detail, then each field error's message.
fn why(err: &JobError) -> Option<String> {
    match err {
        JobError::Refused { detail, errors, .. } => {
            let mut parts = vec![detail.clone()];
            parts.extend(errors.iter().map(|e| e.msg.clone()));
            Some(parts.join("; "))
        }
        _ => None,
    }
}

fn job_failure(err: JobError) -> GeointError {
    match err {
        JobError::Database(e) => GeointError::Database(e),
        JobError::Audit(e) => GeointError::Audit(e),
        other => internal(other),
    }
}

/// What happens once the transaction has committed.
#[derive(Default)]
struct Post {
    staged: Vec<StagedJob>,
    events: Vec<(RunEvent, Option<String>)>,
    cancels: Vec<String>,
}

/// The case columns the runtime reads.
struct CaseRow {
    noisy_actions: bool,
    llm_policy: String,
}

/// One runtime transaction: the locked investigation, its parsed state, and what to do after.
struct Tx<'c> {
    conn: &'c mut PgConnection,
    inv: Investigation,
    case: CaseRow,
    st: AgentState,
    used: Usage,
    budget: Budget,
    /// What an investigation that has had a session may still spend (AI-012): it takes the place of
    /// the limits in `budget`.
    session: Option<Spend>,
    /// What is private in the case, read for the first call that leaves the machine.
    private: Option<Private>,
    post: Post,
}

impl Tx<'_> {
    async fn step(
        &mut self,
        kind: &str,
        payload: Map<String, Value>,
        job_id: Option<&str>,
        run_id: Option<&str>,
    ) -> Result<()> {
        let live = Live { clues: &[], candidates: &[] };
        service::add_step(self.conn, &mut self.inv, kind, payload, run_id, job_id, &live).await?;
        Ok(())
    }

    fn snapshot(&self) -> Result<(String, Value, Value)> {
        Ok((
            self.inv.status.clone(),
            serde_json::to_value(&self.st).map_err(internal)?,
            serde_json::to_value(self.used).map_err(internal)?,
        ))
    }

    /// `save`: the agent state and use, written with the status and a new `updated_at`.
    async fn save(&mut self) -> Result<()> {
        self.inv.agent = serde_json::to_value(&self.st).map_err(internal)?;
        self.inv.used = to_map(&self.used)?;
        self.inv.updated_at = models::now();
        sqlx::query!(
            "UPDATE geoint.investigation SET agent = $2, used = $3, status = $4, updated_at = $5 WHERE id = $1",
            self.inv.id,
            self.inv.agent,
            Value::Object(self.inv.used.clone()),
            self.inv.status,
            self.inv.updated_at,
        )
        .execute(&mut *self.conn)
        .await?;
        Ok(())
    }

    fn spent(&self, what: &str) -> String {
        let (used, max) = match what {
            "rounds" => (self.used.rounds, self.budget.max_rounds),
            "tool_calls" => (self.used.tool_calls, self.budget.max_tool_calls),
            _ => (self.used.input_tokens, self.budget.max_input_tokens),
        };
        format!("{used} of {max} {} used", what.replace('_', " "))
    }

    fn clear_wait(&mut self) {
        self.st.wait = None;
        self.inv.status = "running".to_owned();
    }
}

/// An operation of the runtime, run in [`AgentRuntime::run`]'s transaction.
enum Op {
    Start,
    /// By a rule of the operator's.
    StartUnattended,
    Next,
    Pause,
    Resume,
    Cancel,
    Allow,
    Withdraw,
    /// These held calls may send the private details they were held for.
    Release(Vec<String>),
    /// The operator approves the proposed plan of a case investigation, or sends it back.
    Decide(PlanDecision),
    Finish(heimdall_jobs::agent::RoundEnd),
    Advance,
}

/// The runtime, on a process's resources.
#[derive(Clone)]
pub struct AgentRuntime {
    pub(crate) db: Database,
    pub(crate) redis: ConnectionManager,
    pub(crate) enqueuer: Arc<dyn Enqueuer>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) settings: Arc<Settings>,
}

impl AgentRuntime {
    pub fn new(
        db: Database,
        redis: ConnectionManager,
        enqueuer: Arc<dyn Enqueuer>,
        registry: Arc<Registry>,
        settings: Arc<Settings>,
    ) -> Self {
        Self { db, redis, enqueuer, registry, settings }
    }

    // ---------- the operator (API) ----------

    /// Run the agent in the investigation's mode: autopilot goes on to a shortlist, step mode runs
    /// one round.
    pub async fn start(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Start).await
    }

    /// Run exactly one more round, then wait, whatever the mode. The held calls it waits for are
    /// dropped: the operator chose to go on without them.
    pub async fn next_round(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Next).await
    }

    /// Start nothing new. Jobs in flight finish and their results are kept.
    pub async fn pause(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Pause).await
    }

    /// Carry on after a pause or a wait. Like `next_round`, it goes on without held calls.
    pub async fn resume(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Resume).await
    }

    /// Stop now: the round and tool jobs in flight are cancelled (CORE-005), calls that hadn't
    /// started are dropped, and the investigation is `open` again.
    pub async fn cancel(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Cancel).await
    }

    /// The one approval per investigation (13 §6): from now on its outside tools run without
    /// asking, and calls that were held for it start.
    pub async fn allow_outside_tools(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Allow).await
    }

    /// Take the approval back: outside tool jobs in flight are cancelled, and the next outside call
    /// waits for the operator again.
    pub async fn withdraw_outside_tools(&self, investigation_id: &str) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Withdraw).await
    }

    /// Let calls that were held for private details of the case send them (AI-013). The same details may
    /// go to the same tool again in this investigation without asking.
    pub async fn release_held(
        &self,
        investigation_id: &str,
        calls: Vec<String>,
    ) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Release(calls)).await
    }

    /// Open an investigation on a goal or a text of the case (AI-009, GEO-026). Its agent runs once it is
    /// started, and asks for approval of its plan before any tool does.
    pub async fn open_case_investigation(
        &self,
        case_id: &str,
        new: &NewCaseInvestigation,
    ) -> Result<InvestigationView> {
        let mut tx = self.db.begin().await?;
        let budget = GeointRoutes::budget_of(&self.settings.geoint);
        let inv = service::create_case_investigation(&mut tx, case_id, new, &budget).await?;
        let view = inv.view()?;
        tx.commit().await?;
        Ok(view)
    }

    /// The case's investigations of a goal or a text.
    pub async fn case_investigations(&self, case_id: &str) -> Result<Vec<InvestigationView>> {
        let mut conn = self.db.acquire().await?;
        let found = service::list_case_investigations(&mut conn, case_id).await?;
        found.iter().map(Investigation::view).collect()
    }

    /// Decide on the plan a case investigation waits with (AI-009). Until one is approved none of its
    /// tools runs, and after that only the tools the plan names.
    pub async fn decide_plan(
        &self,
        investigation_id: &str,
        decision: PlanDecision,
    ) -> Result<InvestigationView> {
        self.run(investigation_id, Op::Decide(decision)).await
    }

    /// What the agent is offered now and what is left of the budget (`ctx.geoint.tools`). With
    /// `case_id`, an investigation of another case is not found.
    pub async fn tools(&self, investigation_id: &str, case_id: Option<&str>) -> Result<ToolBox> {
        let mut conn = self.db.acquire().await?;
        let inv = service::get_investigation(&mut conn, investigation_id).await?;
        if case_id.is_some_and(|c| c != inv.case_id) {
            return Err(refused(404, "investigation not found"));
        }
        let case = read_case(&mut conn, &inv.case_id).await?;
        let mut st = parse_agent(&inv.agent)?;
        let (used, budget) = (parse_used(&inv.used)?, parse_budget(&inv.budget)?);
        let used = count_ledger(&mut conn, &inv.id, &mut st, used).await?; // this round's calls so far
        Ok(ToolBox {
            round: st.round,
            mode: inv.mode.clone(),
            tools: self.offers(&mut conn, &case, &st, inv.goal.is_some()).await?,
            outside_tools: st.outside_tools,
            rounds_left: (budget.max_rounds - used.rounds).max(0),
            tool_calls_left: (budget.max_tool_calls - used.tool_calls).max(0),
            input_tokens_left: (budget.max_input_tokens - used.input_tokens).max(0),
        })
    }

    // ---------- the round (ctx.geoint) ----------

    /// What the current round asks for. Nothing starts until its job has finished, so a retried
    /// run that calls this again simply replaces what it said the first time.
    pub async fn finish_round(&self, end: heimdall_jobs::agent::RoundEnd) -> Result<()> {
        let id = end.investigation_id.clone();
        self.run(&id, Op::Finish(end)).await.map(|_| ())
    }

    // ---------- whoever sees a change ----------

    /// Move the investigation along if something it waits for has happened. Safe to call at any
    /// time and from anywhere; does nothing when there is nothing to do.
    pub async fn advance(&self, investigation_id: &str) -> Result<()> {
        match self.run(investigation_id, Op::Advance).await {
            Ok(_) => Ok(()),
            // Deleted with its case: nothing to advance.
            Err(GeointError::Refused { status: 404, .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Advance every investigation the agent has something in flight for (or that is `running`):
    /// picks up one whose job ended, or that was closed, while no worker was there to see it.
    /// Returns how many it looked at.
    pub async fn sweep(&self) -> Result<usize> {
        let ids = {
            let mut conn = self.db.acquire().await?;
            sqlx::query_scalar!(
                "SELECT id FROM geoint.investigation
                 WHERE status = 'running' OR agent->>'phase' IN ('round', 'tools') ORDER BY id"
            )
            .fetch_all(&mut *conn)
            .await?
        };
        for id in &ids {
            if let Err(e) = self.advance(id).await {
                tracing::error!(investigation_id = %id, error = %e, "agent.sweep_failed");
            }
        }
        if let Err(e) = recover::requeue(self).await {
            tracing::error!(error = %e, "session.recover_failed");
        }
        Ok(ids.len())
    }

    // ---------- the state machine ----------

    /// Starts the agent in the caller's transaction, for a start that isn't the operator's (CORE-016).
    /// The caller launches the first round after the commit.
    pub(crate) async fn start_unattended(
        &self,
        conn: &mut PgConnection,
        investigation_id: &str,
    ) -> Result<StagedJob> {
        let (_, mut post) = self.change(conn, investigation_id, Op::StartUnattended).await?;
        post.staged.pop().ok_or_else(|| internal("a started agent has no round"))
    }

    async fn run(&self, investigation_id: &str, op: Op) -> Result<InvestigationView> {
        let mut db_tx = self.db.begin().await?;
        let (view, post) = self.change(&mut db_tx, investigation_id, op).await?;
        db_tx.commit().await?;
        events::publish_all(&self.redis, &post.events).await.map_err(internal)?;
        for job_id in &post.cancels {
            // Running runs see this within a second.
            signals::request_cancel(&self.redis, job_id).await.map_err(internal)?;
        }
        for staged in &post.staged {
            launch_job(&self.redis, self.enqueuer.as_ref(), staged).await.map_err(internal)?;
        }
        Ok(view)
    }

    /// Does `op` in the caller's transaction, and says what is left to do once it has committed.
    async fn change(
        &self,
        conn: &mut PgConnection,
        investigation_id: &str,
        op: Op,
    ) -> Result<(InvestigationView, Post)> {
        let inv = service::locked(conn, investigation_id).await?;
        let case = read_case(conn, &inv.case_id).await?;
        let st = parse_agent(&inv.agent)?;
        let used = parse_used(&inv.used)?;
        let budget = parse_budget(&inv.budget)?;
        let session = budget::of_investigation(conn, &self.settings, &inv.id).await?;
        let mut tx = Tx { conn, inv, case, st, used, budget, session, private: None, post: Post::default() };
        let before = tx.snapshot()?;
        tx.used = count_ledger(tx.conn, &tx.inv.id.clone(), &mut tx.st, tx.used).await?;
        self.apply(&mut tx, op).await?;
        if before != tx.snapshot()? {
            tx.save().await?;
        }
        Ok((tx.inv.view()?, tx.post))
    }

    async fn apply(&self, tx: &mut Tx<'_>, op: Op) -> Result<()> {
        match op {
            Op::Start => {
                operable(tx)?;
                if tx.st.phase != Phase::Idle {
                    return Err(refused(409, "the agent is already running"));
                }
                tx.st.once = false;
                tx.st.paused = false;
                let mut details = Map::new();
                details.insert("mode".into(), json!(tx.inv.mode));
                self.operator(tx, "agent.start", details).await?;
                self.start_round(tx, OPERATOR, true).await
            }
            Op::StartUnattended => {
                operable(tx)?;
                if tx.st.phase != Phase::Idle {
                    return Err(refused(409, "the agent is already running"));
                }
                let payload = object(json!({"event": "started", "by": "rule", "mode": tx.inv.mode}));
                tx.step("runtime", payload, None, None).await?;
                self.start_round(tx, SYSTEM, true).await
            }
            Op::Next => {
                operable(tx)?;
                if tx.st.phase == Phase::Round || tx.st.calls.iter().any(|c| c.state == CallState::Running) {
                    return Err(refused(409, "the agent is still running; wait for it, or pause it"));
                }
                plan::undecided(tx)?;
                tx.st.once = true;
                let details = go_on_without(tx).await?;
                self.operator(tx, "agent.next", details).await?;
                self.continue_(tx).await
            }
            Op::Pause => {
                operable(tx)?;
                if tx.st.paused {
                    return Err(refused(409, "the agent is already paused"));
                }
                if tx.st.phase == Phase::Idle {
                    return Err(refused(409, "the agent isn't running"));
                }
                tx.st.paused = true;
                self.operator(tx, "agent.pause", Map::new()).await?;
                self.advance_(tx).await
            }
            Op::Resume => {
                operable(tx)?;
                if !(tx.st.paused || tx.inv.status == "waiting") {
                    return Err(refused(
                        409,
                        format!("nothing to resume: the investigation is {}", tx.inv.status),
                    ));
                }
                if !tx.st.paused {
                    plan::undecided(tx)?;
                    tx.st.once = false;
                }
                let details = go_on_without(tx).await?;
                self.operator(tx, "agent.resume", details).await?;
                self.continue_(tx).await
            }
            Op::Cancel => {
                if tx.st.phase == Phase::Idle {
                    return Err(refused(409, "the agent isn't running"));
                }
                let ids = in_flight(tx);
                let mut jobs = lock_jobs(tx.conn, &ids).await?;
                let cancelled = self.stop(tx, &mut jobs, "cancelled by the operator").await?;
                if !is_final(&tx.inv.status) {
                    tx.inv.status = "open".to_owned();
                }
                let mut details = Map::new();
                details.insert("round".into(), json!(tx.st.round));
                details.insert("jobs".into(), json!(cancelled));
                self.operator(tx, "agent.cancel", details).await
            }
            Op::Allow => {
                operable(tx)?;
                if !tx.case.noisy_actions {
                    return Err(refused(
                        409,
                        "noisy actions are off for this case, so outside tools aren't offered; turn them on",
                    ));
                }
                if tx.st.outside_tools == OutsideTools::Allowed {
                    return Err(refused(409, "outside tools are already allowed for this investigation"));
                }
                tx.st.outside_tools = OutsideTools::Allowed;
                tx.st.outside_tools_allowed_at = Some(now());
                let offers = self.offers(tx.conn, &tx.case, &tx.st, tx.inv.goal.is_some()).await?;
                let mut details = Map::new();
                details.insert(
                    "tools".into(),
                    json!(
                        offers
                            .iter()
                            .filter(|o| o.approval != ToolApproval::Auto)
                            .map(|o| o.tool.clone())
                            .collect::<Vec<_>>()
                    ),
                );
                details.insert(
                    "held".into(),
                    json!(
                        tx.st
                            .calls
                            .iter()
                            .filter(|c| c.state == CallState::Held && c.outside)
                            .map(|c| c.id.clone())
                            .collect::<Vec<_>>()
                    ),
                );
                self.operator(tx, "outside_tools.allow", details).await?;
                if tx.st.phase == Phase::Tools {
                    if tx.st.wait.as_ref().is_some_and(|w| w.reason == WaitReason::OutsideTools) {
                        tx.clear_wait();
                    }
                    self.advance_(tx).await?;
                }
                Ok(())
            }
            Op::Withdraw => {
                operable(tx)?;
                let planned = plan::withdraw_outside(&mut tx.st);
                if tx.st.outside_tools != OutsideTools::Allowed && !planned {
                    return Err(refused(409, "outside tools aren't allowed for this investigation"));
                }
                let outside: Vec<ToolCall> = tx
                    .st
                    .calls
                    .iter()
                    .filter(|c| c.state == CallState::Running && c.outside)
                    .cloned()
                    .collect();
                let ids: Vec<String> = outside.iter().filter_map(|c| c.job_id.clone()).collect();
                let mut jobs = lock_jobs(tx.conn, &ids).await?;
                for c in &outside {
                    let detail = "the operator withdrew outside tools".to_owned();
                    record(tx, c, ToolStatus::Cancelled, detail, None).await?;
                }
                let cancelled = self.cancel_jobs(tx, &mut jobs).await?;
                tx.st.calls.retain(|c| !outside.contains(c));
                tx.st.outside_tools = OutsideTools::Ask;
                tx.st.outside_tools_allowed_at = None;
                let mut details = Map::new();
                details.insert("jobs".into(), json!(cancelled));
                self.operator(tx, "outside_tools.withdraw", details).await?;
                if tx.st.phase == Phase::Tools {
                    self.advance_(tx).await?;
                }
                Ok(())
            }
            Op::Release(ids) => {
                operable(tx)?;
                let holds = |c: &&ToolCall| c.state == CallState::Held && !c.private.is_empty();
                let held: Vec<ToolCall> =
                    tx.st.calls.iter().filter(holds).filter(|c| ids.contains(&c.id)).cloned().collect();
                if let Some(id) = ids.iter().find(|id| !held.iter().any(|c| c.id == **id)) {
                    return Err(refused(
                        409,
                        format!("call {id} isn't held for private details of the case"),
                    ));
                }
                for c in &held {
                    for value in &c.private {
                        let released = ReleasedValue { tool: c.tool.clone(), value: value.value.clone() };
                        if !tx.st.released.contains(&released) {
                            tx.st.released.push(released);
                        }
                    }
                }
                // What was released is in the trail with the wait; the audit log says of which kind it was.
                let released: Vec<Value> = held
                    .iter()
                    .map(|c| json!({"call_id": c.id, "tool": c.tool, "kinds": kinds(c)}))
                    .collect();
                self.operator(tx, "private.release", object(json!({"calls": released}))).await?;
                if tx.st.phase == Phase::Tools {
                    if tx.st.wait.as_ref().is_some_and(|w| w.reason == WaitReason::PrivateValues) {
                        tx.clear_wait();
                    }
                    self.advance_(tx).await?;
                }
                Ok(())
            }
            Op::Decide(decision) => {
                operable(tx)?;
                self.decide(tx, decision).await
            }
            Op::Finish(end) => end_round(&tx.inv, &mut tx.st, end),
            Op::Advance => {
                if tx.st.phase == Phase::Idle {
                    return Ok(());
                }
                if is_final(&tx.inv.status) {
                    // Confirmed or closed while it ran: the agent is out.
                    let ids = in_flight(tx);
                    let mut jobs = lock_jobs(tx.conn, &ids).await?;
                    let reason = tx.inv.status.clone();
                    let cancelled =
                        self.stop(tx, &mut jobs, &format!("the investigation is {reason}")).await?;
                    let payload = object(json!({"event": "stopped", "reason": reason, "jobs": cancelled}));
                    return tx.step("runtime", payload, None, None).await;
                }
                self.advance_(tx).await
            }
        }
    }

    /// An operator decision about the agent: audited, and an `operator` step in the trail.
    async fn operator(&self, tx: &mut Tx<'_>, action: &str, details: Map<String, Value>) -> Result<()> {
        // The operator's own words are in the trail only, as those of a note are.
        let mut logged = details.clone();
        logged.remove("text");
        audit::append(
            tx.conn,
            Entry::new(OPERATOR, format!("geoint.{action}"))
                .case(&tx.inv.case_id)
                .subject("investigation", &tx.inv.id)
                .details(logged),
        )
        .await?;
        let mut payload = Map::new();
        payload.insert("action".into(), json!(action));
        payload.extend(details);
        tx.step("operator", payload, None, None).await
    }

    async fn wait(&self, tx: &mut Tx<'_>, reason: WaitReason, detail: &str, tools: &[String]) -> Result<()> {
        if tx.inv.status == "waiting"
            && tx.st.wait.as_ref().is_some_and(|w| w.reason == reason && w.tools == tools)
        {
            return Ok(()); // already waiting for exactly this
        }
        tx.st.wait = Some(Wait { reason, detail: detail.to_owned(), tools: tools.to_vec(), since: now() });
        tx.inv.status = "waiting".to_owned();
        let mut payload = Map::new();
        payload.insert("event".into(), json!("waiting"));
        payload.insert("reason".into(), json!(reason.as_str()));
        payload.insert("round".into(), json!(tx.st.round));
        if !detail.is_empty() {
            payload.insert("detail".into(), json!(detail));
        }
        let approval = reason == WaitReason::OutsideTools;
        if approval || reason == WaitReason::PrivateValues {
            payload.insert("tools".into(), json!(tools));
            let held: Vec<Value> = tx
                .st
                .calls
                .iter()
                .filter(|c| c.state == CallState::Held && needs_approval(&tx.st, c) == approval)
                .map(|c| {
                    let mut call =
                        json!({"call_id": c.id, "tool": c.tool, "input": c.input, "reason": c.reason});
                    if !c.private.is_empty() {
                        call["private"] = json!(c.private);
                    }
                    call
                })
                .collect();
            payload.insert("calls".into(), Value::Array(held));
        }
        if let Some(plan) = tx.st.proposed_plan.as_ref().filter(|_| reason == WaitReason::Plan) {
            payload.insert("plan".into(), json!(plan));
        }
        tx.step("runtime", payload, None, None).await
    }

    async fn continue_(&self, tx: &mut Tx<'_>) -> Result<()> {
        tx.st.paused = false;
        if tx.st.phase == Phase::Idle {
            return self.start_round(tx, OPERATOR, true).await;
        }
        tx.clear_wait();
        self.advance_(tx).await
    }

    async fn advance_(&self, tx: &mut Tx<'_>) -> Result<()> {
        if tx.st.phase == Phase::Round {
            let job = match &tx.st.round_job_id {
                Some(id) => models::get_job(tx.conn, id).await?,
                None => None,
            };
            if job.as_ref().is_some_and(|j| !is_terminal_job(&j.status)) {
                return Ok(()); // still running (or queued again for a retry)
            }
            if job.as_ref().is_none_or(|j| j.status != "succeeded") {
                return self.round_failed(tx, job.as_ref()).await;
            }
            tx.st.phase = Phase::Tools;
        }
        if tx.st.phase != Phase::Tools {
            return Ok(());
        }
        self.tools_pass(tx).await?;
        if tx.st.calls.iter().any(|c| c.state == CallState::Running) {
            tx.clear_wait();
            return Ok(());
        }
        if tx.st.paused {
            return self.wait(tx, WaitReason::Paused, "", &[]).await;
        }
        for (reason, approval) in [(WaitReason::OutsideTools, true), (WaitReason::PrivateValues, false)] {
            let held = tx.st.calls.iter().filter(|c| c.state == CallState::Held);
            let mut held: Vec<String> =
                held.filter(|c| needs_approval(&tx.st, c) == approval).map(|c| c.tool.clone()).collect();
            if !held.is_empty() {
                held.sort();
                held.dedup();
                return self.wait(tx, reason, "", &held).await;
            }
        }
        if tx.st.proposed_plan.is_some() {
            return self.wait_for_plan(tx).await;
        }
        // Every call of the round has its result: the round is over.
        tx.st.phase = Phase::Idle;
        tx.st.calls.clear();
        if let Some(done) = tx.st.done.clone() {
            self.wait(tx, WaitReason::Done, &done, &[]).await
        } else if tx.st.budget_stop {
            let detail = tx.spent("tool_calls");
            self.wait(tx, WaitReason::BudgetToolCalls, &detail, &[]).await
        } else if tx.st.once || tx.inv.mode == "step" {
            self.wait(tx, WaitReason::Step, "", &[]).await
        } else {
            self.start_round(tx, SYSTEM, false).await
        }
    }

    async fn round_failed(&self, tx: &mut Tx<'_>, job: Option<&Job>) -> Result<()> {
        let run = match job {
            Some(job) => sqlx::query!(
                "SELECT id, error_class, error_message FROM jobs.adapter_run WHERE job_id = $1 ORDER BY id LIMIT 1",
                job.id
            )
            .fetch_optional(&mut *tx.conn)
            .await?
            .map(|r| (r.id, r.error_class, r.error_message)),
            None => None,
        };
        let status = job.map_or("failed", |j| j.status.as_str()).to_owned();
        let error = match &run {
            Some((_, _, message)) => cut(message.as_deref(), DETAIL_CHARS),
            None => cut(Some("the round's job no longer exists"), DETAIL_CHARS),
        };
        tx.st.phase = Phase::Idle;
        tx.st.calls.clear();
        tx.st.done = None;
        tx.st.proposed_plan = None;
        let mut payload = Map::new();
        payload.insert("event".into(), json!("round_failed"));
        payload.insert("round".into(), json!(tx.st.round));
        payload.insert("status".into(), json!(status));
        if let Some((_, Some(class), _)) = &run
            && !class.is_empty()
        {
            payload.insert("error_class".into(), json!(class));
        }
        if !error.is_empty() {
            payload.insert("error".into(), json!(error));
        }
        let round_job = tx.st.round_job_id.clone();
        let run_id = run.as_ref().map(|r| r.0.clone());
        tx.step("runtime", payload, round_job.as_deref(), run_id.as_deref()).await?;
        let detail = if error.is_empty() { format!("round {} was {status}", tx.st.round) } else { error };
        self.wait(tx, WaitReason::RoundFailed, &detail, &[]).await
    }

    /// Stages a job in a savepoint: a refused job leaves no rows behind. A refusal is `Ok(Err(why))`.
    async fn stage(
        &self,
        tx: &mut Tx<'_>,
        req: &JobRequest,
    ) -> Result<std::result::Result<StagedJob, String>> {
        let mut savepoint = tx.conn.begin().await?;
        match stage_job(&mut savepoint, &self.registry, req).await {
            Ok(staged) => {
                savepoint.commit().await?;
                Ok(Ok(staged))
            }
            Err(e) => {
                savepoint.rollback().await?;
                match why(&e) {
                    Some(why) => Ok(Err(why)),
                    None => Err(job_failure(e)),
                }
            }
        }
    }

    /// Queue the next round if the budget and the case allow it. `strict` (the operator asked for
    /// exactly this): a refusal is an error and nothing changes. Otherwise the investigation waits.
    async fn start_round(&self, tx: &mut Tx<'_>, actor: &str, strict: bool) -> Result<()> {
        let mut refusal: Option<(WaitReason, String)> = None;
        if let Some(spend) = &tx.session {
            refusal = spend.exhausted();
        } else if let Some(over) =
            budget::of_rounds(tx.conn, &self.settings, &tx.inv.id, tx.case.llm_policy == "hosted")
                .await?
                .and_then(|spend| spend.exhausted())
        {
            refusal = Some(over);
        } else if tx.used.rounds >= tx.budget.max_rounds {
            refusal = Some((WaitReason::BudgetRounds, tx.spent("rounds")));
        } else if tx.used.input_tokens >= tx.budget.max_input_tokens {
            refusal = Some((WaitReason::BudgetInputTokens, tx.spent("input_tokens")));
        }
        if refusal.is_none() && tx.case.llm_policy == "disabled" {
            refusal = Some((
                WaitReason::RoundFailed,
                "AI is off for this case (llm_policy is disabled)".to_owned(),
            ));
        }
        let mut staged = None;
        if refusal.is_none() {
            let geoint = &self.settings.geoint;
            let agent =
                if tx.inv.goal.is_some() { &geoint.case_agent_adapter } else { &geoint.agent_adapter };
            let agent = agent.clone();
            let mut input = Map::new();
            input.insert("investigation_id".into(), json!(tx.inv.id));
            input.insert("round".into(), json!(tx.st.round + 1));
            let req = JobRequest {
                case_id: tx.inv.case_id.clone(),
                adapters: vec![agent.clone()],
                input,
                each: None,
                recipe: Some(ROUND_RECIPE.to_owned()),
                actor: Some(actor.to_owned()),
                investigation_id: Some(tx.inv.id.clone()),
            };
            match self.stage(tx, &req).await? {
                Ok(s) => staged = Some(s),
                Err(why) => {
                    refusal = Some((
                        WaitReason::RoundFailed,
                        format!("the agent adapter {agent} can't run: {why}"),
                    ));
                }
            }
        }
        let Some(staged) = staged else {
            let (reason, detail) = refusal.unwrap_or((WaitReason::RoundFailed, String::new()));
            if strict {
                let unpriced = tx.session.as_ref().is_some_and(|s| s.unpriced.is_some());
                let why = if reason.as_str().contains("budget") && !unpriced {
                    format!("{detail}; raise the budget to go on")
                } else {
                    detail
                };
                return Err(refused(409, why));
            }
            return self.wait(tx, reason, &detail, &[]).await;
        };
        let job_id = staged.job.id.clone();
        tx.post.staged.push(staged);
        tx.used.rounds += 1;
        tx.st.round += 1;
        tx.st.phase = Phase::Round;
        tx.st.round_job_id = Some(job_id);
        tx.st.calls.clear();
        tx.st.done = None;
        tx.st.budget_stop = false;
        tx.clear_wait();
        Ok(())
    }

    /// Record every call whose job has ended, and start every call that may start now.
    async fn tools_pass(&self, tx: &mut Tx<'_>) -> Result<()> {
        let calls = std::mem::take(&mut tx.st.calls);
        let mut pending = Vec::new();
        for mut c in calls {
            if c.state == CallState::Running {
                let job = match &c.job_id {
                    Some(id) => models::get_job(tx.conn, id).await?,
                    None => None,
                };
                match job {
                    None => {
                        record(tx, &c, ToolStatus::Failed, "its job no longer exists".into(), None).await?
                    }
                    Some(job) if is_terminal_job(&job.status) => record_job(tx, &c, &job).await?,
                    Some(_) => pending.push(c),
                }
            } else if tx.st.paused || self.dispatch(tx, &mut c).await? {
                pending.push(c);
            }
        }
        tx.st.calls = pending;
        Ok(())
    }

    /// Start the call as a job, or hold it for the operator (both: true), or refuse it with the
    /// reason as its result (false). The one place where a tool call becomes a job, in rounds and
    /// sessions alike.
    async fn dispatch(&self, tx: &mut Tx<'_>, c: &mut ToolCall) -> Result<bool> {
        let case = tx.inv.goal.is_some();
        let reg = self.registry.get(&c.tool);
        let Some(reg) = reg.filter(|_| rules::is_offered(&c.tool, case)) else {
            return refuse(tx, c, format!("{} is not a tool on offer", c.tool)).await;
        };
        if case && !tx.st.plan.as_ref().is_some_and(|p| p.step(&c.tool).is_some()) {
            return refuse(tx, c, format!("{} is not in a plan the operator approved", c.tool)).await;
        }
        let state = adapter_state(tx.conn, reg).await?;
        if !state.enabled {
            let reason = state.reason.as_deref().unwrap_or("None");
            return refuse(tx, c, format!("{} is off ({reason})", c.tool)).await;
        }
        let valid = match reg.adapter.validate_input(&Value::Object(c.input.clone())) {
            Ok(valid) => valid,
            Err(errors) => {
                let problems: Vec<String> = errors.iter().take(5).map(ToString::to_string).collect();
                let detail = cut(
                    Some(&format!("input rejected by {}: {}", c.tool, problems.join("; "))),
                    DETAIL_CHARS,
                );
                return refuse(tx, c, detail).await;
            }
        };
        c.outside = self.is_outside(&c.tool, case) || reg.adapter.noisy(&valid);
        if c.outside {
            if !tx.case.noisy_actions {
                return refuse(
                    tx,
                    c,
                    "noisy actions are off for this case, so outside tools don't run".into(),
                )
                .await;
            }
            if tx.st.outside_tools == OutsideTools::Declined && !plan::allows_outside(&tx.st, &c.tool) {
                return refuse(tx, c, "outside tools were not allowed for this investigation".into()).await;
            }
        }
        c.private = if c.outside || guard::leaves(reg.adapter.meta()) {
            private_values(tx, &c.tool, &c.input).await?
        } else {
            Vec::new()
        };
        if needs_approval(&tx.st, c) || !c.private.is_empty() {
            c.state = CallState::Held;
            return Ok(true);
        }
        if tx.session.is_none() && tx.used.tool_calls >= tx.budget.max_tool_calls {
            tx.st.budget_stop = true;
            let detail = format!("the tool-call budget is used up ({})", tx.spent("tool_calls"));
            return refuse(tx, c, detail).await;
        }
        let req = JobRequest {
            case_id: tx.inv.case_id.clone(),
            adapters: vec![c.tool.clone()],
            input: c.input.clone(),
            each: None,
            recipe: Some(TOOL_RECIPE.to_owned()),
            actor: Some(SYSTEM.to_owned()),
            investigation_id: Some(tx.inv.id.clone()),
        };
        let staged = match self.stage(tx, &req).await? {
            Ok(staged) => staged,
            Err(why) => return refuse(tx, c, cut(Some(&why), DETAIL_CHARS)).await,
        };
        let job_id = staged.job.id.clone();
        let run_id = staged.runs.first().map(|r| r.id.clone());
        tx.post.staged.push(staged);
        tx.used.tool_calls += 1;
        c.state = CallState::Running;
        c.job_id = Some(job_id.clone());
        let payload = object(json!({
            "call_id": c.id,
            "round": c.round,
            "tool": c.tool,
            "input": c.input,
            "reason": c.reason,
            "outside": c.outside,
            "requested_by": c.requested_by,
        }));
        tx.step("tool_call", payload, Some(&job_id), run_id.as_deref()).await?;
        Ok(true)
    }

    // ---------- stopping ----------

    async fn cancel_jobs(&self, tx: &mut Tx<'_>, jobs: &mut [(Job, Vec<AdapterRun>)]) -> Result<Vec<String>> {
        let mut cancelled = Vec::new();
        for (job, runs) in jobs.iter_mut() {
            if is_terminal_job(&job.status) {
                continue;
            }
            let mut details = Map::new();
            details.insert("investigation_id".into(), json!(tx.inv.id));
            let events =
                stage_cancel(tx.conn, job, runs, OPERATOR, Some(details)).await.map_err(job_failure)?;
            tx.post.events.extend(events);
            tx.post.cancels.push(job.id.clone());
            cancelled.push(job.id.clone());
        }
        Ok(cancelled)
    }

    /// Cancel what is in flight and drop what hadn't started; each call still gets its result.
    async fn stop(
        &self,
        tx: &mut Tx<'_>,
        jobs: &mut [(Job, Vec<AdapterRun>)],
        detail: &str,
    ) -> Result<Vec<String>> {
        for c in tx.st.calls.clone() {
            record(tx, &c, ToolStatus::Cancelled, detail.to_owned(), None).await?;
        }
        let cancelled = self.cancel_jobs(tx, jobs).await?;
        tx.st.phase = Phase::Idle;
        tx.st.calls.clear();
        tx.st.paused = false;
        tx.st.once = false;
        tx.st.budget_stop = false;
        tx.st.done = None;
        tx.st.wait = None;
        tx.st.proposed_plan = None;
        Ok(cancelled)
    }

    // ---------- tools on offer ----------

    /// Installed adapters that are on and in the tool list. Outside tools are left out when the
    /// case's noisy-actions switch is off, or the operator went on without them. `investigates`: a case
    /// investigation, which has more tools and asks for them with its plan.
    async fn offers(
        &self,
        conn: &mut PgConnection,
        case: &CaseRow,
        st: &AgentState,
        investigates: bool,
    ) -> Result<Vec<ToolOffer>> {
        let mut offers = Vec::new();
        for reg in self.registry.iter() {
            let name = reg.name();
            if !rules::is_offered(name, investigates) || !adapter_state(conn, reg).await?.enabled {
                continue;
            }
            let planned = plan::allows_outside(st, name);
            let approval = if !self.is_outside(name, investigates) {
                ToolApproval::Auto
            } else if !case.noisy_actions || (st.outside_tools == OutsideTools::Declined && !planned) {
                continue;
            } else if st.outside_tools == OutsideTools::Allowed || planned {
                ToolApproval::Allowed
            } else {
                ToolApproval::Needed
            };
            offers.push(ToolOffer {
                tool: name.to_owned(),
                title: reg.adapter.meta().title.clone(),
                approval,
                input_schema: object(reg.adapter.input_schema()),
            });
        }
        Ok(offers)
    }

    /// Whether every run of the tool leaves a trace outside, whatever its input.
    pub(crate) fn is_outside(&self, tool: &str, investigates: bool) -> bool {
        // The tools a case investigation has on top are lookups, except those that are named.
        if investigates && !rules::is_tool(tool) {
            return rules::matches(tool, &CASE_OUTSIDE_TOOLS);
        }
        !rules::is_auto(tool, &self.settings.geoint.auto_tools)
    }
}

/// What the current round asks for, or that it is done: checked, and put into the state.
pub(crate) fn end_round(
    inv: &Investigation,
    st: &mut AgentState,
    end: heimdall_jobs::agent::RoundEnd,
) -> Result<()> {
    if inv.case_id != end.case_id {
        return Err(refused(404, "investigation not found"));
    }
    if is_final(&inv.status) {
        return Err(refused(409, format!("the investigation is {}; the agent can't change it", inv.status)));
    }
    if st.phase != Phase::Round || st.round_job_id.as_deref() != Some(end.job_id.as_str()) {
        return Err(refused(409, "only the investigation's current round can end a round"));
    }
    if end.done.is_some() && !end.tool_calls.is_empty() {
        return Err(refused(422, "a round that is done asks for no more tools"));
    }
    let requests = rules::unique_requests(&end.tool_calls);
    if requests.len() > MAX_CALLS_PER_ROUND {
        return Err(refused(422, format!("a round asks for at most {MAX_CALLS_PER_ROUND} tool calls")));
    }
    let round = st.round;
    st.calls = requests
        .into_iter()
        .enumerate()
        .map(|(n, r)| ToolCall {
            id: rules::call_id(round, n),
            round,
            tool: r.tool,
            input: r.input,
            reason: r.reason,
            outside: false,
            state: CallState::Requested,
            job_id: None,
            requested_by: Some(end.run_id.clone()),
            private: Vec::new(),
        })
        .collect();
    st.done = end.done.map(|d| {
        let d = cut(Some(&d), 1000);
        if d.is_empty() { "done".to_owned() } else { d }
    });
    Ok(())
}

fn operable(tx: &Tx<'_>) -> Result<()> {
    match tx.inv.status.as_str() {
        "closed" => Err(refused(409, "the investigation is closed; reopen it first")),
        "confirmed" => Err(refused(409, "the investigation is confirmed; the agent no longer runs on it")),
        _ => Ok(()),
    }
}

/// Whether the call waits for the approval of outside tools; a held call that doesn't is held for what is
/// private in it.
fn needs_approval(st: &AgentState, c: &ToolCall) -> bool {
    c.outside && st.outside_tools == OutsideTools::Ask && !plan::allows_outside(st, &c.tool)
}

/// What a call with this input would send of the case that the operator hasn't released for this tool.
async fn private_values(
    tx: &mut Tx<'_>,
    tool: &str,
    input: &Map<String, Value>,
) -> Result<Vec<PrivateValue>> {
    if tx.private.is_none() {
        tx.private = Some(case::load(tx.conn, &tx.inv.case_id, &tx.inv.id).await?);
    }
    let released = &tx.st.released;
    let mut found = tx.private.as_ref().map_or_else(Vec::new, |p| p.find(tool, input, released));
    let files = case::other_evidence(tx.conn, &tx.inv.case_id, &tx.inv.id, input).await?;
    found
        .extend(files.into_iter().filter(|f| !released.iter().any(|r| r.tool == tool && r.value == f.value)));
    Ok(found)
}

/// The kinds of private details in a held call, each once.
fn kinds(c: &ToolCall) -> Vec<PrivateKind> {
    let mut kinds: Vec<PrivateKind> = Vec::new();
    for value in &c.private {
        if !kinds.contains(&value.kind) {
            kinds.push(value.kind);
        }
    }
    kinds
}

/// A kind of private detail in words for the agent, which doesn't get to see the detail named.
fn what(kind: PrivateKind) -> &'static str {
    match kind {
        PrivateKind::Name => "a name",
        PrivateKind::Address => "an address",
        PrivateKind::Contact => "a contact",
        PrivateKind::Number => "a number",
        PrivateKind::Note => "words of a note",
        PrivateKind::Evidence => "other evidence",
    }
}

/// Going on while calls are held means going on without what the investigation waits for: without
/// outside tools, or without the calls that hold private details.
async fn go_on_without(tx: &mut Tx<'_>) -> Result<Map<String, Value>> {
    let mut details = Map::new();
    if tx.st.calls.iter().any(|c| c.state == CallState::Held && needs_approval(&tx.st, c)) {
        tx.st.outside_tools = OutsideTools::Declined;
        details.insert("outside_tools".into(), json!("declined"));
    } else if tx.st.wait.as_ref().is_some_and(|w| w.reason == WaitReason::PrivateValues) {
        let (held, rest) = std::mem::take(&mut tx.st.calls)
            .into_iter()
            .partition::<Vec<_>, _>(|c| c.state == CallState::Held && !c.private.is_empty());
        tx.st.calls = rest;
        for c in &held {
            let what: Vec<&str> = kinds(c).iter().map(|k| what(*k)).collect();
            let detail = format!(
                "not sent: it would have told {} private details of the case ({}), and the operator went on \
                 without it",
                c.tool,
                what.join(", ")
            );
            record(tx, c, ToolStatus::Refused, detail, None).await?;
        }
        details.insert("not_sent".into(), json!(held.iter().map(|c| &c.id).collect::<Vec<_>>()));
    }
    Ok(details)
}

fn in_flight(tx: &Tx<'_>) -> Vec<String> {
    let mut ids: Vec<String> = tx
        .st
        .calls
        .iter()
        .filter(|c| c.state == CallState::Running)
        .filter_map(|c| c.job_id.clone())
        .collect();
    if tx.st.phase == Phase::Round
        && let Some(id) = &tx.st.round_job_id
    {
        ids.push(id.clone());
    }
    ids
}

/// Lock the jobs and then their runs, in id order, before the transaction touches the audit log.
async fn lock_jobs(conn: &mut PgConnection, job_ids: &[String]) -> Result<Vec<(Job, Vec<AdapterRun>)>> {
    let mut ids = job_ids.to_vec();
    ids.sort();
    ids.dedup();
    let mut jobs = Vec::new();
    for id in &ids {
        if let Some(job) = models::lock_job(conn, id).await? {
            jobs.push(job);
        }
    }
    let mut out = Vec::new();
    for job in jobs {
        let runs = models::lock_runs_of(conn, &job.id).await?;
        out.push((job, runs));
    }
    Ok(out)
}

async fn refuse(tx: &mut Tx<'_>, c: &ToolCall, detail: String) -> Result<bool> {
    record(tx, c, ToolStatus::Refused, detail, None).await?;
    Ok(false)
}

/// What a finished run adds to a call's result.
#[derive(Default)]
struct RunOutcome {
    run_id: Option<String>,
    error_class: Option<String>,
    summary: String,
    results: Vec<Map<String, Value>>,
    results_total: i64,
    evidence: Vec<ToolEvidence>,
    evidence_total: i64,
}

/// The call's `tool_result` step: what the next round reads, and the trail's record of it.
async fn record(
    tx: &mut Tx<'_>,
    c: &ToolCall,
    status: ToolStatus,
    detail: String,
    outcome: Option<RunOutcome>,
) -> Result<()> {
    let outcome = outcome.unwrap_or_default();
    let result = ToolResult {
        call_id: c.id.clone(),
        round: c.round,
        tool: c.tool.clone(),
        input: c.input.clone(),
        reason: c.reason.clone(),
        status,
        detail,
        error_class: outcome.error_class,
        summary: outcome.summary,
        results: outcome.results,
        results_total: outcome.results_total,
        evidence: outcome.evidence,
        evidence_total: outcome.evidence_total,
        job_id: c.job_id.clone(),
        run_id: outcome.run_id,
    };
    let payload = to_map(&result)?;
    tx.step("tool_result", payload, c.job_id.as_deref(), result.run_id.as_deref()).await
}

async fn record_job(tx: &mut Tx<'_>, c: &ToolCall, job: &Job) -> Result<()> {
    let run = sqlx::query!(
        "SELECT id, status, error_class, error_message FROM jobs.adapter_run
         WHERE job_id = $1 AND adapter = $2 ORDER BY id LIMIT 1",
        job.id,
        c.tool
    )
    .fetch_optional(&mut *tx.conn)
    .await?;
    let Some(run) = run else {
        return record(tx, c, ToolStatus::Failed, "its job has no run".into(), None).await;
    };
    let status = match run.status.as_str() {
        "succeeded" => ToolStatus::Succeeded,
        "cancelled" => ToolStatus::Cancelled,
        _ => ToolStatus::Failed,
    };
    let summary = sqlx::query_scalar!(
        "SELECT payload->>'summary' FROM jobs.run_event
         WHERE run_id = $1 AND type = 'run_status' AND payload->>'status' = 'succeeded'
         ORDER BY id DESC LIMIT 1",
        run.id
    )
    .fetch_optional(&mut *tx.conn)
    .await?
    .flatten();
    let rows = sqlx::query!(
        r#"SELECT kind, payload::text AS "payload!" FROM jobs.run_result WHERE run_id = $1 ORDER BY id LIMIT $2"#,
        run.id,
        RESULTS_MAX
    )
    .fetch_all(&mut *tx.conn)
    .await?;
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        results.push(rules::cut_result(&row.kind, &row.payload).map_err(internal)?);
    }
    let results_total =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM jobs.run_result WHERE run_id = $1"#, run.id)
            .fetch_one(&mut *tx.conn)
            .await?;
    let evidence = sqlx::query!(
        "SELECT sha256, mime, size FROM evidence.item
         WHERE run_id = $1 AND case_id = $2 AND deleted_at IS NULL
         ORDER BY captured_at, sha256 LIMIT $3",
        run.id,
        tx.inv.case_id,
        EVIDENCE_MAX
    )
    .fetch_all(&mut *tx.conn)
    .await?
    .into_iter()
    .map(|r| ToolEvidence { sha256: r.sha256, mime: r.mime, size: r.size })
    .collect();
    let evidence_total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM evidence.item WHERE run_id = $1 AND case_id = $2 AND deleted_at IS NULL"#,
        run.id,
        tx.inv.case_id
    )
    .fetch_one(&mut *tx.conn)
    .await?;
    let outcome = RunOutcome {
        run_id: Some(run.id),
        error_class: run.error_class,
        summary: cut(summary.as_deref(), DETAIL_CHARS),
        results,
        results_total,
        evidence,
        evidence_total,
    };
    let detail = cut(run.error_message.as_deref(), DETAIL_CHARS);
    record(tx, c, status, detail, Some(outcome)).await
}

/// The token budget reads the AI spend ledger (AI-011): every `ctx.llm` call of the
/// investigation's jobs is there, with the provider's own counts, whether or not the agent reports
/// it. Adds what the ledger gained since the runtime last looked and notes how far it has counted.
async fn count_ledger(
    conn: &mut PgConnection,
    investigation_id: &str,
    st: &mut AgentState,
    used: Usage,
) -> Result<Usage> {
    let job_ids =
        sqlx::query_scalar!("SELECT id FROM jobs.job WHERE investigation_id = $1", investigation_id)
            .fetch_all(&mut *conn)
            .await?;
    let spent = heimdall_ai::ledger::totals(conn, None, None, Some(&job_ids)).await?;
    let more_in = (spent.input_tokens - st.ledger_input_tokens).max(0);
    let more_out = (spent.output_tokens - st.ledger_output_tokens).max(0);
    if more_in == 0 && more_out == 0 {
        return Ok(used);
    }
    st.ledger_input_tokens += more_in;
    st.ledger_output_tokens += more_out;
    Ok(Usage {
        input_tokens: used.input_tokens + more_in,
        output_tokens: used.output_tokens + more_out,
        ..used
    })
}

async fn read_case(conn: &mut PgConnection, case_id: &str) -> Result<CaseRow> {
    sqlx::query_as!(CaseRow, r#"SELECT noisy_actions, llm_policy FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| internal("the investigation's case is gone"))
}

pub(crate) fn parse_agent(agent: &Value) -> Result<AgentState> {
    match agent {
        Value::Object(map) if !map.is_empty() => {
            serde_json::from_value(agent.clone()).map_err(|e| internal(format!("investigation.agent: {e}")))
        }
        _ => Ok(AgentState::default()),
    }
}

fn parse_used(used: &Map<String, Value>) -> Result<Usage> {
    serde_json::from_value(Value::Object(used.clone()))
        .map_err(|e| internal(format!("investigation.used: {e}")))
}

fn parse_budget(budget: &Map<String, Value>) -> Result<Budget> {
    serde_json::from_value(Value::Object(budget.clone()))
        .map_err(|e| internal(format!("investigation.budget: {e}")))
}
