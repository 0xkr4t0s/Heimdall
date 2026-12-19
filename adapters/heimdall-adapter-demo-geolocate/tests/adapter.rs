//! The Python adapter's tests (`demo_geolocate/test_adapter.py`; 08 §3 GEO; GEO-011) on the SDK's
//! test kit: a scripted round uses `ctx.geoint()` the way a real agent round does, and never a model
//! or the network.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_demo_geolocate::script::{RoundScript, default_script, fill, parse_script};
use heimdall_adapter_demo_geolocate::{DemoGeolocate, RoundInput, adapter, ai};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, AdapterKind, ErrorClass};
use heimdall_geoint_types::{CandidateIn, ClueIn, GeointState, StepView, ToolBox, ToolRequest};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const INV: &str = "01JF6Z0000000000000000000A";

fn subject() -> String {
    "a".repeat(64)
}

fn state(steps: Vec<Value>) -> GeointState {
    serde_json::from_value(json!({
        "investigation": {
            "id": INV, "case_id": "case", "subject_sha256": subject(), "subject_kind": "image",
            "title": "t", "status": "running", "mode": "autopilot", "budget": {}, "used": {},
            "skills": [], "created_at": "2026-12-19T12:00:00Z", "updated_at": "2026-12-19T12:00:00Z",
        },
        "clues": [], "candidates": [], "steps_total": steps.len(), "steps": steps,
    }))
    .unwrap()
}

fn toolbox(tools: &[&str]) -> ToolBox {
    let offers: Vec<Value> = tools
        .iter()
        .map(|t| json!({"tool": t, "title": t, "approval": "auto", "input_schema": {}}))
        .collect();
    serde_json::from_value(json!({
        "round": 1, "mode": "autopilot", "tools": offers, "outside_tools": "ask",
        "rounds_left": 7, "tool_calls_left": 30, "input_tokens_left": 400_000,
    }))
    .unwrap()
}

fn result_step(seq: i64, call: &str, round: i64, status: &str, evidence: &[String]) -> Value {
    let evidence: Vec<Value> =
        evidence.iter().map(|e| json!({"sha256": e, "mime": "image/png", "size": 10})).collect();
    let step: StepView = serde_json::from_value(json!({
        "id": seq, "investigation_id": INV, "seq": seq, "kind": "tool_result",
        "payload": {"call_id": call, "round": round, "tool": "media_crop", "input": {}, "status": status,
                    "evidence": evidence},
        "run_id": null, "job_id": null, "ts": "2026-12-19T12:00:00Z",
    }))
    .unwrap();
    serde_json::to_value(step).unwrap()
}

fn context(adapter: &DemoGeolocate, steps: Vec<Value>) -> FakeContext {
    FakeContext::new(adapter)
        .with_geoint_state(state(steps))
        .with_toolbox(toolbox(&["media_crop", "media_metadata"]))
}

fn calls(ctx: &FakeContext, name: &str) -> Vec<Value> {
    ctx.geoint_calls().into_iter().filter(|c| c.0 == name).map(|c| c.2).collect()
}

fn round(n: i64) -> RoundInput {
    RoundInput { investigation_id: INV.to_owned(), round: n }
}

fn tool(name: &str, input: Value) -> ToolRequest {
    let Value::Object(input) = input else { panic!("an object") };
    ToolRequest { tool: name.to_owned(), input, reason: String::new() }
}

#[test]
fn meta_is_an_ai_adapter_that_calls_nothing() {
    let meta = adapter().meta().clone();
    assert_eq!(
        (meta.name.as_str(), meta.kind, meta.source_key.as_str()),
        ("demo_geolocate", AdapterKind::Ai, "demo_geolocate")
    );
    let mut config = Map::new();
    config.insert("script".to_owned(), json!(""));
    assert_eq!(meta.config, config);
    assert!(meta.requires.is_empty());
}

#[tokio::test]
async fn geo011_the_default_script_asks_for_a_tool_then_is_done() {
    let a = adapter();
    let ctx = context(&a, Vec::new());
    let summary = a.run(&ctx, round(1)).await.unwrap();
    assert_eq!(summary.results, 1);
    let [step] = calls(&ctx, "add_step").try_into().unwrap();
    assert_eq!(step["kind"], "triage");
    assert_eq!(step["payload"]["tools_on_offer"], json!(["media_crop", "media_metadata"]));
    assert_eq!(step["payload"]["tool_results"], json!([]));
    let [end] = calls(&ctx, "finish_round").try_into().unwrap();
    assert_eq!(end["done"], Value::Null);
    let expected = ToolRequest {
        reason: "demo: read metadata".to_owned(),
        ..tool("media_metadata", json!({"media_sha256": subject()}))
    };
    assert_eq!(end["tool_calls"], json!([expected]));
    assert_eq!(
        ctx.results(),
        vec![json!({"round": 1, "clues": 0, "candidates": 0, "tool_calls": 1, "done": null})]
    );

    let ctx = context(&a, vec![result_step(1, "1.1", 1, "succeeded", &[])]);
    a.run(&ctx, round(2)).await.unwrap();
    let [step] = calls(&ctx, "add_step").try_into().unwrap();
    assert_eq!(step["kind"], "round");
    assert_eq!(
        step["payload"]["tool_results"],
        json!([{"call_id": "1.1", "tool": "media_crop", "status": "succeeded"}])
    );
    let [clues] = calls(&ctx, "add_clues").try_into().unwrap();
    assert_eq!(clues["ai"], json!(ai()));
    assert_eq!(clues["clues"][0]["type"], "other");
    let [end] = calls(&ctx, "finish_round").try_into().unwrap();
    assert_eq!(end, json!({"tool_calls": [], "done": "the demo script has nothing left to try"}));
}

#[tokio::test]
async fn geo011_a_round_past_the_script_says_it_is_done() {
    let a = DemoGeolocate::with_script(vec![RoundScript {
        note: "only one".to_owned(),
        ..RoundScript::default()
    }]);
    let ctx = context(&a, Vec::new());
    a.run(&ctx, round(2)).await.unwrap();
    assert_eq!(
        calls(&ctx, "finish_round"),
        vec![json!({"tool_calls": [], "done": "the script has no more rounds"})]
    );
    assert_eq!(
        ctx.results(),
        vec![
            json!({"round": 2, "clues": 0, "candidates": 0, "tool_calls": 0, "done": "the script has no more rounds"})
        ]
    );
}

#[tokio::test]
async fn geo011_a_round_writes_findings_reports_tokens_and_fills_placeholders() {
    let clue: ClueIn = serde_json::from_value(json!({"type": "text", "summary": "a street name"})).unwrap();
    let candidate: CandidateIn = serde_json::from_value(
        json!({"geom": {"type": "Point", "coordinates": [21.0122, 52.2297]}, "radius_m": 500, "supports": ["$clues"]}),
    )
    .unwrap();
    let a = DemoGeolocate::with_script(vec![
        RoundScript::default(),
        RoundScript {
            note: "read the crop".to_owned(),
            clues: vec![clue],
            candidates: vec![candidate],
            tools: vec![tool("media_crop", json!({"image_sha256": "$last_evidence", "of": ["$subject"]}))],
            input_tokens: 1200,
            ..RoundScript::default()
        },
    ]);
    let captured = "b".repeat(64);
    let previous = vec![
        result_step(1, "1.1", 1, "succeeded", std::slice::from_ref(&captured)),
        result_step(2, "1.2", 1, "failed", &[]),
        result_step(3, "0.1", 0, "succeeded", &["c".repeat(64)]), // not the last round's
    ];
    let ctx = context(&a, previous);
    a.run(&ctx, round(2)).await.unwrap();

    let [step] = calls(&ctx, "add_step").try_into().unwrap();
    let statuses: Vec<&Value> =
        step["payload"]["tool_results"].as_array().unwrap().iter().map(|r| &r["status"]).collect();
    assert_eq!(statuses, [&json!("succeeded"), &json!("failed")]);
    let [candidates] = calls(&ctx, "add_candidates").try_into().unwrap();
    assert_eq!(candidates["candidates"][0]["supports"], json!(["clue-1"]));
    assert_eq!(candidates["ai"], json!(ai()));
    let [update] = calls(&ctx, "update").try_into().unwrap();
    assert_eq!(update["used"]["input_tokens"], 1200);
    assert_eq!(update["status"], Value::Null);
    let [end] = calls(&ctx, "finish_round").try_into().unwrap();
    assert_eq!(end["tool_calls"][0]["input"], json!({"image_sha256": captured, "of": [subject()]}));
    assert_eq!(
        ctx.results(),
        vec![json!({"round": 2, "clues": 1, "candidates": 1, "tool_calls": 1, "done": null})]
    );
}

#[tokio::test]
async fn geo011_a_scripted_failure_fails_the_round_after_its_trail_step() {
    let a = DemoGeolocate::with_script(vec![RoundScript {
        note: "about to fail".to_owned(),
        fail: Some("the model gave no answer".to_owned()),
        ..RoundScript::default()
    }]);
    let ctx = context(&a, Vec::new());
    let e = a.run(&ctx, round(1)).await.unwrap_err();
    assert_eq!((e.class, e.message.as_str()), (ErrorClass::ParseError, "the model gave no answer"));
    assert_eq!(calls(&ctx, "add_step").len(), 1);
    assert!(calls(&ctx, "finish_round").is_empty());
}

#[tokio::test]
async fn geo011_a_cancelled_round_ends_nothing() {
    let a = DemoGeolocate::with_script(vec![RoundScript {
        wait_s: 30.0,
        done: Some("never said".to_owned()),
        ..RoundScript::default()
    }]);
    let ctx = context(&a, Vec::new());
    ctx.cancelled.set();
    let summary = a.run(&ctx, round(1)).await.unwrap();
    assert!(summary.message.contains("cancelled"));
    assert!(calls(&ctx, "finish_round").is_empty());
    assert!(ctx.results().is_empty());
}

#[tokio::test]
async fn geo011_a_wait_ends_when_the_run_is_cancelled() {
    let a = DemoGeolocate::with_script(vec![RoundScript { wait_s: 600.0, ..RoundScript::default() }]);
    let ctx = std::sync::Arc::new(context(&a, Vec::new()));
    let cancel = std::sync::Arc::clone(&ctx);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel.cancelled.set();
    });
    let summary = tokio::time::timeout(std::time::Duration::from_secs(10), a.run(ctx.as_ref(), round(1)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(summary.message, "round 1: cancelled");
}

#[tokio::test]
async fn the_script_comes_from_config_when_not_given() {
    let a = adapter();
    let mut config = Map::new();
    config.insert("script".to_owned(), json!(r#"[{"note": "from config", "done": "configured"}]"#));
    let ctx = context(&a, Vec::new()).with_config(config);
    a.run(&ctx, round(1)).await.unwrap();
    assert_eq!(calls(&ctx, "finish_round"), vec![json!({"tool_calls": [], "done": "configured"})]);
}

#[test]
fn test_parse_script() {
    assert_eq!(parse_script(Some(&json!(""))).unwrap(), default_script());
    assert_eq!(parse_script(None).unwrap(), default_script());
    assert_eq!(parse_script(Some(&json!([{"note": "a"}]))).unwrap()[0].note, "a");
    for bad in ["not json", r#"{"note": "a"}"#, r#"[{"surprise": 1}]"#, r#"[{"wait_s": -1}]"#] {
        let e = parse_script(Some(&json!(bad))).unwrap_err();
        assert_eq!(e.class, ErrorClass::InvalidInput);
        assert!(e.message.contains("not a list of rounds"), "{bad}: {}", e.message);
    }
}

#[test]
fn test_fill_needs_evidence_for_last_evidence() {
    assert_eq!(fill(&json!({"a": ["$subject", 1]}), &subject(), None).unwrap(), json!({"a": [subject(), 1]}));
    let e = fill(&json!({"image": "$last_evidence"}), &subject(), None).unwrap_err();
    assert_eq!(e.class, ErrorClass::ParseError);
    assert!(e.message.contains("captured nothing"));
}

#[test]
fn test_round_input_is_what_the_runtime_gives() {
    assert_eq!(RoundInput::validate(&json!({"investigation_id": INV, "round": 3})).unwrap().round, 3);
    for bad in [json!({"investigation_id": "nope", "round": 1}), json!({"investigation_id": INV, "round": 0})]
    {
        assert!(RoundInput::validate(&bad).is_err());
    }
}
