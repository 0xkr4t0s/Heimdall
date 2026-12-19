//! `GET /api/health` (NFR-006): public, and `degraded` with each dependency that doesn't answer
//! (Python's `test_health_is_public`; the answer with both up is in the recording replay).
#![allow(clippy::unwrap_used)]

mod common;

use serde_json::json;

#[tokio::test]
async fn nfr006_health_is_public_and_reports_what_is_down() {
    let evidence = tempfile::tempdir().unwrap();
    let app = heimdall_api::app(common::unreachable_state(evidence.path(), None));
    let seen = common::send(&app, "GET", "/api/health", &[]).await;
    assert_eq!(seen.status, 200);
    let body: serde_json::Value = serde_json::from_str(seen.body["text"].as_str().unwrap()).unwrap();
    assert_eq!(body, json!({"status": "degraded", "version": "0.1.0", "database": false, "redis": false}));
    // Field order as the pydantic model writes it.
    assert!(seen.body["text"].as_str().unwrap().starts_with(r#"{"status":"degraded","version":"0.1.0","#));
    assert!(
        seen.headers.iter().any(|(k, v)| k == "content-security-policy" && v.contains("default-src 'self'"))
    );
    assert!(seen.headers.contains(&("content-type".to_owned(), "application/json".to_owned())));
}
