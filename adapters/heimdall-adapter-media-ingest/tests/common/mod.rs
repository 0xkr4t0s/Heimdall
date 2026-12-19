//! Test kit: a stand-in yt-dlp (`tests/fixtures/fake_ytdlp.py`, the Python adapter's) started as a
//! real process, and a scripted web server on loopback that `ctx.http` reaches as its proxy (the
//! adapter refuses loopback URLs, and loopback is all CI tests may reach).
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use heimdall_adapter_media_ingest::{MediaIngest, adapter};
use heimdall_adapter_sdk::reqwest;
use heimdall_adapter_sdk::testing::FakeContext;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// `python3` on this process's `PATH`.
pub fn python() -> PathBuf {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .map(|d| Path::new(d).join("python3"))
        .find(|p| p.is_file())
        .expect("python3 on PATH (the fake yt-dlp is a Python script)")
}

/// A `yt-dlp` executable in `dir` that runs `script` (a fixture) with this machine's Python.
pub fn fake_bin_for(dir: &Path, script: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let bin = dir.join("yt-dlp");
    let body = format!(
        "#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n",
        python().display(),
        fixtures().join(script).display()
    );
    std::fs::write(&bin, body).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_string_lossy().into_owned()
}

pub fn fake_bin(dir: &Path) -> String {
    fake_bin_for(dir, "fake_ytdlp.py")
}

/// The adapter's `[config]` with `ytdlp_bin` pointed at `bin`.
pub fn config_with(bin: &str) -> Map<String, Value> {
    let mut config = heimdall_adapter_sdk::Adapter::meta(&adapter()).config.clone();
    config.insert("ytdlp_bin".to_owned(), json!(bin));
    config
}

pub fn make_ctx(adapter: &MediaIngest, tmp: &Path) -> FakeContext {
    let bin = fake_bin(&tmp.join("bin"));
    FakeContext::new(adapter).with_scratch(tmp.join("scratch")).with_config(config_with(&bin))
}

/// What the fake recorded: its argv, environment and PID.
pub fn call(ctx: &FakeContext) -> Value {
    let scratch = heimdall_adapter_sdk::RunContext::scratch_dir(ctx).unwrap();
    serde_json::from_slice(&std::fs::read(scratch.join("ytdlp-call.json")).unwrap()).unwrap()
}

// ---------- the web, as a proxy on loopback ----------

/// One canned answer: status, headers, body. `None` drops the connection.
pub type Reply = Option<(u16, Vec<(String, String)>, Vec<u8>)>;

pub struct Web {
    pub proxy: String,
    pub seen: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Web {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A proxy that answers each absolute URL from `routes` (404 for others) and records the URLs.
pub async fn web(routes: HashMap<String, Reply>) -> Web {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let routes = Arc::new(routes);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let routes = routes.clone();
            let seen = seen2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let target = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                seen.lock().unwrap().push(target.clone());
                let reply = routes
                    .get(&target)
                    .cloned()
                    .unwrap_or_else(|| Some((404, vec![], b"not found".to_vec())));
                let Some((status, headers, body)) = reply else { return };
                let mut out =
                    format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                let mut bytes = out.into_bytes();
                bytes.extend_from_slice(&body);
                let _ = sock.write_all(&bytes).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Web { proxy, seen, task }
}

/// Clients that send everything through `proxy` (the test's own, built here because an adapter
/// crate can't depend on `heimdall-egress`).
pub fn clients(proxy: &str) -> (reqwest::Client, reqwest::Client) {
    let build = |follow: bool| {
        let policy =
            if follow { reqwest::redirect::Policy::limited(20) } else { reqwest::redirect::Policy::none() };
        #[allow(clippy::disallowed_methods)]
        let builder = reqwest::Client::builder();
        builder.proxy(reqwest::Proxy::all(proxy).unwrap()).redirect(policy).build().unwrap()
    };
    (build(true), build(false))
}
