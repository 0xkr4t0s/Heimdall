//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ti_rdap_fixtures.py` from `ti_rdap` and the `json` module it reads answers
//! with. `TI_RDAP_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use heimdall_adapter_sdk::AdapterInput;
use heimdall_adapter_sdk::pyjson::{self, LoadError, PyJson as Py};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_ti_rdap::testing::{Answer, ScriptedTransport};
use heimdall_adapter_ti_rdap::{
    Failure, ParseFailure, RdapInput, adapter, base_urls, bootstrap_services, parse_domain,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("TI_RDAP_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn not_found() -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/not_found.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A value as the generator tags it.
fn tag(value: &Py) -> Value {
    match value {
        Py::Null => json!(["None"]),
        Py::Bool(b) => json!(["bool", b]),
        Py::Int(digits) => json!(["int", digits]),
        Py::Float(f) => json!(["float", pyjson::float_repr(*f)]),
        Py::Str(s) => json!(["str", s]),
        Py::List(items) => json!(["list", items.iter().map(tag).collect::<Vec<_>>()]),
        Py::Dict(pairs) => json!(["dict", pairs.iter().map(|(k, v)| json!([k, tag(v)])).collect::<Vec<_>>()]),
    }
}

#[test]
fn ti001_the_input_schema_and_verdicts_are_pydantics() {
    let fixture = fixture("parity_inputs.json");
    assert_eq!(RdapInput::json_schema(), fixture["schema"]);
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 100);
    for case in cases {
        let raw = &case["raw"];
        match RdapInput::validate(raw) {
            Ok(input) => {
                assert_eq!(case["errors"], json!([]), "{raw}: accepted, pydantic refused");
                assert_eq!(input.dump().unwrap(), case["ok"], "{raw}");
            }
            Err(errors) => assert_eq!(serde_json::to_value(&errors).unwrap(), case["errors"], "{raw}"),
        }
    }
}

#[test]
fn ti001_answers_read_as_json_loads_reads_them() {
    let cases = fixture("parity_json.json");
    let cases = cases.as_array().unwrap();
    assert!(cases.len() >= 300);
    for case in cases {
        let raw = hex::decode(case["hex"].as_str().unwrap()).unwrap();
        let found = match pyjson::loads(&raw) {
            Ok(value) => json!({"ok": tag(&value)}),
            Err(LoadError::Json(m)) => json!({"error": ["json", m]}),
            Err(LoadError::Decode(m)) => json!({"error": ["decode", m]}),
            Err(LoadError::Recursion(_)) => json!({"error": ["recursion", ""]}),
            Err(e @ LoadError::IntTooLong(_)) => json!({"error": ["value", e.to_string()]}),
        };
        let mut expected = case.clone();
        expected.as_object_mut().unwrap().remove("hex");
        assert_eq!(found, expected, "{:?}", String::from_utf8_lossy(&raw));
    }
}

#[test]
fn ti001_bootstrap_files_read_as_python_reads_them() {
    let cases = fixture("parity_bootstrap.json");
    for case in cases.as_array().unwrap() {
        let doc = case["doc"].as_str().unwrap();
        let data = pyjson::loads(doc.as_bytes()).unwrap();
        match bootstrap_services(&data) {
            Ok(services) => {
                let found: BTreeMap<_, _> = services.iter().collect();
                assert_eq!(serde_json::to_value(found).unwrap(), case["services"], "{doc}");
                for (query, bases) in case["bases"].as_object().unwrap() {
                    assert_eq!(json!(base_urls(&services, query)), *bases, "{doc} {query}");
                }
            }
            Err(message) => assert_eq!(json!(message), case["error"], "{doc}"),
        }
    }
}

#[test]
fn ti001_domain_records_parse_as_pythons() {
    let cases = fixture("parity_parse.json");
    let cases = cases.as_array().unwrap();
    assert!(cases.len() >= 300);
    for case in cases {
        let doc = case["doc"].as_str().unwrap();
        let url = case["source_url"].as_str().unwrap();
        let data = pyjson::loads(doc.as_bytes()).unwrap();
        match parse_domain(&data, url) {
            Ok(record) => assert_eq!(serde_json::to_value(&record).unwrap(), case["ok"], "{doc}"),
            Err(ParseFailure::Parse(m)) => assert_eq!(json!(m), case["error"], "{doc}"),
            Err(ParseFailure::Crash(m)) => assert_eq!(json!(m), case["crash"], "{doc}"),
        }
    }
}

/// Entities without a strong key get a random id (`hd-u-<ulid>`), and so does anything whose id
/// is derived from one (the link to such a holder). Those ids become their order of appearance;
/// every other id is compared as it is. The generator masks Python's the same way.
fn mask_ids(emits: &Value) -> Value {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut emits = emits.clone();
    for emit in emits.as_array_mut().unwrap() {
        let props = emit["props"].as_object_mut().unwrap();
        let mut derived = false;
        for values in props.values_mut() {
            for v in values.as_array_mut().unwrap() {
                let text = v.as_str().unwrap().to_owned();
                if text.starts_with("hd-u-") || names.contains_key(&text) {
                    let n = names.len();
                    *v = json!(names.entry(text).or_insert_with(|| format!("random#{n}")).clone());
                    derived = true;
                }
            }
        }
        let id = emit["id"].as_str().unwrap().to_owned();
        if derived || id.starts_with("hd-u-") {
            let n = names.len();
            emit["id"] = json!(names.entry(id).or_insert_with(|| format!("random#{n}")).clone());
        }
    }
    emits
}

fn routes(spec: &Value, bodies: &Value) -> HashMap<String, Answer> {
    spec.as_object()
        .unwrap()
        .iter()
        .map(|(url, a)| {
            let answer = match a["fail"].as_str() {
                Some("timeout") => Answer::Fail(Failure::Timeout),
                Some(_) => Answer::Fail(Failure::Http("ConnectError")),
                None => {
                    let header = |name: &str| {
                        a["headers"]
                            .as_object()
                            .unwrap()
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(name))
                            .map(|(_, v)| v.as_str().unwrap().to_owned())
                    };
                    Answer::Reply {
                        status: u16::try_from(a["status"].as_u64().unwrap()).unwrap(),
                        location: header("location"),
                        retry_after: header("retry-after"),
                        body: hex::decode(bodies[a["body"].as_str().unwrap()].as_str().unwrap()).unwrap(),
                    }
                }
            };
            (url.clone(), answer)
        })
        .collect()
}

#[tokio::test]
async fn ti001_runs_equal_pythons() {
    let fixture = fixture("parity_runs.json");
    let bodies = &fixture["bodies"];
    let scenarios = fixture["scenarios"].as_array().unwrap();
    assert!(scenarios.len() >= 100);
    for scenario in scenarios {
        let rdap = adapter();
        for (run, expected) in
            scenario["runs"].as_array().unwrap().iter().zip(scenario["records"].as_array().unwrap())
        {
            let label = format!("{run} routes={}", scenario["routes"]);
            let mut config = FakeContext::new(&adapter()).config;
            for (k, v) in run["config"].as_object().unwrap() {
                config.insert(k.clone(), v.clone());
            }
            let ctx = FakeContext::new(&adapter()).with_config(config);
            if run["cancelled"] == json!(true) {
                ctx.cancelled.set();
            }
            let transport = ScriptedTransport::new(
                routes(&scenario["routes"], bodies),
                Answer::with_body(404, not_found()),
            );
            let input = RdapInput::new(run["domain"].as_str().unwrap()).unwrap();
            match rdap.run_with(&ctx, &transport, input).await {
                Ok(summary) => assert_eq!(
                    json!({"message": summary.message, "results": summary.results, "evidence": summary.evidence}),
                    expected["summary"],
                    "{label}: {expected}"
                ),
                Err(error) if expected["crash"].is_string() => {
                    // What Python lets escape is an internal error there; here it is a ParseError
                    // with the same text (an entity the graph refuses: the context's text, without
                    // Python's exception name).
                    let crash = expected["crash"].as_str().unwrap();
                    assert_eq!(error.class.as_str(), "ParseError", "{label}");
                    assert!(
                        crash == error.message || crash.ends_with(&format!(": {}", error.message)),
                        "{label}: {crash} / {}",
                        error.message
                    );
                }
                Err(error) => assert_eq!(
                    json!({
                        "class": error.class.as_str(),
                        "message": error.message,
                        "retry_after": error.retry_after.map(|d: Duration| d.as_secs_f64()),
                    }),
                    expected["error"],
                    "{label}"
                ),
            }
            assert_eq!(json!(transport.seen()), expected["seen"], "{label}");
            assert_eq!(Value::Array(ctx.results()), expected["results"], "{label}");
            let captures: Vec<Value> = ctx
                .captures()
                .iter()
                .map(|c| json!({"source_url": c.options.source_url, "mime": c.options.mime, "sha256": c.sha256}))
                .collect();
            assert_eq!(Value::Array(captures), expected["captures"], "{label}");
            let emits: Vec<Value> = ctx
                .emits()
                .iter()
                .map(|e| {
                    let props: serde_json::Map<String, Value> =
                        e.props.iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
                    json!({
                        "id": e.id,
                        "schema": e.schema,
                        "props": props,
                        "evidence": e.options.evidence.as_ref().map(|r| r.sha256.as_str().to_owned()),
                    })
                })
                .collect();
            assert_eq!(mask_ids(&Value::Array(emits)), expected["emits"], "{label}");
            let log: Vec<Value> = ctx
                .log_lines()
                .iter()
                .map(|(level, event, fields)| {
                    let fields: serde_json::Map<String, Value> = fields.iter().cloned().collect();
                    json!([level.as_str(), event, fields])
                })
                .collect();
            assert_eq!(Value::Array(log), expected["log"], "{label}");
        }
    }
}
