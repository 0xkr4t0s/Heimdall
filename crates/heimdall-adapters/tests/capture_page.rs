//! `capture_page` (card A23, EVD-003/EVD-004) on headless Chromium: the contract tests of
//! `capture_page/test_adapter.py`, with a synthetic site answering `https://example.org` through
//! `page.route(...)` in an offline browser, a local server for a real redirect, a scripted Save
//! Page Now (as the HTTP client's proxy), and the live canaries.
//!
//! They live here because an adapter crate may not depend on `heimdall-browser`; this catalogue
//! (layer 4) may. A test passes without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI); see `heimdall_browser::testing`.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heimdall_adapter_sdk::browser_kit::{BrowserPage, WaitUntil};
use heimdall_adapter_sdk::testing::{CaptureCall, FakeBrowser, FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterInput, BrowserSession, RunSummary};
use heimdall_adapters::capture_page::{CaptureInput, CapturePage, adapter};
use heimdall_browser::testing::{FixtureBrowser, live_browser, serve_fixtures, try_fixture_browser};
use playwright_rs::protocol::{Cookie, FulfillOptions, Route};
use serde_json::{Map, Value, json};

const SITE: &str = "https://example.org";
const FINAL: &str = "https://example.org/news/harbour-fire";
/// Save Page Now over plain HTTP, so the scripted server can answer for it as a proxy.
const SPN: &str = "http://web.archive.org";
const BUNDLE: [&str; 5] = ["screenshot.png", "page.html", "capture.warc.gz", "headers.json", "capture.json"];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/heimdall-adapter-capture-page/tests/fixtures")
}

/// The synthetic site (no real site).
fn site_dir() -> PathBuf {
    fixtures().join("site")
}

fn article() -> String {
    std::fs::read_to_string(site_dir().join("news/index.html")).unwrap()
}

fn challenge() -> String {
    std::fs::read_to_string(fixtures().join("challenge.html")).unwrap()
}

/// Answers every URL under `pattern` with what `answer` builds for it.
async fn route(
    browser: &FixtureBrowser,
    pattern: &str,
    answer: impl Fn(&str) -> FulfillOptions + Send + Sync + 'static,
) {
    let answer = Arc::new(answer);
    browser
        .page()
        .inner()
        .route(pattern, move |route: Route| {
            let options = answer(&route.request().url());
            async move { route.fulfill(Some(options)).await }
        })
        .await
        .unwrap();
}

fn html(body: impl Into<String>) -> FulfillOptions {
    FulfillOptions::builder().status(200).content_type("text/html").body_string(body).build()
}

/// The site at `https://example.org`: the article (as `page` gives it), its style sheet and images.
async fn serve_site(browser: &FixtureBrowser, page: impl Fn() -> String + Send + Sync + 'static) {
    route(browser, &format!("{SITE}/**"), move |url| {
        let builder = FulfillOptions::builder().status(200);
        if url == FINAL {
            let headers = HashMap::from([
                ("X-Served-By".to_owned(), "fixture".to_owned()),
                ("Set-Cookie".to_owned(), "seen=1; Path=/".to_owned()),
            ]);
            builder.content_type("text/html; charset=utf-8").headers(headers).body_string(page()).build()
        } else if url.ends_with("/static/style.css") {
            let css = std::fs::read_to_string(site_dir().join("static/style.css")).unwrap();
            builder.content_type("text/css").body_string(css).build()
        } else if url.ends_with(".png") {
            let name = url.rsplit('/').next().unwrap();
            builder
                .content_type("image/png")
                .body(std::fs::read(site_dir().join("static").join(name)).unwrap())
                .build()
        } else {
            FulfillOptions::builder().status(404).body_string("not found").build()
        }
    })
    .await;
}

/// archive.today's pages: the submission goes on to a work-in-progress page, that to the snapshot.
async fn serve_archive_today(browser: &FixtureBrowser, fail: bool) {
    route(browser, "https://archive.ph/**", move |url| {
        if fail {
            FulfillOptions::builder().status(503).body_string("busy").build()
        } else if url.contains("/submit/") {
            assert!(url.contains("anyway=1"), "{url}");
            assert!(url.contains("url=https%3A%2F%2Fexample.org%2Fnews%2Fharbour-fire"), "{url}");
            html("<script>location.href = '/wip/AbCd1'</script>")
        } else if url.contains("/wip/") {
            html("<p>Archiving…</p><script>setTimeout(() => location.href = '/AbCd1', 300)</script>")
        } else {
            html(
                "<title>archive.ph</title><time itemprop=\"pubdate\" datetime=\"2026-10-10T17:20:00Z\">10 Oct</time>",
            )
        }
    })
    .await;
}

fn context(browser: &FixtureBrowser, scratch: &Path) -> FakeContext {
    FakeContext::new(&adapter())
        .with_browser(FakeBrowser {
            page: browser.sdk_page(),
            profile: "fixture/0".to_owned(),
            browser_version: browser.browser_version().map(str::to_owned),
        })
        .with_scratch(scratch)
}

fn input(raw: Value) -> CaptureInput {
    CaptureInput::validate(&raw).unwrap()
}

/// The bundle's files in capture order: name and capture call.
fn bundle(ctx: &FakeContext) -> Vec<(String, CaptureCall)> {
    ctx.captures().into_iter().map(|c| (c.options.original_name.clone().unwrap(), c)).collect()
}

fn names(ctx: &FakeContext) -> Vec<String> {
    bundle(ctx).into_iter().map(|(name, _)| name).collect()
}

fn file(ctx: &FakeContext, name: &str) -> (String, Vec<u8>) {
    let (_, call) = bundle(ctx).into_iter().find(|(n, _)| n == name).unwrap();
    let raw = ctx.blob(&call.sha256).unwrap();
    (call.sha256, raw)
}

fn json_file(ctx: &FakeContext, name: &str) -> Value {
    serde_json::from_slice(&file(ctx, name).1).unwrap()
}

/// One WARC record: its headers, and for an HTTP record the status line, headers and body.
struct Record {
    kind: String,
    target: Option<String>,
    http_first_line: String,
    http_headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn head(block: &[u8]) -> (String, Vec<(String, String)>, Vec<u8>) {
    let end = block.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let text = String::from_utf8_lossy(&block[..end]).into_owned();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap().to_owned();
    let headers =
        lines.map(|l| l.split_once(": ").unwrap()).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    (first, headers, block[end + 4..].to_vec())
}

/// The records of a gzipped WARC (one gzip member each).
fn warc_records(raw: &[u8]) -> Vec<Record> {
    let mut out = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let mut decoder = flate2::bufread::GzDecoder::new(rest);
        let mut record = Vec::new();
        decoder.read_to_end(&mut record).unwrap();
        rest = decoder.into_inner();
        let (first, headers, block) = head(&record);
        assert_eq!(first, "WARC/1.1");
        let get = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let kind = get("WARC-Type").unwrap();
        let length: usize = get("Content-Length").unwrap().parse().unwrap();
        let block = &block[..length];
        let (http_first_line, http_headers, body) =
            if kind == "warcinfo" { (String::new(), Vec::new(), block.to_vec()) } else { head(block) };
        out.push(Record { kind, target: get("WARC-Target-URI"), http_first_line, http_headers, body });
    }
    out
}

fn responses(records: &[Record]) -> HashMap<String, &Record> {
    records.iter().filter(|r| r.kind == "response").map(|r| (r.target.clone().unwrap(), r)).collect()
}

#[test]
fn archive_is_noisy_and_the_adapter_is_a_browser_adapter() {
    let adapter = adapter();
    assert!(!adapter.noisy(&input(json!({"url": FINAL}))));
    assert!(adapter.noisy(&input(json!({"url": FINAL, "archive": true})))); // 06 §4
    assert_eq!(adapter.meta().kind.as_str(), "browser");
}

#[tokio::test]
async fn evd003_bundle_with_manifest_warc_and_headers() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let cookie: Cookie = serde_json::from_value(json!({
        "name": "sid", "value": "research-session", "url": SITE, "domain": "", "path": "",
        "expires": -1.0, "httpOnly": false, "secure": false,
    }))
    .unwrap();
    browser.session.context().add_cookies(&[cookie]).await.unwrap();
    serve_site(&browser, article).await;
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&browser, tmp.path());
    let summary = adapter().run(&ctx, input(json!({"url": FINAL}))).await.unwrap();
    browser.close().await;

    assert_eq!(names(&ctx), BUNDLE);
    assert_eq!((summary.evidence, summary.results), (5, 1));
    assert_eq!(ctx.tokens(), 1); // one page load
    assert!(ctx.captures().iter().all(|c| c.options.source_url.as_deref() == Some(FINAL)));

    // The manifest lists every other file with the hash of the stored bytes (bundle integrity).
    let manifest = json_file(&ctx, "capture.json");
    assert_eq!(manifest["format"], "heimdall.page_capture/1");
    assert_eq!((&manifest["requested_url"], &manifest["final_url"]), (&json!(FINAL), &json!(FINAL)));
    assert_eq!(
        (&manifest["title"], &manifest["status"]),
        (&json!("Harbour fire: what we know"), &json!(200))
    );
    let listed = manifest["files"].as_object().unwrap();
    let mut listed_names: Vec<&str> = listed.keys().map(String::as_str).collect();
    listed_names.sort_unstable();
    assert_eq!(listed_names, ["capture.warc.gz", "headers.json", "page.html", "screenshot.png"]);
    for (name, entry) in listed {
        let (sha, stored) = file(&ctx, name);
        // The test kit keys a stored file by the SHA-256 of its bytes.
        assert_eq!(entry["sha256"], sha, "{name}");
        assert_eq!(entry["size"], stored.len(), "{name}");
    }
    assert_eq!(manifest["archive_format"], "warc");
    assert_eq!((&manifest["egress_route"], &manifest["run_id"]), (&json!("direct"), &json!("run")));
    assert!(manifest["browser"]["version"].as_str().unwrap().starts_with("chromium "), "{manifest}");
    assert!(manifest["browser"]["viewport"]["width"].as_u64().unwrap() > 0);
    assert!(manifest["browser"]["user_agent"].as_str().unwrap().contains("Mozilla/"));
    let stamps = &manifest["timestamps"];
    let stamp = |key: &str| stamps[key].as_str().unwrap().to_owned();
    assert!(stamp("started_at") <= stamp("loaded_at") && stamp("loaded_at") <= stamp("captured_at"));

    let results = ctx.results();
    assert_eq!(results.len(), 1);
    let manifest_sha = file(&ctx, "capture.json").0;
    assert_eq!(results[0]["manifest_sha256"], manifest_sha);
    let files: Map<String, Value> =
        BUNDLE[..4].iter().map(|name| ((*name).to_owned(), json!(file(&ctx, name).0))).collect();
    assert_eq!(results[0]["files"], Value::Object(files));

    // GRAPH-001 (M2.13): the captured document and the web result it documents, citing the manifest.
    let emits = ctx.emits();
    assert_eq!(emits.iter().map(|e| e.schema.as_str()).collect::<Vec<_>>(), ["HyperText", "HdWebResult"]);
    assert!(emits.iter().all(|e| e.options.evidence.as_ref().unwrap().sha256.as_str() == manifest_sha));
    let entities = ctx.entities();
    let page = &entities[&emits[0].id];
    assert_eq!(page.props["title"], ["Harbour fire: what we know"]);
    assert_eq!(page.props["sourceUrl"], [FINAL]);
    assert_eq!(page.props["contentHash"], [file(&ctx, "page.html").0]);
    let web = &entities[&emits[1].id];
    assert_eq!(
        (&web.props["canonicalUrl"][..], &web.props["domain"][..]),
        (&[FINAL.to_owned()][..], &["example.org".to_owned()][..])
    );
    assert_eq!(web.props["proof"], [emits[0].id.clone()]);

    // Screenshot is a full-page PNG, page.html the rendered DOM.
    assert!(file(&ctx, "screenshot.png").1.starts_with(b"\x89PNG"));
    assert!(String::from_utf8_lossy(&file(&ctx, "page.html").1).contains("id=\"end\""));

    let headers = json_file(&ctx, "headers.json");
    assert_eq!((&headers["final_url"], &headers["status"]), (&json!(FINAL), &json!(200)));
    assert_eq!(headers["redirect_chain"], json!([]));
    let served: Vec<(String, &str)> = headers["response_headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kv| (kv[0].as_str().unwrap().to_lowercase(), kv[1].as_str().unwrap()))
        .collect();
    assert!(served.contains(&("x-served-by".to_owned(), "fixture")), "{served:?}");
    assert_eq!(headers["tls"], Value::Null); // served by the test, not over TLS

    // The WARC holds what the browser fetched, request and response, without the profile's cookies.
    let records = warc_records(&file(&ctx, "capture.warc.gz").1);
    assert_eq!(records[0].kind, "warcinfo");
    let responses = responses(&records);
    for url in [FINAL.to_owned(), format!("{SITE}/static/style.css"), format!("{SITE}/static/photo.png")] {
        assert!(responses.contains_key(&url), "{url} is missing: {:?}", responses.keys());
    }
    // The lazy image, loaded by the scroll pass.
    assert!(responses.contains_key(&format!("{SITE}/static/footer.png")), "{:?}", responses.keys());
    let page = responses[FINAL];
    assert_eq!(page.http_first_line, "HTTP/1.1 200 OK");
    assert_eq!(String::from_utf8_lossy(&page.body), article());
    let requests: Vec<&Record> = records.iter().filter(|r| r.kind == "request").collect();
    assert!(!requests.is_empty());
    let has = |r: &Record, name: &str| r.http_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    assert!(requests.iter().all(|r| !has(r, "cookie")));
    assert_eq!(manifest["warc"]["responses"], responses.len());
    assert_eq!(manifest["warc"]["bodies_left_out"], 0);
}

/// A real HTTP redirect from a local server (a directory without its slash answers a redirect).
/// The input is built without validation, which would refuse the loopback address.
#[tokio::test]
async fn redirect_chain_in_headers_and_warc() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let server = serve_fixtures(site_dir()).await.unwrap();
    let base = server.base.clone();
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&browser, tmp.path());
    adapter().run(&ctx, CaptureInput { url: format!("{base}/news"), archive: false }).await.unwrap();
    browser.close().await;

    let headers = json_file(&ctx, "headers.json");
    assert_eq!((&headers["final_url"], &headers["status"]), (&json!(format!("{base}/news/")), &json!(200)));
    let entities = ctx.entities();
    let web = entities.values().find(|e| e.schema == "HdWebResult").unwrap();
    // Requested, then where it ended.
    assert_eq!(web.props["url"], [format!("{base}/news"), format!("{base}/news/")]);
    let chain = headers["redirect_chain"].as_array().unwrap();
    assert_eq!(chain.len(), 1, "{headers}");
    assert_eq!(chain[0]["url"], format!("{base}/news"));
    let status = chain[0]["status"].as_u64().unwrap();
    assert!((301..=308).contains(&status), "{headers}");
    assert_eq!(chain[0]["location"], "/news/");
    let records = warc_records(&file(&ctx, "capture.warc.gz").1);
    let responses = responses(&records);
    assert!(responses[&format!("{base}/news")].http_first_line.starts_with(&format!("HTTP/1.1 {status}")));
    assert!(responses[&format!("{base}/news/")].http_first_line.starts_with("HTTP/1.1 200"));
}

/// The WARC can't be written (its place in the scratch directory is taken by a directory).
#[tokio::test]
async fn warc_failure_falls_back_to_mhtml() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve_site(&browser, article).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("capture.warc.gz")).unwrap();
    let ctx = context(&browser, tmp.path());
    adapter().run(&ctx, input(json!({"url": FINAL}))).await.unwrap();
    browser.close().await;

    assert_eq!(names(&ctx), ["screenshot.png", "page.html", "capture.mhtml", "headers.json", "capture.json"]);
    let mhtml = String::from_utf8_lossy(&file(&ctx, "capture.mhtml").1).into_owned();
    assert!(
        mhtml.contains(&format!("Snapshot-Content-Location: {FINAL}")),
        "{}",
        &mhtml[..mhtml.len().min(400)]
    );
    let manifest = json_file(&ctx, "capture.json");
    assert_eq!((&manifest["archive_format"], &manifest["warc"]), (&json!("mhtml"), &Value::Null));
    assert!(ctx.log_lines().iter().any(|(_, event, _)| event == "capture.warc_failed"));
}

#[tokio::test]
async fn ui003_challenge_is_handed_to_the_operator_before_the_capture() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let solved = Arc::new(AtomicBool::new(false));
    let shown = Arc::clone(&solved);
    serve_site(&browser, move || if shown.load(Ordering::SeqCst) { article() } else { challenge() }).await;
    let tmp = tempfile::tempdir().unwrap();
    let page = browser.sdk_page();
    let ctx = context(&browser, tmp.path()).with_handoff(move |_reason| {
        solved.store(true, Ordering::SeqCst);
        let page = Arc::clone(&page);
        Box::pin(async move {
            page.reload(WaitUntil::Load).await.unwrap();
        })
    });
    adapter().run(&ctx, input(json!({"url": FINAL}))).await.unwrap();
    browser.close().await;

    assert_eq!(ctx.handoffs().len(), 1);
    let manifest = json_file(&ctx, "capture.json");
    assert_eq!(manifest["title"], "Harbour fire: what we know");
    // The document the solved challenge led to, not the challenge `goto` returned.
    assert_eq!(manifest["status"], 200);
    assert!(!String::from_utf8_lossy(&file(&ctx, "page.html").1).contains("Verify you are human"));
    let records = warc_records(&file(&ctx, "capture.warc.gz").1);
    assert_eq!(String::from_utf8_lossy(&responses(&records)[FINAL].body), article());
}

fn submissions(ctx: &FakeContext) -> Vec<Value> {
    ctx.results().into_iter().filter(|r| r.get("service").is_some()).collect()
}

async fn archive_run(
    browser: &FixtureBrowser,
    scratch: &Path,
    server: &ScriptedServer,
    archive_timeout_s: Option<u64>,
) -> (FakeContext, RunSummary) {
    let adapter = CapturePage { spn_poll: Duration::ZERO, ..CapturePage::default() };
    let mut config = adapter.meta().config.clone();
    config.insert("spn_url".to_owned(), json!(SPN));
    if let Some(seconds) = archive_timeout_s {
        config.insert("archive_timeout_s".to_owned(), json!(seconds));
    }
    let ctx = context(browser, scratch).with_config(config).with_proxy_http(&server.url());
    let summary = adapter.run(&ctx, input(json!({"url": FINAL, "archive": true}))).await.unwrap();
    (ctx, summary)
}

#[tokio::test]
async fn evd004_archive_urls_recorded_on_the_manifest() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve_site(&browser, article).await;
    serve_archive_today(&browser, false).await;
    let polls = AtomicUsize::new(0);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let server = ScriptedServer::start(move |request| {
        seen.lock().unwrap().push((request.target.clone(), request.header("accept").map(str::to_owned)));
        if request.target == format!("{SPN}/save/{FINAL}") {
            Reply::ok("<script>spn.watchJob(\"spn2-0a1b2c3d\", \"/_static/\",6000);</script>")
        } else if request.target == format!("{SPN}/save/status/spn2-0a1b2c3d") {
            let doc = if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                json!({"status": "pending"})
            } else {
                json!({"status": "success", "timestamp": "20261010171900", "original_url": FINAL})
            };
            Reply::ok(doc.to_string()).header("content-type", "application/json")
        } else {
            Reply::status(404)
        }
    })
    .await
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, summary) = archive_run(&browser, tmp.path(), &server, None).await;
    browser.close().await;

    let manifest_sha = file(&ctx, "capture.json").0;
    let archives = ctx.archives.lock().unwrap()[&manifest_sha].clone();
    let internet_archive = &archives["internet_archive"];
    assert_eq!(internet_archive["url"], format!("{SPN}/web/20261010171900/{FINAL}"));
    assert_eq!(internet_archive["archived_at"], "2026-10-10T17:19:00Z");
    assert_eq!(archives["archive_today"]["url"], "https://archive.ph/AbCd1");
    assert_eq!(archives["archive_today"]["archived_at"], "2026-10-10T17:20:00Z");
    let submissions = submissions(&ctx);
    let services: Vec<&str> = submissions.iter().map(|s| s["service"].as_str().unwrap()).collect();
    assert_eq!(services, ["internet_archive", "archive_today"]);
    assert!(submissions.iter().all(|s| s["error"].is_null() && s["manifest_sha256"] == manifest_sha));
    assert!(summary.message.contains("archived by 2 of 2"), "{}", summary.message);
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(asked[1..].iter().all(|(_, accept)| accept.as_deref() == Some("application/json")));
}

#[tokio::test]
async fn archive_failures_never_fail_the_capture() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve_site(&browser, article).await;
    serve_archive_today(&browser, true).await;
    let server = ScriptedServer::start(|_request| Reply::status(429)).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, summary) = archive_run(&browser, tmp.path(), &server, Some(2)).await;
    browser.close().await;

    assert!(ctx.archives.lock().unwrap().is_empty());
    let errors: HashMap<String, String> = submissions(&ctx)
        .iter()
        .map(|s| (s["service"].as_str().unwrap().to_owned(), s["error"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(errors["internet_archive"], "Save Page Now: HTTP 429");
    assert!(errors["archive_today"].contains("did not finish"), "{errors:?}");
    assert_eq!(names(&ctx), BUNDLE);
    assert!(summary.message.contains("archived by 0 of 2"), "{}", summary.message);
}

// ---- live canaries (08 §5): run by hand or nightly, never in CI ----

async fn live_context(session: &heimdall_browser::PlaywrightSession, scratch: &Path) -> FakeContext {
    std::fs::create_dir_all(scratch).unwrap();
    let page: Arc<dyn BrowserPage> = Arc::new(session.playwright_page().clone());
    FakeContext::new(&adapter())
        .with_browser(FakeBrowser {
            page,
            profile: "canary/0".to_owned(),
            browser_version: session.browser_version().map(str::to_owned),
        })
        .with_scratch(scratch)
}

/// A stable public page gives a complete bundle with TLS details. On failure, the screenshot of
/// where the run stopped is kept in the temporary directory (10 §5).
#[tokio::test]
#[ignore = "live: example.com"]
async fn canary_example_dot_com() {
    let tmp = tempfile::tempdir().unwrap().keep();
    let session = live_browser(&tmp.join("profile"), true).await.unwrap();
    let ctx = live_context(&session, &tmp.join("scratch")).await;
    let outcome = adapter().run(&ctx, input(json!({"url": "https://example.com/"}))).await;
    if outcome.is_err()
        && let Ok(png) = session.playwright_page().screenshot_png().await
    {
        std::fs::write(tmp.join("stopped.png"), png).unwrap();
    }
    session.close().await;
    outcome.unwrap_or_else(|e| panic!("{e} (see {})", tmp.display()));
    assert_eq!(names(&ctx), BUNDLE);
    let manifest = json_file(&ctx, "capture.json");
    assert_eq!((&manifest["title"], &manifest["archive_format"]), (&json!("Example Domain"), &json!("warc")));
    let headers = json_file(&ctx, "headers.json");
    assert!(headers["tls"]["subject_name"].as_str().is_some_and(|name| !name.is_empty()), "{headers}");
}

/// Both archive services take a submission of a stable public page (EVD-004). archive.today may
/// ask for a CAPTCHA; this canary runs headed and gives the operator two minutes to solve it.
#[tokio::test]
#[ignore = "live: web.archive.org and archive.ph"]
async fn canary_archive_services() {
    let tmp = tempfile::tempdir().unwrap();
    let session = live_browser(&tmp.path().join("profile"), false).await.unwrap();
    let ctx = live_context(&session, &tmp.path().join("scratch"))
        .await
        // A client without a proxy: the canary goes out directly, as the reference's does.
        .with_loopback_http()
        .with_handoff(|_reason| Box::pin(tokio::time::sleep(Duration::from_secs(120))));
    let outcome = adapter().run(&ctx, input(json!({"url": "https://example.com/", "archive": true}))).await;
    session.close().await;
    outcome.unwrap();
    let errors: Vec<(String, Value)> = submissions(&ctx)
        .iter()
        .map(|s| (s["service"].as_str().unwrap().to_owned(), s["error"].clone()))
        .collect();
    assert_eq!(
        errors,
        [("internet_archive".to_owned(), Value::Null), ("archive_today".to_owned(), Value::Null)]
    );
    let archives = ctx.archives.lock().unwrap();
    let archived = archives.values().next().unwrap();
    assert!(
        archived["internet_archive"]["url"].as_str().unwrap().starts_with("https://web.archive.org/web/")
    );
}
