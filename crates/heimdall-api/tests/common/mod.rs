//! Shared test helpers: a state whose database and Redis are never reached, and the comparison of
//! an answer with one the Python application gave.
#![allow(dead_code, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_api::AppState;
use heimdall_core::config::Settings;
use heimdall_core::secret::Secret;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::RecordingEnqueuer;
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_store::Database;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde_json::Value;
use tower::ServiceExt;

/// A state over a database and a Redis nobody listens on: both connect on first use, and the
/// requests these tests send never get that far.
pub fn unreachable_state(evidence: &Path, web_dist: Option<&Path>) -> AppState {
    let settings = Settings {
        evidence_dir: evidence.to_path_buf(),
        web_dist: web_dist.map(Path::to_path_buf),
        redis_url: Secret::new("redis://127.0.0.1:1/0"),
        ..Settings::default()
    };
    let db = Database::new(&Secret::new("postgres://nobody:nothing@127.0.0.1:1/none"), 2).unwrap();
    let client = redis::Client::open("redis://127.0.0.1:1/0").unwrap();
    let redis =
        ConnectionManager::new_lazy_with_config(client.clone(), ConnectionManagerConfig::new()).unwrap();
    let store = FilesystemBlobStore::new(evidence).unwrap();
    let registry = heimdall_adapters::registry(&[]).unwrap();
    AppState::new(
        settings,
        db,
        redis.clone(),
        client,
        store,
        registry,
        Arc::new(RecordingEnqueuer::new()),
        Arc::new(RedisTileRequester::new(redis)),
    )
}

/// The answer, as the fixtures hold one: status, headers (lower-case names; `content-length` left
/// out, which the server adds on the wire and Python's ASGI app wrote itself), and the body as text,
/// or its SHA-256 and size when it isn't UTF-8. HEAD answers carry no body on the wire.
#[derive(Debug, PartialEq, Eq)]
pub struct Seen {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

pub async fn send(app: &Router, method: &str, path: &str, headers: &[(String, String)]) -> Seen {
    let mut builder = Request::builder().method(method).uri(path).header("host", "testserver");
    for (k, v) in headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let mut seen_headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(k, _)| k.as_str() != "content-length")
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    seen_headers.sort();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let bytes = if method == "HEAD" { Vec::new() } else { bytes.to_vec() };
    Seen { status, headers: seen_headers, body: encode_body(&bytes) }
}

pub fn encode_body(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => serde_json::json!({"text": text}),
        Err(_) => {
            use sha2::Digest;
            serde_json::json!({"sha256": hex::encode(sha2::Sha256::digest(bytes)), "size": bytes.len()})
        }
    }
}

/// The answer a fixture holds, in [`Seen`]'s form.
pub fn expected(exchange: &Value) -> Seen {
    let mut headers: Vec<(String, String)> = exchange["headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (h[0].as_str().unwrap().to_lowercase(), h[1].as_str().unwrap().to_owned()))
        .filter(|(k, _)| k != "content-length")
        .collect();
    headers.sort();
    Seen {
        status: u16::try_from(exchange["status"].as_u64().unwrap()).unwrap(),
        headers,
        body: exchange["body"].clone(),
    }
}

pub fn request_headers(exchange: &Value) -> Vec<(String, String)> {
    exchange["request"]["headers"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect())
        .unwrap_or_default()
}
