//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/capture_page_fixtures.py`, which runs pydantic, `parse.py` (warcio included)
//! and the adapter itself on the Python test kit, with a scripted page on a virtual clock.
//! `CAPTURE_PAGE_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
//!
//! What is not compared byte for byte: the WARC file (zlib's and flate2's deflate streams differ;
//! every record is compared decompressed) and so its digest, its size and the manifest's digest.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{ScriptPage, b64, counter, exchange, fixture, fixture_text, members, unb64, warc_env};
use heimdall_adapter_capture_page::warc::warc_records;
use heimdall_adapter_capture_page::{
    CaptureInput, CapturePage, SPN_POLL, SpnStatus, SpnSubmit, archive_today_snapshot, parse_spn_status,
    parse_spn_submit, py_value, tls_summary, to_json, warc_request_headers, warc_response_headers,
    wayback_snapshot, wayback_time, write_warc,
};
use heimdall_adapter_sdk::pyjson::{PyJson, loads_str};
use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError, ResolvedRoute, is_cancelled};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

fn value_error() -> Value {
    json!({"error": {"type": "ValueError", "message": "Invalid IPv6 URL"}})
}

fn snapshot(s: &heimdall_adapter_capture_page::Snapshot) -> Value {
    json!({"snapshot": {"url": s.url, "archived_at": s.archived_at}})
}

fn list(v: &PyJson) -> &[PyJson] {
    match v {
        PyJson::List(items) => items,
        other => panic!("not a list: {}", other.py_repr()),
    }
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(CaptureInput::json_schema(), fixture("pure.json")["schema"]);
}

#[test]
fn evd003_inputs_are_accepted_and_refused_as_pydantic_does() {
    let pure = fixture("pure.json");
    let cases = pure["inputs"].as_array().unwrap();
    assert!(cases.len() > 20);
    for case in cases {
        let raw = &case["raw"];
        match CaptureInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case.get("errors").is_none(),
                    "{raw}: accepted, pydantic refused: {}",
                    case["errors"]
                );
                assert_eq!(input.dump(), Some(case["dump"].clone()), "{raw}");
                assert_eq!(json!(CapturePage::default().noisy(&input)), case["noisy"], "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn evd004_archive_answers_are_read_as_python_reads_them() {
    let pure = fixture("pure.json");
    let pure_py = loads_str(&fixture_text("pure.json")).unwrap();
    let field = |case: &Value, key: &str| case[key].as_str().unwrap().to_owned();
    let outcome = |case: &Value| {
        let mut case = case.as_object().unwrap().clone();
        case.retain(|k, _| k == "value" || k == "error");
        Value::Object(case)
    };

    let cases = pure["wayback_time"].as_array().unwrap();
    assert!(cases.len() > 20);
    for case in cases {
        let ts = field(case, "ts");
        assert_eq!(json!({"value": wayback_time(&ts)}), outcome(case), "wayback_time({ts:?})");
    }

    for case in pure["wayback_snapshot"].as_array().unwrap() {
        let (url, base) = (field(case, "url"), field(case, "base"));
        let got = match wayback_snapshot(&url, &base) {
            Ok(found) => json!({"value": found.as_ref().map(snapshot)}),
            Err(_) => value_error(),
        };
        assert_eq!(got, outcome(case), "wayback_snapshot({url:?}, {base:?})");
    }

    let cases = pure["spn_submit"].as_array().unwrap();
    assert!(cases.len() > 300);
    for case in cases {
        let got = match parse_spn_submit(
            &field(case, "final_url"),
            case["location"].as_str(),
            &field(case, "body"),
            "https://web.archive.org",
        ) {
            Ok(SpnSubmit::Snapshot(s)) => json!({"value": snapshot(&s)}),
            Ok(SpnSubmit::Job(job)) => json!({"value": {"job": job}}),
            Ok(SpnSubmit::Nothing) => json!({"value": null}),
            Err(_) => value_error(),
        };
        assert_eq!(got, outcome(case), "parse_spn_submit: {case}");
    }

    let docs = list(pure_py.get("spn_status").unwrap());
    for (case, doc) in pure["spn_status"].as_array().unwrap().iter().zip(docs) {
        let got = match parse_spn_status(doc.get("doc").unwrap(), "https://web.archive.org") {
            SpnStatus::Snapshot(s) => snapshot(&s),
            SpnStatus::Pending => json!("pending"),
            SpnStatus::Failed => Value::Null,
        };
        assert_eq!(json!({"value": got}), outcome(case), "parse_spn_status: {case}");
    }

    for case in pure["archive_today"].as_array().unwrap() {
        let (url, base) = (field(case, "url"), field(case, "base"));
        let got = match archive_today_snapshot(&url, &base) {
            Ok(found) => json!({"value": found}),
            Err(_) => value_error(),
        };
        assert_eq!(got, outcome(case), "archive_today_snapshot({url:?}, {base:?})");
    }
}

#[test]
fn evd003_bundle_documents_are_written_as_python_writes_them() {
    let pure = fixture("pure.json");
    let pure_py = loads_str(&fixture_text("pure.json")).unwrap();
    let text = |doc: &PyJson| String::from_utf8(to_json(doc)).unwrap();

    let docs = list(pure_py.get("to_json").unwrap());
    for (case, doc) in pure["to_json"].as_array().unwrap().iter().zip(docs) {
        assert_eq!(text(doc.get("doc").unwrap()), case["text"].as_str().unwrap(), "{case}");
    }

    let cases = list(pure_py.get("tls").unwrap());
    assert!(cases.len() > 10);
    for (case, case_py) in pure["tls"].as_array().unwrap().iter().zip(cases) {
        let got = tls_summary(case["details"].as_object());
        match (got, case.get("error")) {
            (Ok(found), None) => {
                let want = case_py.get("value").unwrap();
                assert_eq!(text(&found.unwrap_or(PyJson::Null)), text(want), "tls_summary: {case}");
            }
            (Err(raised), Some(error)) => {
                assert_eq!(json!({"type": raised.exception, "message": raised.message}), *error, "{case}");
            }
            (got, _) => panic!("tls_summary: {case}: got {got:?}"),
        }
    }
    // The helper the bundle tests use reads JSON as Python's `json` does.
    assert_eq!(text(&py_value(&json!({"b": 1, "a": 1.5}))), "{\n  \"a\": 1.5,\n  \"b\": 1\n}\n");
}

/// The warcinfo fields in the reference's order (the fixture file sorts its keys).
fn info(spec: &Value) -> Vec<(&str, String)> {
    let spec = spec.as_object().unwrap();
    let mut keys: Vec<&str> = spec.keys().map(String::as_str).collect();
    let rank = |k: &str| ["software", "browser", "format", "isPartOf"].iter().position(|x| *x == k);
    keys.sort_by_key(|k| rank(k).unwrap_or(usize::MAX));
    keys.into_iter().map(|k| (k, spec[k].as_str().unwrap().to_owned())).collect()
}

#[test]
fn evd003_the_warc_is_warcios_record_for_record() {
    let cases = fixture("warc.json");
    let cases = cases.as_array().unwrap();
    assert!(cases.len() > 10);
    let dir = tempfile::tempdir().unwrap();
    for (n, case) in cases.iter().enumerate() {
        let exchanges: Vec<_> = case["exchanges"].as_array().unwrap().iter().map(exchange).collect();
        let info = info(&case["info"]);
        let clock = json!({"start": "2026-10-10T17:00:00.250000+00:00", "step_us": 1_000_001});
        let label = format!("case {n}: {}", case["exchanges"]);

        match warc_records("capture.warc.gz", &exchanges, &info, &warc_env(&clock)) {
            Ok((records, stats)) => {
                assert!(case.get("error").is_none(), "{label}: written, Python raised {}", case["error"]);
                let records: Vec<String> =
                    records.iter().map(|r| String::from_utf8_lossy(r).into_owned()).collect();
                let want: Vec<String> = case["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| String::from_utf8_lossy(&unb64(r.as_str().unwrap())).into_owned())
                    .collect();
                assert_eq!(records, want, "{label}");
                let got = json!({
                    "records": stats.records,
                    "responses": stats.responses,
                    "bodies_left_out": stats.bodies_left_out,
                    "hosts": stats.hosts,
                });
                assert_eq!(got, case["stats"], "{label}");
            }
            Err(e) => {
                let error = case.get("error").unwrap_or_else(|| panic!("{label}: {}", e.message()));
                assert_eq!(e.message(), error["message"].as_str().unwrap(), "{label}");
            }
        }

        // The file: the same records, one gzip member each, bytes included.
        let path = dir.path().join("capture.warc.gz");
        if write_warc(&path, &exchanges, &info, &warc_env(&clock)).is_ok() {
            let written: Vec<Value> =
                members(&std::fs::read(&path).unwrap()).iter().map(|r| json!(b64(r))).collect();
            assert_eq!(Value::Array(written), case["records"], "{label}: the file");
        }

        for (ex, want) in exchanges.iter().zip(case["heads"].as_array().unwrap()) {
            let got = match warc_request_headers(ex) {
                Ok(request) => {
                    json!({"response": warc_response_headers(ex).to_str(), "request": request.to_str()})
                }
                Err(_) => value_error(),
            };
            assert_eq!(got, *want, "{label}: record heads of {}", ex.url);
        }
    }
}

// ---------- whole runs ----------

/// Numbers compared as floats (Python's `progress(100, …)` is an int, the trait's an f64).
fn numbers_as_floats(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(numbers_as_floats).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), numbers_as_floats(v))).collect())
        }
        other => other.clone(),
    }
}

/// The generator's `mask`, on every string and key.
fn masked(v: &Value, swaps: &[(String, &str)]) -> Value {
    let text = |s: &str| swaps.iter().fold(s.to_owned(), |s, (from, to)| s.replace(from.as_str(), to));
    match v {
        Value::String(s) => Value::String(text(s)),
        Value::Array(items) => Value::Array(items.iter().map(|v| masked(v, swaps)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (text(k), masked(v, swaps))).collect()),
        other => other.clone(),
    }
}

/// The scripted Save Page Now: each URL's replies in turn, the last one for good; 404 for the rest.
async fn spn_server(sc: &Value, redirects: &Arc<AtomicUsize>) -> ScriptedServer {
    let replies: HashMap<String, VecDeque<Value>> = sc["http"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(url, queue)| (url.clone(), queue.as_array().unwrap().iter().cloned().collect()))
        .collect();
    let replies = Mutex::new(replies);
    let hops = Arc::clone(redirects);
    ScriptedServer::start(move |request| {
        let mut replies = replies.lock().unwrap();
        let Some(queue) = replies.get_mut(&request.target).filter(|q| !q.is_empty()) else {
            return Reply::status(404);
        };
        let reply = if queue.len() > 1 { queue.pop_front().unwrap() } else { queue[0].clone() };
        let status = u16::try_from(reply["status"].as_u64().unwrap()).unwrap();
        if (300..400).contains(&status) {
            hops.fetch_add(1, Ordering::SeqCst);
        }
        let mut out = Reply::status(status).body(reply["body"].as_str().unwrap());
        for (name, value) in reply["headers"].as_object().unwrap() {
            out = out.header(name, value.as_str().unwrap());
        }
        out
    })
    .await
    .unwrap()
}

/// A proxy address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// One scenario on the Rust adapter, checked against the reference's record.
async fn run_case(sc: &Value, record: &Value) {
    let label = sc["name"].as_str().unwrap();
    let input = match CaptureInput::validate(&sc["input"]) {
        Ok(input) => input,
        Err(found) => {
            assert_eq!(errors(&found), record["input_errors"], "{label}");
            return;
        }
    };
    assert!(record.get("input_errors").is_none(), "{label}: accepted, pydantic refused");
    let http_mode = sc["mode"] == "http";
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    if sc["scratch_blocked"] == true {
        std::fs::create_dir(scratch.join("capture.warc.gz")).unwrap();
    }
    let adapter = CapturePage {
        clock: counter(&sc["clock"]),
        warc: warc_env(&sc["warc_clock"]),
        spn_poll: if http_mode { Duration::ZERO } else { SPN_POLL },
    };
    let page = ScriptPage::new(sc);
    let mut config: Map<String, Value> = adapter.meta().config.clone();
    config.extend(sc["config"].as_object().unwrap().clone());
    for key in sc["config_remove"].as_array().unwrap() {
        config.remove(key.as_str().unwrap());
    }
    let operator = Arc::clone(&page);
    let mut ctx = FakeContext::new(&adapter)
        .with_browser(FakeBrowser {
            page: page.clone(),
            profile: "fixture/0".to_owned(),
            browser_version: sc["browser_version"].as_str().map(str::to_owned),
        })
        .with_scratch(&scratch)
        .with_config(config)
        .with_route(ResolvedRoute::new(sc["route"].as_str().unwrap(), None))
        .with_handoff(move |_reason| {
            operator.operator();
            Box::pin(async {})
        });
    let down = sc["http_down"] == true;
    let redirects = Arc::new(AtomicUsize::new(0));
    let server = if http_mode && !down { Some(spn_server(sc, &redirects).await) } else { None };
    if http_mode {
        ctx = ctx.with_proxy_http(&server.as_ref().map_or_else(closed_port, ScriptedServer::url));
    }
    page.cancel.set(ctx.cancelled.clone()).ok();
    let ctx = Arc::new(ctx);

    // The reference's uncaught exceptions are panics here: `Type: message`.
    let task = {
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move { adapter.run(&*ctx, input).await })
    };
    let got = match task.await {
        Ok(Ok(summary)) => json!({"summary": summary}),
        Ok(Err(e)) if is_cancelled(&e) => json!({"cancelled": true}),
        Ok(Err(e)) => match record["error"].get("type").and_then(Value::as_str) {
            // A Playwright error the reference lets through: the page call's error here.
            Some(kind) => {
                let message = e.message.strip_prefix(&format!("{kind}: ")).unwrap_or(&e.message);
                json!({"error": {"type": kind, "message": message, "as": e.class.as_str()}})
            }
            None => json!({"error": {"class": e.class.as_str(), "message": e.message}}),
        },
        Err(join) => {
            let panic = join.into_panic();
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap();
            let (kind, message) = text.split_once(": ").unwrap_or(("", &text));
            json!({"error": {"type": kind, "message": message}})
        }
    };
    let mut want = Map::new();
    for key in ["summary", "error", "cancelled"] {
        if let Some(v) = record.get(key) {
            want.insert(key.to_owned(), v.clone());
        }
    }
    let mut got = got;
    if let Some(class) = got.get_mut("error").and_then(Value::as_object_mut).and_then(|e| e.remove("as")) {
        let kind = want["error"]["type"].as_str().unwrap();
        let expected = match kind {
            "TimeoutError" => "Timeout",
            "Error" => "SourceUnavailable",
            // followthemoney refuses a value: the SDK's `emit_entity` reports it as a ParseError.
            "InvalidProps" => "ParseError",
            other => panic!("{label}: the reference raised {other}, here an error of class {class}"),
        };
        assert_eq!(class, expected, "{label}: the class of a Playwright error");
    }
    assert_eq!(got, Value::Object(want), "{label}: outcome");

    let calls = page.calls();
    let want_calls = numbers_as_floats(&record["calls"]);
    let want_calls = want_calls.as_array().unwrap();
    if let Some(i) = (0..calls.len().max(want_calls.len()))
        .find(|i| calls.get(*i).map(numbers_as_floats).as_ref() != want_calls.get(*i))
    {
        let from = i.saturating_sub(4);
        panic!(
            "{label}: page calls differ at {i}:\nRust   {}\nPython {}",
            json!(calls[from.min(calls.len())..calls.len().min(i + 3)]),
            json!(want_calls[from.min(want_calls.len())..want_calls.len().min(i + 3)])
        );
    }

    let captures = ctx.captures();
    let named = |name: &str| captures.iter().find(|c| c.options.original_name.as_deref() == Some(name));
    let mut swaps: Vec<(String, &str)> = Vec::new();
    let mut size_swap = None;
    if let Some(warc) = named("capture.warc.gz") {
        swaps.push((warc.sha256.clone(), "<warc>"));
        size_swap = Some(format!("\"size\": {}", ctx.blob(&warc.sha256).unwrap().len()));
    }
    let manifest_swaps = swaps.clone();
    if let Some(manifest) = named("capture.json") {
        swaps.push((manifest.sha256.clone(), "<manifest>"));
    }
    swaps.push((scratch.to_string_lossy().into_owned(), "<scratch>"));
    let mut manifest_swaps = manifest_swaps;
    manifest_swaps.extend(size_swap.map(|s| (s, "\"size\": \"<warc>\"")));
    manifest_swaps.push((scratch.to_string_lossy().into_owned(), "<scratch>"));

    let captures: Vec<Value> = captures
        .iter()
        .map(|c| {
            let raw = ctx.blob(&c.sha256).unwrap();
            let name = c.options.original_name.clone().unwrap();
            let mut entry = json!({"name": name, "mime": c.options.mime, "source_url": c.options.source_url});
            match name.as_str() {
                "capture.warc.gz" => {
                    entry["warc"] = members(&raw).iter().map(|r| json!(b64(r))).collect();
                }
                "capture.json" => {
                    let text = String::from_utf8(raw).unwrap();
                    entry["text"] = masked(&json!(text), &manifest_swaps);
                }
                _ => entry["b64"] = json!(b64(&raw)),
            }
            entry
        })
        .collect();
    let want_captures = record["captures"].as_array().unwrap();
    assert_eq!(captures.len(), want_captures.len(), "{label}: captures");
    for (got, want) in captures.iter().zip(want_captures) {
        let name = got["name"].as_str().unwrap();
        if let (Some(got), Some(want)) = (got["text"].as_str(), want["text"].as_str()) {
            assert_eq!(got, want, "{label}: {name}");
        }
        if let (Some(got), Some(want)) = (got["warc"].as_array(), want["warc"].as_array()) {
            let text = |r: &Value| String::from_utf8_lossy(&unb64(r.as_str().unwrap())).into_owned();
            let (got_text, want_text): (Vec<String>, Vec<String>) =
                (got.iter().map(text).collect(), want.iter().map(text).collect());
            assert_eq!(got_text, want_text, "{label}: WARC records");
        }
        if name == "headers.json" || name == "page.html" || name == "capture.mhtml" {
            let text = |v: &Value| String::from_utf8_lossy(&unb64(v["b64"].as_str().unwrap())).into_owned();
            assert_eq!(text(got), text(want), "{label}: {name}");
        }
        assert_eq!(got, want, "{label}: capture {name}");
    }

    // The captured document's entity id is random (a ULID).
    if let Some(page) = ctx.emits().iter().find(|e| e.schema == "HyperText") {
        swaps.push((page.id.clone(), "<page>"));
    }
    let m = |v: Value| masked(&v, &swaps);
    assert_eq!(m(Value::Array(ctx.results())), record["results"], "{label}: results");
    let progress: Vec<Value> =
        ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
    assert_eq!(Value::Array(progress), numbers_as_floats(&record["progress"]), "{label}: progress");
    let emits: Vec<Value> = ctx
        .emits()
        .iter()
        .map(|e| json!({"id": e.id, "schema": e.schema, "evidence": e.options.evidence.as_ref().unwrap().sha256.as_str()}))
        .collect();
    assert_eq!(m(Value::Array(emits)), record["emits"], "{label}: emitted entities");
    let entities: Map<String, Value> = ctx
        .entities()
        .iter()
        .map(|(id, e)| (id.clone(), json!({"schema": e.schema, "props": e.props})))
        .collect();
    assert_eq!(m(Value::Object(entities)), record["entities"], "{label}: the graph");
    assert_eq!(m(json!(*ctx.archives.lock().unwrap())), record["archives"], "{label}: archive URLs");
    let logs: Vec<Value> = ctx
        .log_lines()
        .iter()
        .map(|(level, event, fields)| {
            let fields: Map<String, Value> = fields.iter().cloned().collect();
            json!([level.as_str(), event, fields])
        })
        .collect();
    assert_eq!(m(Value::Array(logs)), record["logs"], "{label}: log lines");
    assert_eq!(json!(ctx.handoffs()), record["handoffs"], "{label}: hand-offs");
    // The reference's request hook takes a token for every hop of a redirect; the SDK's `Http`
    // takes one per request it is asked for (reqwest follows the redirect itself).
    let tokens = ctx.tokens() + redirects.load(Ordering::SeqCst);
    assert_eq!(json!(tokens), record["tokens"], "{label}: rate-limit tokens");
    if let Some(server) = server {
        let requests: Vec<Value> = server
            .requests()
            .iter()
            .map(|r| json!([r.method, r.target, r.header("accept") == Some("application/json")]))
            .collect();
        assert_eq!(Value::Array(requests), record["http"], "{label}: requests to Save Page Now");
    }
}

async fn run_mode(mode: &str, at_least: usize) {
    let runs = fixture("runs.json");
    let runs: Vec<&Value> =
        runs.as_array().unwrap().iter().filter(|r| r["scenario"]["mode"] == mode).collect();
    assert!(runs.len() >= at_least, "{} {mode} scenarios", runs.len());
    for run in runs {
        run_case(&run["scenario"], &run["record"]).await;
    }
}

/// Runs whose waits are on the clock: the page load, the hand-off, archive.today. Save Page Now
/// isn't asked (no `spn_url`): a socket and a paused clock don't go together.
#[tokio::test(start_paused = true)]
async fn evd003_runs_on_the_virtual_clock_equal_pythons() {
    run_mode("virtual", 40).await;
}

/// Runs that ask Save Page Now (a scripted server answers for it, as a proxy), in real time with
/// no pause between polls.
#[tokio::test]
async fn evd004_save_page_now_runs_equal_pythons() {
    run_mode("http", 10).await;
}
