//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_crop_fixtures.py`, which runs `media_crop` and Pillow.
//! `MEDIA_CROP_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::Cursor;

use base64::Engine;
use heimdall_adapter_media_crop::{CropBox, CropError, CropInput, adapter, crop_png};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_CROP_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn b64(text: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(text.as_str().unwrap()).unwrap()
}

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// What the generator's `describe_png` says of a PNG: its chunks and decoded pixels.
fn describe_png(png: &[u8]) -> Value {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let mut out = Map::new();
    let mut chunks: Vec<String> = Vec::new();
    let mut i = 8;
    while i < png.len() {
        let n = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
        let kind = std::str::from_utf8(&png[i + 4..i + 8]).unwrap().to_owned();
        let data = &png[i + 8..i + 8 + n];
        i += 12 + n;
        match kind.as_str() {
            "IDAT" if chunks.last().is_some_and(|k| k == "IDAT") => continue,
            "IHDR" | "PLTE" | "tRNS" => {
                out.insert(kind.clone(), json!(hex::encode(data)));
            }
            "iCCP" => {
                let name_end = data.iter().position(|&b| b == 0).unwrap();
                let name: String = data[..name_end].iter().map(|&b| char::from(b)).collect();
                out.insert("iCCP".to_owned(), json!({"name": name}));
            }
            _ => {}
        }
        chunks.push(kind);
    }
    out.insert("chunks".to_owned(), json!(chunks));
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().unwrap();
    if let Some(icc) = reader.info().icc_profile.as_deref()
        && let Some(Value::Object(iccp)) = out.get_mut("iCCP")
    {
        iccp.insert("sha256".to_owned(), json!(sha(icc)));
    }
    let mode = match reader.info().color_type {
        png::ColorType::Grayscale => "L",
        png::ColorType::GrayscaleAlpha => "LA",
        png::ColorType::Rgb => "RGB",
        png::ColorType::Rgba => "RGBA",
        png::ColorType::Indexed => "P",
    };
    let (w, h) = (reader.info().width, reader.info().height);
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut buf).unwrap();
    buf.truncate(frame.buffer_size());
    out.insert("mode".to_owned(), json!(mode));
    out.insert("size".to_owned(), json!([w, h]));
    out.insert("pixels_sha256".to_owned(), json!(sha(&buf)));
    Value::Object(out)
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn mv001_the_input_schema_is_pydantics() {
    assert_eq!(CropInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn mv001_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match CropInput::validate(raw) {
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

/// Pillow's own reasons for not reading a file differ from the decoders'; the prefix, the bomb
/// limit and every message of the adapter's own must be the same.
fn assert_same_error(found: &CropError, expected: &Value, label: &str) {
    let message = expected["message"].as_str().unwrap();
    match (found, expected["type"].as_str().unwrap()) {
        (CropError::Invalid(found), "InvalidInput") => {
            let prefix = "can't read the image: ";
            if message.starts_with(prefix) && !message.contains("decompression bomb") {
                assert!(found.starts_with(prefix), "{label}: {found} for {message}");
            } else {
                assert_eq!(found, message, "{label}");
            }
        }
        (CropError::Unexpected(found), kind) => assert_eq!(found, &format!("{kind}: {message}"), "{label}"),
        (found, _) => panic!("{label}: {found:?}, Python raised {expected}"),
    }
}

#[test]
fn mv001_crops_equal_pillows() {
    let fixture = fixture("crops.json");
    let images: BTreeMap<String, Vec<u8>> =
        fixture["images"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), b64(v))).collect();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 800);
    let mut failures = Vec::new();
    for case in cases {
        let name = case["image"].as_str().unwrap();
        let b = case["box"].as_array().unwrap();
        let cut = CropBox {
            x: b[0].as_i64().unwrap(),
            y: b[1].as_i64().unwrap(),
            width: b[2].as_i64().unwrap(),
            height: b[3].as_i64().unwrap(),
        };
        let label = format!("{name} {cut:?} min_side={} max_pixels={}", case["min_side"], case["max_pixels"]);
        let found = crop_png(
            &images[name],
            &cut,
            i128::from(case["min_side"].as_i64().unwrap()),
            i128::from(case["max_pixels"].as_i64().unwrap()),
        );
        if name == "tiff_P" {
            // Known: the `image` and `tiff` crates read no palette TIFF (README).
            assert!(found.is_err(), "{label}: a palette TIFF now reads; drop this exception");
            continue;
        }
        let outcome = std::panic::catch_unwind(|| match (&found, case.get("png")) {
            (Ok(png), Some(expected)) => assert_eq!(&describe_png(png), expected, "{label}"),
            (Err(err), None) => assert_same_error(err, &case["error"], &label),
            (Ok(_), None) => panic!("{label}: cropped, Python raised {}", case["error"]),
            (Err(err), Some(_)) => panic!("{label}: {err:?}, Python cropped"),
        });
        if outcome.is_err() {
            failures.push(label);
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}

#[tokio::test]
async fn mv001_runs_equal_pythons() {
    let fixture = fixture("runs.json");
    let files: BTreeMap<String, Vec<u8>> =
        fixture["files"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), b64(v))).collect();
    let runs = fixture["runs"].as_array().unwrap();
    assert!(runs.len() > 20);
    for case in runs {
        let dir = tempfile::tempdir().unwrap();
        let mut config = adapter().meta().config.clone();
        if let Value::Object(overrides) = &case["config"] {
            config.extend(overrides.clone());
        }
        let ctx = FakeContext::new(&adapter()).with_config(config);
        let mut shas = BTreeMap::new();
        for item in case["evidence"].as_array().unwrap() {
            let name = item[0].as_str().unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, &files[name]).unwrap();
            let added = ctx.add_evidence(&path, item[1].as_str().unwrap(), "upload").unwrap();
            shas.insert(name.to_owned(), added.reference.sha256.to_string());
        }
        let target = case["target"].as_str().unwrap();
        let mut raw = case["box"].clone();
        raw["image_sha256"] = json!(shas.get(target).cloned().unwrap_or_else(|| target.to_owned()));
        assert_eq!(raw["image_sha256"], case["image_sha256"]);
        let input = CropInput::validate(&raw).unwrap();
        let label = format!("{target} {} config={}", case["box"], case["config"]);
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                let mut expected = case["summary"].clone();
                assert!(expected["tool_version"].as_str().unwrap().starts_with("pillow "));
                expected["tool_version"] = json!("image 0.25.10");
                assert_eq!(serde_json::to_value(&summary).unwrap(), expected, "{label}");
                assert_eq!(case["error"], Value::Null, "{label}");
            }
            Err(err) => {
                assert_eq!(err.class.as_str(), case["error"]["class"], "{label}");
                let expected = case["error"]["message"].as_str().unwrap();
                let prefix = "can't read the image: ";
                if expected.starts_with(prefix) {
                    assert!(err.message.starts_with(prefix), "{label}: {}", err.message);
                } else {
                    assert_eq!(err.message, expected, "{label}");
                }
            }
        }
        let captures = ctx.captures();
        let expected = case["captures"].as_array().unwrap();
        assert_eq!(captures.len(), expected.len(), "{label}");
        for (found, expected) in captures.iter().zip(expected) {
            let CaptureData::Bytes(png) = &found.data else { panic!("{label}: captured a path") };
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
        // The result names the crop's own evidence item.
        let results = ctx.results();
        let expected_results = case["results"].as_array().unwrap();
        assert_eq!(results.len(), expected_results.len(), "{label}");
        for (found, expected) in results.iter().zip(expected_results) {
            let mut expected = expected.clone();
            expected["sha256"] = json!(captures[0].sha256);
            assert_eq!(found, &expected, "{label}");
        }
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        let expected_progress: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected_progress, "{label}");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}");
    }
}
