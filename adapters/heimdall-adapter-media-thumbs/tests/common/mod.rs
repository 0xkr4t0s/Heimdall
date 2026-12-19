//! A made-up thumbnail CDN for the tests, standing in for the reference tests' `httpx.MockTransport`.
//!
//! The adapter refuses loopback URLs (06 §8), so the CDN is reached as the run's egress proxy: the
//! test's client sends every request to it in absolute form (`GET http://cdn.example/x HTTP/1.1`),
//! and it answers by the full URL from a table of routes. Unknown URLs answer 404; a route with
//! `{"error": "connect"}` closes the connection without an answer.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;

use base64::Engine;
use heimdall_adapter_media_thumbs::adapter;
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use serde_json::Value;

/// What a route answers: `{"status", "headers": [[name, value]], "image" | "zeros" | "body"}` or
/// `{"error": "connect"}`.
pub type Routes = BTreeMap<String, Value>;

/// The SDK's scripted server, answering from the fixture's route table.
pub struct Cdn {
    server: ScriptedServer,
}

impl Cdn {
    /// Serves `routes`; `images` holds the bytes an `{"image": name}` route answers with.
    pub async fn start(routes: Routes, images: BTreeMap<String, Vec<u8>>) -> Cdn {
        let server = ScriptedServer::start(move |request| {
            let Some(spec) = routes.get(&request.target) else { return Reply::status(404) };
            if spec.get("error").is_some() {
                return Reply::drop_connection();
            }
            let status = u16::try_from(spec.get("status").and_then(Value::as_u64).unwrap_or(200)).unwrap();
            let body: Vec<u8> = if let Some(name) = spec.get("image").and_then(Value::as_str) {
                images[name].clone()
            } else if let Some(n) = spec.get("zeros").and_then(Value::as_u64) {
                vec![0; usize::try_from(n).unwrap()]
            } else {
                let b64 = spec.get("body").and_then(Value::as_str).unwrap_or("");
                base64::engine::general_purpose::STANDARD.decode(b64).unwrap()
            };
            let mut reply = Reply::status(status).body(body);
            for pair in spec.get("headers").and_then(Value::as_array).into_iter().flatten() {
                reply = reply.header(pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
            }
            reply
        })
        .await
        .unwrap();
        Cdn { server }
    }

    pub fn requested(&self) -> Vec<String> {
        self.server.targets()
    }

    /// A test context whose `ctx.http` goes through this CDN, with the adapter's config or `config`.
    pub fn context(&self, config: Option<serde_json::Map<String, Value>>) -> FakeContext {
        let mut ctx = FakeContext::new(&adapter()).with_proxy_http(&self.server.url());
        if let Some(config) = config {
            ctx = ctx.with_config(config);
        }
        ctx
    }
}

pub fn fixture(name: &str) -> Value {
    let dir = std::env::var("MEDIA_THUMBS_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

/// The images of `images.json`, decoded.
pub fn images(fixture: &Value) -> BTreeMap<String, Vec<u8>> {
    fixture["images"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, b64)| {
            (name.clone(), base64::engine::general_purpose::STANDARD.decode(b64.as_str().unwrap()).unwrap())
        })
        .collect()
}
