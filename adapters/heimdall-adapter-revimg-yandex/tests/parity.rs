//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/revimg_yandex_fixtures.py` from the Python adapter's own functions.
//! `REVIMG_YANDEX_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_revimg_yandex::{SEL, parse_sites, sites_url};
use heimdall_adapter_sdk::AdapterInput;
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("REVIMG_YANDEX_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn page(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn mv003_the_input_schema_is_pydantics() {
    assert_eq!(RevImgInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn mv003_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 40);
    for case in cases {
        let raw = &case["input"];
        match RevImgInput::validate(raw) {
            Ok(input) => assert_eq!(Some(input.dump().unwrap()), case.get("ok").cloned(), "{raw}"),
            Err(errors) => {
                let found: Vec<Value> = errors.iter().map(|e| json!([e.loc, e.msg])).collect();
                assert_eq!(Some(Value::from(found)), case.get("errors").cloned(), "{raw}");
            }
        }
    }
}

#[test]
fn mv003_pages_parse_into_the_hits_python_finds() {
    let fixture = fixture("parse.json");
    let cases = fixture.as_array().unwrap();
    assert!(cases.len() >= 80);
    let mut hits = 0;
    for case in cases {
        let html = match &case["html"] {
            Value::String(html) => html.clone(),
            _ => page(case["file"].as_str().unwrap()),
        };
        let found = parse_sites(
            &html,
            &SEL,
            case["frame_sha256"].as_str().unwrap(),
            case["base_url"].as_str().unwrap(),
            case["evidence_sha256"].as_str(),
            usize::try_from(case["max_results"].as_u64().unwrap()).unwrap(),
        );
        let what = case["file"].as_str().map_or_else(|| html.chars().take(300).collect(), str::to_owned);
        match (found, case.get("hits")) {
            (Ok(found), Some(expected)) => {
                hits += found.len();
                assert_eq!(&serde_json::to_value(&found).unwrap(), expected, "{what}");
            }
            // Python's uncaught `ValueError` (brackets `urlsplit` refuses) is a `ParseError` here (README).
            (Err(e), None) if case["error"]["type"] == "ValueError" => {
                assert_eq!(e.class.as_str(), "ParseError", "{what}");
                assert_eq!(json!(e.message), case["error"]["message"], "{what}");
            }
            (found, _) => panic!("{what}: Rust {found:?}, Python {}", case["error"]),
        }
    }
    assert!(hits > 200, "{hits} hits");
}

#[test]
fn mv003_the_sites_page_url_is_built_as_python_builds_it() {
    let fixture = fixture("sites_url.json");
    let cases = fixture.as_array().unwrap();
    assert!(cases.len() > 100);
    for case in cases {
        let url = case["url"].as_str().unwrap();
        match (sites_url(url), case.get("out")) {
            (Ok(found), Some(expected)) => assert_eq!(json!(found), *expected, "{url}"),
            (Err(_), None) => assert_eq!(case["error"]["type"], "ValueError", "{url}"),
            (found, _) => panic!("{url}: Rust {found:?}, Python {case}"),
        }
    }
}
