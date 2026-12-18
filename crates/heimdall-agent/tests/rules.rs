//! The database-free rules against the Python code's answers (`fixtures/rules.json`, written by
//! `scripts/rust_parity/agent_fixtures.py` from `geoint/agent.py`).
#![allow(clippy::unwrap_used)]

use heimdall_agent::rules;
use heimdall_geoint_types::ToolRequest;
use serde_json::{Map, Value};

const RULES: &str = include_str!("fixtures/rules.json");

/// The committed fixture, or a bigger one `--rules-fuzz` wrote (`AGENT_RULES_FIXTURE`).
fn doc() -> Value {
    match std::env::var("AGENT_RULES_FIXTURE") {
        Ok(path) => serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap(),
        Err(_) => serde_json::from_str(RULES).unwrap(),
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
}

#[test]
fn limits_are_the_references() {
    let d = doc();
    let limits = &d["limits"];
    assert_eq!(limits["results_max"], rules::RESULTS_MAX);
    assert_eq!(limits["result_chars"], rules::RESULT_CHARS);
    assert_eq!(limits["evidence_max"], rules::EVIDENCE_MAX);
    assert_eq!(limits["detail_chars"], rules::DETAIL_CHARS);
}

#[test]
fn tools_and_auto_tools_match_as_in_python() {
    for case in doc()["matches"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let patterns = strings(&case["patterns"]);
        assert_eq!(rules::matches(name, &patterns), case["matches"], "{case}");
        assert_eq!(rules::is_tool(name), case["is_tool"], "{case}");
        assert_eq!(rules::is_auto(name, &patterns), case["is_auto"], "{case}");
    }
}

#[test]
fn repeated_requests_are_dropped_as_in_python() {
    for case in doc()["unique_requests"].as_array().unwrap() {
        let requests: Vec<ToolRequest> = case["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| serde_json::from_value(r.clone()).unwrap())
            .collect();
        let unique: Vec<Value> =
            rules::unique_requests(&requests).iter().map(|r| serde_json::to_value(r).unwrap()).collect();
        assert_eq!(Value::Array(unique), case["unique"], "{case}");
    }
}

#[test]
fn details_are_cut_as_in_python() {
    for case in doc()["cut"].as_array().unwrap() {
        let limit = usize::try_from(case["limit"].as_u64().unwrap()).unwrap();
        assert_eq!(rules::cut(case["text"].as_str(), limit), case["cut"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn results_are_cut_as_in_python() {
    let d = doc();
    let cases = d["cut_result"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let got: Map<String, Value> =
            rules::cut_result(case["kind"].as_str().unwrap(), case["jsonb"].as_str().unwrap()).unwrap();
        assert_eq!(Value::Object(got), case["cut"], "{}", case["jsonb"]);
    }
}
