//! How the application routes, against the Python application's own answers (docs/08 §8 rule 2):
//! `fixtures/routing.json`, written by `scripts/rust_parity/api_fixtures.py`, holds 1,644 requests
//! without a session to every mounted route with each method, odd spellings of its path (empty,
//! escaped-slash, dot, escaped-letter, bad-UTF-8 and NUL parameters, doubled and trailing slashes),
//! the catch-all, FastAPI's own pages and paths outside `/api`. Every route answers them before it
//! reads the database (401 when it takes the request), so the routing alone decides each answer.
#![allow(clippy::unwrap_used)]

mod common;

use serde_json::Value;

#[tokio::test]
async fn routes_odd_paths_methods_and_escapes_as_starlette() {
    let fixture: Vec<Value> = serde_json::from_str(include_str!("fixtures/routing.json")).unwrap();
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    let mut failures = Vec::new();
    for exchange in &fixture {
        let method = exchange["request"]["method"].as_str().unwrap();
        let path = exchange["request"]["path"].as_str().unwrap();
        let mut seen = common::send(&app, method, path, &common::request_headers(exchange)).await;
        let mut want = common::expected(exchange);
        if path.starts_with("/api/openapi.json") && want.status == 200 {
            // The document itself is held to the frozen one in tests/openapi.rs (it differs by the
            // routes no crate serves yet).
            seen.body = serde_json::Value::Null;
            want.body = serde_json::Value::Null;
        }
        if seen != want {
            let short = |s: String| s.chars().take(600).collect::<String>();
            failures.push(format!(
                "{method} {path}\n  python: {}\n  rust:   {}",
                short(format!("{want:?}")),
                short(format!("{seen:?}"))
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), fixture.len(), failures.join("\n"));
}
