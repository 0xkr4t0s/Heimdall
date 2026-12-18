//! The pure helpers against what the Python reference answered (`pure.json`, written by
//! `scripts/rust_parity/cases_fixtures.py` on hand-picked and seeded random inputs), and the OpenAPI
//! part against the frozen document.
#![allow(clippy::unwrap_used)]

use heimdall_cases::routes::{self, CursorOffset};
use heimdall_cases::{pystr, search, service};
use serde_json::Value;

/// `CASES_PURE_FIXTURE` points at another set (`cases_fixtures.py --fuzz N --out FILE`), which is
/// how a review checks the port beyond the committed cases.
fn fixture() -> Value {
    match std::env::var("CASES_PURE_FIXTURE") {
        Ok(path) => serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap(),
        Err(_) => serde_json::from_str(include_str!("fixtures/pure.json")).unwrap(),
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
}

fn check(section: &str, mut f: impl FnMut(&Value) -> Option<String>) {
    let fx = fixture();
    let cases = fx[section].as_array().unwrap();
    let failures: Vec<String> = cases.iter().filter_map(&mut f).collect();
    assert!(cases.len() > 10, "{section}");
    assert!(
        failures.is_empty(),
        "{section}: {} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn core001_tags_are_cleaned_as_python_cleans_them() {
    check("clean_tags", |c| {
        let got = service::clean_tags(&strings(&c["tags"]));
        (got != strings(&c["out"])).then(|| format!("{:?}: {got:?} / {}", c["tags"], c["out"]))
    });
}

#[test]
fn core001_titles_are_stripped_as_python_strips_them() {
    check("strip", |c| {
        let got = pystr::strip(c["text"].as_str().unwrap());
        (got != c["out"].as_str().unwrap()).then(|| format!("{:?}: {got:?} / {}", c["text"], c["out"]))
    });
}

#[test]
fn core007_note_titles_as_python() {
    check("note_title", |c| {
        let got = search::note_title(c["body"].as_str().unwrap());
        (got != c["out"].as_str().unwrap()).then(|| format!("{:?}: {got:?} / {}", c["body"], c["out"]))
    });
}

#[test]
fn core007_snippet_segments_as_python() {
    check("segments", |c| {
        let got: Vec<Value> = search::segments(c["headline"].as_str().unwrap())
            .into_iter()
            .map(|s| serde_json::json!([s.text, s.matched]))
            .collect();
        (Value::Array(got.clone()) != c["out"])
            .then(|| format!("{:?}: {got:?} / {}", c["headline"], c["out"]))
    });
}

#[test]
fn core007_search_cursors_are_written_as_python_writes_them() {
    check("encode_cursor", |c| {
        let got = routes::encode_cursor(c["offset"].as_i64().unwrap(), c["q"].as_str().unwrap());
        (got != c["out"].as_str().unwrap()).then(|| format!("{c}: {got}"))
    });
}

#[test]
fn core007_search_cursors_are_read_as_python_reads_them() {
    check("decode_cursor", |c| {
        let got = routes::decode_cursor(c["cursor"].as_str().unwrap(), c["q"].as_str().unwrap());
        let want = c["offset"].as_i64().map(CursorOffset::At);
        (got != want).then(|| format!("{c}: {got:?}"))
    });
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: Value = serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = routes::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 5);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
}
