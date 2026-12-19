//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ai_suggest_fixtures.py`, which runs `ai_suggest` on the Python test kit.
//! `AI_SUGGEST_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_ai_suggest::{PivotSuggestions, SuggestionDraft, adapter};
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::context::{CaseFindings, StructuredOutput, result_kind};
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("AI_SUGGEST_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

#[test]
fn ai004_the_output_schema_is_pydantics() {
    let schema = fixture("schema.json");
    assert_eq!(SuggestionDraft::json_schema(), schema["draft"]);
    assert_eq!(result_kind::<PivotSuggestions>(), schema["result"]["title"]);
    assert_eq!(CaseInput::json_schema()["title"], "CaseInput");
}

fn fake_llm(case: &Value) -> FakeLlm {
    let replies: Vec<String> = case["reply"].as_str().map(str::to_owned).into_iter().collect();
    let mut llm = FakeLlm::new(replies);
    let options = &case["llm"];
    llm.model = options["model"].as_str().unwrap().to_owned();
    llm.provider = options["provider"].as_str().unwrap().to_owned();
    llm.is_hosted = options["is_hosted"].as_bool().unwrap();
    llm.max_input_chars = options["max_input_chars"].as_i64();
    llm
}

#[tokio::test]
async fn ai004_ai002_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 150);
    for (i, case) in runs.iter().enumerate() {
        let label = format!("run {i}");
        let findings: CaseFindings = serde_json::from_value(case["findings"].clone()).unwrap();
        let mut ctx = FakeContext::new(&adapter()).with_llm(fake_llm(case)).with_findings(findings);
        if let Value::Object(config) = &case["config"] {
            ctx = ctx.with_config(config.clone());
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let input = CaseInput::validate(&json!({"focus": case["focus"]})).unwrap();
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(case["invalid_reply"], json!(false), "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(e) if case["invalid_reply"] == json!(true) => {
                // pydantic's ValidationError in the Python test kit, ParseError from the providers
                // (the SDK's FakeLlm names "the schema" for a reply that isn't JSON at all).
                assert_eq!(e.class, ErrorClass::ParseError, "{label}");
                assert!(e.message.starts_with("suggest_pivots.v"), "{label}: {}", e.message);
                assert!(e.message.contains(": output does not match "), "{label}: {}", e.message);
            }
            Err(e) => {
                let error = json!({"class": e.class.as_str(), "message": e.message});
                assert_eq!(error, case["error"], "{label}");
            }
        }
        let reads: Vec<Value> =
            ctx.case_reads.lock().unwrap().iter().map(|r| serde_json::to_value(r).unwrap()).collect();
        assert_eq!(Value::Array(reads), case["case_reads"], "{label}");
        let calls: Vec<Value> = ctx
            .llm_calls()
            .into_iter()
            .map(|c| {
                let mut call = json!({"prompt": c.prompt, "version": c.version, "schema": c.schema_name});
                for (k, v) in c.values {
                    call[k] = json!(v);
                }
                call
            })
            .collect();
        assert_eq!(Value::Array(calls), case["calls"], "{label}");
        let progress: Vec<(f64, String)> = ctx.progress_calls.lock().unwrap().clone();
        let want: Vec<(f64, String)> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_f64().unwrap(), p[1].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(progress, want, "{label}");
        let logs: Vec<Value> = ctx
            .log_lines()
            .into_iter()
            .map(|(level, event, fields)| {
                json!([level.as_str(), event, Value::Object(fields.into_iter().collect())])
            })
            .collect();
        assert_eq!(Value::Array(logs), case["logs"], "{label}");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        assert_eq!(ctx.results().len(), case["result_kinds"].as_array().unwrap().len(), "{label}");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}");
    }
}
