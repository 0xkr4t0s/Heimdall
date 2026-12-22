//! The OpenAPI document against the frozen `frontend/src/api/openapi.json` (docs/08 §8, card R21):
//! the merged document is the frozen one without the routes no crate on `main` serves yet, and those
//! are exactly the ones `data/not_mounted.json` names. The routes that are new in Rust come on top and
//! touch none of the frozen ones. Plus 08 §3: every route the document lists,
//! other than sign-in and health, needs a session (Python's `test_08_every_non_public_route_needs_sign_in`).
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use heimdall_api::openapi::{DOCUMENT, NOT_MOUNTED, added, merge, parts};
use pretty_assertions::assert_eq;
use serde_json::Value;

fn frozen() -> Value {
    serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap()
}

fn schema_refs(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(r) = map.get("$ref").and_then(Value::as_str)
                && let Some(name) = r.strip_prefix("#/components/schemas/")
            {
                found.insert(name.to_owned());
            }
            map.values().for_each(|v| schema_refs(v, found));
        }
        Value::Array(items) => items.iter().for_each(|v| schema_refs(v, found)),
        _ => {}
    }
}

#[test]
fn merged_document_is_the_frozen_one_without_the_routes_still_to_come() {
    let served = merge(&parts()).unwrap();
    let mut expected = frozen();
    let not_mounted: BTreeSet<&str> = NOT_MOUNTED.iter().map(|(p, _)| p.as_str()).collect();
    let paths = expected["paths"].as_object_mut().unwrap();
    for path in &not_mounted {
        assert!(paths.remove(*path).is_some(), "{path} is not in the frozen document");
    }
    // The schemas the remaining paths reach, and only those.
    let mut reached = BTreeSet::new();
    schema_refs(&expected["paths"], &mut reached);
    let all = expected["components"]["schemas"].clone();
    let mut todo: Vec<String> = reached.iter().cloned().collect();
    while let Some(name) = todo.pop() {
        let mut more = BTreeSet::new();
        schema_refs(&all[&name], &mut more);
        for m in more {
            if reached.insert(m.clone()) {
                todo.push(m);
            }
        }
    }
    let schemas = expected["components"]["schemas"].as_object_mut().unwrap();
    schemas.retain(|name, _| reached.contains(name));
    assert_eq!(served["openapi"], expected["openapi"]);
    assert_eq!(served["info"], expected["info"]);
    let served_paths: BTreeSet<&String> = served["paths"].as_object().unwrap().keys().collect();
    let expected_paths: BTreeSet<&String> = expected["paths"].as_object().unwrap().keys().collect();
    assert_eq!(served_paths, expected_paths);
    for (path, item) in expected["paths"].as_object().unwrap() {
        assert_eq!(&served["paths"][path], item, "{path}");
    }
    // A crate's part may carry a schema only its own unmounted routes use; every schema served must
    // still be the frozen one, and every schema the served paths reach must be there.
    let served_schemas = served["components"]["schemas"].as_object().unwrap();
    for (name, schema) in served_schemas {
        assert_eq!(schema, &all[name], "schema {name}");
    }
    for name in &reached {
        assert!(served_schemas.contains_key(name), "schema {name} is missing");
    }
}

#[test]
fn routes_new_in_rust_are_served_beside_the_frozen_ones() {
    let served = DOCUMENT.as_ref().unwrap();
    let frozen = frozen();
    let schemas = served["components"]["schemas"].as_object().unwrap();
    for (owner, part) in added() {
        for (path, item) in part["paths"].as_object().unwrap() {
            assert!(frozen["paths"].get(path).is_none(), "{owner}: {path} is a route Python had");
            assert_eq!(&served["paths"][path], item, "{path}");
        }
        for name in part["components"]["schemas"].as_object().unwrap().keys() {
            assert!(frozen["components"]["schemas"].get(name).is_none(), "{owner}: {name} is taken");
        }
        let mut reached = BTreeSet::new();
        schema_refs(&part, &mut reached);
        for name in reached {
            assert!(schemas.contains_key(&name), "{owner}: schema {name} is missing");
        }
    }
}

#[test]
fn parts_that_disagree_are_refused() {
    let mut ps = parts();
    let mut bad = ps[0].1.clone();
    let first = bad["components"]["schemas"].as_object().unwrap().keys().next().unwrap().clone();
    bad["components"]["schemas"][&first] = serde_json::json!({"type": "string"});
    ps.push(("another", bad));
    let err = merge(&ps).unwrap_err();
    assert_eq!(err.name, first);
    assert_eq!(err.second, "another");
}

#[tokio::test]
async fn served_document_and_docs_pages_are_public() {
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    let seen = common::send(&app, "GET", "/api/openapi.json", &[]).await;
    assert_eq!(seen.status, 200);
    let text = seen.body["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *DOCUMENT.as_ref().unwrap());
    for (path, needle) in [("/api/docs", "swagger-ui"), ("/docs/oauth2-redirect", "oauth2")] {
        let seen = common::send(&app, "GET", path, &[]).await;
        assert_eq!(seen.status, 200, "{path}");
        assert!(seen.body["text"].as_str().unwrap().contains(needle), "{path}");
    }
}

/// 08 §3: every operation of the served document but sign-in and health answers 401 without a
/// session, as a problem (placeholder values are fine: the check runs first).
#[tokio::test]
async fn s08_every_non_public_route_needs_sign_in() {
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    let doc = DOCUMENT.as_ref().unwrap();
    let public = [("GET", "/api/health"), ("POST", "/api/auth/login")];
    let mut checked = 0;
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            if public.contains(&(method.as_str(), path.as_str())) {
                continue;
            }
            let url = path.replace(['{', '}'], "");
            let seen = common::send(&app, &method, &url, &[]).await;
            assert_eq!(seen.status, 401, "{method} {path}");
            assert!(
                seen.headers.contains(&("content-type".to_owned(), "application/problem+json".to_owned()))
            );
            checked += 1;
        }
    }
    assert!(checked >= 70, "{checked}");
}
