//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/geo_tiles_fixtures.py`, which runs `geo_tiles` and Pillow.
//! `GEO_TILES_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use heimdall_adapter_geo_tiles::{TilesInput, adapter};
use heimdall_adapter_sdk::context::{CaptureData, MapTile};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, RunContext, is_cancelled};
use heimdall_core::timeutil::parse_py_isoformat;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GEO_TILES_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// What the generator's `describe_png` says of the mosaic: chunk types, IHDR, the decompressed
/// IDAT stream (Pillow's filtered rows) and the pixels.
fn describe_png(png: &[u8]) -> Value {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let mut chunks: Vec<String> = Vec::new();
    let (mut ihdr, mut idat) = (String::new(), Vec::new());
    let mut i = 8;
    while i < png.len() {
        let n = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
        let kind = std::str::from_utf8(&png[i + 4..i + 8]).unwrap().to_owned();
        let data = &png[i + 8..i + 8 + n];
        i += 12 + n;
        if kind == "IHDR" {
            ihdr = hex::encode(data);
        }
        if kind == "IDAT" {
            idat.extend_from_slice(data);
            if chunks.last().is_some_and(|k| k == "IDAT") {
                continue;
            }
        }
        chunks.push(kind);
    }
    let img = image::load_from_memory(png).unwrap();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut stream = vec![0_u8; h * (w * 3 + 1)];
    let (out, rc) = zlib_rs::decompress_slice(&mut stream, &idat, zlib_rs::InflateConfig::default());
    assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    json!({
        "chunks": chunks,
        "IHDR": ihdr,
        "stream_sha256": sha(out),
        "mode": "RGB",
        "size": [w, h],
        "pixels_sha256": sha(img.to_rgb8().as_raw()),
    })
}

#[test]
fn geo003_the_input_schema_is_pydantics() {
    assert_eq!(TilesInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo003_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match TilesInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
            }
            Err(found) => assert_eq!(serde_json::to_value(&found).unwrap(), case["errors"], "{raw}"),
        }
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_default()
}

fn context(case: &Value, images: &Arc<BTreeMap<String, Vec<u8>>>) -> Arc<FakeContext> {
    let mut config = adapter().meta().config.clone();
    if let Value::Object(overrides) = &case["config"] {
        if case["replace_config"] == json!(true) {
            config = Map::new();
        }
        config.extend(overrides.clone());
    }
    let ctx = FakeContext::new(&adapter()).with_config(config);
    let cancel = ctx.cancelled().clone();
    let cancel_after = case["cancel_after"].as_u64().map(|n| n as usize);
    if cancel_after == Some(0) {
        cancel.set();
    }
    let answers = case["answers"].as_array().unwrap().clone();
    let images = Arc::clone(images);
    let calls = AtomicUsize::new(0);
    let ctx = ctx.with_tiles(move |source, z, x, y| {
        let i = calls.fetch_add(1, Ordering::SeqCst);
        if cancel_after.is_some_and(|n| i + 1 >= n) {
            cancel.set();
        }
        let answer = if answers.is_empty() { &Value::Null } else { &answers[i % answers.len()] };
        if answer.is_null() {
            return None;
        }
        Some(MapTile {
            source: answer["source"].as_str().or(source).unwrap_or("sat").to_owned(),
            z,
            x,
            y,
            data: images[answer["image"].as_str().unwrap()].clone(),
            mime: "image/png".to_owned(),
            encoding: "image".to_owned(),
            url: format!("https://t.example.org/{z}/{x}/{y}.png"),
            fetched_at: parse_py_isoformat(answer["fetched_at"].as_str().unwrap()).unwrap(),
        })
    });
    Arc::new(ctx)
}

#[tokio::test]
async fn geo003_runs_equal_pythons() {
    let fixture = fixture("runs.json");
    let images: Arc<BTreeMap<String, Vec<u8>>> = Arc::new(
        fixture["images"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                (k.clone(), base64::engine::general_purpose::STANDARD.decode(v.as_str().unwrap()).unwrap())
            })
            .collect(),
    );
    let runs = fixture["runs"].as_array().unwrap();
    assert!(runs.len() > 50);
    for case in runs {
        let label = format!(
            "{} answers={} config={}",
            case["input"],
            case["answers"].as_array().unwrap().len(),
            case["config"]
        );
        let ctx = context(case, &images);
        let input = TilesInput::validate(&case["input"]).unwrap();
        let task_ctx = Arc::clone(&ctx);
        let outcome = tokio::spawn(async move { adapter().run(task_ctx.as_ref(), input).await }).await;
        match outcome {
            Ok(Ok(summary)) => {
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Ok(Err(err)) if is_cancelled(&err) => assert_eq!(case["error"]["class"], "Cancelled", "{label}"),
            Ok(Err(err)) => {
                assert_eq!(err.class.as_str(), case["error"]["class"], "{label}");
                assert_eq!(err.message, case["error"]["message"].as_str().unwrap(), "{label}");
            }
            Err(join) => {
                let text = panic_text(join.into_panic().as_ref());
                assert_eq!(Some(text.as_str()), case["crash"].as_str(), "{label}");
            }
        }
        let requests: Vec<Value> =
            ctx.tile_requests.lock().unwrap().iter().map(|(s, z, x, y)| json!([s, z, x, y])).collect();
        assert_eq!(Value::Array(requests), case["tile_requests"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        let expected_progress: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected_progress, "{label}");
        let captures = ctx.captures();
        let expected = case["captures"].as_array().unwrap();
        assert_eq!(captures.len(), expected.len(), "{label}");
        for (found, expected) in captures.iter().zip(expected) {
            let CaptureData::Bytes(png) = &found.data else { panic!("{label}: captured a path") };
            assert_eq!(found.sha256, sha(png), "{label}");
            assert_eq!(describe_png(png), expected["png"], "{label}");
            let o = &found.options;
            assert_eq!(o.mime.as_deref(), expected["mime"].as_str(), "{label}");
            assert_eq!(o.derived_from.as_deref(), expected["derived_from"].as_str(), "{label}");
            assert_eq!(o.original_name.as_deref(), expected["original_name"].as_str(), "{label}");
            assert_eq!(o.origin.as_deref(), expected["origin"].as_str(), "{label}");
            assert_eq!(o.source_url.as_deref(), expected["source_url"].as_str(), "{label}");
            let mut transform = expected["transform"].clone();
            assert_eq!(transform["tool"], "pillow");
            transform["tool"] = json!("image");
            transform["tool_version"] = json!("0.25.10");
            assert_eq!(Value::Object(o.transform.clone().unwrap()), transform, "{label}");
        }
        // The result names the mosaic's own evidence item.
        let results = ctx.results();
        let expected_results = case["results"].as_array().unwrap();
        assert_eq!(results.len(), expected_results.len(), "{label}");
        for (found, expected) in results.iter().zip(expected_results) {
            let mut expected = expected.clone();
            expected["sha256"] = json!(captures[0].sha256);
            assert_eq!(found, &expected, "{label}");
        }
    }
}
