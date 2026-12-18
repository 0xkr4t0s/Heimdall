//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/demo_echo_fixtures.py`, which runs `demo_echo` on the Python test kit.
//! `DEMO_ECHO_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_demo_echo::{EchoInput, adapter, echo_lines};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("DEMO_ECHO_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn dump(input: &EchoInput) -> Value {
    json!({
        "message": input.message,
        "steps": input.steps,
        "delay_s": input.delay_s,
        "fail_with": input.fail_with.map(|c| c.as_str()),
        "fail_after_step": input.fail_after_step,
        "hang": input.hang,
        "ask_human": input.ask_human,
    })
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(EchoInput::json_schema(), fixture("inputs.json")["schema"]);
    assert_eq!(adapter().meta().name, "demo_echo");
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 400);
    for case in cases {
        let raw = &case["raw"];
        match EchoInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(dump(&input), case["ok"], "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn core012_echo_lines_equal_pythons() {
    for case in fixture("echo_lines.json").as_array().unwrap() {
        let lines = echo_lines(
            case["message"].as_str().unwrap(),
            case["steps"].as_i64().unwrap(),
            case["prefix"].as_str().unwrap(),
        );
        assert_eq!(serde_json::to_value(&lines).unwrap(), case["texts"], "{case}");
    }
}

#[tokio::test]
async fn core012_ui003_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let input = EchoInput::validate(&case["input"]).unwrap();
        let mut ctx = FakeContext::new(&adapter());
        if let Value::Object(config) = &case["config"] {
            ctx = ctx.with_config(config.clone());
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{} config={}", case["input"], case["config"]);
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                assert_eq!(
                    json!({"class": error.class.as_str(), "message": error.message}),
                    case["error"],
                    "{label}"
                );
            }
        }
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        assert_eq!(Value::Array(progress), case["progress"], "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                let CaptureData::Bytes(data) = &c.data else { panic!("{label}: captured a path") };
                json!({
                    "data": String::from_utf8(data.clone()).unwrap(),
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "origin": c.options.origin,
                    "original_name": c.options.original_name,
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}");
        assert_eq!(json!(ctx.handoffs()), case["handoffs"], "{label}");
    }
}
