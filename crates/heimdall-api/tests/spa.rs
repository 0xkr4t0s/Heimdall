//! The SPA mount against the Python application's own answers (`fixtures/spa.json`, written by
//! `scripts/rust_parity/api_fixtures.py` over a made-up build directory): the same files, links and
//! modification times are laid out here, and every answer (status, headers with `etag` and
//! `last-modified`, body) must be Python's. Covers client routes, traversal by `..`, escaped
//! slashes, absolute paths and links out of the build, type guessing, ranges and other methods.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs::{self, File};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::Value;

#[tokio::test]
async fn serves_the_build_as_starlette_did() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/spa.json")).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mtime_ns = fixture["mtime_ns"].as_u64().unwrap();
    let mtime = UNIX_EPOCH + Duration::from_nanos(mtime_ns);
    for file in fixture["files"].as_array().unwrap() {
        let path = tmp.path().join(file["path"].as_str().unwrap());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, hex::decode(file["hex"].as_str().unwrap()).unwrap()).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    }
    for link in fixture["links"].as_array().unwrap() {
        std::os::unix::fs::symlink(link[1].as_str().unwrap(), tmp.path().join(link[0].as_str().unwrap()))
            .unwrap();
    }
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), Some(&tmp.path().join("web"))));
    let mut failures = Vec::new();
    let exchanges = fixture["exchanges"].as_array().unwrap();
    for exchange in exchanges {
        let method = exchange["request"]["method"].as_str().unwrap();
        let path = exchange["request"]["path"].as_str().unwrap();
        let mut seen = common::send(&app, method, path, &common::request_headers(exchange)).await;
        let mut want = common::expected(exchange);
        if path.starts_with("/api/openapi.json") {
            // Held to the frozen document in tests/openapi.rs.
            seen.body = Value::Null;
            want.body = Value::Null;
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
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        exchanges.len(),
        failures.join("\n")
    );
}

#[test]
fn no_spa_without_an_index() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(heimdall_api::Spa::mount(tmp.path()).is_none());
    fs::write(tmp.path().join("index.html"), "x").unwrap();
    assert!(heimdall_api::Spa::mount(tmp.path()).is_some());
}
