//! Parity with the Python adapter, on what `scripts/rust_parity/media_ingest_fixtures.py` wrote
//! (`MEDIA_INGEST_PARITY_DIR` points at a fuzz set instead).
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use common::{clients, fixtures, web};
use heimdall_adapter_media_ingest::{
    Classified, Downloaded, IngestInput, adapter, classify_error, item_from_info, no_file_error, parse,
    parse_progress, pick_media_file, scrub_info,
};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ResolvedRoute};
use heimdall_core::canonical::sha256_hex;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn dir() -> PathBuf {
    std::env::var("MEDIA_INGEST_PARITY_DIR").map_or_else(|_| fixtures(), PathBuf::from)
}

fn read(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir().join(name)).unwrap()).unwrap()
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_default()
}

/// Runs `f`, catching the panic that stands for an exception the reference doesn't catch.
fn caught<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(AssertUnwindSafe(f)).map_err(panic_text)
}

fn error_json(e: &AdapterError) -> Value {
    let mut out = json!({"class": e.error_class(), "message": e.message});
    if let Some(r) = e.retry_after {
        out["retry_after"] = json!(r.as_secs_f64());
    }
    out
}

fn uncaught_json(panic: &str) -> Value {
    json!({"uncaught": panic.split(':').next().unwrap_or("")})
}

// ---------- inputs ----------

#[test]
fn inputs_validate_as_pydantic_does() {
    let data = read("inputs.json");
    assert_eq!(IngestInput::json_schema(), data["schema"]);
    for case in data["cases"].as_array().unwrap() {
        let got = match IngestInput::validate(&case["raw"]) {
            Ok(input) => json!({"raw": case["raw"], "ok": input.dump().unwrap()}),
            Err(errors) => json!({"raw": case["raw"], "errors": errors}),
        };
        assert_eq!(&got, case);
    }
}

// ---------- parse ----------

fn fixture_info(name: &str) -> PyJson {
    pyjson::loads(&std::fs::read(fixtures().join(format!("2026-10-03_{name}_info.json"))).unwrap()).unwrap()
}

/// The info dict a mutation describes: a recorded one (or `{}`) with keys deleted and set.
fn apply(m: &Value) -> PyJson {
    let mut items = match m["base"].as_str() {
        Some(name) => match fixture_info(name) {
            PyJson::Dict(items) => items,
            _ => panic!(),
        },
        None => Vec::new(),
    };
    let patch = pyjson::loads_str(m["patch"].as_str().unwrap()).unwrap();
    if let Some(PyJson::List(dels)) = patch.get("del") {
        for d in dels {
            let PyJson::Str(k) = d else { panic!() };
            items.retain(|(key, _)| key != k);
        }
    }
    if let Some(PyJson::Dict(sets)) = patch.get("set") {
        for (k, v) in sets {
            match items.iter_mut().find(|(key, _)| key == k) {
                Some(slot) => slot.1 = v.clone(),
                None => items.push((k.clone(), v.clone())),
            }
        }
    }
    PyJson::Dict(items)
}

#[test]
fn items_from_info_as_python_makes_them() {
    let data = read("parse.json");
    for case in data["items"].as_array().unwrap() {
        let info = apply(&case["info"]);
        let d = &case["download"];
        let opt = |k: &str| d[k].as_str().map(str::to_owned);
        let (media, mime, source) =
            (opt("media_sha256").unwrap(), opt("mime").unwrap(), opt("source_url").unwrap());
        let (meta, tool) = (opt("metadata_sha256"), opt("tool"));
        let got = caught(|| {
            item_from_info(
                &info,
                &Downloaded {
                    media_sha256: &media,
                    mime: &mime,
                    size: d["size"].as_u64().unwrap(),
                    source_url: &source,
                    metadata_sha256: meta.as_deref(),
                    tool: tool.as_deref(),
                },
            )
        });
        let got = match got {
            Ok(Ok(item)) => json!({"item": item}),
            Ok(Err(e)) => json!({"error": error_json(&e)}),
            Err(panic) => json!({"error": uncaught_json(&panic)}),
        };
        let mut want = case.as_object().unwrap().clone();
        want.remove("info");
        want.remove("download");
        assert_eq!(got, Value::Object(want), "{}", case["info"]);
    }
}

#[test]
fn raw_info_json_reads_and_writes_as_python() {
    let data = read("parse.json");
    for case in data["raw_infos"].as_array().unwrap() {
        let raw = match &case["raw"] {
            Value::Object(o) if o.contains_key("b64") => B64.decode(o["b64"].as_str().unwrap()).unwrap(),
            Value::Object(o) => std::fs::read(
                fixtures().join(format!("2026-10-03_{}_info.json", o["fixture"].as_str().unwrap())),
            )
            .unwrap(),
            _ => panic!(),
        };
        let info = match pyjson::loads(&raw) {
            Ok(v) => scrub_info(&v),
            Err(e) => {
                assert_eq!(case["load_error"].as_str(), Some(e.exception()), "{}", case["raw"]);
                continue;
            }
        };
        assert!(case.get("load_error").is_none(), "{} loaded: {info:?}", case["raw"]);
        if !matches!(info, PyJson::Dict(_)) {
            assert_eq!(case["not_object"], true);
            continue;
        }
        match heimdall_adapter_media_ingest::parse::canonical_bytes(&info) {
            Ok(bytes) => {
                assert_eq!(
                    case["canonical_sha256"].as_str(),
                    Some(sha256_hex(&bytes).as_str()),
                    "{}",
                    case["raw"]
                );
                if let Some(text) = case["canonical"].as_str() {
                    assert_eq!(String::from_utf8(bytes).unwrap(), text);
                }
            }
            Err((exception, _)) => assert_eq!(case["dump_error"].as_str(), Some(exception)),
        }
        for pair in case["original_names"].as_array().unwrap() {
            assert_eq!(parse::original_name(&info, pair[0].as_str().unwrap()), pair[1].as_str().unwrap());
        }
        let webpage = match info.get("webpage_url") {
            Some(v) if v.truthy() => v.py_str(),
            _ => "https://fallback.example/".to_owned(),
        };
        assert_eq!(webpage, case["webpage_url"].as_str().unwrap(), "{}", case["raw"]);
    }
}

#[test]
fn errors_classify_as_python() {
    let data = read("parse.json");
    for case in data["classify"].as_array().unwrap() {
        let stderr = case["stderr"].as_str().unwrap();
        let got = match classify_error(stderr) {
            Classified::Unsupported(m) => json!({"class": "Unsupported", "message": m}),
            Classified::Error(e) => error_json(&e),
        };
        let mut want = case.as_object().unwrap().clone();
        want.remove("stderr");
        assert_eq!(got, Value::Object(want), "{stderr:?}");
    }
    for case in data["no_file"].as_array().unwrap() {
        let e = no_file_error(case["stdout"].as_str().unwrap());
        assert_eq!(
            (e.error_class(), e.message.as_str()),
            (case["class"].as_str().unwrap(), case["message"].as_str().unwrap())
        );
    }
}

#[test]
fn small_helpers_match() {
    let data = read("parse.json");
    for case in data["progress"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        let got = match caught(|| parse_progress(line)) {
            Ok(out) => json!({"line": line, "out": out.map(|(d, t)| json!([d, t]))}),
            Err(panic) => json!({"line": line, "uncaught": panic.split(':').next().unwrap()}),
        };
        assert_eq!(&got, case);
    }
    for pair in data["mb"].as_array().unwrap() {
        assert_eq!(parse::mb(pair[0].as_f64().unwrap()), pair[1].as_str().unwrap(), "{}", pair[0]);
    }
    for case in data["pick"].as_array().unwrap() {
        let names: Vec<String> =
            case["names"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
        let got = match pick_media_file(&names) {
            Ok(out) => json!({"names": names, "out": out}),
            Err(e) => {
                let mut v = json!({"names": names});
                v.as_object_mut().unwrap().extend(error_json(&e).as_object().unwrap().clone());
                v
            }
        };
        assert_eq!(&got, case);
    }
    for pair in data["basename"].as_array().unwrap() {
        assert_eq!(parse::basename(pair[0].as_str().unwrap()), pair[1].as_str().unwrap());
    }
}

// ---------- runs ----------

fn scenario_bin(dir: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let bin = dir.join("yt-dlp");
    let body = format!(
        "#!/bin/sh\nMEDIA_INGEST_SCENARIOS=\"{}\" exec \"{}\" \"{}\" \"$@\"\n",
        self::dir().join("runs_scenarios.json").display(),
        common::python().display(),
        fixtures().join("fake_ytdlp_scenario.py").display()
    );
    std::fs::write(&bin, body).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_string_lossy().into_owned()
}

async fn run_case(case: &Value) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("scratch");
    let bin = scenario_bin(&tmp.path().join("bin"));
    let a = Arc::new(adapter());
    let mut config: Map<String, Value> = Adapter::meta(a.as_ref()).config.clone();
    config.extend(case["config"].as_object().unwrap().clone());
    config.insert("ytdlp_bin".to_owned(), json!(bin));
    let routes: HashMap<String, common::Reply> = case["web"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(url, r)| {
            let headers = r[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| (h[0].as_str().unwrap().to_owned(), h[1].as_str().unwrap().to_owned()))
                .collect();
            (
                url.clone(),
                Some((r[0].as_u64().unwrap() as u16, headers, B64.decode(r[2].as_str().unwrap()).unwrap())),
            )
        })
        .collect();
    let server = web(routes).await;
    let (follow, no_follow) = clients(&server.proxy);
    let ctx = Arc::new(
        FakeContext::new(a.as_ref())
            .with_scratch(scratch.clone())
            .with_config(config)
            .with_route(ResolvedRoute::new(case["label"].as_str().unwrap(), case["proxy"].as_str()))
            .with_http(follow, no_follow),
    );
    let input = IngestInput::validate(&json!({"url": case["url"]})).unwrap();
    let (a2, ctx2) = (a.clone(), ctx.clone());
    let outcome = tokio::spawn(async move { a2.run(ctx2.as_ref(), input).await }).await;

    let mut out = json!({"case": case});
    match outcome {
        Ok(Ok(summary)) => out["summary"] = serde_json::to_value(&summary).unwrap(),
        Ok(Err(e)) => out["error"] = error_json(&e),
        Err(join) => out["error"] = uncaught_json(&panic_text(join.into_panic())),
    }
    let call = scratch.join("ytdlp-call.json");
    if call.is_file() {
        let rec: Value = serde_json::from_slice(&std::fs::read(&call).unwrap()).unwrap();
        let scratch_s = scratch.to_string_lossy().into_owned();
        out["argv"] = rec["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| json!(v.as_str().unwrap().replace(&scratch_s, "<scratch>").replace(&bin, "<bin>")))
            .collect();
    }
    let mut descriptor_sha = None;
    let captures: Vec<Value> = ctx
        .captures()
        .iter()
        .map(|c| {
            let o = &c.options;
            let mut entry = json!({"mime": o.mime, "source_url": o.source_url, "origin": o.origin, "original_name": o.original_name});
            if o.original_name.as_deref() == Some("request.json") {
                let mut descriptor: Value = serde_json::from_slice(&ctx.blob(&c.sha256).unwrap()).unwrap();
                descriptor["fetched_at"] = json!("<masked>");
                entry["descriptor"] = descriptor;
                descriptor_sha = Some(c.sha256.clone());
            } else {
                entry["sha256"] = json!(c.sha256);
            }
            entry
        })
        .collect();
    out["captures"] = json!(captures);
    let results: Vec<Value> = ctx
        .results()
        .into_iter()
        .map(|mut r| {
            if descriptor_sha.is_some() && r["metadata_sha256"].as_str() == descriptor_sha.as_deref() {
                r["metadata_sha256"] = json!("<descriptor>");
            }
            r
        })
        .collect();
    out["results"] = json!(results);
    out["progress"] = ctx.progress_calls.lock().unwrap().iter().map(|(p, m)| json!([p, m])).collect();
    out["log"] = ctx.log_lines().iter().map(|(level, event, _)| json!([level.as_str(), event])).collect();
    out["fetched"] = json!(server.seen());
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runs_match_the_python_adapter() {
    let runs = read("runs.json");
    let cases = runs.as_array().unwrap().clone();
    let mut tasks = Vec::new();
    for chunk in cases.chunks(cases.len().div_ceil(8).max(1)) {
        let chunk = chunk.to_vec();
        tasks.push(tokio::spawn(async move {
            let mut out = Vec::new();
            for want in chunk {
                out.push((run_case(&want["case"]).await, want));
            }
            out
        }));
    }
    for task in tasks {
        for (got, want) in task.await.unwrap() {
            assert_eq!(got, want, "{}", want["case"]["name"]);
        }
    }
}
