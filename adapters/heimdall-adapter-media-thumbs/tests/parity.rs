//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_thumbs_fixtures.py`, which runs `media_thumbs` on the Python test kit.
//! `MEDIA_THUMBS_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
//!
//! A skipped thumbnail's log reason is compared exactly, except two kinds whose text comes from
//! Python's libraries: why Pillow couldn't read or refused an image (`not an image: …`, `not a
//! supported image (…)`: compared as being one of the two) and the name of an httpx exception
//! (compared as being one word).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Cdn, Routes, fixture, images};
use heimdall_adapter_media_thumbs::{ThumbsInput, adapter, image_kind};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn mv004_the_input_schema_is_pydantics() {
    assert_eq!(ThumbsInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn mv004_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match ThumbsInput::validate(raw) {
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

/// The kind of a skip reason, for the reasons whose text is Python's own.
fn reason_kind(reason: &str) -> String {
    // Pillow names formats it reads and the adapter refuses (PCX, TGA…) that the `image` crate
    // doesn't recognise: both are a skip that is not retryable.
    if reason.starts_with("not an image: ") || reason.starts_with("not a supported image (") {
        return "not a usable image".to_owned();
    }
    if !reason.is_empty() && reason.chars().all(|c| c.is_ascii_alphanumeric()) {
        return "an httpx exception".to_owned();
    }
    reason.to_owned()
}

#[test]
fn mv004_images_are_kept_and_skipped_as_pillow_reads_them() {
    let fixture = fixture("images.json");
    let images = images(&fixture);
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    let mut differ = Vec::new();
    for case in cases {
        let name = case["image"].as_str().unwrap();
        let max_pixels = case["max_pixels"].as_i64().unwrap();
        let label = format!("{name} max_pixels={max_pixels}");
        // A file cut short is compared by outcome: which check refuses it first can differ when
        // it is also over `max_pixels` (the `image` crate reads more of the header up front).
        let cut = name.starts_with("cut_");
        let skipped =
            |reason: &str| if cut { json!({"skip": true}) } else { json!({"skip": reason_kind(reason)}) };
        let found = match image_kind(&images[name], max_pixels) {
            Ok((mime, width, height)) => json!({"mime": mime, "width": width, "height": height}),
            Err(skip) => skipped(&skip.reason),
        };
        let expected = match case.get("skip") {
            Some(reason) => skipped(reason.as_str().unwrap()),
            None => json!({"mime": case["mime"], "width": case["width"], "height": case["height"]}),
        };
        if found != expected {
            differ.push(format!("{label}: {found} (Python: {expected})"));
        }
    }
    assert!(differ.is_empty(), "differs from Pillow:\n{}", differ.join("\n"));
}

fn log_lines(ctx: &FakeContext) -> Vec<Value> {
    ctx.log_lines()
        .into_iter()
        .map(|(level, event, fields)| {
            let mut fields: Map<String, Value> = fields.into_iter().collect();
            if let Some(Value::String(reason)) = fields.get("reason") {
                fields.insert("reason".to_owned(), json!(reason_kind(reason)));
            }
            json!([level.as_str(), event, fields])
        })
        .collect()
}

fn expected_logs(case: &Value) -> Vec<Value> {
    case["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            let mut line = line.clone();
            if let Some(Value::String(reason)) = line[2].get("reason") {
                line[2]["reason"] = json!(reason_kind(reason));
            }
            line
        })
        .collect()
}

#[tokio::test]
async fn mv004_runs_equal_pythons() {
    let images = images(&fixture("images.json"));
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let routes: Routes = serde_json::from_value(case["routes"].clone()).unwrap();
        let cdn = Cdn::start(routes, images.clone()).await;
        let config = case["config"].as_object().cloned();
        let ctx = cdn.context(config);
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let input = ThumbsInput::validate(&json!({"urls": case["urls"]})).unwrap();
        let label = format!("urls={} config={}", case["urls"], case["config"]);
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                // The reference's uncaught exceptions end its run as InternalError; the port's
                // run ends with a ParseError holding the same message (README).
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
        assert_eq!(json!(cdn.requested()), case["requested"], "{label}");
        assert_eq!(json!(ctx.tokens()), json!(cdn.requested().len()), "{label}: a token per request");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        assert_eq!(Value::Array(progress), case["progress"], "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                json!({
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "source_url": c.options.source_url,
                    "origin": c.options.origin,
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        assert_eq!(log_lines(&ctx), expected_logs(case), "{label}");
    }
}
