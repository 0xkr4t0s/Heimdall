//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_nominatim_fixtures.py`, which runs `geo_nominatim` on the Python test
//! kit behind a mock Nominatim. `GEO_NOMINATIM_PARITY_DIR` points the tests at a generated set
//! (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{context, real, serve};
use heimdall_adapter_geo_nominatim::{
    NominatimInput, ParseFail, adapter, error_text, parse_reverse, parse_search, request_url,
};
use heimdall_adapter_sdk::testing::Reply;
use heimdall_adapter_sdk::{Adapter, AdapterInput, is_cancelled, pyjson};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_NOMINATIM_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    STANDARD.decode(v.as_str().unwrap()).unwrap()
}

fn label(raw: &[u8]) -> String {
    String::from_utf8_lossy(&raw[..raw.len().min(300)]).into_owned()
}

#[test]
fn geo015_the_input_schema_is_pydantics() {
    assert_eq!(NominatimInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo015_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match NominatimInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(input.dump().unwrap(), case["ok"], "{raw}");
            }
            Err(found) => assert_eq!(serde_json::to_value(&found).unwrap(), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn geo015_answers_are_read_as_python_reads_them() {
    let parse = fixture("parse.json");
    let cases = parse["places"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let raw = bytes(&case["raw"]);
        let reverse = case["reverse"].as_bool().unwrap();
        let found = match pyjson::loads(&raw) {
            Err(e @ (pyjson::LoadError::Json(_) | pyjson::LoadError::Decode(_))) => {
                json!({"json_error": e.to_string()})
            }
            Err(e) => json!({"crash": format!("{}: {e}", e.exception())}),
            Ok(data) => {
                let parsed = if reverse {
                    parse_reverse(&data).map(|p| serde_json::to_value(p).unwrap())
                } else {
                    parse_search(&data).map(|p| serde_json::to_value(p).unwrap())
                };
                match parsed {
                    Ok(value) => json!({"ok": value}),
                    Err(ParseFail::NotAnAnswer(msg)) => json!({"error": msg}),
                    Err(ParseFail::Uncaught(msg)) => json!({"crash": msg}),
                }
            }
        };
        let mut expected = case.as_object().unwrap().clone();
        expected.remove("raw");
        expected.remove("reverse");
        assert_eq!(found, Value::Object(expected), "{:?} reverse={reverse}", label(&raw));
    }
}

#[test]
fn geo015_request_urls_are_pythons() {
    let parse = fixture("parse.json");
    let cases = parse["urls"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let input = NominatimInput::validate(&case["input"]).unwrap();
        assert_eq!(json!(request_url(case["endpoint"].as_str().unwrap(), &input)), case["url"], "{case}");
    }
}

#[test]
fn geo015_refusals_are_read_as_python_reads_them() {
    let parse = fixture("parse.json");
    let cases = parse["errors"].as_array().unwrap();
    assert!(cases.len() > 20);
    for case in cases {
        let raw = bytes(&case["raw"]);
        let found = match error_text(&raw) {
            Ok(text) => json!({"text": text}),
            Err(e) => json!({"crash": e.message}),
        };
        let mut expected = case.as_object().unwrap().clone();
        expected.remove("raw");
        assert_eq!(found, Value::Object(expected), "{:?}", label(&raw));
    }
}

/// Each scenario is one to four runs on one adapter value (one answer cache), each with its own
/// context and Nominatim. NaN and the infinities in results are `null` on both sides.
#[tokio::test]
async fn geo015_runs_equal_pythons() {
    let scenarios = fixture("runs.json");
    let scenarios = scenarios.as_array().unwrap();
    assert!(scenarios.len() > 100);
    for steps in scenarios {
        let geo = adapter();
        for (n, case) in steps.as_array().unwrap().iter().enumerate() {
            let spec = &case["answer"];
            let mut reply = Reply::status(u16::try_from(spec["status"].as_u64().unwrap()).unwrap())
                .body(bytes(&spec["body"]));
            for (k, v) in spec["headers"].as_object().unwrap() {
                reply = reply.header(k, v.as_str().unwrap());
            }
            let server = serve(reply).await;
            let ctx = context(&geo, &server, case["config"].as_object());
            if case["cancelled"] == json!(true) {
                ctx.cancelled.set();
            }
            let label =
                format!("step {n} {} config={} answer={}", case["input"], case["config"], spec["status"]);
            let input = NominatimInput::validate(&case["input"]).unwrap();
            match geo.run(&ctx, input).await {
                Ok(summary) => {
                    assert_eq!(case["error"], Value::Null, "{label}: succeeded with {summary:?}");
                    assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
                }
                Err(error) => {
                    assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                    let class = if is_cancelled(&error) {
                        "Cancelled".to_owned()
                    } else {
                        error.class.as_str().to_owned()
                    };
                    let expected_class = match case["error"]["class"].as_str().unwrap() {
                        // An exception the reference doesn't catch fails the run as `ParseError` here.
                        "InternalError" => "ParseError",
                        other => other,
                    };
                    assert_eq!(class, expected_class, "{label}: {error}");
                    if class != "Cancelled" {
                        let retry = error.retry_after.map(|d| d.as_secs_f64());
                        assert_eq!(
                            json!({"message": error.message, "retry_after": retry}),
                            json!({"message": case["error"]["message"], "retry_after": case["error"]["retry_after"]}),
                            "{label}"
                        );
                    }
                }
            }
            let requests: Vec<Value> = server
                .requests()
                .iter()
                .map(|r| {
                    json!({
                        "method": r.method,
                        "url": real(&r.target),
                        "user_agent": r.header("user-agent"),
                        "accept": r.header("accept"),
                    })
                })
                .collect();
            assert_eq!(Value::Array(requests), case["requests"], "{label}");
            let captures: Vec<Value> = ctx
                .captures()
                .iter()
                .map(|c| {
                    json!({
                        "sha256": c.sha256,
                        "mime": c.options.mime,
                        "source_url": c.options.source_url.as_deref().map(real),
                        "original_name": c.options.original_name,
                    })
                })
                .collect();
            assert_eq!(Value::Array(captures), case["captures"], "{label}");
            assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        }
    }
}
