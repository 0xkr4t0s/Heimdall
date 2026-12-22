//! Parity with the Python reference (ADR-0043): the fixtures in `tests/fixtures/` were written by
//! `scripts/rust_parity/http_fixtures.py` from the Python backend's own code and the libraries under
//! it (FastAPI, Starlette, pydantic, the standard library), and this crate must agree with them.

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use heimdall_core::canonical::py_float_repr;
use heimdall_http::openapi::{self, field_title, summary};
use heimdall_http::params::{
    FloatRule, IntRule, PyInt, QueryParams, StrRule, literal_message, parse_bool, parse_float, parse_int,
};
use heimdall_http::problem::{FieldError, LocPart, Problem};
use heimdall_http::pyjson::{self, Separators};
use heimdall_http::{cookies, decode_cursor, encode_cursor, sse};
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn rows(name: &str) -> Vec<Value> {
    fixture(name).as_array().unwrap().clone()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// A fixture string as the bytes the Python side read: each character is one Latin-1 byte.
fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect()
}

fn loc_from_json(loc: &Value) -> Vec<LocPart> {
    loc.as_array()
        .unwrap()
        .iter()
        .map(|p| match p {
            Value::String(k) => LocPart::Key(k.clone()),
            Value::Number(n) => LocPart::Index(n.as_u64().unwrap()),
            other => panic!("bad loc part {other}"),
        })
        .collect()
}

#[test]
fn problem_bodies_match_problem_response() {
    let cases = rows("problems.json");
    assert_eq!(cases.len(), 52);
    for case in cases {
        let status = u16::try_from(case["status"].as_u64().unwrap()).unwrap();
        let errors = match &case["errors"] {
            Value::Null => Vec::new(),
            Value::Array(list) => list
                .iter()
                .map(|e| FieldError { loc: loc_from_json(&e["loc"]), msg: s(&e["msg"]).to_owned() })
                .collect(),
            other => panic!("bad errors {other}"),
        };
        let problem = Problem::new(status, s(&case["detail"])).with_errors(errors);
        assert_eq!(problem.body(), s(&case["body"]), "status {status}");
        assert_eq!(heimdall_http::problem::PROBLEM_JSON, s(&case["content_type"]));
    }
}

#[test]
fn query_strings_parse_as_starlette_parses_them() {
    for case in rows("query_strings.json") {
        let query = QueryParams::parse(&latin1(s(&case["query"])));
        let expected: Vec<(String, String)> = case["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (s(&p[0]).to_owned(), s(&p[1]).to_owned()))
            .collect();
        assert_eq!(query.pairs(), expected.as_slice(), "query {:?}", case["query"]);
    }
}

#[test]
fn cookies_parse_as_starlette_parses_them() {
    for case in rows("cookies.json") {
        let parsed = cookies::parse(s(&case["header"]));
        let expected: std::collections::HashMap<String, String> =
            serde_json::from_value(case["cookies"].clone()).unwrap();
        assert_eq!(parsed, expected, "cookie header {:?}", case["header"]);
    }
}

#[test]
fn scalars_parse_as_pydantic_parses_them() {
    let cases = rows("scalars.json");
    assert!(cases.len() > 200);
    for case in cases {
        let input = s(&case["input"]);
        let ok = case["ok"].as_bool().unwrap();
        let what = format!("{} {input:?}", s(&case["kind"]));
        match s(&case["kind"]) {
            "int" => match parse_int(input) {
                None => assert!(!ok, "{what}: refused here, read by Python"),
                Some(value) => {
                    assert!(ok, "{what}: read here, refused by Python");
                    let python = s(&case["value"]);
                    let expected = match python.parse::<i64>() {
                        Ok(v) => PyInt::Fits(v),
                        Err(_) if python.starts_with('-') => PyInt::TooSmall,
                        Err(_) => PyInt::TooLarge,
                    };
                    assert_eq!(value, expected, "{what}");
                }
            },
            "float" => match parse_float(input) {
                None => assert!(!ok, "{what}: refused here, read by Python"),
                Some(value) => {
                    assert!(ok, "{what}: read here, refused by Python");
                    let python = match s(&case["value"]) {
                        "inf" => "Infinity".to_owned(),
                        "-inf" => "-Infinity".to_owned(),
                        "nan" => "NaN".to_owned(),
                        other => other.to_owned(),
                    };
                    assert_eq!(py_float_repr(value), python, "{what}");
                }
            },
            "bool" => match parse_bool(input) {
                None => assert!(!ok, "{what}: refused here, read by Python"),
                Some(value) => assert_eq!(Some(value), case["value"].as_bool(), "{what}"),
            },
            other => panic!("unknown kind {other}"),
        }
        if !ok {
            let msg = s(&case["msg"]);
            let ours = match s(&case["kind"]) {
                "int" => IntRule::required().check(input).unwrap_err(),
                "float" => FloatRule::required().check(input).unwrap_err(),
                _ => heimdall_http::params::BOOL_PARSING.to_owned(),
            };
            assert_eq!(ours, msg, "{what}");
        }
    }
}

#[test]
fn bound_messages_match_pydantic() {
    for case in rows("bounds.json") {
        let input = s(&case["input"]);
        let b = &case["bounds"];
        let ours = match s(&case["type"]) {
            "int" => {
                let mut rule = IntRule::required();
                if let Some(v) = b["ge"].as_i64() {
                    rule = rule.ge(v);
                }
                if let Some(v) = b["gt"].as_i64() {
                    rule = rule.gt(v);
                }
                if let Some(v) = b["le"].as_i64() {
                    rule = rule.le(v);
                }
                if let Some(v) = b["lt"].as_i64() {
                    rule = rule.lt(v);
                }
                rule.check(input).unwrap_err()
            }
            "float" => {
                // A bound written as an integer in Python is an integer in the message.
                let num = |v: &Value| -> Option<heimdall_http::params::Num> {
                    v.as_i64().map(Into::into).or_else(|| v.as_f64().map(Into::into))
                };
                let mut rule = FloatRule::required();
                if let Some(v) = num(&b["ge"]) {
                    rule = rule.ge(v);
                }
                if let Some(v) = num(&b["gt"]) {
                    rule = rule.gt(v);
                }
                if let Some(v) = num(&b["le"]) {
                    rule = rule.le(v);
                }
                rule.check(input).unwrap_err()
            }
            "str" => {
                let mut rule = StrRule::required();
                if let Some(n) = b["min_length"].as_u64() {
                    rule = rule.min_length(usize::try_from(n).unwrap());
                }
                if let Some(n) = b["max_length"].as_u64() {
                    rule = rule.max_length(usize::try_from(n).unwrap());
                }
                rule.check(input).unwrap_err()
            }
            _ => {
                let choices: Vec<&str> = case["choices"].as_array().unwrap().iter().map(s).collect();
                literal_message(&choices)
            }
        };
        assert_eq!(ours, s(&case["msg"]), "{case}");
    }
}

#[test]
fn cursors_are_written_and_read_as_python_does() {
    let cursors = fixture("cursors.json");
    for case in cursors["encode"].as_array().unwrap() {
        assert_eq!(encode_cursor(&case["value"]), s(&case["cursor"]), "{}", case["value"]);
    }
    for case in cursors["decode"].as_array().unwrap() {
        let decoded = decode_cursor(s(&case["cursor"]));
        if case["ok"].as_bool().unwrap() {
            assert_eq!(decoded.as_ref(), Some(&case["value"]), "cursor {:?}", case["cursor"]);
        } else {
            assert_eq!(decoded, None, "cursor {:?} ({})", case["cursor"], case["error"]);
        }
    }
}

#[derive(Serialize)]
struct RunEvent<'a> {
    id: i64,
    r#type: &'a str,
    payload: &'a Value,
}

#[test]
fn sse_lines_match_the_job_events_route() {
    for case in rows("sse.json") {
        let data = &case["data"];
        let event = RunEvent {
            id: data["id"].as_i64().unwrap(),
            r#type: s(&data["type"]),
            payload: &data["payload"],
        };
        assert_eq!(sse::event(event.id, "run_event", &event), s(&case["wire"]));
    }
}

#[test]
fn json_dumps_default_separators() {
    let value = serde_json::json!([1, "é", 2.5, null, true]);
    assert_eq!(pyjson::dumps(&value, Separators::Default).unwrap(), r#"[1, "\u00e9", 2.5, null, true]"#);
    assert_eq!(pyjson::dumps(&value, Separators::Compact).unwrap(), r#"[1,"\u00e9",2.5,null,true]"#);
}

#[test]
fn openapi_names_follow_python_title_case() {
    let names = fixture("openapi_names.json");
    for case in names["summaries"].as_array().unwrap() {
        assert_eq!(summary(s(&case["operation_id"])), s(&case["summary"]));
    }
    for case in names["titles"].as_array().unwrap() {
        assert_eq!(field_title(s(&case["name"])), s(&case["title"]));
    }
}

/// The Python API's OpenAPI document with what FastAPI adds on its own taken out, then put back by
/// `finish_document`, must be the same document again.
#[test]
fn finish_document_restores_what_fastapi_adds_to_the_frozen_document() {
    let path = format!("{}/../heimdall-contract/recording/openapi.json", env!("CARGO_MANIFEST_DIR"));
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut stripped = frozen.clone();
    let standard_422 = openapi::validation_error_response();
    let mut operations = 0;
    let mut removed_422 = 0;
    for item in stripped["paths"].as_object_mut().unwrap().values_mut() {
        for op in item.as_object_mut().unwrap().values_mut() {
            let op = op.as_object_mut().unwrap();
            operations += 1;
            op.remove("summary");
            if let Some(params) = op.get_mut("parameters").and_then(Value::as_array_mut) {
                for param in params {
                    param["schema"].as_object_mut().unwrap().remove("title");
                }
            }
            let responses = op["responses"].as_object_mut().unwrap();
            if responses.get("422") == Some(&standard_422) {
                responses.remove("422");
                removed_422 += 1;
            }
        }
    }
    let schemas = stripped["components"]["schemas"].as_object_mut().unwrap();
    schemas.remove("ValidationError");
    schemas.remove("HTTPValidationError");
    assert!(operations == 91 && removed_422 > 50, "{operations} operations, {removed_422} with 422");

    openapi::finish_document(&mut stripped);
    assert_eq!(stripped, frozen);
}

#[test]
fn literal_messages() {
    assert_eq!(literal_message(&["a"]), "Input should be 'a'");
    assert_eq!(literal_message(&["a", "b", "c"]), "Input should be 'a', 'b' or 'c'");
}

#[test]
fn page_from_overfetch_keeps_limit_and_cursor_of_last_kept() {
    let page = heimdall_http::Page::from_overfetch(vec![5, 4, 3], 2, |last| last.to_string());
    assert_eq!(page.items, vec![5, 4]);
    assert_eq!(page.next_cursor.as_deref(), Some("4"));
    let last = heimdall_http::Page::from_overfetch(vec![5, 4], 2, |last| last.to_string());
    assert_eq!(last.next_cursor, None);
    assert_eq!(serde_json::to_string(&last).unwrap(), r#"{"items":[5,4],"next_cursor":null}"#);
}
