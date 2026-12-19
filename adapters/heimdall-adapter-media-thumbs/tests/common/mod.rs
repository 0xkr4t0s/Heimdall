//! A made-up thumbnail CDN for the tests, standing in for the reference tests' `httpx.MockTransport`.
//!
//! The adapter refuses loopback URLs (06 §8), so the CDN is reached as the run's egress proxy: the
//! test's client sends every request to it in absolute form (`GET http://cdn.example/x HTTP/1.1`),
//! and it answers by the full URL from a table of routes. Unknown URLs answer 404; a route with
//! `{"error": "connect"}` closes the connection without an answer.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use base64::Engine;
use heimdall_adapter_media_thumbs::adapter;
use heimdall_adapter_sdk::reqwest;
use heimdall_adapter_sdk::testing::FakeContext;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// What a route answers: `{"status", "headers": [[name, value]], "image" | "zeros" | "body"}` or
/// `{"error": "connect"}`.
pub type Routes = BTreeMap<String, Value>;

pub struct Cdn {
    pub addr: SocketAddr,
    pub requested: Arc<Mutex<Vec<String>>>,
}

impl Cdn {
    /// Serves `routes`; `images` holds the bytes an `{"image": name}` route answers with.
    pub async fn start(routes: Routes, images: BTreeMap<String, Vec<u8>>) -> Cdn {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requested = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new((routes, images, requested.clone()));
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let state = state.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 4096];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&head).into_owned();
                    let target = text.split(' ').nth(1).unwrap_or("").to_owned();
                    let (routes, images, requested) = &*state;
                    requested.lock().unwrap().push(target.clone());
                    let spec = routes.get(&target).cloned().unwrap_or_else(|| json!({"status": 404}));
                    if spec.get("error").is_some() {
                        return; // dropped: no answer
                    }
                    let status = spec.get("status").and_then(Value::as_u64).unwrap_or(200);
                    let body: Vec<u8> = if matches!(status, 204 | 304) || (100..200).contains(&status) {
                        Vec::new()
                    } else if let Some(name) = spec.get("image").and_then(Value::as_str) {
                        images[name].clone()
                    } else if let Some(n) = spec.get("zeros").and_then(Value::as_u64) {
                        vec![0; usize::try_from(n).unwrap()]
                    } else {
                        let b64 = spec.get("body").and_then(Value::as_str).unwrap_or("");
                        base64::engine::general_purpose::STANDARD.decode(b64).unwrap()
                    };
                    let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                    if !matches!(status, 204 | 304) {
                        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
                    }
                    for pair in spec.get("headers").and_then(Value::as_array).into_iter().flatten() {
                        out.push_str(&format!(
                            "{}: {}\r\n",
                            pair[0].as_str().unwrap(),
                            pair[1].as_str().unwrap()
                        ));
                    }
                    out.push_str("\r\n");
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Cdn { addr, requested }
    }

    pub fn requested(&self) -> Vec<String> {
        self.requested.lock().unwrap().clone()
    }

    /// A test context whose `ctx.http` goes through this CDN, with the adapter's config or `config`.
    pub fn context(&self, config: Option<serde_json::Map<String, Value>>) -> FakeContext {
        let proxy = format!("http://{}", self.addr);
        // The test's stand-in for the egress route: heimdall-egress builds the run's clients, and an
        // adapter crate may not depend on it; the adapter itself only uses `ctx.http`.
        #[allow(clippy::disallowed_methods)]
        let build = |follow: bool| {
            reqwest::Client::builder()
                .proxy(reqwest::Proxy::all(&proxy).unwrap())
                .redirect(if follow {
                    reqwest::redirect::Policy::limited(20)
                } else {
                    reqwest::redirect::Policy::none()
                })
                .build()
                .unwrap()
        };
        let mut ctx = FakeContext::new(&adapter()).with_http(build(true), build(false));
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
