//! Parity with the Python reference (ADR-0043): the fixtures in `tests/fixtures/` were written by
//! `scripts/rust_parity/geoint_types_fixtures.py` from `heimdall/geoint/types.py` and `vocab.py`,
//! and this crate must agree with them: the same inputs accepted and refused, and what is accepted
//! written back the same.

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use heimdall_geoint_types::{self as g, PyDateTime, lax, vocab};
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// Reads `input` as `T` and writes it back: `Some(json)` when accepted, `None` when refused.
fn roundtrip<T: DeserializeOwned + Serialize>(input: &Value) -> Option<Value> {
    serde_json::from_value::<T>(input.clone()).ok().map(|v| serde_json::to_value(v).unwrap())
}

fn run_model(name: &str, input: &Value) -> Option<Value> {
    match name {
        "Geometry" => roundtrip::<g::Geometry>(input),
        "Area" => roundtrip::<g::Area>(input),
        "Constraint" => roundtrip::<g::Constraint>(input),
        "ClueIn" => roundtrip::<g::ClueIn>(input),
        "CandidateIn" => roundtrip::<g::CandidateIn>(input),
        "CandidateScore" => roundtrip::<g::CandidateScore>(input),
        "Usage" => roundtrip::<g::Usage>(input),
        "Budget" => roundtrip::<g::Budget>(input),
        "ToolRequest" => roundtrip::<g::ToolRequest>(input),
        "ToolCall" => roundtrip::<g::ToolCall>(input),
        "Wait" => roundtrip::<g::Wait>(input),
        "AgentState" => roundtrip::<g::AgentState>(input),
        "ToolOffer" => roundtrip::<g::ToolOffer>(input),
        "ToolBox" => roundtrip::<g::ToolBox>(input),
        "ToolEvidence" => roundtrip::<g::ToolEvidence>(input),
        "ToolResult" => roundtrip::<g::ToolResult>(input),
        "FeatureHits" => roundtrip::<g::FeatureHits>(input),
        "SolverFacts" => roundtrip::<g::SolverFacts>(input),
        "SolverConstraint" => roundtrip::<g::SolverConstraint>(input),
        "SolverConflict" => roundtrip::<g::SolverConflict>(input),
        "SolverSpace" => roundtrip::<g::SolverSpace>(input),
        "SolverTime" => roundtrip::<g::SolverTime>(input),
        "SolverElimination" => roundtrip::<g::SolverElimination>(input),
        "SolverRanked" => roundtrip::<g::SolverRanked>(input),
        "SolverSummary" => roundtrip::<g::SolverSummary>(input),
        "ClueView" => roundtrip::<g::ClueView>(input),
        "CandidateView" => roundtrip::<g::CandidateView>(input),
        "StepView" => roundtrip::<g::StepView>(input),
        "InvestigationView" => roundtrip::<g::InvestigationView>(input),
        "GeointState" => roundtrip::<g::GeointState>(input),
        other => panic!("no Rust type for {other}"),
    }
}

fn expected(case: &Value) -> Option<Value> {
    if case["ok"].as_bool().unwrap() { Some(case["output"].clone()) } else { None }
}

#[test]
fn geo010_every_model_reads_and_writes_like_python() {
    let models = fixture(include_str!("fixtures/models.json"));
    let mut failures = Vec::new();
    let mut total = 0;
    for (name, cases) in models.as_object().unwrap() {
        for case in cases.as_array().unwrap() {
            total += 1;
            let got = run_model(name, &case["input"]);
            let want = expected(case);
            if got != want {
                failures.push(format!(
                    "{name}: input {}\n  python: {}\n  rust:   {}",
                    case["input"],
                    want.map_or("refused".to_owned(), |v| v.to_string()),
                    got.map_or("refused".to_owned(), |v| v.to_string()),
                ));
            }
        }
    }
    assert!(total > 1500, "only {total} cases");
    assert!(failures.is_empty(), "{} of {total} cases differ:\n{}", failures.len(), failures.join("\n"));
}

fn scalar(kind: &str, input: &Value) -> Option<Value> {
    match kind {
        "float" => lax::float(input).ok().map(|f| serde_json::to_value(f).unwrap()),
        "int" => lax::int(input).ok().map(Value::from),
        "bool" => lax::boolean(input).ok().map(Value::from),
        "datetime" => PyDateTime::from_value(input).ok().map(|d| Value::String(d.to_string())),
        "str" => input.as_str().map(Value::from),
        other => panic!("no scalar {other}"),
    }
}

#[test]
fn scalars_coerce_like_pydantic_lax_mode() {
    let scalars = fixture(include_str!("fixtures/scalars.json"));
    let mut failures = Vec::new();
    for (kind, cases) in scalars.as_object().unwrap() {
        for case in cases.as_array().unwrap() {
            let got = scalar(kind, &case["input"]);
            let want = expected(case);
            if got != want {
                failures.push(format!("{kind} {}: python {want:?}, rust {got:?}", case["input"]));
            }
        }
    }
    assert!(failures.is_empty(), "{} differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn tool_results_pick_like_python() {
    let cases = fixture(include_str!("fixtures/tool_results.json"));
    for case in cases.as_array().unwrap() {
        let steps: Vec<g::StepView> = serde_json::from_value(case["steps"].clone()).unwrap();
        let round = case["round"].as_i64();
        let got = serde_json::to_value(g::tool_results(&steps, round).unwrap()).unwrap();
        assert_eq!(got, case["output"], "round {round:?}");
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

fn names<T: Copy + Into<&'static str>>(all: &[T]) -> Vec<String> {
    all.iter().map(|v| (*v).into().to_owned()).collect()
}

#[test]
fn vocabulary_matches_python() {
    let v = fixture(include_str!("fixtures/vocab.json"));
    assert_eq!(strings(&v["clue_types"]), names(g::ClueType::ALL));
    assert_eq!(strings(&v["clue_types"]), g::CLUE_TYPES.map(str::to_owned).to_vec());
    assert_eq!(strings(&v["constraint_kinds"]), g::CONSTRAINT_KINDS.map(str::to_owned).to_vec());
    // The last two are new in Rust (card U1d).
    let mut subject_kinds = names(g::SubjectKind::ALL);
    assert_eq!(subject_kinds.split_off(3), ["goal", "text"]);
    assert_eq!(strings(&v["subject_kinds"]), subject_kinds);
    assert_eq!(strings(&v["investigation_statuses"]), names(g::InvestigationStatus::ALL));
    assert_eq!(strings(&v["modes"]), names(g::Mode::ALL));
    assert_eq!(strings(&v["clue_origins"]), names(g::ClueOrigin::ALL));
    assert_eq!(strings(&v["candidate_origins"]), names(g::CandidateOrigin::ALL));
    assert_eq!(strings(&v["clue_statuses"]), names(g::ClueStatus::ALL));
    assert_eq!(strings(&v["candidate_statuses"]), names(g::CandidateStatus::ALL));
    assert_eq!(strings(&v["step_kinds"]), names(g::StepKind::ALL));
    // New in Rust (cards U3, W1.3 and X.4).
    let ported: Vec<&str> = vocab::TOOLS
        .into_iter()
        .filter(|tool| !["geo_overture", "geo_weather", "media_watch"].contains(tool))
        .collect();
    assert_eq!(strings(&v["tools"]), ported);
    assert_eq!(strings(&v["scene_tags"]), vocab::SCENE_TAGS.map(str::to_owned).to_vec());
    assert_eq!(v["any_scene"], vocab::ANY_SCENE);
    assert_eq!(v["streetview_meta"], vocab::STREETVIEW_META);
    assert_eq!(strings(&v["iso_alpha2"]), vocab::ISO_ALPHA2.map(str::to_owned).to_vec());
    assert_eq!(v["max_calls_per_round"], g::MAX_CALLS_PER_ROUND);
}
