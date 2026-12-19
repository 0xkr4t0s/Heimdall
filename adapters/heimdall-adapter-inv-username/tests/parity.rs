//! Parity with the Python adapter, on what `scripts/rust_parity/inv_username_fixtures.py` wrote
//! (`INV_USERNAME_PARITY_DIR` points at a fuzz set instead).
#![allow(clippy::unwrap_used)]

mod common;

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use common::{fixtures, python};
use heimdall_adapter_inv_username::parse::{self, AccountHit, OrderedMap, SiteLines, Tool, ToolUrls};
use heimdall_adapter_inv_username::{UsernameInput, adapter, flag, safe};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ResolvedRoute};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn dir() -> PathBuf {
    std::env::var("INV_USERNAME_PARITY_DIR").map_or_else(|_| fixtures(), PathBuf::from)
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

/// Runs `f`, catching the panic that stands for an exception the reference doesn't catch; the
/// error is the exception's type name.
fn caught<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(AssertUnwindSafe(f))
        .map_err(|p| panic_text(p).split(':').next().unwrap_or("").to_owned())
}

fn error_json(e: &AdapterError) -> Value {
    json!({"class": e.error_class(), "message": e.message})
}

/// Compares, and on a mismatch writes both sides to the temp directory (fixture cases can be
/// large) and names the keys that differ.
fn check(got: &Value, want: &Value, label: &str) {
    if got == want {
        return;
    }
    let path = std::env::temp_dir().join(format!("inv_username_mismatch_{label}.json"));
    std::fs::write(&path, serde_json::to_string_pretty(&json!({"got": got, "want": want})).unwrap()).unwrap();
    let keys: Vec<&String> = match (got.as_object(), want.as_object()) {
        (Some(g), Some(w)) => w.keys().chain(g.keys()).filter(|k| g.get(*k) != w.get(*k)).collect(),
        _ => Vec::new(),
    };
    panic!("{label}: mismatch in {keys:?}, both sides in {}", path.display());
}

// ---------- inputs ----------

#[test]
fn inputs_validate_as_pydantic_does() {
    let data = read("inputs.json");
    assert_eq!(UsernameInput::json_schema(), data["schema"]);
    for case in data["cases"].as_array().unwrap() {
        let got = match UsernameInput::validate(&case["raw"]) {
            Ok(input) => json!({"raw": case["raw"], "ok": input.dump().unwrap()}),
            Err(errors) => json!({"raw": case["raw"], "errors": errors}),
        };
        assert_eq!(&got, case);
    }
}

// ---------- parse ----------

#[test]
fn usernames_are_checked_as_python_checks_them() {
    let data = read("parse.json");
    for case in data["usernames"].as_array().unwrap() {
        let got = match parse::check_username(case["raw"].as_str().unwrap()) {
            Ok(name) => json!({"raw": case["raw"], "ok": name}),
            Err(m) => json!({"raw": case["raw"], "error": m}),
        };
        assert_eq!(&got, case);
    }
}

#[test]
fn site_lines_count_as_python_counts_them() {
    let data = read("parse.json");
    for case in data["lines"].as_array().unwrap() {
        let lines: Vec<String> =
            case["lines"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_owned()).collect();
        let got = caught(|| {
            let mut counted = SiteLines::default();
            for raw in &lines {
                parse::site_line(&parse::clean_line(raw), &mut counted);
            }
            counted
        });
        let got = match got {
            Err(kind) => json!({"lines": lines, "uncaught": kind}),
            Ok(c) => json!({
                "lines": lines,
                "clean": lines.iter().map(|l| parse::clean_line(l)).collect::<Vec<_>>(),
                "total": c.total.map(|t| t.digits),
                "checked": c.checked,
                "errors": c.errors,
                "found": c.found,
                "samples": c.error_samples,
            }),
        };
        assert_eq!(&got, case);
    }
}

fn hits_json(hits: &[AccountHit]) -> Value {
    serde_json::to_value(hits).unwrap()
}

#[test]
fn maigret_reports_read_as_python_reads_them() {
    let data = read("parse.json");
    for case in data["reports"].as_array().unwrap() {
        let raw = B64.decode(case["raw"].as_str().unwrap()).unwrap();
        let mut got = json!({
            "raw": case["raw"], "searched": case["searched"], "id_type": case["id_type"], "depth": case["depth"],
        });
        match pyjson::loads(&raw) {
            Err(e) => got["load_error"] = json!(e.exception()),
            Ok(PyJson::Dict(pairs)) => {
                let hits = caught(|| {
                    parse::maigret_hits(
                        &pairs,
                        case["searched"].as_str().unwrap(),
                        case["id_type"].as_str().unwrap(),
                        case["depth"].as_i64().unwrap(),
                    )
                });
                match hits {
                    Ok(hits) => got["hits"] = hits_json(&hits),
                    Err(kind) => got["uncaught"] = json!(kind),
                }
            }
            Ok(_) => got["not_object"] = json!(true),
        }
        check(&got, case, "report");
    }
}

#[test]
fn sherlock_reports_read_as_python_reads_them() {
    let data = read("parse.json");
    for case in data["csvs"].as_array().unwrap() {
        let mut got = json!({"text": case["text"], "searched": case["searched"], "depth": case["depth"]});
        let out = caught(|| {
            parse::sherlock_hits(
                case["text"].as_str().unwrap(),
                case["searched"].as_str().unwrap(),
                case["depth"].as_i64().unwrap(),
            )
        });
        match out {
            Ok((hits, counts)) => {
                got["hits"] = hits_json(&hits);
                got["counts"] = json!([counts.checked, counts.found, counts.errors]);
            }
            Err(kind) => got["uncaught"] = json!(kind),
        }
        check(&got, case, "csv");
    }
}

fn ordered(v: &Value) -> OrderedMap {
    OrderedMap(
        v.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect(),
    )
}

fn tool(name: &str) -> Tool {
    if name == "maigret" { Tool::Maigret } else { Tool::Sherlock }
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
}

/// An `AccountHit` from its `model_dump`. JSON objects here have no order, so dict order is lost;
/// the comparison is on JSON values, which have none either.
fn hit_from(v: &Value) -> AccountHit {
    AccountHit {
        platform: text(&v["platform"]).unwrap(),
        username: text(&v["username"]).unwrap(),
        id_type: text(&v["id_type"]).unwrap(),
        profile_url: text(&v["profile_url"]).unwrap(),
        profile_urls: ToolUrls(
            v["profile_urls"].as_object().unwrap().iter().map(|(k, u)| (tool(k), text(u).unwrap())).collect(),
        ),
        found_by: v["found_by"].as_array().unwrap().iter().map(|t| tool(t.as_str().unwrap())).collect(),
        searched: text(&v["searched"]).unwrap(),
        depth: v["depth"].as_i64().unwrap(),
        tags: strings(&v["tags"]),
        fields: ordered(&v["fields"]),
        name: text(&v["name"]),
        bio: text(&v["bio"]),
        location: text(&v["location"]),
        avatar_url: text(&v["avatar_url"]),
        created_at: text(&v["created_at"]),
        links: strings(&v["links"]),
        discovered: ordered(&v["discovered"]),
        entity_id: text(&v["entity_id"]),
        evidence: ordered(&v["evidence"]),
    }
}

#[test]
fn merges_match_python() {
    let data = read("parse.json");
    for case in data["merges"].as_array().unwrap() {
        let hits: Vec<AccountHit> = case["hits"].as_array().unwrap().iter().map(hit_from).collect();
        assert_eq!(&hits_json(&hits), &case["hits"]);
        assert_eq!(hits_json(&parse::merge(&hits)), case["merged"]);
    }
}

#[test]
fn safe_names_and_flags_match_python() {
    let data = read("parse.json");
    for pair in data["safe"].as_array().unwrap() {
        assert_eq!(safe(pair[0].as_str().unwrap()), pair[1].as_str().unwrap(), "{pair}");
    }
    for pair in data["flags"].as_array().unwrap() {
        assert_eq!(flag(&pair[0]), pair[1].as_bool().unwrap(), "{pair}");
    }
}

// ---------- runs ----------

fn scenario_bin(bin_dir: &Path, tool: &str, scenario: &str) -> String {
    let scenarios = dir().join("runs_scenarios.json").to_string_lossy().into_owned();
    common::wrapper(
        bin_dir,
        tool,
        "fake_tool_scenario.py",
        &[tool],
        &[("INV_USERNAME_SCENARIOS", scenarios), ("INV_USERNAME_SCENARIO", scenario.to_owned())],
    )
}

fn calls(scratch: &Path, tool: &str) -> Vec<Value> {
    let scratch_s = scratch.to_string_lossy().into_owned();
    let Ok(text) = std::fs::read_to_string(scratch.join(format!("{tool}-calls.jsonl"))) else {
        return Vec::new();
    };
    text.lines()
        .map(|l| {
            let mut entry: Value = serde_json::from_str(l).unwrap();
            let argv: Vec<Value> = entry["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| json!(a.as_str().unwrap().replace(&scratch_s, "<scratch>")))
                .collect();
            entry["argv"] = json!(argv);
            let home = entry["env"]["HOME"].as_str().unwrap_or("").replace(&scratch_s, "<scratch>");
            entry["env"]["HOME"] = json!(home);
            entry
        })
        .collect()
}

async fn run_case(case: &Value) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let tmp_s = tmp.path().to_string_lossy().into_owned();
    let scratch = tmp.path().join("scratch");
    let bin_dir = tmp.path().join("bin");
    let name = case["name"].as_str().unwrap();
    let maigret = scenario_bin(&bin_dir, "maigret", name);
    let sherlock = if case["sherlock_missing"].as_bool().unwrap() {
        bin_dir.join("not-installed").to_string_lossy().into_owned()
    } else {
        scenario_bin(&bin_dir, "sherlock", name)
    };
    let a = Arc::new(adapter());
    let mut config: Map<String, Value> = Adapter::meta(a.as_ref()).config.clone();
    config.extend(case["config"].as_object().unwrap().clone());
    config.insert("maigret_bin".to_owned(), json!(maigret));
    config.insert("sherlock_bin".to_owned(), json!(sherlock));
    let ctx = Arc::new(
        FakeContext::new(a.as_ref())
            .with_scratch(scratch.clone())
            .with_config(config)
            .with_route(ResolvedRoute::new(case["label"].as_str().unwrap(), case["proxy"].as_str())),
    );
    let input = UsernameInput::validate(&case["input"]).unwrap();
    let (a2, ctx2) = (a.clone(), ctx.clone());
    let outcome = tokio::spawn(async move { a2.run(ctx2.as_ref(), input).await }).await;

    let mut out = json!({"case": case});
    match outcome {
        Ok(Ok(summary)) => out["summary"] = serde_json::to_value(&summary).unwrap(),
        Ok(Err(e)) => {
            let mut err = error_json(&e);
            err["message"] = json!(e.message.replace(&tmp_s, "<tmp>"));
            out["error"] = err;
        }
        Err(join) => {
            out["error"] = json!({"uncaught": panic_text(join.into_panic()).split(':').next().unwrap_or("")});
        }
    }
    out["results"] = json!(ctx.results());
    out["progress"] = ctx.progress_calls.lock().unwrap().iter().map(|(p, m)| json!([p, m])).collect();
    out["captures"] = ctx
        .captures()
        .iter()
        .map(|c| {
            let o = &c.options;
            json!({"sha256": c.sha256, "mime": o.mime, "origin": o.origin, "original_name": o.original_name, "source_url": o.source_url})
        })
        .collect();
    out["emits"] = ctx
        .emits()
        .iter()
        .map(|e| {
            let props: Map<String, Value> = e.props.iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
            json!({
                "id": e.id,
                "schema": e.schema,
                "props": props,
                "evidence": e.options.evidence.as_ref().map(|r| r.sha256.as_str().to_owned()),
                "confidence": e.options.confidence,
            })
        })
        .collect();
    out["entities"] = ctx
        .entities()
        .iter()
        .map(|(id, e)| (id.clone(), json!({"schema": e.schema, "props": e.props})))
        .collect();
    out["log"] = ctx
        .log_lines()
        .iter()
        .map(|(level, event, fields)| {
            let fields: Map<String, Value> = fields
                .iter()
                .map(|(k, v)| match v.as_str() {
                    Some(s) => (k.clone(), json!(s.replace(&tmp_s, "<tmp>"))),
                    None => (k.clone(), v.clone()),
                })
                .collect();
            json!([level.as_str(), event, fields])
        })
        .collect();
    out["calls"] = json!({"maigret": calls(&scratch, "maigret"), "sherlock": calls(&scratch, "sherlock")});
    out["tokens"] = json!(ctx.tokens());
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runs_match_the_python_adapter() {
    let _ = python();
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
            check(&got, &want, want["case"]["name"].as_str().unwrap());
        }
    }
}
