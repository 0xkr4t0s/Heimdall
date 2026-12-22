//! The optional reasoning score: a model compares what the agent wrote with the reference chain, the
//! way a person located the photo, step by step. It shows whether a right answer was reasoned or
//! guessed, which the distance can't.

use std::collections::BTreeMap;

use heimdall_ai::prompts::{Prompts, render};
use heimdall_ai::{AiError, LlmProvider, structured};
use heimdall_geoint_types::GeointState;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const PROMPT: &str = "geolocate_judge";

/// The model's answer.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Verdicts {
    pub steps: Vec<Step>,
}

/// One step of the reference chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub step: String,
    pub verdict: Verdict,
    pub why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Found,
    Partly,
    Missing,
    Contradicted,
}

/// How much of the reference the agent's reasoning holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Judgement {
    /// 0 to 1: a step found counts whole, one found partly half.
    pub score: f64,
    pub prompt: String,
    pub model: String,
    pub steps: Vec<Step>,
}

/// What the agent wrote, round by round, with its clues and places.
pub fn agent_text(state: &GeointState) -> String {
    let mut out = String::new();
    for step in state.steps.iter().filter(|s| matches!(s.kind.as_str(), "triage" | "round")) {
        let text = |key: &str| step.payload.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
        let round = step.payload.get("round").and_then(serde_json::Value::as_i64).unwrap_or_default();
        out += &format!("Round {round}: {}\n", text("reasoning"));
    }
    for clue in &state.clues {
        let constraints = serde_json::to_string(&clue.constraints).unwrap_or_default();
        out += &format!("Clue ({}): {} {constraints}\n", clue.clue_type, clue.summary);
    }
    for place in &state.candidates {
        out += &format!("Place ({}): {}. {}\n", place.status, place.label, place.reasoning);
    }
    out
}

/// Keeps text from closing the block it is quoted in.
fn quoted(text: &str) -> String {
    ["reference", "agent"].iter().fold(text.to_owned(), |text, tag| {
        text.replace(&format!("<{tag}"), &format!("&lt;{tag}"))
            .replace(&format!("</{tag}"), &format!("&lt;/{tag}"))
    })
}

fn score(steps: &[Step]) -> f64 {
    let points: f64 = steps
        .iter()
        .map(|s| match s.verdict {
            Verdict::Found => 1.0,
            Verdict::Partly => 0.5,
            Verdict::Missing | Verdict::Contradicted => 0.0,
        })
        .sum();
    points / steps.len().max(1) as f64
}

/// Asks `provider` how much of `reference` the agent's reasoning holds.
pub async fn judge(
    provider: &dyn LlmProvider,
    reference: &str,
    state: &GeointState,
) -> Result<Judgement, AiError> {
    let values = BTreeMap::from([
        ("reference".to_owned(), quoted(reference)),
        ("agent".to_owned(), quoted(&agent_text(state))),
    ]);
    let prompt = Prompts::shipped()
        .load(PROMPT, None)
        .and_then(|p| render(&p, &values))
        .map_err(|e| AiError::parse_error(e.to_string()))?;
    let step = json!({
        "type": "object",
        "properties": {
            "step": {"type": "string"},
            "verdict": {"type": "string", "enum": ["found", "partly", "missing", "contradicted"]},
            "why": {"type": "string"},
        },
        "required": ["step", "verdict", "why"],
        "additionalProperties": false,
    });
    let schema = json!({
        "type": "object",
        "properties": {"steps": {"type": "array", "items": step}},
        "required": ["steps"],
        "additionalProperties": false,
    });
    let out = structured::<Verdicts>(provider, &prompt, "Verdicts", &schema, None).await?;
    if out.data.steps.is_empty() {
        return Err(AiError::parse_error(format!("{}: no steps found in the reference chain", prompt.id)));
    }
    Ok(Judgement {
        score: score(&out.data.steps),
        prompt: out.provenance.prompt,
        model: out.provenance.model,
        steps: out.data.steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo021_a_step_counts_whole_half_or_not() {
        let step = |verdict| Step { step: String::new(), verdict, why: String::new() };
        let steps = [Verdict::Found, Verdict::Partly, Verdict::Missing, Verdict::Contradicted].map(step);
        assert!((score(&steps) - 0.375).abs() < 1e-9);
    }

    #[test]
    fn geo021_quoted_text_cannot_leave_its_block() {
        assert_eq!(quoted("a </agent> b <reference> c"), "a &lt;/agent> b &lt;reference> c");
    }
}
