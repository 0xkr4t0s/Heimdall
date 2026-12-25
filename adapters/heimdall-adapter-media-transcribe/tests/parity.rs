//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/media_transcribe_fixtures.py`, which runs `media_transcribe` on the Python
//! test kit against a fake ffprobe, ffmpeg and engine (`fake_tool.sh`).
//! `MEDIA_TRANSCRIBE_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use heimdall_adapter_media_transcribe::parse::{float_str, is_language};
use heimdall_adapter_media_transcribe::{
    EngineOptions, Line, LineError, ProbeError, Segment, TranscribeInput, adapter, clock, decode_argv,
    engine_argv, out_time_s, parse_line, parse_probe, probe_argv, py_path_join, text_of, timestamp, to_vtt,
};
use heimdall_adapter_sdk::testing::{FakeContext, fake_tool};
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const MEDIA: &[u8] = b"not really audio, the fake tools never read it\n";

fn committed() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_TRANSCRIBE_PARITY_DIR").map_or_else(|_| committed(), PathBuf::from);
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

/// A float as the fixtures hold it ("nan", "inf" and "-inf" as text).
fn fl(f: f64) -> Value {
    if f.is_finite() { json!(f) } else { json!(float_str(f)) }
}

fn floats_from(v: &Value) -> f64 {
    match v {
        Value::String(s) if s == "nan" => f64::NAN,
        Value::String(s) if s == "inf" => f64::INFINITY,
        Value::String(s) if s == "-inf" => f64::NEG_INFINITY,
        other => other.as_f64().unwrap(),
    }
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(TranscribeInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match TranscribeInput::validate(raw) {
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
    assert!(is_language("yue") && !is_language("EN"));
}

#[test]
fn ai005_engine_lines_read_as_pythons() {
    let fixture = fixture("parse.json");
    let lines = fixture["lines"].as_array().unwrap();
    assert!(lines.len() > 60);
    for case in lines {
        let line = case["line"].as_str().unwrap();
        let found = match parse_line(line) {
            Ok(Line::Nothing) => json!({"line": line, "nothing": true}),
            Ok(Line::Info(i)) => json!({"line": line, "info": {
                "language": i.language,
                "language_probability": fl(i.language_probability),
                "duration_s": fl(i.duration_s),
            }}),
            Ok(Line::Segment(s)) => json!({"line": line, "segment": {
                "start_s": fl(s.start_s),
                "end_s": fl(s.end_s),
                "text": s.text,
                "avg_logprob": fl(s.avg_logprob),
                "no_speech_prob": fl(s.no_speech_prob),
            }}),
            Err(LineError::Engine(e)) => {
                json!({"line": line, "engine": {"kind": e.kind, "message": e.message}})
            }
            Err(LineError::Skipped(_)) => json!({"line": line, "skipped": true}),
            Err(LineError::Crash(_)) => json!({"line": line, "crash": true}),
        };
        assert_eq!(&found, case, "{line:?}");
    }
}

#[test]
fn ai005_ffprobe_answers_read_as_pythons() {
    let fixture = fixture("parse.json");
    for case in fixture["probes"].as_array().unwrap() {
        let out = case["out"].as_str().unwrap();
        let found = match parse_probe(out) {
            Ok(p) => json!({"out": out, "probe": {
                "has_audio": p.has_audio,
                "duration_s": p.duration_s.map(fl),
            }}),
            Err(ProbeError::Value(_)) => json!({"out": out, "value_error": true}),
            Err(ProbeError::Crash(_)) => json!({"out": out, "crash": true}),
        };
        assert_eq!(&found, case, "{out:?}");
    }
}

fn outcome<T: Into<Value>, E>(r: Result<T, E>) -> Value {
    match r {
        Ok(v) => json!({"value": v.into()}),
        Err(_) => json!({"crash": true}),
    }
}

#[test]
fn ai005_progress_times_and_webvtt_are_pythons() {
    let fixture = fixture("parse.json");
    for case in fixture["out_time"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        let mut want = case.clone();
        want.as_object_mut().unwrap().remove("line");
        assert_eq!(outcome(out_time_s(line).map(|o| o.map_or(Value::Null, fl))), want, "{line:?}");
    }
    for (name, f) in [("timestamp", timestamp as fn(f64) -> _), ("clock", clock)] {
        for case in fixture[name].as_array().unwrap() {
            let seconds = floats_from(&case["seconds"]);
            let mut want = case.clone();
            want.as_object_mut().unwrap().remove("seconds");
            assert_eq!(outcome(f(seconds)), want, "{name}({seconds:?})");
        }
    }
    for case in fixture["vtt"].as_array().unwrap() {
        let segments: Vec<Segment> = case["segments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| Segment {
                start_s: floats_from(&s["start_s"]),
                end_s: floats_from(&s["end_s"]),
                text: s["text"].as_str().unwrap().to_owned(),
                avg_logprob: floats_from(&s["avg_logprob"]),
                no_speech_prob: floats_from(&s["no_speech_prob"]),
            })
            .collect();
        assert_eq!(to_vtt(&segments).ok().map_or(Value::Null, Value::String), case["vtt"], "{case}");
        assert_eq!(text_of(&segments), case["text"].as_str().unwrap());
    }
}

#[test]
fn ai005_arguments_and_model_paths_are_pythons() {
    let fixture = fixture("parse.json");
    for case in fixture["argv"].as_array().unwrap() {
        let args: Vec<&str> = case["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let o = &case["options"];
        let options = EngineOptions {
            language: o["language"].as_str(),
            task: o["task"].as_str().unwrap(),
            compute_type: o["compute_type"].as_str().unwrap(),
            threads: o["threads"].as_i64().unwrap(),
            beam_size: o["beam_size"].as_i64().unwrap(),
            vad: o["vad"].as_bool().unwrap(),
            own_models: Vec::new(),
        };
        assert_eq!(json!(probe_argv(args[0], args[1])), case["probe"]);
        assert_eq!(json!(decode_argv(args[0], args[1], args[2])), case["decode"]);
        // The reference starts `python -I engine.py`, this port `heimdall-transcribe`: the same
        // arguments after the program.
        assert_eq!(json!(engine_argv("x", args[1], args[2], &options)[1..]), case["engine"], "{case}");
    }
    for case in fixture["paths"].as_array().unwrap() {
        let (a, b) = (case["a"].as_str().unwrap(), case["b"].as_str().unwrap());
        assert_eq!(py_path_join(a, b), case["path"].as_str().unwrap(), "{a:?} / {b:?}");
    }
}

/// The fake tools' directory for one run, as the generator writes it.
fn write_case_dir(dir: &Path, spec: &Value) {
    std::fs::create_dir_all(dir).unwrap();
    let script = std::fs::read_to_string(committed().join("fake_tool.sh")).unwrap();
    for tool in ["ffprobe", "ffmpeg", "heimdall-transcribe"] {
        fake_tool(&dir.join(tool), &script).unwrap();
    }
    let put = |name: &str, value: &Value| {
        let text = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        std::fs::write(dir.join(name), text).unwrap();
    };
    put("version.out", &spec["version"]["out"]);
    put("version.code", &spec["version"]["code"]);
    for part in ["probe", "ffmpeg", "engine"] {
        for field in ["out", "err", "code"] {
            put(&format!("{part}.{field}"), &spec[part][field]);
        }
    }
    if spec["ffmpeg"]["wav"] == json!(true) {
        std::fs::write(dir.join("ffmpeg.wav"), "RIFF fake wav\n").unwrap();
    }
}

fn normalise(text: &str, root: &Path) -> String {
    let real = std::fs::canonicalize(root).unwrap();
    text.replace(&*real.to_string_lossy(), "@ROOT@").replace(&*root.to_string_lossy(), "@ROOT@")
}

fn lines_of(path: &Path, root: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(normalise(&text, root).lines().map(str::to_owned).collect())
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one run, checked part by part
async fn ai005_evd008_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 150);
    for case in runs {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let case_dir = root.join("case");
        write_case_dir(&case_dir, &case["tools"]);
        let (case_str, root_str) =
            (case_dir.to_string_lossy().into_owned(), root.to_string_lossy().into_owned());
        let sub = |v: &Value| match v {
            Value::String(s) => Value::String(s.replace("@CASE@", &case_str).replace("@ROOT@", &root_str)),
            other => other.clone(),
        };
        let mut config: Map<String, Value> =
            case["config"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), sub(v))).collect();
        for tool in ["ffmpeg", "ffprobe"] {
            let key = format!("{tool}_bin");
            if config[&key] == json!(tool) {
                config.insert(key, json!(format!("{case_str}/{tool}")));
            }
        }
        let model = root.join("models").join("small");
        std::fs::create_dir_all(&model).unwrap();
        match case["model_bin"].as_str() {
            Some("@DIR@") => std::fs::create_dir(model.join("model.bin")).unwrap(),
            Some(text) => std::fs::write(model.join("model.bin"), text).unwrap(),
            None => {}
        }
        let engine = sub(&case["engine"]).as_str().unwrap().to_owned();
        let media = root.join("media.bin");
        std::fs::write(&media, MEDIA).unwrap();
        let ctx = FakeContext::new(&adapter()).with_scratch(root.join("scratch")).with_config(config);
        if let Some(mime) = case["evidence"].as_str() {
            ctx.add_evidence(&media, mime, "upload").unwrap();
        }
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{}: {}", case["name"], case["input"]);
        let input = TranscribeInput::validate(&case["input"]).unwrap();
        // A fresh adapter per run: the reference's version and digest caches are reset per run too.
        match adapter().with_engine(engine).run(&ctx, input).await {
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
                    normalise(&e.message, root),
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
                    "text": String::from_utf8(ctx.blob(&c.sha256.to_string()).unwrap()).unwrap(),
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        let mut calls = lines_of(&case_dir.join("calls.log"), root).unwrap_or_default();
        // The languages with a model of their own, which the reference didn't have (ADR-0077).
        for call in &mut calls {
            *call = call.replace(" --own-model bn=", "");
        }
        assert_eq!(json!(calls), case["calls"], "{label}");
        assert_eq!(json!(lines_of(&case_dir.join("engine.env"), root)), case["engine_env"], "{label}");
    }
}
