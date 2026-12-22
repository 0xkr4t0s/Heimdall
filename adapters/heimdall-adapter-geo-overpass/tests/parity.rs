//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_overpass_fixtures.py`, which runs `geo_overpass` on the Python test kit
//! behind a mock Overpass. `GEO_OVERPASS_PARITY_DIR` points the tests at a generated set
//! (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{context, form, real, serve};
use heimdall_adapter_geo_overpass::{
    Area, OverpassInput, ParseFail, adapter, build_query, parse_answer, ring_area_km2,
};
use heimdall_adapter_sdk::testing::Reply;
use heimdall_adapter_sdk::{Adapter, AdapterInput, is_cancelled, pyjson};
use heimdall_geoint_types::NearFeatureValue;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_OVERPASS_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    STANDARD.decode(v.as_str().unwrap()).unwrap()
}

fn rings(v: &Value) -> Vec<Vec<f64>> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect())
        .collect()
}

#[test]
fn geo015_the_input_schema_is_pydantics() {
    assert_eq!(OverpassInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo015_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match OverpassInput::validate(raw) {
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
    let cases = parse["answers"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let raw = bytes(&case["raw"]);
        let label = String::from_utf8_lossy(&raw[..raw.len().min(300)]).into_owned();
        let radius = case["radius_m"].as_f64().unwrap();
        let found = match pyjson::loads(&raw) {
            Err(e @ (pyjson::LoadError::Json(_) | pyjson::LoadError::Decode(_))) => {
                json!({"json_error": e.to_string()})
            }
            Err(e) => json!({"crash": format!("{}: {e}", e.exception())}),
            Ok(data) => match parse_answer(&data, radius) {
                Ok(answer) => json!({"ok": answer}),
                Err(ParseFail::NotAnAnswer(msg)) => json!({"error": msg}),
                Err(ParseFail::Uncaught(msg)) => json!({"crash": msg}),
            },
        };
        let mut expected = case.clone();
        let expected = expected.as_object_mut().unwrap();
        expected.remove("raw");
        expected.remove("radius_m");
        assert_eq!(found, Value::Object(expected.clone()), "{label:?}");
    }
}

#[test]
fn geo015_queries_are_pythons() {
    let parse = fixture("parse.json");
    let cases = parse["queries"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let feature: NearFeatureValue = serde_json::from_value(case["feature"].clone()).unwrap();
        let ring;
        let area = if case["bbox"].is_array() {
            let b: Vec<f64> = case["bbox"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
            Area::Bbox([b[0], b[1], b[2], b[3]])
        } else {
            ring = rings(&case["ring"]);
            Area::Ring(&ring)
        };
        let int = |k: &str| case[k].as_i64().unwrap();
        let found = build_query(&feature, area, int("max_results"), int("timeout_s"), int("maxsize_bytes"));
        match found {
            Ok(ql) => assert_eq!(json!(ql), case["ql"], "{case}"),
            Err(e) => assert_eq!(json!(e.message), case["error"], "{case}"),
        }
    }
    for case in parse["areas"].as_array().unwrap() {
        let km2 = ring_area_km2(&rings(&case["ring"]));
        assert_eq!(km2.to_bits(), case["km2"].as_f64().unwrap().to_bits(), "{case}");
    }
}

/// NaN and the infinities in results are `null` on both sides (see the generator).
#[tokio::test]
async fn geo015_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let spec = &case["answer"];
        let mut reply = Reply::status(u16::try_from(spec["status"].as_u64().unwrap()).unwrap())
            .body(bytes(&spec["body"]));
        for (k, v) in spec["headers"].as_object().unwrap() {
            reply = reply.header(k, v.as_str().unwrap());
        }
        let server = serve(reply).await;
        let ctx = context(&server, case["config"].as_object());
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{} config={} answer={}", case["input"], case["config"], spec["status"]);
        let input = OverpassInput::validate(&case["input"]).unwrap();
        match adapter().run(&ctx, input).await {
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
                json!({"method": r.method, "url": real(&r.target), "user_agent": r.header("user-agent"),
                       "form": form(r)})
            })
            .collect();
        assert_eq!(Value::Array(requests), case["requests"], "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                let mut transform = c.options.transform.clone().map(Value::Object);
                if let Some(Value::Object(t)) = &mut transform
                    && let Some(Value::String(endpoint)) = t.get_mut("endpoint")
                {
                    *endpoint = real(endpoint);
                }
                json!({
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "source_url": c.options.source_url.as_deref().map(real),
                    "original_name": c.options.original_name,
                    "transform": transform,
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        let expected: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected, "{label}");
    }
}
