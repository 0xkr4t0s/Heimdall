//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_keyframes_fixtures.py`, which runs `media_keyframes` on the Python test
//! kit against a fake ffmpeg and ffprobe (`fake_tool.sh`) that replay recorded frames.
//! `MEDIA_KEYFRAMES_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use heimdall_adapter_media_keyframes::{
    KeyframesInput, Selected, adapter, extract_argv, keep_distinct, out_time_s, parse_frame_log, probe_argv,
    reason,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const VIDEO: &[u8] = b"not really a video, the fake tools never read it\n";

fn committed() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_KEYFRAMES_PARITY_DIR").map_or_else(|_| committed(), PathBuf::from);
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(KeyframesInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let raw = &case["raw"];
        match KeyframesInput::validate(raw) {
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

fn opt_f64(v: &Value) -> Option<f64> {
    v.as_f64()
}

#[test]
fn mv002_the_frame_log_reads_as_pythons() {
    let fixture = fixture("parse.json");
    for case in fixture["frame_logs"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        match parse_frame_log(text) {
            Ok(frames) => {
                assert!(case["error"].is_null(), "{text:?}: read, Python raised {}", case["error"]);
                let want: Vec<Selected> = case["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| Selected {
                        index: usize::try_from(f[0].as_u64().unwrap()).unwrap(),
                        timestamp_s: f[1].as_f64().unwrap(),
                        scene_score: opt_f64(&f[2]),
                    })
                    .collect();
                assert_eq!(frames, want, "{text:?}");
            }
            Err(e) => assert_eq!(Value::String(e), case["error"], "{text:?}"),
        }
    }
}

#[test]
fn mv002_progress_lines_select_expressions_and_argv_are_pythons() {
    let fixture = fixture("parse.json");
    for case in fixture["out_time"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        assert_eq!(out_time_s(line), case["seconds"].as_f64(), "{line:?}");
    }
    for case in fixture["select_expr"].as_array().unwrap() {
        let (a, b) = (case["interval_s"].as_f64().unwrap(), case["scene_threshold"].as_f64().unwrap());
        assert_eq!(
            heimdall_adapter_media_keyframes::parse::select_expr(a, b),
            case["expr"].as_str().unwrap()
        );
    }
    for case in fixture["argv"].as_array().unwrap() {
        let args: Vec<&str> = case["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let extract = extract_argv(
            args[0],
            args[1],
            args[2],
            args[3],
            case["interval_s"].as_f64().unwrap(),
            case["scene_threshold"].as_f64().unwrap(),
            case["quality"].as_i64().unwrap(),
        );
        assert_eq!(json!(extract), case["extract"]);
        assert_eq!(json!(probe_argv(args[0], args[1])), case["probe"]);
    }
    for case in fixture["reason"].as_array().unwrap() {
        let frame = Selected {
            index: usize::try_from(case["index"].as_u64().unwrap()).unwrap(),
            timestamp_s: 1.0,
            scene_score: opt_f64(&case["scene_score"]),
        };
        let found = reason(&frame, case["threshold"].as_f64().unwrap());
        assert_eq!(found.as_str(), case["reason"].as_str().unwrap(), "{case}");
    }
    for case in fixture["keep_distinct"].as_array().unwrap() {
        let hashes: Vec<String> =
            case["hashes"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_owned()).collect();
        assert_eq!(
            json!(keep_distinct(&hashes, case["max_distance"].as_i64().unwrap())),
            case["kept"],
            "{case}"
        );
    }
}

/// The fake tools' directory for one run, as the generator writes it.
fn write_case_dir(dir: &Path, spec: &Value) {
    std::fs::create_dir_all(dir).unwrap();
    let script = std::fs::read(committed().join("fake_tool.sh")).unwrap();
    for tool in ["ffmpeg", "ffprobe"] {
        std::fs::write(dir.join(tool), &script).unwrap();
        std::fs::set_permissions(dir.join(tool), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink(committed().join("frames"), dir.join("frames")).unwrap();
    let put = |name: &str, value: &Value| {
        let text = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        std::fs::write(dir.join(name), text).unwrap();
    };
    put("version.out", &spec["version"]["out"]);
    put("version.code", &spec["version"]["code"]);
    for field in ["out", "err", "code"] {
        put(&format!("probe.{field}"), &spec["probe"][field]);
        put(&format!("ffmpeg.{field}"), &spec["ffmpeg"][field]);
    }
    if !spec["ffmpeg"]["log"].is_null() {
        put("ffmpeg.log", &spec["ffmpeg"]["log"]);
    }
    let frames: String = spec["ffmpeg"]["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| format!("{}\n", f.as_str().unwrap()))
        .collect();
    std::fs::write(dir.join("ffmpeg.frames"), frames).unwrap();
}

#[tokio::test]
async fn mv002_evd008_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let tmp = tempfile::tempdir().unwrap();
        let case_dir = tmp.path().join("case");
        write_case_dir(&case_dir, &case["tools"]);
        let case_str = case_dir.to_string_lossy().into_owned();
        let mut config: Map<String, Value> = case["config"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    Value::String(s) => Value::String(s.replace("@CASE@", &case_str)),
                    other => other.clone(),
                };
                (k.clone(), v)
            })
            .collect();
        for tool in ["ffmpeg", "ffprobe"] {
            let key = format!("{tool}_bin");
            if config[&key] == json!(tool) {
                config.insert(key, json!(format!("{case_str}/{tool}")));
            }
        }
        let video = tmp.path().join("video.mp4");
        std::fs::write(&video, VIDEO).unwrap();
        let ctx = FakeContext::new(&adapter()).with_scratch(tmp.path().join("scratch")).with_config(config);
        if let Some(mime) = case["evidence"].as_str() {
            ctx.add_evidence(&video, mime, "upload").unwrap();
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{}: {}", case["name"], case["input"]);
        let input = KeyframesInput::validate(&case["input"]).unwrap();
        // A fresh adapter per run: the reference's version cache is reset per run too.
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}: succeeded with {summary:?}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(e) if case["error"]["crash"] == json!(true) => {
                // An exception the reference doesn't catch: any failure here (see the README).
                let _ = e;
            }
            Err(e) => {
                assert!(!case["error"].is_null(), "{label}: failed with {e:?}");
                assert_eq!(e.class.as_str(), case["error"]["class"].as_str().unwrap(), "{label}");
                assert_eq!(
                    e.message.replace(&case_str, "@CASE@"),
                    case["error"]["message"].as_str().unwrap(),
                    "{label}"
                );
            }
        }
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<(f64, String)> = ctx.progress_calls.lock().unwrap().clone();
        let want: Vec<(f64, String)> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_f64().unwrap(), p[1].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(progress, want, "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                json!({
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "derived_from": c.options.derived_from,
                    "original_name": c.options.original_name,
                    "transform": c.options.transform,
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
    }
}
