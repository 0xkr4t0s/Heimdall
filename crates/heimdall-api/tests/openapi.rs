//! The OpenAPI document against the committed `frontend/src/api/openapi.json`, which the frontend's
//! client is generated from (docs/08 §8): they are the same, so a route change needs `npm run
//! gen:api`. Plus 08 §3: every route the document lists, other than sign-in and health, needs a
//! session (Python's `test_08_every_non_public_route_needs_sign_in`).
#![allow(clippy::unwrap_used)]

mod common;

use heimdall_api::openapi::{DOCUMENT, merge, parts};
use pretty_assertions::assert_eq;
use serde_json::Value;

#[test]
fn the_document_is_the_one_the_frontend_is_generated_from() {
    let committed: Value =
        serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let served = DOCUMENT.as_ref().unwrap();
    for part in ["paths", "components"] {
        let (served, committed) = (&served[part], &committed[part]);
        for (name, item) in committed.as_object().unwrap() {
            assert_eq!(&served[name], item, "{part}: {name}");
        }
    }
    assert_eq!(*served, committed);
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

/// The MCP endpoint takes POST alone. Its clients try GET and DELETE and expect 405, not the API's
/// 404 for a method a route doesn't take (CORE-014).
#[tokio::test]
async fn core014_the_mcp_endpoint_says_it_has_no_stream_and_no_session() {
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    for method in ["GET", "DELETE"] {
        assert_eq!(common::send(&app, method, "/api/mcp", &[]).await.status, 405, "{method}");
    }
}

/// 08 §3: every operation of the served document but sign-in, health, the ChatGPT callback, which
/// checks its state, and the MCP endpoint, which checks its own tokens, answers 401 without a session, as a problem (placeholder values are fine:
/// the check runs first). An MCP token opens none of them (CORE-014).
#[tokio::test]
async fn s08_every_non_public_route_needs_sign_in() {
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    let doc = DOCUMENT.as_ref().unwrap();
    let public = [
        ("GET", "/api/health"),
        ("POST", "/api/auth/login"),
        ("POST", "/api/mcp"),
        ("GET", "/api/ai/plans/chatgpt/callback"),
    ];
    let token = [("authorization".to_owned(), format!("Bearer hdmcp_{}", "A".repeat(43)))];
    let mut checked = 0;
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            if public.contains(&(method.as_str(), path.as_str())) {
                continue;
            }
            let url = path.replace(['{', '}'], "");
            let seen = common::send(&app, &method, &url, &token).await;
            assert_eq!(seen.status, 401, "{method} {path}");
            assert!(
                seen.headers.contains(&("content-type".to_owned(), "application/problem+json".to_owned()))
            );
            checked += 1;
        }
    }
    assert!(checked >= 70, "{checked}");
}
