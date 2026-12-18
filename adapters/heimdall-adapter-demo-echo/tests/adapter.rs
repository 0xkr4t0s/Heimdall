//! The Python tests of `demo_echo/test_adapter.py`, redone: the pattern every adapter follows
//! (04 §8, 08 §2).
//!
//! 1. `parse` on at least two fixtures (normal and edge/empty).
//! 2. Contract tests: run the adapter on the SDK's `FakeContext` and check results and evidence.
//! 3. A live canary, ignored unless asked for (demo_echo has no source, so its canary is offline).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_demo_echo::{EchoInput, EchoResult, adapter, echo_lines};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn input(raw: Value) -> EchoInput {
    EchoInput::validate(&raw).unwrap()
}

fn progress(ctx: &FakeContext) -> Vec<f64> {
    ctx.progress_calls.lock().unwrap().iter().map(|(pct, _)| *pct).collect()
}

#[test]
fn core012_parse_normal_fixture() {
    let inp = fixture("2026-10-03_input.json");
    let lines = echo_lines(inp["message"].as_str().unwrap(), inp["steps"].as_i64().unwrap(), "echo");
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["echo 1/3: harbour fire", "echo 2/3: harbour fire", "echo 3/3: harbour fire"]);
}

#[test]
fn core012_parse_empty_edge_case() {
    assert_eq!(echo_lines("anything", 0, "echo"), Vec::<EchoResult>::new());
}

#[tokio::test]
async fn core012_contract_results_progress_and_evidence() {
    let ctx = FakeContext::new(&adapter());
    let summary =
        adapter().run(&ctx, input(json!({"message": "hi", "steps": 2, "delay_s": 0}))).await.unwrap();
    let results: Vec<EchoResult> =
        ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    assert_eq!(results.len(), 2);
    assert_eq!(progress(&ctx), [50.0, 100.0]);
    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].data, CaptureData::Bytes(b"hi".to_vec()));
    assert_eq!(captures[0].options.origin.as_deref(), Some("api"));
    assert_eq!(ctx.tokens(), 1, "took a rate-limit token before working");
    assert_eq!((summary.results, summary.evidence), (2, 1));
}

#[tokio::test]
async fn core012_contract_typed_error_keeps_earlier_results() {
    let ctx = FakeContext::new(&adapter());
    let raw = json!({"message": "hi", "steps": 3, "delay_s": 0, "fail_with": "SourceUnavailable", "fail_after_step": 1});
    let error = adapter().run(&ctx, input(raw)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    assert_eq!(ctx.results().len(), 1);
}

#[tokio::test]
async fn core012_contract_stops_when_cancelled() {
    let ctx = FakeContext::new(&adapter());
    ctx.cancelled.set();
    adapter().run(&ctx, input(json!({"message": "hi", "steps": 5, "delay_s": 0}))).await.unwrap();
    assert!(ctx.results().is_empty());
}

#[tokio::test]
async fn core012_contract_config_comes_from_adapter_toml() {
    let config = json!({"prefix": "custom"}).as_object().unwrap().clone();
    let ctx = FakeContext::new(&adapter()).with_config(config);
    adapter().run(&ctx, input(json!({"message": "x", "steps": 1, "delay_s": 0}))).await.unwrap();
    assert!(ctx.results()[0]["text"].as_str().unwrap().starts_with("custom 1/1"));
}

// Added by the port: what the Python tests leave to the reference's runner.

#[tokio::test]
async fn ui003_the_hand_off_is_asked_for_before_any_result() {
    let ctx = FakeContext::new(&adapter());
    let raw = json!({"message": "hi", "steps": 1, "delay_s": 0, "ask_human": true});
    adapter().run(&ctx, input(raw)).await.unwrap();
    assert_eq!(ctx.handoffs(), ["demo hand-off: select Resume to continue"]);
}

#[tokio::test]
async fn core012_a_hanging_run_ends_when_cancelled() {
    let ctx = std::sync::Arc::new(FakeContext::new(&adapter()));
    let run = tokio::spawn({
        let ctx = ctx.clone();
        async move {
            adapter()
                .run(ctx.as_ref(), input(json!({"message": "hi", "steps": 1, "delay_s": 0, "hang": true})))
                .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!run.is_finished(), "hangs until cancelled");
    ctx.cancelled.set();
    let summary =
        tokio::time::timeout(std::time::Duration::from_secs(5), run).await.unwrap().unwrap().unwrap();
    assert_eq!(summary.results, 1);
}

#[tokio::test]
async fn core012_the_delay_is_slept_after_each_line() {
    let ctx = FakeContext::new(&adapter());
    let started = std::time::Instant::now();
    adapter().run(&ctx, input(json!({"message": "hi", "steps": 3, "delay_s": 0.05}))).await.unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_millis(150));
}

#[test]
fn core012_input_defaults_and_schema() {
    let inp = input(json!({"message": "hi"}));
    assert_eq!(inp, EchoInput::new("hi"));
    // The runner stores the dump, so the run's input shows the defaults (as Python stores them).
    let dumped = heimdall_adapter_sdk::DynAdapter::dump_input(
        &adapter(),
        &heimdall_adapter_sdk::DynAdapter::validate_input(&adapter(), &json!({"message": "hi"})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        dumped,
        json!({"message": "hi", "steps": 3, "delay_s": 0.2, "fail_with": null, "fail_after_step": 0, "hang": false, "ask_human": false})
    );
    assert_eq!(EchoInput::json_schema()["required"], json!(["message"]));
}

#[tokio::test]
#[ignore = "live: the canary (demo_echo's runs offline, as in the reference)"]
async fn canary() {
    let ctx = FakeContext::new(&adapter());
    let summary =
        adapter().run(&ctx, input(json!({"message": "canary", "steps": 1, "delay_s": 0}))).await.unwrap();
    assert!(summary.results >= 1);
}
