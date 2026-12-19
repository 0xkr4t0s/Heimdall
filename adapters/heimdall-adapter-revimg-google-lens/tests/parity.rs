//! Parity with the Python reference: `tests/fixtures/parity/*.json` were written by
//! `scripts/rust_parity/revimg_google_lens_fixtures.py` from `heimdall/adapters/revimg_google_lens/`.
//! `REVIMG_GOOGLE_LENS_PARITY_DIR` points the tests at another directory (the generator's `--fuzz`).
#![allow(clippy::unwrap_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::{context, page_text};
use heimdall_adapter_revimg_google_lens::{
    ExactMatch, ParseFailure, SEL, adapter, parse::isoformat, parse_date, parse_exact, resolved_url, to_hit,
};
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, LocPart};
use heimdall_geoint_types::datetime::PyDateTime;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixtures() -> PathBuf {
    std::env::var_os("REVIMG_GOOGLE_LENS_PARITY_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parity"),
        PathBuf::from,
    )
}

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join(name)).unwrap()).unwrap()
}

fn iso(d: Option<&PyDateTime>) -> Value {
    d.map_or(Value::Null, |d| Value::String(isoformat(d)))
}

fn match_json(m: &ExactMatch) -> Value {
    json!({
        "goto": m.goto, "page_title": m.page_title, "site_name": m.site_name,
        "published": iso(m.published.as_ref()), "width": m.width, "height": m.height,
    })
}

fn match_from(v: &Value) -> ExactMatch {
    let published = v["published"].as_str().map(|s| PyDateTime::parse(s).unwrap());
    ExactMatch {
        goto: v["goto"].as_str().unwrap().to_owned(),
        page_title: v["page_title"].as_str().map(str::to_owned),
        site_name: v["site_name"].as_str().map(str::to_owned),
        published,
        width: v["width"].as_u64(),
        height: v["height"].as_u64(),
    }
}

/// An uncaught exception as the generator records it.
fn uncaught(exception: &str, message: &str) -> Value {
    json!({"type": exception, "message": message})
}

/// An adapter error as the generator records it: Playwright's own exceptions (which the reference
/// lets through) as `heimdall-browser` reports them (crate README).
fn error_json(e: &AdapterError) -> Value {
    if let Some(m) = e.message.strip_prefix("TimeoutError: ") {
        return uncaught("TimeoutError", m);
    }
    if let Some(m) = e.message.strip_prefix("Error: ") {
        return uncaught("Error", m);
    }
    json!({"class": e.class.as_str(), "message": e.message})
}

#[test]
fn dates_as_parse_date_reads_them() {
    let cases = load("dates.json");
    for case in cases.as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(iso(parse_date(text).as_ref()), case["date"], "{text:?}");
    }
}

#[test]
fn pages_parse_as_parse_exact_parses_them() {
    let cases = load("parse.json");
    let mut matches = 0;
    for (i, case) in cases.as_array().unwrap().iter().enumerate() {
        let html = page_text(case["page"].as_str().unwrap());
        let got = parse_exact(
            &html,
            &SEL,
            case["base_url"].as_str().unwrap(),
            usize::try_from(case["max_results"].as_u64().unwrap()).unwrap(),
        );
        match (got, case.get("matches")) {
            (Ok(got), Some(want)) => {
                let got: Vec<Value> = got.iter().map(match_json).collect();
                matches += got.len();
                assert_eq!(&Value::Array(got), want, "case {i}");
            }
            (Err(ParseFailure::Uncaught(u)), None) => {
                assert_eq!(uncaught(u.exception, &u.message), case["error"], "case {i}");
            }
            (got, _) => panic!("case {i}: {got:?} vs {case}"),
        }
    }
    assert!(matches > 200, "{matches} matches compared");
}

#[test]
fn hits_as_to_hit_makes_them() {
    let cases = load("hits.json");
    for (i, case) in cases.as_array().unwrap().iter().enumerate() {
        let m = match_from(&case["match"]);
        let got = to_hit(
            &m,
            case["page_url"].as_str().unwrap(),
            case["rank"].as_i64().unwrap(),
            case["frame_sha256"].as_str().unwrap(),
            case["evidence_sha256"].as_str(),
        );
        match got {
            Ok(hit) => assert_eq!(serde_json::to_value(&hit).unwrap(), case["hit"], "case {i}"),
            Err(e) => {
                let exception = if e.is_validation() { "ValidationError" } else { "ValueError" };
                assert_eq!(uncaught(exception, &e.message()), case["error"], "case {i}");
            }
        }
    }
}

#[test]
fn redirects_as_resolve_reads_them() {
    for case in load("resolve.json").as_array().unwrap() {
        let status = u16::try_from(case["status"].as_u64().unwrap()).unwrap();
        let got = resolved_url(status, case["location"].as_str());
        assert_eq!(json!(got), case["url"], "{case}");
    }
}

fn loc(parts: &[LocPart]) -> Value {
    Value::Array(
        parts
            .iter()
            .map(|p| match p {
                LocPart::Field(f) => json!(f),
                LocPart::Index(i) => json!(i),
            })
            .collect(),
    )
}

#[tokio::test(start_paused = true)]
async fn runs_as_the_reference_runs() {
    let runs = load("runs.json");
    let dir = tempfile::tempdir().unwrap();
    for run in runs.as_array().unwrap() {
        let (scenario, want) = (&run["scenario"], &run["record"]);
        let name = scenario["name"].as_str().unwrap();
        let input = match RevImgInput::validate(&scenario["input"]) {
            Ok(input) => input,
            Err(errors) => {
                let got: Vec<Value> =
                    errors.iter().map(|e| json!({"loc": loc(&e.loc), "msg": e.msg})).collect();
                assert_eq!(&Value::Array(got), &want["input_errors"], "{name}");
                continue;
            }
        };
        let lens = adapter();
        let (ctx, page) = context(&lens, scenario, dir.path());
        let ctx = Arc::new(ctx);
        let task = {
            let ctx = Arc::clone(&ctx);
            tokio::spawn(async move { adapter().run(ctx.as_ref(), input).await })
        };
        let mut got = Map::new();
        match task.await {
            Ok(Ok(summary)) => {
                got.insert("summary".into(), serde_json::to_value(summary).unwrap());
            }
            Ok(Err(e)) => {
                got.insert("error".into(), error_json(&e));
            }
            Err(join) => {
                let panic = join.into_panic();
                let text = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap();
                let (exception, message) = text.split_once(": ").unwrap();
                got.insert("error".into(), uncaught(exception, message));
            }
        }
        got.insert("calls".into(), Value::Array(page.calls()));
        got.insert("results".into(), Value::Array(ctx.results()));
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(p, m)| json!([p, m])).collect();
        got.insert("progress".into(), Value::Array(progress));
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                json!({"sha256": c.sha256, "mime": c.options.mime, "source_url": c.options.source_url,
                       "original_name": c.options.original_name})
            })
            .collect();
        got.insert("captures".into(), Value::Array(captures));
        let logs: Vec<Value> = ctx
            .log_lines()
            .into_iter()
            .map(|(level, event, fields)| {
                let fields: Map<String, Value> = fields.into_iter().collect();
                json!([level.as_str(), event, fields])
            })
            .collect();
        got.insert("logs".into(), Value::Array(logs));
        got.insert("handoffs".into(), json!(ctx.handoffs()));
        got.insert("tokens".into(), json!(ctx.tokens()));
        // Progress percentages: Python writes whole numbers as ints.
        let mut want = want.clone();
        if let Some(Value::Array(p)) = want.get_mut("progress") {
            for call in p.iter_mut() {
                call[0] = json!(call[0].as_f64().unwrap());
            }
        }
        assert_eq!(Value::Object(got), want, "{name}");
    }
}
