//! Parity of `pyjson` with CPython's `json` module: the fixture is written by
//! `scripts/rust_parity/sdk_pyjson_fixtures.py` (see its docstring). `SDK_PYJSON_PARITY_DIR` points
//! the test at another directory, e.g. the generator's `--fuzz` output during a review.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use heimdall_adapter_sdk::pyjson::{self, DumpOptions, PyJson, PyStr};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture() -> Value {
    let dir = std::env::var_os("SDK_PYJSON_PARITY_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), PathBuf::from);
    serde_json::from_str(&std::fs::read_to_string(dir.join("pyjson.json")).unwrap()).unwrap()
}

fn tag_str(s: &PyStr) -> Value {
    if s.has_lone_surrogate() { json!(["points", s.code_points()]) } else { json!(["str", s.as_str()]) }
}

/// The generator's tagged form of a value.
fn tag(v: &PyJson) -> Value {
    match v {
        PyJson::Null => json!(["None"]),
        PyJson::Bool(b) => json!(["bool", b]),
        PyJson::Int(digits) => json!(["int", digits]),
        PyJson::Float(f) => json!(["float", pyjson::float_repr(*f)]),
        PyJson::Str(s) => tag_str(s),
        PyJson::List(items) => json!(["list", items.iter().map(tag).collect::<Vec<_>>()]),
        PyJson::Dict(pairs) => {
            json!(["dict", pairs.iter().map(|(k, v)| json!([tag_str(k), tag(v)])).collect::<Vec<_>>()])
        }
    }
}

fn untag_str(t: &Value) -> PyStr {
    match t[0].as_str().unwrap() {
        "str" => PyStr::new(t[1].as_str().unwrap()),
        _ => {
            let points: Vec<u32> = t[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| u32::try_from(p.as_u64().unwrap()).unwrap())
                .collect();
            PyStr::from_points(&points)
        }
    }
}

/// A value from its tagged form.
fn untag(t: &Value) -> PyJson {
    match t[0].as_str().unwrap() {
        "None" => PyJson::Null,
        "bool" => PyJson::Bool(t[1].as_bool().unwrap()),
        "int" => PyJson::Int(t[1].as_str().unwrap().to_owned()),
        "float" => PyJson::Float(match t[1].as_str().unwrap() {
            "nan" => f64::NAN,
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            text => text.parse().unwrap(),
        }),
        "str" | "points" => PyJson::Str(untag_str(t)),
        "list" => PyJson::List(t[1].as_array().unwrap().iter().map(untag).collect()),
        "dict" => {
            PyJson::Dict(t[1].as_array().unwrap().iter().map(|p| (untag_str(&p[0]), untag(&p[1]))).collect())
        }
        other => panic!("tag {other}"),
    }
}

fn outcome(result: Result<PyJson, pyjson::LoadError>) -> Value {
    match result {
        Ok(v) => json!({"ok": tag(&v)}),
        Err(e) => json!({"error": [e.exception(), e.to_string()]}),
    }
}

fn expected(case: &Value) -> Value {
    match case.get("ok") {
        Some(ok) => json!({"ok": ok}),
        None => json!({"error": case["error"]}),
    }
}

#[test]
fn loads_reads_bytes_as_cpython() {
    for case in fixture()["loads"].as_array().unwrap() {
        let raw = hex::decode(case["hex"].as_str().unwrap()).unwrap();
        assert_eq!(outcome(pyjson::loads(&raw)), expected(case), "{}", case["hex"]);
    }
}

#[test]
fn loads_str_reads_text_as_cpython() {
    for case in fixture()["loads_str"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(outcome(pyjson::loads_str(text)), expected(case), "{text:?}");
    }
}

#[test]
fn dumps_writes_what_cpython_writes() {
    let options = [
        DumpOptions::default(),
        DumpOptions { indent: Some(2), ensure_ascii: false, ..DumpOptions::default() },
        DumpOptions {
            sort_keys: true,
            separators: Some((",", ":")),
            ensure_ascii: false,
            ..DumpOptions::default()
        },
        DumpOptions { indent: Some(1), sort_keys: true, ..DumpOptions::default() },
        DumpOptions { separators: Some((", ", ": ")), ..DumpOptions::default() },
        DumpOptions { indent: Some(0), ..DumpOptions::default() },
    ];
    for case in fixture()["dumps"].as_array().unwrap() {
        let value = untag(&case["value"]);
        let texts: Vec<String> = options.iter().map(|o| pyjson::dumps(&value, o)).collect();
        assert_eq!(json!(texts), case["texts"], "{}", case["value"]);
    }
}

#[test]
fn str_repr_bool_and_list_are_pythons() {
    for case in fixture()["ops"].as_array().unwrap() {
        let value = untag(&case["value"]);
        assert_eq!(value.truthy(), case["truthy"].as_bool().unwrap(), "{}", case["value"]);
        assert_eq!(value.type_name(), case["type"].as_str().unwrap());
        if let Some(text) = case.get("str") {
            assert_eq!(value.py_str(), text.as_str().unwrap());
            assert_eq!(value.py_repr(), case["repr"].as_str().unwrap());
        }
        match value.iterate() {
            Ok(items) => assert_eq!(json!(items.iter().map(tag).collect::<Vec<_>>()), case["iterate"]),
            Err(e) => assert_eq!(e, case["iterate_error"].as_str().unwrap()),
        }
        assert_eq!(value.has_lone_surrogate(), case["value"].to_string().contains("\"points\""));
    }
}
