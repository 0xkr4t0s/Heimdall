//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ti_dns_fixtures.py`, which runs `ti_dns` and dnspython. `TI_DNS_PARITY_DIR`
//! points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::{Adapter, AdapterInput, InputError};
use heimdall_adapter_ti_dns::parse::{AnswerError, read_answer};
use heimdall_adapter_ti_dns::{DnsInput, adapter, make_query, message_text, wire};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const RESOLVER: &str = "https://cloudflare-dns.com/dns-query";

fn fixture(name: &str) -> Value {
    let dir = std::env::var("TI_DNS_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn ti001_the_input_schema_is_pydantics() {
    assert_eq!(DnsInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn ti001_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let raw = &case["raw"];
        match DnsInput::validate(raw) {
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

#[test]
fn ti001_queries_are_dnspythons_bytes() {
    for case in fixture("queries.json").as_array().unwrap() {
        let wire = make_query(case["domain"].as_str().unwrap(), case["rrtype"].as_str().unwrap());
        assert_eq!(hex::encode(wire), case["wire"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn ti001_answers_read_and_print_as_dnspython_does() {
    let cases = fixture("wire.json");
    let cases = cases.as_array().unwrap();
    assert!(cases.len() > 800);
    let mut skipped = 0;
    for case in cases {
        let query = hex::decode(case["query"].as_str().unwrap()).unwrap();
        let answer = hex::decode(case["answer"].as_str().unwrap()).unwrap();
        let parsed = read_answer(&query, &answer);
        if parsed.unported || wire::from_wire(&answer).unported {
            // A type dnspython reads with a class this port lacks (the crate's README).
            skipped += 1;
            continue;
        }
        let label = format!("answer {}", case["answer"]);
        match parsed.answer {
            Ok(found) => {
                assert_eq!(Some(&serde_json::to_value(&found).unwrap()), case.get("parsed"), "{label}")
            }
            Err(AnswerError::Parse(message)) => {
                let expected = json!({"class": "ParseError", "message": message});
                assert_eq!(Some(&expected), case.get("error"), "{label}");
            }
            Err(AnswerError::Crash(name)) => assert_eq!(Some(&json!(name)), case.get("crash"), "{label}"),
        }
        let text = message_text(&answer);
        assert_eq!(text.map(Value::String).unwrap_or(Value::Null), case["text"], "{label}");
    }
    eprintln!("{skipped} of {} answers skipped", cases.len());
    assert!(skipped * 20 < cases.len(), "{skipped} of {} answers skipped", cases.len());
}

/// Python's props as stated (`{"version": 4, "domain": "..."}`) in the form `Props` holds them.
fn py_props(props: &Value) -> Value {
    let mut out = Map::new();
    for (k, v) in props.as_object().unwrap() {
        let values = match v {
            Value::Array(items) => {
                items.iter().map(|i| json!(i.as_str().map_or_else(|| i.to_string(), str::to_owned))).collect()
            }
            Value::String(s) => vec![json!(s)],
            other => vec![json!(other.to_string())],
        };
        out.insert(k.clone(), Value::Array(values));
    }
    Value::Object(out)
}

fn rust_props(props: &heimdall_ftm::Props) -> Value {
    Value::Object(props.iter().map(|(k, v)| (k.to_owned(), json!(v))).collect())
}

#[tokio::test]
async fn ti001_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 100);
    for case in runs {
        let served: Vec<Value> = case["served"].as_array().unwrap().clone();
        let cancel_after = case["cancel_after"].as_u64().map(|n| usize::try_from(n).unwrap());
        let counter = Arc::new(Mutex::new(0usize));
        let cancel: Arc<Mutex<Option<heimdall_adapter_sdk::Cancelled>>> = Arc::new(Mutex::new(None));
        let (c2, k2) = (cancel.clone(), counter.clone());
        let resolver = common::resolver(move |_req| {
            let mut k = k2.lock().unwrap();
            let reply = served.get(*k).cloned().unwrap_or(json!({"connect": true}));
            *k += 1;
            if cancel_after.is_some_and(|n| *k >= n)
                && let Some(c) = c2.lock().unwrap().as_ref()
            {
                c.set();
            }
            if reply.get("connect").is_some() {
                return None;
            }
            let headers = reply["headers"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                .collect();
            Some((
                u16::try_from(reply["status"].as_u64().unwrap()).unwrap(),
                headers,
                hex::decode(reply["body"].as_str().unwrap()).unwrap(),
            ))
        })
        .await;
        let ctx = common::ctx_for(&resolver);
        *cancel.lock().unwrap() = Some(ctx.cancelled.clone());
        if case["cancelled"] == json!(true) {
            ctx.cancelled.set();
        }
        let label = format!("{} replies={}", case["input"], case["replies"]);
        let input = DnsInput::validate(&case["input"]).unwrap();
        let outcome = adapter().run(&ctx, input).await;
        let asked: Vec<String> = resolver.seen.lock().unwrap().iter().map(common::Seen::rrtype).collect();
        assert_eq!(json!(asked), case["asked"], "{label}");
        let connect_failed = case["served"].as_array().unwrap().iter().any(|s| s.get("connect").is_some());
        match outcome {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(e) => {
                let expected = &case["error"];
                assert_eq!(json!(e.class.as_str()), expected["class"], "{label}");
                // A dropped connection is httpx's ConnectError in the reference; reqwest names it
                // differently (the crate's README).
                if !connect_failed {
                    assert_eq!(json!(e.message), expected["message"], "{label}");
                }
                assert_eq!(json!(e.retry_after.map(|d| d.as_secs_f64())), expected["retry_after"], "{label}");
            }
        }
        assert_eq!(json!(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(p, m)| json!([p, m])).collect();
        assert_eq!(json!(progress), case["progress"], "{label}");
        let log: Vec<Value> = ctx
            .log_lines()
            .iter()
            .map(|(level, event, fields)| {
                let fields: Map<String, Value> = fields.iter().cloned().collect();
                json!([level.as_str(), event, fields])
            })
            .collect();
        assert_eq!(json!(log), case["log"], "{label}");
        let captures: Vec<Value> = ctx
            .captures()
            .iter()
            .map(|c| {
                let CaptureData::Bytes(data) = &c.data else { panic!("captured a path") };
                let mut bundle: Value = serde_json::from_slice(data).unwrap();
                for e in bundle["exchanges"].as_array_mut().unwrap() {
                    e["asked_at"] = json!("*");
                }
                json!({
                    "mime": c.options.mime,
                    "source_url": c.options.source_url,
                    "bundle": common::replace_in(&bundle, &resolver.url, RESOLVER),
                })
            })
            .collect();
        assert_eq!(
            json!(common::replace_in(&json!(captures), &resolver.url, RESOLVER)),
            case["captures"],
            "{label}"
        );
        let entities: Vec<Value> = ctx
            .entities()
            .values()
            .map(|e| json!({"id": e.id, "schema": e.schema, "props": e.props}))
            .collect();
        let mut expected: Vec<Value> = case["entities"].as_array().unwrap().clone();
        expected.sort_by_key(|e| e["id"].as_str().unwrap().to_owned());
        assert_eq!(json!(entities), json!(expected), "{label}");
        let emits: Vec<Value> = ctx
            .emits()
            .iter()
            .map(|e| json!({"schema": e.schema, "id": e.id, "props": rust_props(&e.props)}))
            .collect();
        let expected: Vec<Value> = case["emits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| json!({"schema": e["schema"], "id": e["id"], "props": py_props(&e["props"])}))
            .collect();
        assert_eq!(json!(emits), json!(expected), "{label}");
    }
}
