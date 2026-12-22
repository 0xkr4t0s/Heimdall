//! `ai_investigate` on the SDK's test kit (AI-009): its manifest, its prompt, and what it refuses. A whole
//! investigation runs in `heimdall-worker`'s `tests/geolocate.rs`; the tools are tested in `heimdall-agent`.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use heimdall_adapter_ai_investigate::{RoundInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, AdapterInput, AdapterKind, ErrorClass};
use heimdall_geoint_types::{GeointState, MAX_CALLS_PER_ROUND};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const INV: &str = "01JF6Z0000000000000000000A";
const TS: &str = "2026-12-22T12:00:00Z";
const PROMPT: &str = include_str!("../../../crates/heimdall-ai/prompts/investigate_session.v1.md");

fn context(goal: Value) -> FakeContext {
    let state: GeointState = serde_json::from_value(json!({
        "investigation": {
            "id": INV, "case_id": "case", "subject_sha256": "", "subject_kind": "goal", "goal": goal,
            "title": "Goal", "status": "running", "mode": "autopilot", "budget": {}, "used": {}, "skills": [],
            "created_at": TS, "updated_at": TS,
        },
        "clues": [], "candidates": [], "steps_total": 0, "steps": [],
    }))
    .unwrap();
    FakeContext::new(&adapter()).with_llm(FakeLlm::new([])).with_geoint_state(state)
}

#[test]
fn ai009_the_manifest_is_that_of_an_agent_the_runtime_starts() {
    let adapter = adapter();
    let meta = adapter.meta();
    assert_eq!((meta.name.as_str(), meta.kind), ("ai_investigate", AdapterKind::Ai));
    assert!(meta.enabled_by_default && meta.inputs.is_empty(), "nothing pivots into it");
    let given = json!({"investigation_id": INV, "round": 2});
    assert_eq!(RoundInput::validate(&given).unwrap().dump(), Some(given));
    for bad in [
        json!({}),
        json!([]),
        json!({"investigation_id": "x", "round": 1}),
        json!({"investigation_id": INV, "round": 0}),
    ] {
        assert!(RoundInput::validate(&bad).is_err(), "{bad}");
    }
}

#[test]
fn ai009_the_prompt_states_the_limit_and_asks_only_for_what_it_is_given() {
    assert!(PROMPT.contains(&format!("A turn starts at most {MAX_CALLS_PER_ROUND} jobs")));
    let asked: BTreeSet<&str> = PROMPT.split("{{").skip(1).map(|p| p.split("}}").next().unwrap()).collect();
    assert_eq!(asked, BTreeSet::from(["goal", "notes", "start"]));
}

#[tokio::test]
async fn ai009_it_needs_a_goal_and_a_model_that_holds_a_conversation() {
    let input = || RoundInput { investigation_id: INV.to_owned(), round: 1 };
    let refused = adapter().run(&context(Value::Null), input()).await.unwrap_err();
    assert_eq!(refused.class, ErrorClass::InvalidInput);
    // A case kept on this machine has Ollama, which can't.
    let refused = adapter().run(&context(json!("Who?")), input()).await.unwrap_err();
    assert_eq!(refused.class, ErrorClass::NotConfigured);
    assert!(refused.to_string().contains("hold a conversation"), "{refused}");
}
