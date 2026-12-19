//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/web_search_fixtures.py` from the Python adapter's own functions.
//! `WEB_SEARCH_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::AdapterInput;
use heimdall_adapter_web_search::{
    SEL, WebSearchInput, internal, page_text, parse_results, search_url, target_url,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("WEB_SEARCH_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn page(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn cases(name: &str, at_least: usize) -> Vec<Value> {
    let cases = fixture(name).as_array().unwrap().clone();
    assert!(cases.len() >= at_least, "{name}: {} cases", cases.len());
    cases
}

#[test]
fn geo023_the_input_schema_is_pydantics() {
    assert_eq!(WebSearchInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn geo023_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 60);
    for case in cases {
        let raw = &case["input"];
        match WebSearchInput::validate(raw) {
            Ok(input) => assert_eq!(Some(input.dump().unwrap()), case.get("ok").cloned(), "{raw}"),
            Err(errors) => {
                let found: Vec<Value> = errors.iter().map(|e| json!([e.loc, e.msg])).collect();
                assert_eq!(Some(Value::from(found)), case.get("errors").cloned(), "{raw}");
            }
        }
    }
}

#[test]
fn geo023_results_pages_parse_into_the_hits_python_finds() {
    let mut hits = 0;
    for case in cases("parse.json", 100) {
        let html = match &case["html"] {
            Value::String(html) => html.clone(),
            _ => page(case["file"].as_str().unwrap()),
        };
        let found = parse_results(
            &html,
            &SEL,
            case["query"].as_str().unwrap(),
            case["base_url"].as_str().unwrap(),
            case["evidence_sha256"].as_str(),
            usize::try_from(case["max_results"].as_u64().unwrap()).unwrap(),
        );
        let what = case["file"].as_str().map_or_else(|| html.chars().take(400).collect(), str::to_owned);
        match (found, case.get("hits")) {
            (Ok(found), Some(expected)) => {
                hits += found.len();
                assert_eq!(&serde_json::to_value(&found).unwrap(), expected, "{what}");
            }
            (Err(_), None) => assert_eq!(case["error"]["type"], "ValueError", "{what}"),
            (found, _) => panic!("{what}: Rust {found:?}, Python {}", case["error"]),
        }
    }
    assert!(hits > 50, "{hits} hits");
}

#[test]
fn geo023_result_links_lead_where_python_says() {
    for case in cases("target_url.json", 200) {
        let href = case["href"].as_str();
        match (target_url(href), case.get("out")) {
            (Ok(found), Some(expected)) => assert_eq!(json!(found), *expected, "{href:?}"),
            (Err(_), None) => assert_eq!(case["error"]["type"], "ValueError", "{href:?}"),
            (found, _) => panic!("{href:?}: Rust {found:?}, Python {case}"),
        }
    }
}

#[test]
fn geo023_search_urls_are_built_as_python_builds_them() {
    for case in cases("search_url.json", 50) {
        let found = search_url(
            case["base"].as_str().unwrap(),
            case["query"].as_str().unwrap(),
            case["region"].as_str(),
        );
        assert_eq!(json!(found), case["out"], "{case}");
    }
}

#[test]
fn geo023_read_pages_keep_the_text_python_keeps() {
    for case in cases("page_text.json", 120) {
        let (text, cut) = page_text(
            case["title"].as_str(),
            case["body"].as_str().unwrap(),
            case["max_chars"].as_i64().unwrap(),
        );
        assert_eq!(json!([text, cut]), json!([case["text"], case["cut"]]), "{case}");
    }
}

#[test]
fn geo023_internal_addresses_are_refused_as_python_refuses_them() {
    for case in cases("internal.json", 150) {
        let url = case["url"].as_str().unwrap();
        let found = internal(url, case["web_only"].as_bool().unwrap());
        assert_eq!(json!(found), case["out"], "{case}");
    }
}
