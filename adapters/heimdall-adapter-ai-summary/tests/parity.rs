//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ai_summary_fixtures.py`, which runs `ai_summary` on the Python test kit.
//! `AI_SUMMARY_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use heimdall_adapter_ai_summary::{SummaryDraft, adapter};
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, CaseFindings, StructuredOutput};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("AI_SUMMARY_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

#[test]
fn ai003_the_output_schema_is_pydantics() {
    assert_eq!(SummaryDraft::json_schema(), fixture("drafts.json")["schema"]);
}

#[test]
fn ai003_model_outputs_are_read_as_pydantic_reads_them() {
    let fixture = fixture("drafts.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let text = case["text"].as_str().unwrap();
        let found = serde_json::from_str::<Value>(text).ok().and_then(|v| SummaryDraft::read(&v));
        let found = found.map(|d| serde_json::to_value(d).unwrap()).unwrap_or(Value::Null);
        assert_eq!(found, case["ok"], "{text}");
    }
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(s) => *s,
        Err(payload) => payload.downcast::<&str>().map(|s| (*s).to_owned()).unwrap_or_default(),
    }
}

#[tokio::test]
async fn ai002_ai003_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 60);
    for case in runs {
        let findings: CaseFindings = serde_json::from_value(case["findings"].clone()).unwrap();
        let replies: Vec<String> =
            case["replies"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_owned()).collect();
        let mut llm = FakeLlm::new(replies);
        llm.model = case["llm"]["model"].as_str().unwrap().to_owned();
        llm.provider = case["llm"]["provider"].as_str().unwrap().to_owned();
        llm.is_hosted = case["llm"]["hosted"].as_bool().unwrap();
        llm.max_input_chars = case["llm"]["input_chars"].as_i64();
        let mut ctx = FakeContext::new(&adapter()).with_llm(llm).with_findings(findings);
        if let Value::Object(config) = &case["config"] {
            ctx = ctx.with_config(config.clone());
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let ctx = Arc::new(ctx);
        let focus = case["focus"].as_str().unwrap().to_owned();
        let label = format!("focus={focus:?} config={} replies={}", case["config"], case["replies"]);
        let run_ctx = Arc::clone(&ctx);
        let outcome =
            tokio::spawn(async move { adapter().run(run_ctx.as_ref(), CaseInput { focus }).await }).await;
        match outcome {
            Ok(Ok(summary)) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Ok(Err(error)) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                assert_eq!(
                    json!({"class": error.class.as_str(), "message": error.message}),
                    case["error"],
                    "{label}"
                );
            }
            Err(join) => {
                let message = panic_text(join.into_panic());
                assert_eq!(json!({"class": "crash", "message": message}), case["error"], "{label}");
            }
        }
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        // Python passes ints (5, 20); the trait takes f64.
        let expected: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected, "{label}");
        assert_eq!(json!(*ctx.case_reads.lock().unwrap()), case["case_reads"], "{label}");
        let calls: Vec<Value> = ctx
            .llm_calls()
            .iter()
            .map(|c| {
                assert_eq!(c.schema, SummaryDraft::json_schema());
                assert!(c.images.is_empty());
                json!({"prompt": c.prompt, "version": c.version, "values": c.values})
            })
            .collect();
        assert_eq!(Value::Array(calls), case["calls"], "{label}");
        let logs: Vec<Value> = ctx
            .log_lines()
            .into_iter()
            .map(|(level, event, fields)| {
                json!([level.as_str(), event, fields.into_iter().collect::<Map<String, Value>>()])
            })
            .collect();
        assert_eq!(Value::Array(logs), case["logs"], "{label}");
    }
}
