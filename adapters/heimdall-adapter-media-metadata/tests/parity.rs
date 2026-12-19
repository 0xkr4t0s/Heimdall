//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_metadata_fixtures.py`. `MEDIA_METADATA_PARITY_DIR` points the tests at
//! a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use heimdall_adapter_media_metadata::{
    MetadataInput, adapter, clean_exiftool, clean_ffprobe, dimensions, highlights, parse_datetime,
    parse_iso6709, pyjson,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_METADATA_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(MetadataInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 50);
    for case in cases {
        let raw = &case["raw"];
        match MetadataInput::validate(raw) {
            Ok(input) => {
                assert!(case["errors"].as_array().unwrap().is_empty(), "{raw}: accepted, pydantic refused");
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
            }
            Err(found) => assert_eq!(serde_json::to_value(&found).unwrap(), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn mv007_datetimes_and_iso6709_parse_as_python_does() {
    let pure = fixture("pure.json");
    for case in pure["datetimes"].as_array().unwrap() {
        let got = parse_datetime(case["raw"].as_str().unwrap(), case["offset"].as_str());
        assert_eq!(
            got.map(|(iso, zone)| json!([iso, zone])).unwrap_or(Value::Null),
            case["expected"],
            "{case}"
        );
    }
    for case in pure["iso6709"].as_array().unwrap() {
        let got = parse_iso6709(case["text"].as_str().unwrap());
        assert_eq!(
            got.map(|(lat, lon, alt)| json!([lat, lon, alt])).unwrap_or(Value::Null),
            case["expected"],
            "{case}"
        );
    }
}

fn sha256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// What `run` does with the tools' stdout, step by step, as the generator's `analyse`.
fn analyse(exif_text: &str, probe_text: Option<&str>) -> Value {
    let mut out = Map::new();
    let stop = |mut out: Map<String, Value>, stop: &str| {
        out.insert("stop".into(), json!(stop));
        Value::Object(out)
    };
    let Ok(exif) = pyjson::loads(exif_text) else { return stop(out, "loads") };
    let tags = match clean_exiftool(&exif.value) {
        Ok(tags) => tags,
        Err(e) => {
            out.insert("error".into(), json!(e));
            return stop(out, "clean");
        }
    };
    let mut docs = vec![(pyjson::Json::Dict(tags.clone()), exif.lone_surrogate)];
    let mut probe = None;
    if let Some(text) = probe_text {
        let Ok(loaded) = pyjson::loads(text) else { return stop(out, "loads_ffprobe") };
        match clean_ffprobe(&loaded.value) {
            Ok(doc) => {
                let doc = pyjson::Json::Dict(doc);
                docs.push((doc.clone(), loaded.lone_surrogate));
                probe = Some(doc);
            }
            Err(e) => {
                out.insert("error".into(), json!(e));
                return stop(out, "clean_ffprobe");
            }
        }
    }
    let mut evidence = Vec::new();
    for (doc, lone_surrogate) in docs {
        if lone_surrogate {
            out.insert("evidence".into(), Value::Array(evidence));
            return stop(out, "encode");
        }
        let text = pyjson::dumps_indent(&doc);
        evidence.push(json!({"sha256": sha256(text.as_bytes()), "text": text}));
    }
    out.insert("evidence".into(), Value::Array(evidence));
    match highlights(&tags, probe.as_ref()) {
        Ok(found) => out.insert("highlights".into(), serde_json::to_value(found).unwrap()),
        Err(e) => {
            out.insert("crash".into(), json!(e.kind));
            return stop(out, "highlights");
        }
    };
    match dimensions(&tags, probe.as_ref()) {
        Ok(d) => out.insert(
            "dimensions".into(),
            json!({"width": d.width, "height": d.height, "duration_s": d.duration_s, "codecs": d.codecs}),
        ),
        Err(e) => {
            out.insert("crash".into(), json!(e.kind));
            return stop(out, "dimensions");
        }
    };
    out.insert("stop".into(), Value::Null);
    Value::Object(out)
}

#[test]
fn mv007_evd008_tool_output_reads_as_python_reads_it() {
    let docs = fixture("docs.json");
    let docs = docs.as_array().unwrap();
    assert!(docs.len() > 200);
    for case in docs {
        let exif = case["exiftool"].as_str().unwrap();
        let probe = case["ffprobe"].as_str();
        let mut expected = case.as_object().unwrap().clone();
        expected.remove("exiftool");
        expected.remove("ffprobe");
        assert_eq!(analyse(exif, probe), Value::Object(expected), "exiftool={exif}\nffprobe={probe:?}");
    }
}

const SCRIPT: &str = r#"#!/bin/sh
if [ "$1" = "-ver" ] || [ "$1" = "-version" ]; then
  cat '{dir}/version'
  exit {version_code}
fi
printf '%s\n' "$@" > '{dir}/args'
cat '{dir}/stdout'
cat '{dir}/stderr' >&2
exit {code}
"#;

fn write_tool(base: &Path, name: &str, spec: &Value) -> String {
    if spec.is_null() {
        return format!("{}/{name}-missing", base.display());
    }
    let dir = base.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    for field in ["version", "stdout", "stderr"] {
        let data = base64::engine::general_purpose::STANDARD.decode(spec[field].as_str().unwrap()).unwrap();
        std::fs::write(dir.join(field), data).unwrap();
    }
    let script = dir.join("tool");
    let text = SCRIPT
        .replace("{dir}", &dir.display().to_string())
        .replace("{version_code}", &spec["version_code"].to_string())
        .replace("{code}", &spec["code"].to_string());
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.display().to_string()
}

fn read_args(base: &Path, name: &str, media: &str) -> Value {
    match std::fs::read_to_string(base.join(name).join("args")) {
        Ok(text) => {
            let mut lines: Vec<&str> = text.split('\n').collect();
            lines.pop();
            json!(lines.into_iter().map(|l| if l == media { "<media>" } else { l }).collect::<Vec<_>>())
        }
        Err(_) => Value::Null,
    }
}

async fn run_case(case: &Value) {
    let spec = &case["spec"];
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let mut config = Map::new();
    config.insert("exiftool_bin".into(), json!(write_tool(base, "exiftool", &spec["exiftool"])));
    config.insert("ffprobe_bin".into(), json!(write_tool(base, "ffprobe", &spec["ffprobe"])));
    let ctx = Arc::new(FakeContext::new(&adapter()).with_scratch(base.join("scratch")).with_config(config));
    let media = base.join("media.bin");
    std::fs::write(&media, b"pretend media").unwrap();
    let item = ctx.add_evidence(&media, spec["mime"].as_str().unwrap(), "upload").unwrap();
    let sha = if spec["media"] == "media" { item.reference.sha256.to_string() } else { "f".repeat(64) };
    if spec["cancelled"] == json!(true) {
        ctx.cancelled.set();
    }
    let input = MetadataInput::validate(&json!({ "media_sha256": sha })).unwrap();
    let task_ctx = ctx.clone();
    let outcome = tokio::spawn(async move { adapter().run(&*task_ctx, input).await }).await;
    let label = format!("{spec}");
    let mask = |text: &str| text.replace(&base.display().to_string(), "<tmp>");
    match outcome {
        Ok(Ok(summary)) => {
            assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
        }
        Ok(Err(error)) => assert_eq!(
            json!({"class": error.class.as_str(), "message": mask(&error.message)}),
            case["error"],
            "{label}"
        ),
        Err(join) => {
            let panic = join.into_panic();
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default();
            let kind = message.split(':').next().unwrap_or_default();
            assert_eq!(json!(kind), case["crash"], "{label}: {message}");
        }
    }
    assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
    let progress: Vec<(f64, String)> = ctx.progress_calls.lock().unwrap().clone();
    let expected: Vec<(f64, String)> = case["progress"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_f64().unwrap(), p[1].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(progress, expected, "{label}");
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
    if spec["cancelled"] != json!(true) {
        let media = media.display().to_string();
        let args = json!({
            "exiftool": read_args(base, "exiftool", &media),
            "ffprobe": read_args(base, "ffprobe", &media),
        });
        assert_eq!(args, case["args"], "{label}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mv007_evd008_core005_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        run_case(case).await;
    }
}
