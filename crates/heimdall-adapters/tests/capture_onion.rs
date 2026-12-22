//! `capture_onion` (W2.16, TI-004) on headless Chromium, launched as the browser worker launches it on
//! the Tor route, with a scripted SOCKS5 proxy in Tor's place. The proxy answers for every name
//! itself and writes down what it was asked for, so the tests see what left and how.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, BrowserSession, ErrorClass, ResolvedRoute, RunSummary,
};
use heimdall_adapters::capture_onion::{OnionInput, adapter};
use heimdall_browser::session::{PlaywrightSession, open_session};
use heimdall_browser::testing::{test_executable, try_fixture_browser};
use heimdall_core::config::BrowserSettings;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SERVICE: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
/// A start page that also wants a file from an ordinary site, and hints at a name to look up.
const PAGE: &str = "<!doctype html><title>Harbour Ledger</title>\
    <link rel=\"dns-prefetch\" href=\"//hint.example.org\"><h1>Ledger</h1>\
    <img src=\"http://cdn.example.org/a.png\" alt=\"\">";

/// Tor's SOCKS port: the names it was asked to connect to, and whether it reaches them.
struct Socks {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Socks {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn socks(reaches: bool) -> Socks {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, seen.clone(), reaches));
        }
    });
    Socks { port, asked, task }
}

/// One SOCKS5 connection (RFC 1928, no sign-in), then one HTTP answer.
async fn answer(mut stream: TcpStream, asked: Arc<Mutex<Vec<String>>>, reaches: bool) -> std::io::Result<()> {
    let mut head = [0; 2];
    stream.read_exact(&mut head).await?;
    stream.read_exact(&mut vec![0; usize::from(head[1])]).await?;
    stream.write_all(&[5, 0]).await?;
    let mut request = [0; 4];
    stream.read_exact(&mut request).await?;
    let host = if request[3] == 3 {
        let mut name = vec![0; usize::from(stream.read_u8().await?)];
        stream.read_exact(&mut name).await?;
        String::from_utf8_lossy(&name).into_owned()
    } else {
        // An address means the browser looked the name up itself.
        format!("address type {}", request[3])
    };
    asked.lock().unwrap().push(host);
    if !reaches {
        return stream.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await; // host unreachable
    }
    stream.read_u16().await?;
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let mut http = Vec::new();
    while !http.ends_with(b"\r\n\r\n") {
        http.push(stream.read_u8().await?);
    }
    let (status, body) = if http.starts_with(b"GET / ") { ("200 OK", PAGE) } else { ("404 Not Found", "") };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(answer.as_bytes()).await?;
    stream.shutdown().await
}

struct Run {
    ctx: FakeContext,
    outcome: Result<RunSummary, AdapterError>,
}

/// Captures the service's start page over the Tor route at `port`; None where no browser can start.
async fn capture(port: u16) -> Option<Run> {
    try_fixture_browser(true).await?.close().await;
    let tmp = tempfile::tempdir().unwrap();
    let route = ResolvedRoute::new("tor", Some(&format!("socks5h://127.0.0.1:{port}")));
    let settings = BrowserSettings { headless: true, sandbox: false, ..BrowserSettings::default() };
    let session: PlaywrightSession = open_session(
        &tmp.path().join("profile"),
        "capture_tor/0",
        &route,
        &settings,
        test_executable().as_ref(),
    )
    .await
    .unwrap();
    let ctx = FakeContext::new(&adapter()).with_route(route).with_scratch(tmp.path().join("scratch"));
    std::fs::create_dir_all(tmp.path().join("scratch")).unwrap();
    let mut config = ctx.config.clone();
    config.insert("settle_s".to_owned(), json!(3));
    config.insert("load_timeout_s".to_owned(), json!(30));
    let ctx = ctx.with_config(config).with_browser(FakeBrowser {
        page: Arc::new(session.playwright_page().clone()),
        profile: "capture_tor/0".to_owned(),
        browser_version: session.browser_version().map(str::to_owned),
    });
    let input = OnionInput::validate(&json!({"url": SERVICE})).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(90), adapter().run(&ctx, input)).await.unwrap();
    session.close().await;
    Some(Run { ctx, outcome })
}

#[tokio::test]
async fn ti004_an_onion_page_is_captured_and_every_name_is_left_to_tor() {
    let tor = socks(true).await;
    let Some(Run { ctx, outcome }) = capture(tor.port).await else { return };
    let summary = outcome.unwrap();
    assert_eq!(summary.message, format!("Captured http://{SERVICE}/ (5 files)"));

    let asked = tor.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|name| name == SERVICE), "{asked:?}");
    assert!(asked.iter().any(|name| name == "cdn.example.org"), "{asked:?}");
    assert!(!asked.iter().any(|name| name.starts_with("address type")), "{asked:?}");

    let captures = ctx.captures();
    let manifest = captures.iter().find(|c| c.options.original_name.as_deref() == Some("capture.json"));
    let manifest: Value = serde_json::from_slice(&ctx.blob(&manifest.unwrap().sha256).unwrap()).unwrap();
    assert_eq!(manifest["egress_route"], json!("tor"));
    assert_eq!(manifest["adapter"]["name"], json!("capture_onion"));
    assert_eq!(manifest["archive_format"], json!("warc"));

    let emits = ctx.emits();
    let schemata: Vec<&str> = emits.iter().map(|e| e.schema.as_str()).collect();
    assert_eq!(schemata, ["HyperText", "HdWebResult", "HdOnionService"]);
    assert_eq!(emits[1].props.get("domain").to_vec(), [SERVICE]);
    let service = &emits[2].props;
    assert_eq!(service.get("onionAddress").to_vec(), [SERVICE]);
    assert_eq!(service.get("title").to_vec(), ["Harbour Ledger"]);
    assert_eq!(service.get("sourceUrl").to_vec(), [format!("http://{SERVICE}/")]);
}

#[tokio::test]
async fn ti004_tor_down_or_unable_to_connect_captures_nothing() {
    // Up, but it can't build a way to the service.
    let tor = socks(false).await;
    let Some(unreachable) = capture(tor.port).await else { return };
    let asked = tor.asked.lock().unwrap().clone();
    assert!(asked.contains(&SERVICE.to_owned()), "{asked:?}");
    // Gone after the runner's check of the route.
    let port = tor.port;
    drop(tor);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let down = capture(port).await.unwrap();
    for Run { ctx, outcome } in [unreachable, down] {
        let err = outcome.unwrap_err();
        assert_eq!(err.class, ErrorClass::SourceUnavailable, "{}", err.message);
        assert!(ctx.captures().is_empty() && ctx.emits().is_empty() && ctx.results().is_empty());
    }
}

/// DuckDuckGo's start page on its onion service, over a real Tor:
/// `HEIMDALL_ADAPTER__CAPTURE_ONION__TOR_PROXY=socks5h://127.0.0.1:9050`.
#[tokio::test]
#[ignore = "live: DuckDuckGo's onion service over Tor; needs HEIMDALL_ADAPTER__CAPTURE_ONION__TOR_PROXY"]
async fn canary_an_onion_page_over_tor() {
    let proxy = std::env::var("HEIMDALL_ADAPTER__CAPTURE_ONION__TOR_PROXY").unwrap();
    let port = proxy.rsplit(':').next().unwrap().trim_end_matches('/').parse().unwrap();
    let Run { ctx, outcome } = capture(port).await.unwrap();
    outcome.unwrap();
    assert_eq!(ctx.captures().len(), 5);
}
