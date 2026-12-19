//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_suncalc_fixtures.py` from `geo_suncalc` and its `solar` module, compared
//! double for double. `GEO_SUNCALC_PARITY_DIR` points the tests at a generated set
//! (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used, clippy::float_cmp)]

use heimdall_adapter_geo_suncalc::{SunInput, adapter, calc, py, sample, solar, solar_noon};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use heimdall_geoint_types::datetime::PyDateTime;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_SUNCALC_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn instant(text: &str) -> i64 {
    calc::utc_of(&PyDateTime::parse(text).unwrap()).unwrap()
}

/// The same doubles (bit for bit, so -0.0 and 0.0 differ).
fn same(ours: f64, theirs: &Value, label: &str) {
    let theirs = f(theirs);
    assert!(ours.to_bits() == theirs.to_bits(), "{label}: {ours:?} != {theirs:?}");
}

#[test]
fn geo016_the_input_schema_is_pydantics() {
    assert_eq!(SunInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo016_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match SunInput::validate(raw) {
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

#[test]
fn geo016_sun_positions_equal_pythons() {
    let solar_fixture = fixture("solar.json");
    let cases = solar_fixture["positions"].as_array().unwrap();
    assert!(cases.len() >= 1000);
    for case in cases {
        let (lat, lon) = (f(&case["lat"]), f(&case["lon"]));
        let t = instant(case["time"].as_str().unwrap());
        let label = format!("{lat} {lon} {}", case["time"]);
        same(solar::julian_day(t), &case["julian_day"], &label);
        let p = solar::sun_position(lat, lon, t);
        let ours = [
            p.azimuth_deg,
            p.elevation_deg,
            p.geometric_elevation_deg,
            p.declination_deg,
            p.equation_of_time_min,
            p.solar_time_min,
        ];
        for (i, v) in ours.iter().enumerate() {
            same(*v, &case["position"][i], &format!("{label} position[{i}]"));
        }
        let s = solar::subsolar(t);
        for (i, v) in [s.declination_deg, s.equation_of_time_min, s.latitude, s.longitude].iter().enumerate()
        {
            same(*v, &case["subsolar"][i], &format!("{label} subsolar[{i}]"));
        }
        assert_eq!(serde_json::to_value(sample(lat, lon, t)).unwrap(), case["sample"], "{label}");
    }
}

#[test]
fn geo016_helpers_equal_pythons() {
    let fx = fixture("solar.json");
    for case in fx["refraction"].as_array().unwrap() {
        let h = f(&case[0]);
        same(solar::refraction_deg(h), &case[1], &format!("refraction {h}"));
        same(solar::apparent_to_geometric(h), &case[2], &format!("apparent_to_geometric {h}"));
    }
    for case in fx["destinations"].as_array().unwrap() {
        let (lat, lon) = solar::destination(f(&case[0]), f(&case[1]), f(&case[2]), f(&case[3]));
        same(lat, &case[4][0], &format!("destination {case}"));
        same(lon, &case[4][1], &format!("destination {case}"));
    }
    for case in fx["angle_diff"].as_array().unwrap() {
        same(solar::angle_diff(f(&case[0]), f(&case[1])), &case[2], &format!("angle_diff {case}"));
    }
    for case in fx["elevation_from_ratio"].as_array().unwrap() {
        same(solar::elevation_from_ratio(f(&case[0])), &case[1], &format!("elevation_from_ratio {case}"));
    }
    let format = time::macros::format_description!("[year]-[month]-[day]");
    for case in fx["solar_noon"].as_array().unwrap() {
        let day = time::Date::parse(case[0].as_str().unwrap(), &format).unwrap();
        let ours = match solar_noon(day, f(&case[1])) {
            Ok(t) => json!(py::isoformat(t)),
            Err(crash) => json!({"crash": crash.0}),
        };
        assert_eq!(ours, case[2], "solar_noon {case}");
    }
}

#[tokio::test]
async fn geo016_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let input = SunInput::validate(&case["input"]).unwrap();
        let mut ctx = FakeContext::new(&adapter());
        if let Value::Object(config) = &case["config"] {
            ctx = ctx.with_config(config.clone());
        }
        let label = format!("{} config={}", case["input"], case["config"]);
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                // What Python lets escape (an internal error) is a ParseError with its text here.
                let class = match case["error"]["class"].as_str().unwrap() {
                    "InternalError" => "ParseError",
                    other => other,
                };
                assert_eq!(
                    json!({"class": error.class.as_str(), "message": error.message}),
                    json!({"class": class, "message": case["error"]["message"]}),
                    "{label}"
                );
            }
        }
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        let theirs: Vec<Value> =
            case["progress"].as_array().unwrap().iter().map(|p| json!([f(&p[0]), p[1]])).collect();
        assert_eq!(progress, theirs, "{label}");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}");
    }
}
