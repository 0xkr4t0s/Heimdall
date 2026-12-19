//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ti_crtsh_fixtures.py`, which runs `ti_crtsh` on the Python test kit behind a
//! mock crt.sh. `TI_CRTSH_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{Answer, CrtShMock, context, serve};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use heimdall_adapter_ti_crtsh::{CrtShInput, adapter, der_of, host_name, newest, parse_entries, subdomains};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("TI_CRTSH_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    STANDARD.decode(v.as_str().unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn ti001_the_input_schema_is_pydantics() {
    assert_eq!(CrtShInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn ti001_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match CrtShInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(input.dump().unwrap(), case["ok"], "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

fn entry_dump(e: &heimdall_adapter_ti_crtsh::CtEntry) -> Value {
    let time = |t: &Option<time::PrimitiveDateTime>| {
        t.map(|t| heimdall_geoint_types::PyDateTime { local: t, offset: None }.to_string())
    };
    json!({
        "id": e.id,
        "issuer_name": e.issuer_name,
        "common_name": e.common_name,
        "name_value": e.name_value,
        "serial_number": e.serial_number,
        "not_before": time(&e.not_before),
        "not_after": time(&e.not_after),
        "entry_timestamp": time(&e.entry_timestamp),
        "identities": e.identities(),
    })
}

#[test]
fn ti001_answers_are_read_as_python_reads_them() {
    let parse = fixture("parse.json");
    let cases = parse["entries"].as_array().unwrap();
    assert!(cases.len() > 150);
    for case in cases {
        let raw = bytes(&case["raw"]);
        let label = String::from_utf8_lossy(&raw).into_owned();
        match parse_entries(&raw) {
            Ok(entries) => {
                let found: Vec<Value> = entries.iter().map(entry_dump).collect();
                assert_eq!(
                    json!({"ok": found}),
                    json!({"ok": case["ok"]}),
                    "{label:?}: python said {}",
                    case["error"]
                );
            }
            Err(e) => assert_eq!(json!(e.0), case["error"], "{label:?}"),
        }
    }
}

#[test]
fn ti001_host_names_der_and_lists_equal_pythons() {
    let parse = fixture("parse.json");
    for case in parse["host_names"].as_array().unwrap() {
        let identity = case["identity"].as_str().unwrap();
        assert_eq!(json!(host_name(identity)), case["parsed"], "{identity:?}");
    }
    for case in parse["der"].as_array().unwrap() {
        let raw = bytes(&case["raw"]);
        let label = String::from_utf8_lossy(&raw).into_owned();
        match der_of(&raw) {
            Ok(der) => {
                let hex: String = der.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(json!(hex), case["der"], "{label:?}");
            }
            Err(e) => assert_eq!(json!(e.0), case["error"], "{label:?}"),
        }
    }
    let lists = parse["lists"].as_array().unwrap();
    assert!(lists.len() > 20);
    for case in lists {
        let entries = parse_entries(&bytes(&case["raw"])).unwrap();
        let root = case["root"].as_str().unwrap();
        let limit = usize::try_from(case["limit"].as_u64().unwrap()).unwrap();
        assert_eq!(serde_json::to_value(subdomains(&entries, root)).unwrap(), case["subdomains"], "{root}");
        let ids: Vec<i64> = newest(&entries, limit).iter().map(|e| e.id).collect();
        assert_eq!(json!(ids), case["newest"]);
    }
}

fn answers(spec: &Value) -> std::collections::HashMap<String, Answer> {
    spec.as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            let headers = v["headers"]
                .as_object()
                .map(|h| h.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect())
                .unwrap_or_default();
            let status = u16::try_from(v["status"].as_u64().unwrap()).unwrap();
            (k.clone(), Answer { status, headers, body: bytes(&v["body"]), delay: None })
        })
        .collect()
}

fn emits(ctx: &FakeContext) -> Vec<Value> {
    ctx.emits
        .lock()
        .unwrap()
        .iter()
        .map(|e| {
            let props: Map<String, Value> = e.props.iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
            json!({
                "id": e.id,
                "schema": e.schema,
                "props": props,
                "evidence": e.options.evidence.as_ref().map(|r| r.sha256.to_string()),
            })
        })
        .collect()
}

#[tokio::test]
async fn ti001_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let mock = CrtShMock {
            answers: answers(&case["answers"]),
            certs: answers(&case["certs"]),
            ..CrtShMock::default()
        };
        let server = serve(&mock).await;
        let ctx = context(&server, case["config"].as_object());
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{} config={}", case["input"], case["config"]);
        let input = CrtShInput::validate(&case["input"]).unwrap();
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}: succeeded with {summary:?}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                let retry = error.retry_after.map(|d| d.as_secs_f64());
                assert_eq!(
                    json!({"class": error.class.as_str(), "message": error.message, "retry_after": retry}),
                    case["error"],
                    "{label}"
                );
            }
        }
        let seen: Vec<Value> = mock
            .seen()
            .iter()
            .map(|pairs| json!(pairs.iter().map(|(k, v)| [k, v]).collect::<Vec<_>>()))
            .collect();
        assert_eq!(Value::Array(seen), case["requests"], "{label}");
        let base = server.url();
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                json!({
                    "sha256": c.sha256,
                    "mime": c.options.mime,
                    "source_url": c.options.source_url.as_ref().map(|u| u.replacen(&base, "https://crt.sh", 1)),
                })
            })
            .collect();
        assert_eq!(Value::Array(captures), case["captures"], "{label}");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        assert_eq!(Value::Array(emits(&ctx)), case["emits"], "{label}");
        let entities: Map<String, Value> = ctx
            .entities
            .lock()
            .unwrap()
            .iter()
            .map(|(id, e)| (id.clone(), json!({"schema": e.schema, "props": e.props})))
            .collect();
        assert_eq!(Value::Object(entities), case["entities"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        let expected: Vec<Value> = case["progress"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p[0].as_f64().unwrap(), p[1]]))
            .collect();
        assert_eq!(progress, expected, "{label}");
    }
}
