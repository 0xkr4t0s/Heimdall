//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_terrain_fixtures.py`, which runs `geo_terrain`, numpy and Pillow.
//! `GEO_TERRAIN_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use std::collections::BTreeMap;

use base64::Engine;
use heimdall_adapter_geo_terrain::skyline::{self, FitOptions, Horizon};
use heimdall_adapter_geo_terrain::{TerrainInput, adapter, npy};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, InputError, is_cancelled};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use common::{Spec, synthetic};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_TERRAIN_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn sha_f64(values: &[f64]) -> String {
    sha(&values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())
}

fn sha_f32(values: &[f32]) -> String {
    sha(&values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn floats(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(f).collect()
}

fn points(v: &Value) -> Vec<[f64; 2]> {
    v.as_array().unwrap().iter().map(|p| [f(&p[0]), f(&p[1])]).collect()
}

/// The generator's `arr()`: shape, SHA-256 of the bytes and a few values; on a mismatch the
/// samples say where.
fn check_arr(what: &str, want: &Value, shape: &[usize], sha256: &str, flat: &dyn Fn(usize) -> f64) {
    let want_shape: Vec<usize> =
        want["shape"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
    assert_eq!(want_shape, shape, "{what}: shape");
    for s in want["samples"].as_array().unwrap() {
        let i = s[0].as_u64().unwrap() as usize;
        assert_eq!(flat(i), f(&s[1]), "{what}: value {i}");
    }
    assert_eq!(sha256, want["sha256"].as_str().unwrap(), "{what}: bytes");
}

fn error_json(err: &AdapterError) -> Value {
    json!({"class": err.error_class(), "message": err.message})
}

// ---------- inputs ----------

#[test]
fn geo028_the_input_schema_is_pydantics() {
    assert_eq!(TerrainInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo028_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match TerrainInput::validate(raw) {
            Ok(input) => {
                assert!(case["errors"].as_array().unwrap().is_empty(), "{raw}: accepted, pydantic refused");
                assert_eq!(input.dump().unwrap(), case["ok"], "{raw}");
            }
            Err(errors) => {
                let errors: Vec<InputError> = errors;
                assert_eq!(serde_json::to_value(&errors).unwrap(), case["errors"], "{raw}");
            }
        }
    }
}

// ---------- geometry ----------

#[test]
fn geo028_world_fraction_is_numpys() {
    for case in fixture("geometry.json")["world_fraction"].as_array().unwrap() {
        let (fx, fy) = skyline::world_fraction(f(&case[0]), f(&case[1]));
        assert_eq!((fx, fy), (f(&case[2]), f(&case[3])), "{case}");
    }
}

#[test]
fn geo028_ray_distances_and_azimuths_are_numpys() {
    let g = fixture("geometry.json");
    for case in g["ray_distances"].as_array().unwrap() {
        let d = skyline::ray_distances(f(&case["max_m"]));
        check_arr("ray_distances", &case["values"], &[d.len()], &sha_f64(&d), &|i| d[i]);
    }
    for case in g["azimuth_grid"].as_array().unwrap() {
        let a = skyline::azimuth_grid(
            f(&case["start"]),
            f(&case["span"]),
            case["count"].as_u64().unwrap() as usize,
        );
        check_arr("azimuth_grid", &case["values"], &[a.len()], &sha_f64(&a), &|i| a[i]);
    }
}

fn case_rays(case: &Value) -> skyline::Rays {
    let az =
        skyline::azimuth_grid(f(&case["start"]), f(&case["span"]), case["count"].as_u64().unwrap() as usize);
    let dist = skyline::ray_distances(f(&case["max_m"]));
    skyline::rays(f(&case["lat"]), f(&case["lon"]), &az, &dist)
}

#[test]
fn geo028_rays_are_numpys() {
    for case in fixture("geometry.json")["rays"].as_array().unwrap() {
        let r = case_rays(case);
        let shape = [r.azimuths.len(), r.dist.len()];
        check_arr("rays fx", &case["fx"], &shape, &sha_f64(&r.fx), &|i| r.fx[i]);
        check_arr("rays fy", &case["fy"], &shape, &sha_f64(&r.fy), &|i| r.fy[i]);
        assert_eq!(json!([r.origin.0, r.origin.1]), case["origin"]);
    }
}

#[test]
fn geo028_the_tile_plan_is_the_references() {
    for case in fixture("geometry.json")["plan_zoom"].as_array().unwrap() {
        let r = case_rays(case);
        let got = skyline::plan_zoom(
            &r,
            case["max_zoom"].as_i64().unwrap(),
            case["min_zoom"].as_i64().unwrap(),
            case["max_tiles"].as_i64().unwrap(),
        );
        match got {
            Ok((zoom, need)) => {
                let tiles: Vec<[i64; 2]> = need.iter().map(|&(x, y)| [x, y]).collect();
                assert_eq!(json!({"zoom": zoom, "tiles": tiles}), case["ok"], "{}", case["lat"]);
            }
            Err(err) => assert_eq!(error_json(&err), case["error"]),
        }
    }
}

#[test]
fn geo028_trace_angles_are_numpys() {
    for case in fixture("geometry.json")["trace_angles"].as_array().unwrap() {
        let (az, el) = skyline::trace_angles(&points(&case["trace"]), f(&case["fov"]), f(&case["aspect"]));
        assert_eq!((az, el), (floats(&case["az"]), floats(&case["el"])), "{case}");
    }
}

#[test]
fn geo028_trace_fits_are_the_references() {
    for c in fixture("geometry.json")["fit_trace"].as_array().unwrap() {
        let count = c["count"].as_u64().unwrap() as usize;
        let (span, start) = (f(&c["span"]), f(&c["start"]));
        let az = skyline::azimuth_grid(start, span, count);
        let sky: Vec<f64> = (0..count)
            .map(|i| {
                let i = i as f64;
                f(&c["a"]) * (i * f(&c["f1"]) + f(&c["p"])).sin() + f(&c["b"]) * (i * f(&c["f2"])).cos()
            })
            .collect();
        let h = Horizon {
            azimuths: az,
            dist: vec![1.0],
            cover: vec![0.0],
            elevation: sky.clone(),
            distance: sky.clone(),
            height: sky,
            ground: 0.0,
            eye: 0.0,
        };
        let options = FitOptions {
            step: span / count as f64,
            full_circle: c["full"].as_bool().unwrap(),
            fov: f(&c["fov"]),
            aspect: f(&c["aspect"]),
            heading: c["heading"].as_f64(),
            tolerance: f(&c["tol"]),
            fov_tolerance: f(&c["fov_tol"]),
        };
        match skyline::fit_trace(&h, &points(&c["trace"]), &options) {
            Ok(fit) => assert_eq!(
                json!({"rmse": fit.rmse, "score": fit.score, "heading": fit.heading,
                       "vertical_offset": fit.vertical_offset, "fov": fit.fov}),
                c["ok"],
                "{c}"
            ),
            Err(err) => assert_eq!(error_json(&err), c["error"], "{c}"),
        }
    }
}

#[test]
fn geo028_tiles_decode_as_pillow_reads_them() {
    let g = fixture("geometry.json");
    let blobs = g["decode_tile"]["blobs"].as_object().unwrap();
    for case in g["decode_tile"]["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let data = base64::engine::general_purpose::STANDARD.decode(blobs[name].as_str().unwrap()).unwrap();
        let what = format!("{name} {}", case["encoding"]);
        match skyline::decode_tile(&data, case["encoding"].as_str().unwrap()) {
            Ok(h) => {
                assert!(case.get("error").is_none(), "{what}: decoded, Python said {}", case["error"]);
                check_arr(&what, &case["ok"], &[h.px, h.px], &sha_f32(&h.data), &|i| f64::from(h.data[i]));
            }
            Err(err) => assert_eq!(error_json(&err), case["error"], "{what}"),
        }
    }
}

#[test]
fn geo028_synthetic_tiles_are_the_generators() {
    for case in fixture("geometry.json")["tiles"].as_array().unwrap() {
        let spec = Spec::from_json(&case["spec"]);
        let (z, x, y) =
            (case["z"].as_i64().unwrap(), case["x"].as_i64().unwrap(), case["y"].as_i64().unwrap());
        let h = skyline::decode_tile(&common::tile_png(&spec, z, x, y), "terrarium").unwrap();
        check_arr(&format!("{spec:?}"), &case["heights"], &[256, 256], &sha_f32(&h.data), &|i| {
            f64::from(h.data[i])
        });
    }
}

// ---------- runs ----------

fn pixels(png: &[u8]) -> Value {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap().to_rgb8();
    json!({"size": [img.width(), img.height()], "pixels_sha256": sha(img.as_raw())})
}

fn run_case(case: &Value) -> Map<String, Value> {
    let t = &case["tiles"];
    let spec = Spec::from_json(&t["spec"]);
    let tiles = if t["missing"] == "all" {
        std::sync::Arc::new(|_: Option<&str>, _, _, _| None) as common::TileFn
    } else {
        let missing = t["missing"]
            .as_array()
            .map(|m| {
                m.iter()
                    .map(|v| (v[0].as_i64().unwrap(), v[1].as_i64().unwrap(), v[2].as_i64().unwrap()))
                    .collect()
            })
            .unwrap_or_default();
        synthetic(spec, t["encoding"].as_str().unwrap_or("terrarium"), missing)
    };
    let mut ctx = FakeContext::new(&adapter()).with_tiles(move |s, z, x, y| tiles(s, z, x, y));
    if let Some(config) = case["config"].as_object() {
        ctx = ctx.with_config(config.clone());
    }
    if case["cancelled"] == true {
        ctx.cancelled.set();
    }
    let input = TerrainInput::validate(&case["input"]).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(adapter().run(&ctx, input))
    }));
    let mut out = Map::new();
    match outcome {
        Ok(Ok(summary)) => {
            out.insert(
                "summary".into(),
                json!({"message": summary.message, "results": summary.results, "evidence": summary.evidence,
                       "tool_version": summary.tool_version}),
            );
        }
        Ok(Err(err)) if is_cancelled(&err) => {
            out.insert("error".into(), json!({"class": "Cancelled", "message": ""}));
        }
        Ok(Err(err)) => {
            out.insert("error".into(), error_json(&err));
        }
        Err(panic) => {
            let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
            out.insert("error".into(), json!({"class": "InternalError", "message": message}));
        }
    }
    let results: Vec<Value> = ctx
        .results()
        .into_iter()
        .map(|mut r| {
            r["sha256"] = json!("<sha>");
            r
        })
        .collect();
    out.insert("results".into(), json!(results));
    let progress: Vec<Value> =
        ctx.progress_calls.lock().unwrap().iter().map(|(p, m)| json!([p, m])).collect();
    out.insert("progress".into(), json!(progress));
    out.insert("tokens".into(), json!(ctx.tokens()));
    let requests: Vec<Value> =
        ctx.tile_requests.lock().unwrap().iter().map(|(s, z, x, y)| json!([s, z, x, y])).collect();
    out.insert("tile_requests".into(), json!(requests));
    let captures: Vec<Value> = ctx
        .captures()
        .into_iter()
        .map(|cap| {
            let mut transform = cap.options.transform.clone().unwrap();
            transform.insert("tool".into(), json!("<tool>"));
            transform.insert("tool_version".into(), json!("<tool>"));
            let heimdall_adapter_sdk::context::CaptureData::Bytes(png) = &cap.data else { panic!("bytes") };
            json!({"mime": cap.options.mime, "source_url": cap.options.source_url,
                   "original_name": cap.options.original_name, "transform": transform, "view": pixels(png)})
        })
        .collect();
    out.insert("captures".into(), json!(captures));
    out
}

fn as_floats(progress: &Value) -> Value {
    json!(progress.as_array().unwrap().iter().map(|p| json!([f(&p[0]), p[1]])).collect::<Vec<_>>())
}

#[test]
fn geo028_runs_match_the_reference() {
    let fixture = fixture("runs.json");
    let runs = fixture["runs"].as_array().unwrap();
    assert!(runs.len() >= 30);
    for (i, case) in runs.iter().enumerate() {
        let got = run_case(case);
        let want: BTreeMap<&str, &Value> =
            ["summary", "error", "results", "progress", "tokens", "tile_requests", "captures"]
                .into_iter()
                .filter_map(|k| case.get(k).map(|v| (k, v)))
                .collect();
        for (k, v) in &want {
            // Python passes `progress(100, ...)` an int; the Rust context takes a float.
            let v = if *k == "progress" { &as_floats(v) } else { *v };
            assert_eq!(got.get(*k), Some(v), "run {i} ({}): {k}", case["input"]);
        }
        assert_eq!(got.len(), want.len(), "run {i}: outcome keys");
    }
}

#[test]
fn geo028_the_tool_named_in_the_evidence_is_this_crate() {
    assert_eq!(heimdall_adapter_geo_terrain::TOOL, "heimdall-adapter-geo-terrain");
    assert!(npy::round(0.125, 2) == 0.12);
}
