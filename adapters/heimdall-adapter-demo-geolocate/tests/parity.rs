//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/demo_geolocate_fixtures.py`, which runs `demo_geolocate` on the Python test
//! kit. `DEMO_GEOLOCATE_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_demo_geolocate::{RoundInput, adapter, default_script, fill, parse_script};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use heimdall_geoint_types::{GeointState, ToolBox};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const PREFIX: &str = "demo_geolocate: the script is not a list of rounds: ";

fn fixture(name: &str) -> Value {
    let dir = std::env::var("DEMO_GEOLOCATE_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn geo011_the_input_schema_is_pydantics() {
    assert_eq!(RoundInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo011_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 60);
    for case in cases {
        let raw = &case["raw"];
        match RoundInput::validate(raw) {
            Ok(input) => {
                assert!(case["errors"].as_array().unwrap().is_empty(), "{raw}: accepted, pydantic refused");
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn geo011_scripts_are_read_as_pydantic_reads_them() {
    let fixture = fixture("scripts.json");
    assert_eq!(serde_json::to_value(default_script()).unwrap(), fixture["default"]);
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 150);
    for case in cases {
        let raw = &case["raw"];
        let label = format!("script {raw}");
        match parse_script(Some(raw)) {
            Ok(rounds) => {
                assert_eq!(case["error"], Value::Null, "{label}: accepted, Python refused");
                if case["default"] == json!(true) {
                    assert_eq!(rounds, default_script(), "{label}");
                } else {
                    assert_eq!(serde_json::to_value(&rounds).unwrap(), case["rounds"], "{label}");
                }
            }
            Err(e) => {
                assert_ne!(case["error"], Value::Null, "{label}: refused with {e}, Python accepted");
                assert_eq!(e.class.as_str(), case["error"]["class"], "{label}");
                let expected = case["error"]["message"].as_str().unwrap();
                if case["nested"] == json!(true) {
                    // An error inside a clue or candidate: refused too, its text is not pydantic's.
                    assert!(e.message.starts_with(PREFIX), "{label}: {}", e.message);
                    assert!(expected.starts_with(PREFIX), "{label}");
                } else {
                    assert_eq!(e.message, expected, "{label}");
                }
            }
        }
    }
}

#[test]
fn geo011_fill_equals_pythons() {
    let fixture = fixture("fill.json");
    let subject = fixture["subject"].as_str().unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let found = fill(&case["value"], subject, case["last_evidence"].as_str());
        match found {
            Ok(v) => assert_eq!(v, case["ok"], "{case}"),
            Err(e) => {
                assert_eq!(json!({"class": e.class.as_str(), "message": e.message}), case["error"], "{case}")
            }
        }
    }
}

fn toolbox(tools: &Value) -> ToolBox {
    let offers: Vec<Value> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| json!({"tool": t, "title": t, "approval": "auto", "input_schema": {}}))
        .collect();
    serde_json::from_value(json!({
        "round": 1,
        "mode": "autopilot",
        "tools": offers,
        "outside_tools": "ask",
        "rounds_left": 7,
        "tool_calls_left": 30,
        "input_tokens_left": 400_000,
    }))
    .unwrap()
}

#[tokio::test]
async fn geo011_rounds_equal_pythons() {
    let fixture = fixture("runs.json");
    let runs = fixture["runs"].as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let mut state = fixture["investigation"].clone();
        state["steps"] = case["steps"].clone();
        state["steps_total"] = json!(case["steps"].as_array().unwrap().len());
        let state: GeointState = serde_json::from_value(state).unwrap();
        let mut ctx =
            FakeContext::new(&adapter()).with_geoint_state(state).with_toolbox(toolbox(&case["tools"]));
        if let Value::Object(config) = &case["config"] {
            ctx = ctx.with_config(config.clone());
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("config={} round={} steps={}", case["config"], case["round"], case["steps"]);
        let input =
            RoundInput { investigation_id: state_id(&fixture), round: case["round"].as_i64().unwrap() };
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                assert_eq!(case["error"]["class"], error.class.as_str(), "{label}");
                let expected = case["error"]["message"].as_str().unwrap();
                if expected.starts_with(PREFIX)
                    && (expected.contains(".clues.") || expected.contains(".candidates."))
                {
                    assert!(error.message.starts_with(PREFIX), "{label}");
                } else {
                    assert_eq!(error.message, expected, "{label}");
                }
            }
        }
        let calls: Vec<Value> =
            ctx.geoint_calls().into_iter().map(|(name, inv, args)| json!([name, inv, args])).collect();
        assert_eq!(Value::Array(calls), case["calls"], "{label}");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
    }
}

fn state_id(fixture: &Value) -> String {
    fixture["investigation"]["investigation"]["id"].as_str().unwrap().to_owned()
}
