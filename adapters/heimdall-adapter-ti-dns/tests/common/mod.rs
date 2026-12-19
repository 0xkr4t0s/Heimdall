//! A scripted DoH resolver on loopback (the only address CI tests may reach), and a context whose
//! `ctx.http` talks to it.
#![allow(clippy::unwrap_used, dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heimdall_adapter_sdk::reqwest;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_ti_dns::adapter;
use heimdall_adapter_ti_dns::wire;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// What the resolver answers: status, headers and body, or `None` to drop the connection.
pub type Reply = Option<(u16, Vec<(String, String)>, Vec<u8>)>;

/// One request the resolver saw.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub content_type: Option<String>,
    pub accept: Option<String>,
    pub body: Vec<u8>,
}

impl Seen {
    /// The record type the question asks for, as text.
    pub fn rrtype(&self) -> String {
        let message = wire::from_wire(&self.body).message.unwrap();
        heimdall_adapter_ti_dns::tables::rdtype_text(message.question()[0].rdtype)
    }
}

pub struct Resolver {
    pub url: String,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
}

/// Starts a resolver that answers each request with `answer(&request)`.
pub async fn resolver(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Resolver {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let url = format!("http://{}/dns-query", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let answer = Arc::new(answer);
    let log = seen.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, body_start) = loop {
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break (String::new(), 0);
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break (String::from_utf8_lossy(&buf[..i]).into_owned(), i + 4);
                }
            };
            if head.is_empty() {
                continue;
            }
            let length: usize = header(&head, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            while buf.len() < body_start + length {
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let mut first = head.lines().next().unwrap_or("").split_whitespace();
            let request = Seen {
                method: first.next().unwrap_or("").to_owned(),
                path: first.next().unwrap_or("").to_owned(),
                content_type: header(&head, "content-type"),
                accept: header(&head, "accept"),
                body: buf[body_start..(body_start + length).min(buf.len())].to_vec(),
            };
            let reply = answer(&request);
            log.lock().unwrap().push(request);
            let Some((status, headers, body)) = reply else {
                drop(stream);
                continue;
            };
            let mut out =
                format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
            for (k, v) in headers {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            out.push_str("\r\n");
            let mut out = out.into_bytes();
            out.extend(body);
            let _ = stream.write_all(&out).await;
            let _ = stream.shutdown().await;
        }
    });
    Resolver { url, seen, task }
}

/// A context whose `ctx.http` reaches the resolver, with `resolver_url` pointing at it.
pub fn ctx_for(resolver: &Resolver) -> FakeContext {
    // A test client to the loopback resolver only; adapters get theirs from heimdall-egress.
    #[allow(clippy::disallowed_methods)]
    let build = || {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
    };
    let mut config = serde_json::Map::new();
    config.insert("resolver_url".to_owned(), json!(resolver.url));
    FakeContext::new(&adapter()).with_config(config).with_http(build(), build())
}

/// A JSON value with every occurrence of `from` in its strings replaced by `to`.
pub fn replace_in(value: &Value, from: &str, to: &str) -> Value {
    match value {
        Value::String(s) => Value::String(s.replace(from, to)),
        Value::Array(items) => Value::Array(items.iter().map(|v| replace_in(v, from, to)).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), replace_in(v, from, to))).collect())
        }
        other => other.clone(),
    }
}
