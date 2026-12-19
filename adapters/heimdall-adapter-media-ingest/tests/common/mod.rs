//! Test kit: a stand-in yt-dlp (`tests/fixtures/fake_ytdlp.py`, the Python adapter's) started as a
//! real process, and a scripted web server on loopback that `ctx.http` reaches as its proxy (the
//! adapter refuses loopback URLs, and loopback is all CI tests may reach).
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use heimdall_adapter_media_ingest::{MediaIngest, adapter};
use heimdall_adapter_sdk::reqwest;
use heimdall_adapter_sdk::testing::{self, FakeContext, ScriptedServer};
use serde_json::{Map, Value, json};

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

/// The SDK's scripted server, reached as `ctx.http`'s proxy.
pub struct Web {
    pub proxy: String,
    server: ScriptedServer,
}

impl Web {
    /// The absolute URLs requested so far.
    pub fn seen(&self) -> Vec<String> {
        self.server.targets()
    }
}

/// A proxy that answers each absolute URL from `routes` (404 for others) and records the URLs.
pub async fn web(routes: HashMap<String, Reply>) -> Web {
    let server = ScriptedServer::start(move |request| match routes.get(&request.target) {
        Some(Some((status, headers, body))) => {
            let mut reply = testing::Reply::status(*status).body(body.clone());
            reply.headers.clone_from(headers);
            reply
        }
        Some(None) => testing::Reply::drop_connection(),
        None => testing::Reply::status(404).body(b"not found".to_vec()),
    })
    .await
    .unwrap();
    Web { proxy: server.url(), server }
}

/// Clients that send everything through `proxy`.
pub fn clients(proxy: &str) -> (reqwest::Client, reqwest::Client) {
    (testing::proxy_client(proxy, true), testing::proxy_client(proxy, false))
}
