//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_ocr_fixtures.py`, which runs `media_ocr` on the Python test kit with
//! `tests/fixtures/fake-tesseract` in place of Tesseract. `MEDIA_OCR_PARITY_DIR` points the tests at
//! a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use heimdall_adapter_media_ocr::{
    OcrInput, adapter, forget_tool_cache, lines_of, parse_languages, parse_tsv, scale_for, split_languages,
    tesseract_argv, text_of,
};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_OCR_PARITY_DIR").map_or_else(|_| fixtures(), PathBuf::from);
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

fn sha256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(OcrInput::json_schema(), fixture("inputs.json")["schema"]);
    assert_eq!(adapter().meta().name, "media_ocr");
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 50);
    for case in cases {
        let raw = &case["raw"];
        match OcrInput::validate(raw) {
            Ok(input) => {
                assert!(case["errors"].as_array().unwrap().is_empty(), "{raw}: accepted, pydantic refused");
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn mv016_tesseract_tsv_is_read_into_lines_as_python_reads_it() {
    let pure = fixture("parse.json");
    let cases = pure["tsv"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let tsv = case["tsv"].as_str().unwrap();
        let words = parse_tsv(tsv);
        assert_eq!(serde_json::to_value(&words).unwrap(), case["words"], "{tsv:?}");
        let lines =
            lines_of(&words, case["scale"].as_f64().unwrap(), case["min_confidence"].as_f64().unwrap());
        assert_eq!(serde_json::to_value(&lines).unwrap(), case["lines"], "{tsv:?} {case}");
        assert_eq!(json!(text_of(&lines)), case["text"], "{tsv:?}");
    }
}

#[test]
fn languages_listings_scales_and_arguments_equal_pythons() {
    let pure = fixture("parse.json");
    for case in pure["languages"].as_array().unwrap() {
        let found = match split_languages(case["languages"].as_str().unwrap()) {
            Ok(codes) => json!({"ok": codes, "error": null}),
            Err(msg) => json!({"ok": null, "error": msg}),
        };
        assert_eq!(found, json!({"ok": case["ok"], "error": case["error"]}), "{case}");
    }
    for case in pure["listings"].as_array().unwrap() {
        let found: Vec<String> = parse_languages(case["listing"].as_str().unwrap()).into_iter().collect();
        assert_eq!(json!(found), case["languages"], "{case}");
    }
    for case in pure["scales"].as_array().unwrap() {
        let n = |k: &str| case[k].as_i64().unwrap();
        assert_eq!(
            json!(scale_for(n("width"), n("height"), n("min_side"), n("max_scale"))),
            case["scale"],
            "{case}"
        );
    }
    assert_eq!(json!(tesseract_argv("/usr/bin/tesseract", "/s/i.png", "/s/ocr", "eng+ara", 6)), pure["argv"]);
}

/// Python's error messages for an image the port reads with another decoder: the wording of
/// "can't identify" and of the size limit is the reference's; why a damaged body fails is the
/// decoder's own (the README lists it).
fn same_error(found: &str, expected: &str) -> bool {
    const UNREADABLE: &str = "can't read this image: ";
    let exact = !expected.starts_with(UNREADABLE)
        || expected.starts_with("can't read this image: cannot identify")
        || expected.starts_with("can't read this image: Image size");
    if exact { found == expected } else { found.starts_with(UNREADABLE) }
}

fn normalise(text: &str, paths: &[(&Path, &str)]) -> String {
    let mut text = text.to_owned();
    for (path, name) in paths {
        text = text.replace(&*path.to_string_lossy(), name);
    }
    text
}

/// The pixels of the image Tesseract was given, as the fixture records them.
fn seen(path: &Path, argv0: &str) -> Value {
    let data = std::fs::read(path).unwrap();
    if argv0 == "<evidence>" {
        return json!({"file_sha256": sha256(&data)});
    }
    let img = image::load_from_memory(&data).unwrap();
    let mode = match img.color() {
        image::ColorType::L8 => "L",
        image::ColorType::Rgb8 => "RGB",
        other => panic!("prepared image in {other:?}"),
    };
    json!({
        "format": "PNG",
        "mode": mode,
        "size": [img.width(), img.height()],
        "rgb_sha256": sha256(img.to_rgb8().as_raw()),
    })
}

/// Where the port's prepared image differs from Pillow's in mode only (same RGB pixels): Pillow
/// turns these into RGB, the port keeps one grey band.
const GREY_KEPT: [&str; 3] = ["la.png", "grey16.png", "one_bit.png"];

#[tokio::test]
async fn mv016_evd008_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 90);
    let fake = fixtures().join("fake-tesseract");
    for case in runs {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = tmp.path().join("scratch");
        let control = scratch.join("fake");
        std::fs::create_dir_all(&control).unwrap();
        for (name, text) in case["fake"].as_object().unwrap() {
            std::fs::write(control.join(name), text.as_str().unwrap()).unwrap();
        }
        let mut config: Map<String, Value> = adapter().meta().config.clone();
        config.extend(case["config"].as_object().unwrap().clone());
        config.insert("tesseract_bin".to_owned(), json!(fake.to_string_lossy()));
        forget_tool_cache();
        let ctx = FakeContext::new(&adapter()).with_scratch(&scratch).with_config(config);
        let image = fixtures().join("images").join(case["image"].as_str().unwrap());
        let sha = if image.exists() {
            ctx.add_evidence(&image, case["mime"].as_str().unwrap(), "upload")
                .unwrap()
                .reference
                .sha256
                .to_string()
        } else {
            "0".repeat(64)
        };
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let mut raw = case["input"].as_object().unwrap().clone();
        raw.insert("image_sha256".to_owned(), json!(sha));
        let input = OcrInput::validate(&Value::Object(raw)).unwrap();
        let label = format!(
            "{} {} input={} config={} fake={:?}",
            case["image"],
            case["mime"],
            case["input"],
            case["config"],
            case["fake"].as_object().unwrap().keys().collect::<Vec<_>>()
        );
        let real_image = std::fs::canonicalize(&image).unwrap_or(image.clone());
        let real_scratch = std::fs::canonicalize(&scratch).unwrap();
        let paths: [(&Path, &str); 5] = [
            (&std::fs::canonicalize(&fake).unwrap(), "<tesseract>"),
            (&fake, "<tesseract>"),
            (&real_image, "<evidence>"),
            (&real_scratch, "<scratch>"),
            (&scratch, "<scratch>"),
        ];
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                assert_eq!(error.class.as_str(), case["error"]["class"], "{label}");
                let found = normalise(&error.message, &paths);
                let expected = case["error"]["message"].as_str().unwrap();
                assert!(same_error(&found, expected), "{label}: {found:?} != {expected:?}");
            }
        }
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        // The reference passes whole numbers as ints; the progress percentage is a float here.
        let expected: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected, "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                let CaptureData::Bytes(data) = &c.data else { panic!("{label}: captured a path") };
                json!({
                    "data": String::from_utf8(data.clone()).unwrap(),
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "derived_from": c.options.derived_from,
                    "original_name": c.options.original_name,
                    "transform": c.options.transform,
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        let argv_file = control.join("argv");
        let argv: Option<Vec<String>> = argv_file.exists().then(|| {
            std::fs::read_to_string(&argv_file).unwrap().lines().map(|a| normalise(a, &paths)).collect()
        });
        assert_eq!(json!(argv), case["argv"], "{label}");
        let seen_file = control.join("seen");
        let found = if seen_file.exists() { seen(&seen_file, &argv.unwrap()[0]) } else { Value::Null };
        let mut expected = case["seen"].clone();
        if GREY_KEPT.contains(&case["image"].as_str().unwrap()) && expected["mode"] == "RGB" {
            expected["mode"] = json!("L");
        }
        assert_eq!(found, expected, "{label}");
    }
}
