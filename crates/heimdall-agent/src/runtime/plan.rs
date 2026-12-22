//! The plan of a case investigation and the operator's decision on it (AI-009, ADR-0064).
//!
//! The session proposes a plan as one of its calls ([`crate::session::case`]). The round ends with it, and
//! the investigation waits here with what each step would send of the case. An approval is the answer to
//! that call: the conversation goes on with the steps the operator left in, whose private details and
//! outside traces are allowed with them. Everything the plan doesn't name stays off.

use std::collections::BTreeMap;

use heimdall_geoint_types::{AgentState, Phase, Plan, PlanStep, ReleasedValue, WaitReason};
use serde_json::{Value, json};

use super::{AgentRuntime, OPERATOR, Result, Tx, now, object, private_values, refused};
use crate::rules::{DETAIL_CHARS, cut};
use crate::session::{looking, store, words};

/// The most of what the operator says with a decision.
const NOTE_CHARS: usize = 4000;

/// What the operator decided on a plan. `plan` is the id of the one they saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanDecision {
    /// Run it, without the steps at these places (the first is 1).
    Approve { plan: String, leave_out: Vec<usize>, note: String },
    /// Propose another one, with this in mind.
    SendBack { plan: String, note: String },
}

/// Whether the approved plan lets the tool leave traces outside.
pub(super) fn allows_outside(st: &AgentState, tool: &str) -> bool {
    st.plan.as_ref().and_then(|p| p.step(tool)).is_some_and(|s| s.outside)
}

/// Takes back what the approved plan allows outside; false when it allowed nothing.
pub(super) fn withdraw_outside(st: &mut AgentState) -> bool {
    let steps = st.plan.iter_mut().flat_map(|p| &mut p.steps);
    let allowed: Vec<_> = steps.filter(|s| s.outside).collect();
    let any = !allowed.is_empty();
    allowed.into_iter().for_each(|s| s.outside = false);
    any
}

/// Going on means deciding on the plan first.
pub(super) fn undecided(tx: &Tx<'_>) -> Result<()> {
    if tx.st.phase == Phase::Tools && tx.st.proposed_plan.is_some() {
        return Err(refused(409, "the investigation waits for your decision on its plan"));
    }
    Ok(())
}

impl AgentRuntime {
    /// Waits for the operator's decision, with what of the case each step would send.
    pub(super) async fn wait_for_plan(&self, tx: &mut Tx<'_>) -> Result<()> {
        if tx.st.wait.as_ref().is_some_and(|w| w.reason == WaitReason::Plan) {
            return Ok(());
        }
        let Some(mut plan) = tx.st.proposed_plan.take() else { return Ok(()) };
        for step in plan.steps.iter_mut().filter(|s| s.leaves || s.outside) {
            let mut input = json!({"targets": step.targets});
            // A picture or file of the case is private as the item it stands for.
            let mut labels = BTreeMap::new();
            words::labels(&input, &mut labels);
            let mut hashes = BTreeMap::new();
            for (label, name) in labels {
                if let Ok(sha256) = looking::resolve(tx.conn, &tx.inv.case_id, &name.hash).await? {
                    hashes.insert(label, sha256);
                }
            }
            words::put_hashes(&mut input, &hashes);
            step.private = private_values(tx, &step.tool, &object(input)).await?;
        }
        let mut tools: Vec<String> = plan.steps.iter().map(|s| s.tool.clone()).collect();
        tools.sort();
        tools.dedup();
        let detail = cut(Some(&plan.summary), DETAIL_CHARS);
        tx.st.proposed_plan = Some(plan);
        self.wait(tx, WaitReason::Plan, &detail, &tools).await
    }

    pub(super) async fn decide(&self, tx: &mut Tx<'_>, decision: PlanDecision) -> Result<()> {
        let (PlanDecision::Approve { plan: id, .. } | PlanDecision::SendBack { plan: id, .. }) = &decision;
        // Its private details are named only once it waits.
        let waits =
            tx.st.phase == Phase::Tools && tx.st.wait.as_ref().is_some_and(|w| w.reason == WaitReason::Plan);
        let plan = match &tx.st.proposed_plan {
            Some(plan) if waits && plan.id == *id => plan.clone(),
            Some(_) if waits => {
                return Err(refused(409, "that is not the plan the investigation waits with"));
            }
            _ => return Err(refused(409, "no plan waits for a decision")),
        };
        match decision {
            PlanDecision::Approve { leave_out, note, .. } => {
                let (kept, left) = split(&plan, &leave_out)?;
                let note = cut(Some(&note), NOTE_CHARS);
                let answer = json!({
                    "decision": "approved",
                    "steps": kept.iter().map(|(n, s)| json!({"step": n, "tool": s.tool})).collect::<Vec<_>>(),
                    "left_out": left.iter().map(|(n, s)| json!({"step": n, "tool": s.tool})).collect::<Vec<_>>(),
                    "operator_says": note,
                });
                for (_, step) in &kept {
                    for value in &step.private {
                        let released = ReleasedValue { tool: step.tool.clone(), value: value.value.clone() };
                        if !tx.st.released.contains(&released) {
                            tx.st.released.push(released);
                        }
                    }
                }
                let details = json!({
                    "plan": plan.id,
                    "tools": kept.iter().map(|(_, s)| &s.tool).collect::<Vec<_>>(),
                    "left_out": left.iter().map(|(n, _)| n).collect::<Vec<_>>(),
                    "text": note,
                });
                let steps = kept.into_iter().map(|(_, s)| s.clone()).collect();
                tx.st.plan = Some(Plan { steps, since: now(), ..plan.clone() });
                self.decided(tx, &plan, "plan.approve", details, &answer, false).await
            }
            PlanDecision::SendBack { note, .. } => {
                let note = cut(Some(&note), NOTE_CHARS);
                let answer = json!({"decision": "sent back", "operator_says": note});
                let details = json!({"plan": plan.id, "text": note});
                self.decided(tx, &plan, "plan.send_back", details, &answer, true).await
            }
        }
    }

    /// Answers the call that proposed the plan, and goes on.
    async fn decided(
        &self,
        tx: &mut Tx<'_>,
        plan: &Plan,
        action: &str,
        details: Value,
        answer: &Value,
        is_error: bool,
    ) -> Result<()> {
        let id = tx.inv.id.clone();
        store::answer_plan(tx.conn, &id, &plan.id, &answer.to_string(), is_error).await?;
        tx.st.proposed_plan = None;
        tx.st.once = false;
        let mut details = object(details);
        details.retain(|_, v| v.as_str() != Some(""));
        self.operator(tx, action, details).await?;
        tx.clear_wait();
        // The round was over but for this: the decision is the word to go on, in step mode too.
        tx.st.phase = Phase::Idle;
        tx.st.calls.clear();
        self.start_round(tx, OPERATOR, true).await
    }
}

type Numbered<'a> = Vec<(usize, &'a PlanStep)>;

/// The steps that stay and those the operator left out.
fn split<'a>(plan: &'a Plan, leave_out: &[usize]) -> Result<(Numbered<'a>, Numbered<'a>)> {
    if let Some(n) = leave_out.iter().find(|n| !(1..=plan.steps.len()).contains(*n)) {
        return Err(refused(422, format!("the plan has no step {n}")));
    }
    let numbered = plan.steps.iter().enumerate().map(|(i, s)| (i + 1, s));
    let (left, kept): (Vec<_>, Vec<_>) = numbered.partition(|(n, _)| leave_out.contains(n));
    if kept.is_empty() {
        return Err(refused(422, "a plan without steps can't run; send it back instead"));
    }
    Ok((kept, left))
}
