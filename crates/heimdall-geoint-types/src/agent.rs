//! The agent runtime's shapes (13 §4, §6; GEO-011, GEO-014; Python `ToolRequest` … `ToolResult`
//! and `tool_results`).
//!
//! Models the reference declares without `extra="forbid"` ignore unknown keys here too.

use crate::datetime::{self, PyDateTime};
use crate::lax;
use crate::views::StepView;
use crate::vocab::str_enum;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

str_enum! {
    /// What the runtime has in flight: nothing, a round's run, or a round's tool calls.
    Phase { Idle = "idle", Round = "round", Tools = "tools", }
}

str_enum! {
    /// Why the runtime is waiting.
    WaitReason {
        /// Step mode (or "Next round"): the round is over, the operator starts the next.
        Step = "step",
        /// The round said it has a shortlist, or nothing left to try.
        Done = "done",
        /// The operator paused.
        Paused = "paused",
        /// Calls are held until the operator allows outside tools, or goes on without.
        OutsideTools = "outside_tools",
        /// Calls are held because their input would send something of the case out of the machine; the
        /// operator sends them as they are, or goes on without (AI-013).
        PrivateValues = "private_values",
        /// The agent of a case investigation proposes a plan: the operator approves it or sends it back
        /// (AI-009).
        Plan = "plan",
        /// The round budget is used up.
        BudgetRounds = "budget.rounds",
        /// The tool-call budget is used up.
        BudgetToolCalls = "budget.tool_calls",
        /// The input-token budget is used up.
        BudgetInputTokens = "budget.input_tokens",
        /// A session's budget in dollars is used up (AI-012).
        BudgetUsd = "budget.usd",
        /// A session's budget in minutes is used up (AI-012).
        BudgetMinutes = "budget.minutes",
        /// The round's run failed.
        RoundFailed = "round_failed",
    }
}

str_enum! {
    /// The investigation's one approval for tools that leave a trace outside the machine.
    OutsideTools { Ask = "ask", Allowed = "allowed", Declined = "declined", }
}

str_enum! {
    /// Whether a tool on offer runs without asking.
    ToolApproval {
        /// Runs without asking.
        Auto = "auto",
        /// An outside tool the operator has allowed for this investigation.
        Allowed = "allowed",
        /// An outside tool; the first request waits for the operator.
        Needed = "needed",
    }
}

str_enum! {
    /// Where an unfinished tool call is.
    CallState { Requested = "requested", Held = "held", Running = "running", }
}

str_enum! {
    /// How a tool call ended.
    ToolStatus { Succeeded = "succeeded", Failed = "failed", Cancelled = "cancelled", Refused = "refused", }
}

str_enum! {
    /// What a private value of the case is (AI-013).
    PrivateKind {
        Name = "name",
        Address = "address",
        /// An e-mail address, a phone number, a web or IP address, an account's name.
        Contact = "contact",
        /// The number or code of a document, a vehicle, an account or a company.
        Number = "number",
        /// A passage of a note, or of the case's title or description.
        Note = "note",
        /// Evidence that is neither the investigation's subject nor made from it.
        Evidence = "evidence",
    }
}

/// A private value of the case found in the input of a call that leaves the machine (AI-013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct PrivateValue {
    /// What it is.
    pub kind: PrivateKind,
    /// As the case has it; for evidence its SHA-256.
    pub value: String,
    /// The input's field it was found in, such as `query` or `tags.name`; empty when only the fields
    /// together hold it.
    #[serde(default)]
    pub field: String,
}

/// A private value the operator let one tool send, for the rest of the investigation (AI-013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ReleasedValue {
    /// The adapter.
    pub tool: String,
    /// [`PrivateValue::value`].
    pub value: String,
}

/// One step of a case investigation's plan: a tool, and what for (AI-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct PlanStep {
    /// The adapter.
    pub tool: String,
    /// The adapter's title.
    #[serde(default)]
    pub title: String,
    /// What the step should find out.
    pub purpose: String,
    /// What it is about to be asked, as far as that is known: names, addresses, places.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Its input leaves the machine.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub leaves: bool,
    /// It leaves a trace outside; approving the plan allows it.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub outside: bool,
    /// What of the case is in the targets; approving the plan lets the tool send it (AI-013).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<PrivateValue>,
}

/// The plan of a case investigation. Only the tools of the approved one run (AI-009).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Plan {
    /// Names this plan: the operator decides on exactly the one they saw.
    pub id: String,
    /// The approach in a few sentences.
    #[serde(default)]
    pub summary: String,
    /// The steps, in order.
    pub steps: Vec<PlanStep>,
    /// When it was proposed, or approved once it is.
    pub since: PyDateTime,
}

impl Plan {
    /// The step that covers a tool; of several, one that allows it to leave a trace.
    pub fn step(&self, tool: &str) -> Option<&PlanStep> {
        let mut steps = self.steps.iter().filter(|s| s.tool == tool);
        let first = steps.next()?;
        Some(steps.find(|s| s.outside).filter(|_| !first.outside).unwrap_or(first))
    }
}

/// The most tool calls one round may ask for.
pub const MAX_CALLS_PER_ROUND: usize = 20;

/// One tool call a round asks for through `finish_round` (13 §6). `tool` is the name of an adapter
/// on offer, `input` what that adapter's job takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct ToolRequest {
    /// 1 to 80 characters.
    #[serde(deserialize_with = "lax::de_str_len::<_, 1, 80>")]
    pub tool: String,
    /// The job's input.
    #[serde(default)]
    pub input: Map<String, Value>,
    /// Why the agent wants it; shown in the trail and next to the approval prompt (at most 1000
    /// characters).
    #[serde(default, deserialize_with = "lax::de_str_max::<_, 1000>")]
    pub reason: String,
}

const fn requested() -> CallState {
    CallState::Requested
}

/// A call of the current round that isn't finished yet (finished ones are `tool_result` steps).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ToolCall {
    /// `"<round>.<n>"`.
    pub id: String,
    /// The round.
    #[serde(deserialize_with = "lax::de_i64")]
    pub round: i64,
    /// The adapter.
    pub tool: String,
    /// The job's input.
    pub input: Map<String, Value>,
    /// Why the agent wants it.
    #[serde(default)]
    pub reason: String,
    /// It leaves a trace outside the machine, so it needs the investigation's one approval.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub outside: bool,
    /// Where the call is.
    #[serde(default = "requested")]
    pub state: CallState,
    /// The job, once there is one.
    #[serde(default)]
    pub job_id: Option<String>,
    /// The round's run.
    #[serde(default)]
    pub requested_by: Option<String>,
    /// What of the case it would send and the operator hasn't released: why it is held, unless outside
    /// tools still have to be allowed (AI-013).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<PrivateValue>,
}

/// Why and since when the runtime waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Wait {
    /// Why.
    pub reason: WaitReason,
    /// More about it.
    #[serde(default)]
    pub detail: String,
    /// `outside_tools` and `private_values`: the tools the held calls would run.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Since when.
    pub since: PyDateTime,
}

/// `investigation.agent`: where the agent runtime is (13 §4). Only the runtime writes it, with the
/// investigation row locked; clients read it to show what is running and why it stopped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(remote = "Self")]
pub struct AgentState {
    /// Rounds the runtime has started; the newest is `round_job_id`'s.
    #[serde(default, deserialize_with = "lax::de_i64")]
    pub round: i64,
    /// What is in flight.
    #[serde(default)]
    pub phase: Phase,
    /// The newest round's job.
    #[serde(default)]
    pub round_job_id: Option<String>,
    /// Started with "Next round": wait after this round even on autopilot.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub once: bool,
    /// The operator paused.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub paused: bool,
    /// Unfinished calls of the current round.
    #[serde(default)]
    pub calls: Vec<ToolCall>,
    /// A call of this round was refused because the tool-call budget is used up.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub budget_stop: bool,
    /// Why the newest round said it was done, if it did.
    #[serde(default)]
    pub done: Option<String>,
    /// Why the runtime waits, if it does.
    #[serde(default)]
    pub wait: Option<Wait>,
    /// The outside-tools approval.
    #[serde(default)]
    pub outside_tools: OutsideTools,
    /// When outside tools were allowed.
    #[serde(default, deserialize_with = "datetime::de_opt")]
    pub outside_tools_allowed_at: Option<PyDateTime>,
    /// How much of the AI spend ledger (AI-011) for this investigation's jobs is already counted in
    /// `used`; the runtime adds what the ledger has gained since each time it looks.
    #[serde(default, deserialize_with = "lax::de_i64")]
    pub ledger_input_tokens: i64,
    /// The same for output tokens.
    #[serde(default, deserialize_with = "lax::de_i64")]
    pub ledger_output_tokens: i64,
    /// The private values of the case the operator released, each for one tool (AI-013).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<ReleasedValue>,
    /// A case investigation's approved plan (AI-009).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The plan that waits for the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_plan: Option<Plan>,
}

#[allow(clippy::derivable_impls)] // the enum comes from `str_enum!`, which derives no Default
impl Default for Phase {
    fn default() -> Self {
        Self::Idle
    }
}

#[allow(clippy::derivable_impls)]
impl Default for OutsideTools {
    fn default() -> Self {
        Self::Ask
    }
}

/// A tool the agent may ask for now: an installed adapter that is on and in the tool list (13 §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ToolOffer {
    /// The adapter.
    pub tool: String,
    /// Its title.
    pub title: String,
    /// Whether it runs without asking.
    pub approval: ToolApproval,
    /// The adapter's input schema.
    pub input_schema: Map<String, Value>,
}

/// What the run context's `tools` returns: the tools on offer and what is left of the budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ToolBox {
    /// The current round.
    #[serde(deserialize_with = "lax::de_i64")]
    pub round: i64,
    /// The investigation's mode.
    pub mode: String,
    /// The tools on offer.
    pub tools: Vec<ToolOffer>,
    /// The outside-tools approval.
    pub outside_tools: OutsideTools,
    /// Rounds left.
    #[serde(deserialize_with = "lax::de_i64")]
    pub rounds_left: i64,
    /// Tool calls left.
    #[serde(deserialize_with = "lax::de_i64")]
    pub tool_calls_left: i64,
    /// Input tokens left.
    #[serde(deserialize_with = "lax::de_i64")]
    pub input_tokens_left: i64,
}

/// A piece of evidence a tool run captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ToolEvidence {
    /// Its digest.
    pub sha256: String,
    /// Its media type.
    pub mime: String,
    /// Its size in bytes.
    #[serde(deserialize_with = "lax::de_i64")]
    pub size: i64,
}

/// How one tool call ended: the payload of its `tool_result` step, which the next round reads. A
/// call that never became a job is `refused`, with why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ToolResult {
    /// The call, `"<round>.<n>"`.
    pub call_id: String,
    /// The round.
    #[serde(deserialize_with = "lax::de_i64")]
    pub round: i64,
    /// The adapter.
    pub tool: String,
    /// The job's input.
    pub input: Map<String, Value>,
    /// Why the agent wanted it.
    #[serde(default)]
    pub reason: String,
    /// How it ended.
    pub status: ToolStatus,
    /// The error message, or why the call was refused or cancelled.
    #[serde(default)]
    pub detail: String,
    /// The adapter error's class.
    #[serde(default)]
    pub error_class: Option<String>,
    /// The run's summary.
    #[serde(default)]
    pub summary: String,
    /// The run's results as `{kind, payload}`; a long payload is cut to `{kind, truncated, text}`.
    #[serde(default)]
    pub results: Vec<Map<String, Value>>,
    /// How many results the run had.
    #[serde(default, deserialize_with = "lax::de_i64")]
    pub results_total: i64,
    /// What the run captured.
    #[serde(default)]
    pub evidence: Vec<ToolEvidence>,
    /// How much evidence the run captured.
    #[serde(default, deserialize_with = "lax::de_i64")]
    pub evidence_total: i64,
    /// The job.
    #[serde(default)]
    pub job_id: Option<String>,
    /// The run.
    #[serde(default)]
    pub run_id: Option<String>,
}

/// The tool results among `steps` (oldest first), of round `round` when given. A `tool_result`
/// step whose payload doesn't read as a [`ToolResult`] is an error, as in the reference.
pub fn tool_results<'a>(
    steps: impl IntoIterator<Item = &'a StepView>,
    round: Option<i64>,
) -> Result<Vec<ToolResult>, serde_json::Error> {
    let mut out = Vec::new();
    for step in steps {
        if step.kind != "tool_result" {
            continue;
        }
        let result: ToolResult = serde_json::from_value(Value::Object(step.payload.clone()))?;
        if round.is_none_or(|r| r == result.round) {
            out.push(result);
        }
    }
    Ok(out)
}

crate::lax::object_only!(
    ToolRequest,
    PrivateValue,
    ReleasedValue,
    PlanStep,
    Plan,
    ToolCall,
    Wait,
    AgentState,
    ToolOffer,
    ToolBox,
    ToolEvidence,
    ToolResult
);
