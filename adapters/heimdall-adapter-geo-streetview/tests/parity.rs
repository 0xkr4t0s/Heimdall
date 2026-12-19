//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_streetview_fixtures.py`, which runs `parse.py`, pydantic and the adapter
//! itself (on the Python test kit, with a stand-in viewer page on a virtual clock).
//! `GEO_STREETVIEW_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::{Pano, Scenario, StandIn};
use heimdall_adapter_geo_streetview::parse::{
    bearing_deg, capture_date, destination, distance_m, fov_for_zoom, google_state, py_round, sweep_headings,
    turn_deg, view_url,
};
use heimdall_adapter_geo_streetview::pyunicode::{DECIMAL_ZEROS, WORD_RANGES};
use heimdall_adapter_geo_streetview::{GeoStreetView, StreetViewInput};
use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext};
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError, RunContext, is_cancelled};
use heimdall_core::canonical::py_float_repr;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_STREETVIEW_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

/// `repr(x)`.
fn r(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |x| {
        Value::String(match x {
            f64::INFINITY => "inf".to_owned(),
            f64::NEG_INFINITY => "-inf".to_owned(),
            x if x.is_nan() => "nan".to_owned(),
            x => py_float_repr(x),
        })
    })
}

fn f(v: &Value) -> f64 {
    let text = v.as_str().unwrap();
    match text {
        "inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        "nan" => f64::NAN,
        _ => text.parse().unwrap(),
    }
}

#[test]
fn the_unicode_tables_are_python_312s() {
    let tables = fixture("unicode.json");
    assert_eq!(json!(DECIMAL_ZEROS), tables["decimal_zeros"]);
    let ranges: Vec<[u32; 2]> = WORD_RANGES.iter().map(|(a, b)| [*a, *b]).collect();
    assert_eq!(json!(ranges), tables["word_ranges"]);
}

#[test]
fn geo022_addresses_are_read_as_python_reads_them() {
    let parse = fixture("parse.json");
    let cases = parse["states"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let url = case["url"].as_str().unwrap();
        let s = google_state(url);
        let got = json!({
            "url": url,
            "kind": s.kind.as_str(),
            "lat": r(s.lat),
            "lon": r(s.lon),
            "heading": r(s.heading),
            "pitch": r(s.pitch),
            "fov": r(s.fov),
            "pano_id": s.pano_id,
            "contributed": s.contributed,
        });
        assert_eq!(&got, case, "{url:?}");
    }
}

#[test]
fn geo022_capture_dates_are_read_as_python_reads_them() {
    let parse = fixture("parse.json");
    let cases = parse["dates"].as_array().unwrap();
    assert!(cases.len() > 400);
    for case in cases {
        let text = case["text"].as_str().unwrap();
        assert_eq!(json!(capture_date(Some(text), false)), case["any"], "{text:?}");
        assert_eq!(json!(capture_date(Some(text), true)), case["labelled"], "{text:?} (labelled only)");
    }
}

#[test]
fn geo022_addresses_are_built_as_python_builds_them() {
    let parse = fixture("parse.json");
    for case in parse["addresses"].as_array().unwrap() {
        let cam: Vec<f64> = case["camera"].as_array().unwrap().iter().map(f).collect();
        let got = view_url(
            case["template"].as_str().unwrap(),
            (cam[0], cam[1], cam[2], cam[3]),
            f(&case["fov"]),
            case["pano_id"].as_str(),
        )
        .ok();
        assert_eq!(json!(got), case["url"], "{case}");
    }
}

#[test]
fn the_geometry_is_pythons_to_the_bit() {
    let parse = fixture("parse.json");
    for case in parse["zooms"].as_array().unwrap() {
        assert_eq!(r(Some(fov_for_zoom(f(&case["zoom"])))), case["fov"], "{case}");
    }
    for case in parse["geometry"].as_array().unwrap() {
        let p: Vec<f64> = case["points"].as_array().unwrap().iter().map(f).collect();
        let (lat, lon) = destination(p[0], p[1], f(&case["bearing"]), f(&case["metres"]));
        let got = json!({
            "points": case["points"],
            "bearing": case["bearing"],
            "metres": case["metres"],
            "distance_m": r(Some(distance_m(p[0], p[1], p[2], p[3]))),
            "bearing_deg": r(Some(bearing_deg(p[0], p[1], p[2], p[3]))),
            "destination": [r(Some(lat)), r(Some(lon))],
            "turn_deg": r(Some(turn_deg(p[1], p[3]))),
            "round1": r(Some(py_round(distance_m(p[0], p[1], p[2], p[3]), 1))),
        });
        assert_eq!(&got, case);
    }
    for case in parse["sweeps"].as_array().unwrap() {
        let got: Vec<Value> = sweep_headings(f(&case["heading"]), case["count"].as_i64().unwrap())
            .into_iter()
            .map(|h| r(Some(h)))
            .collect();
        assert_eq!(Value::Array(got), case["headings"], "{case}");
    }
    for case in parse["rounds"].as_array().unwrap() {
        assert_eq!(r(Some(py_round(f(&case["x"]), 1))), case["round1"], "{case}");
    }
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(StreetViewInput::json_schema(), fixture("inputs.json")["schema"]);
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn geo022_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match StreetViewInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

/// A capture as the generator records it: the keyword arguments and the digest.
fn capture_record(call: &heimdall_adapter_sdk::testing::CaptureCall) -> Value {
    let o = &call.options;
    json!({
        "sha256": call.sha256,
        "mime": o.mime,
        "source_url": o.source_url,
        "original_name": o.original_name,
        "transform": o.transform.clone().map(Value::Object),
    })
}

/// Numbers compared as floats (Python's `progress(100, …)` is an int, the trait's an f64).
fn numbers_as_floats(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(numbers_as_floats).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), numbers_as_floats(v))).collect())
        }
        other => other.clone(),
    }
}

#[tokio::test(start_paused = true)]
async fn geo022_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 60);
    for case in runs {
        let label = format!("{} {}", case["input"], case["scenario"]);
        let panos: Vec<Pano> = case["panos"].as_array().unwrap().iter().map(Pano::from_json).collect();
        let page = StandIn::new(Scenario::from_json(&case["scenario"]), panos);
        let browser = FakeBrowser {
            page: page.clone(),
            profile: "geo_streetview/0".to_owned(),
            browser_version: case["browser_version"].as_str().map(str::to_owned),
        };
        let config: Map<String, Value> = case["config"].as_object().unwrap().clone();
        let operator_page = Arc::clone(&page);
        let ctx = FakeContext::new(&heimdall_adapter_geo_streetview::adapter())
            .with_browser(browser)
            .with_config(config)
            .with_handoff(move |_reason| {
                operator_page.operator();
                Box::pin(async {})
            });
        page.cancel.set(ctx.cancelled().clone()).ok();
        let input = StreetViewInput::validate(&case["input"]).unwrap();
        let started = tokio::time::Instant::now();
        let outcome = GeoStreetView::without_pauses().run(&ctx, input).await;
        let elapsed = started.elapsed().as_secs_f64();
        let trace = page.trace();
        let want: Vec<&str> = case["trace"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
        if let Some(i) = (0..trace.len().max(want.len()))
            .find(|i| trace.get(*i).map(String::as_str) != want.get(*i).copied())
        {
            let from = i.saturating_sub(4);
            panic!(
                "{label}: page calls differ at {i}:\nRust   {:?}\nPython {:?}",
                &trace[from..trace.len().min(i + 3)],
                &want[from..want.len().min(i + 3)]
            );
        }
        match outcome {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) if is_cancelled(&error) => {
                assert_eq!(case["error"]["class"], "CancelledError", "{label}: cancelled");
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
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}: results");
        let captures: Vec<Value> = ctx.captures().iter().map(capture_record).collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}: captures");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        assert_eq!(Value::Array(progress), numbers_as_floats(&case["progress"]), "{label}: progress");
        assert_eq!(json!(ctx.handoffs()), case["handoffs"], "{label}: hand-offs");
        let timeouts = vec![heimdall_adapter_geo_streetview::HANDOFF_TIMEOUT_S; ctx.handoffs().len()];
        assert_eq!(json!(timeouts), case["handoff_timeouts"], "{label}");
        let logs: Vec<Value> = ctx
            .log_lines()
            .iter()
            .map(|(level, event, fields)| {
                let fields: Map<String, Value> = fields.iter().cloned().collect();
                json!([level.as_str(), event, fields])
            })
            .collect();
        assert_eq!(Value::Array(logs), case["logs"], "{label}: log lines");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}: rate-limit tokens");
        let want = case["elapsed_s"].as_f64().unwrap();
        assert!((elapsed - want).abs() < 1e-6, "{label}: {elapsed}s on the clock, Python {want}s");
    }
}
