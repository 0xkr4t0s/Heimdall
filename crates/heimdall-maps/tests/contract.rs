//! The map routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges of the API
//! recording (`heimdall-contract`, card R7) that call them are replayed on [`heimdall_maps::router`]
//! mounted as `heimdall-api` mounts it (under `/api`, with the security headers and the catch-all),
//! and every answer must be the recorded one: status, contract headers and body. The recording was
//! made with no basemap fetched and no imagery configured, as here.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_contract::recording::RequestBody;
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_core::config::Settings;
use heimdall_http::security::security_headers;
use heimdall_maps::{MapsState, TileRequestError, TileRequester, router};
use tower::ServiceExt;

struct NoWorker;

#[async_trait]
impl TileRequester for NoWorker {
    async fn request(&self, _: &str, _: i64, _: i64, _: i64, _: Duration) -> Result<bool, TileRequestError> {
        Err(TileRequestError::Other("no worker in this test".to_owned()))
    }
}

#[tokio::test]
async fn map_routes_answer_as_the_python_api_did() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::from_vars([
        ("HEIMDALL_EVIDENCE_DIR", dir.path().to_string_lossy().into_owned()),
        // The recording is of a map that doesn't stream.
        ("HEIMDALL_MAP__STREAM", "false".to_owned()),
    ])
    .unwrap();
    let app: Router = Router::new()
        .nest("/api", router(MapsState { settings: Arc::new(settings), tiles: Arc::new(NoWorker) }))
        .fallback(heimdall_http::fallback::fallback)
        .layer(from_fn(security_headers));
    let recording = Recording::bundled().unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = 0;
    for exchange in recording.exchanges.iter().filter(|e| e.name.starts_with("map/")) {
        played += 1;
        let req = &exchange.request;
        assert!(matches!(req.body, RequestBody::None) && req.query.is_empty(), "{}", exchange.name);
        let res = app
            .clone()
            .oneshot(
                Request::builder().method(req.method.as_str()).uri(&req.path).body(Body::empty()).unwrap(),
            )
            .await
            .unwrap();
        let status = res.status().as_u16();
        let headers = res
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
        let differences = compare(&exchange.response, &Answer { status, headers, body }, &mut vars);
        if !differences.is_empty() {
            let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
            failures.push(format!(
                "{} ({} {}):\n  {}",
                exchange.name,
                req.method,
                req.path,
                text.join("\n  ")
            ));
        }
    }
    assert_eq!(played, 7, "the recording has 7 map exchanges");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}
