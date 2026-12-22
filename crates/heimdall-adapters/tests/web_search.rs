//! `web_search` (card A27, GEO-023) on headless Chromium: the contract tests of
//! `web_search/test_adapter.py`, with the saved pages answering the engine's and the result sites'
//! URLs through `page.route(...)` in an offline browser, and the live canary.
//!
//! They live here because an adapter crate may not depend on `heimdall-browser`; this catalogue
//! (layer 4) may. A test passes without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI); see `heimdall_browser::testing`.
//!
//! The handlers here route by host pattern, never `**/*`: the adapter's request guard uses that
//! pattern and removes it when it is done.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use heimdall_adapters::web_search::{WebSearchInput, adapter};
use heimdall_browser::testing::{FixtureBrowser, live_browser, try_fixture_browser};
use playwright_rs::protocol::{FulfillOptions, Request, Route};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const QUERY: &str = "\"Café Sperl\" Gumpendorfer";
const ENGINE: &str = "https://html.duckduckgo.com/**";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/heimdall-adapter-web-search/tests/fixtures")
}

fn page(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

fn results_page() -> String {
    page("2026-12-18_results_cafe_sperl.html")
}

/// What a site answers: status, extra headers, HTML body.
#[derive(Clone)]
struct Answer {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

fn html(body: impl Into<String>) -> Answer {
    Answer { status: 200, headers: HashMap::new(), body: body.into() }
}

fn status(status: u16, body: &str) -> Answer {
    Answer { status, ..html(body) }
}

fn redirect(to: &str) -> Answer {
    Answer {
        status: 302,
        headers: HashMap::from([("location".to_owned(), to.to_owned())]),
        body: String::new(),
    }
}

/// Answers every URL under `pattern` with what `answer` gives.
async fn serve(browser: &FixtureBrowser, pattern: &str, answer: impl Fn() -> Answer + Send + Sync + 'static) {
    let answer = Arc::new(answer);
    browser
        .page()
        .inner()
        .route(pattern, move |route: Route| {
            let answer = answer();
            async move {
                let options = FulfillOptions::builder()
                    .status(answer.status)
                    .headers(answer.headers)
                    .content_type("text/html; charset=utf-8")
                    .body_string(answer.body)
                    .build();
                route.fulfill(Some(options)).await
            }
        })
        .await
        .unwrap();
}

/// Every request the page makes, in order (`page.on("request", …)`).
async fn record_requests(browser: &FixtureBrowser) -> Arc<Mutex<Vec<String>>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    browser
        .page()
        .inner()
        .on_request(move |request: Request| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(request.url().to_owned());
                Ok(())
            }
        })
        .await
        .unwrap();
    asked
}

fn input(max_results: i64, read: i64) -> WebSearchInput {
    WebSearchInput { max_results, read, ..WebSearchInput::new(QUERY) }
}

fn context(browser: &FixtureBrowser) -> FakeContext {
    FakeContext::new(&adapter()).with_page(browser.sdk_page())
}

fn hits(ctx: &FakeContext) -> Vec<Value> {
    ctx.results.lock().unwrap().iter().filter(|r| r.get("engine").is_some()).cloned().collect()
}

/// The pages read, by rank.
fn read(ctx: &FakeContext) -> HashMap<i64, Value> {
    let results = ctx.results.lock().unwrap();
    results
        .iter()
        .filter(|r| r.get("chars").is_some())
        .map(|r| (r["rank"].as_i64().unwrap(), r.clone()))
        .collect()
}

fn error(page: &Value) -> String {
    page["error"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn every_run_is_noisy_and_the_adapter_is_a_browser_adapter() {
    let adapter = adapter();
    assert!(adapter.noisy(&WebSearchInput::new("x"))); // the terms go to a third party (06 §4)
    let meta = adapter.meta();
    assert_eq!(meta.kind.as_str(), "browser");
    assert_eq!(meta.source_key, "duckduckgo");
    let limit = &meta.rate_limit;
    assert_eq!((limit.rate, limit.per_seconds, limit.burst, limit.concurrency), (1.0, 20.0, 1, 1));
}

#[tokio::test]
async fn geo023_contract_search_capture_and_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let asked = record_requests(&browser).await;
    serve(&browser, ENGINE, || html(results_page())).await;
    let ctx = context(&browser);
    let summary = adapter()
        .run(&ctx, WebSearchInput { region: Some("at-de".to_owned()), ..input(3, 0) })
        .await
        .unwrap();
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked[0], "https://html.duckduckgo.com/html/?q=%22Caf%C3%A9+Sperl%22+Gumpendorfer&kl=at-de");
    assert_eq!((summary.results, summary.evidence), (3, 2));
    let results = ctx.results.lock().unwrap().clone();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|r| r["engine"] == "duckduckgo"));
    {
        let captures = ctx.captures.lock().unwrap();
        let [shot, html] = captures.as_slice() else { panic!("{} captures", captures.len()) };
        assert_eq!(shot.options.mime.as_deref(), Some("image/png"));
        assert_eq!(html.options.mime.as_deref(), Some("text/html"));
        assert_eq!(html.options.source_url.as_deref(), Some(asked[0].as_str()));
        assert!(results.iter().all(|r| r["evidence_sha256"] == Value::String(html.sha256.clone())));
    }
    assert_eq!(ctx.tokens(), 1); // one search, one rate-limit token
    assert!(ctx.entities().is_empty()); // listed results stay out of the graph
    assert_eq!(ctx.progress_calls.lock().unwrap().last().unwrap().0, 100.0);
    // Nothing but the results page was opened: no result link is followed without read mode.
    assert!(
        asked.iter().filter(|u| u.starts_with("http")).all(|u| u.contains(".duckduckgo.com/")),
        "{asked:?}"
    );
    browser.close().await;
}

#[tokio::test]
async fn a_page_that_says_no_results_is_zero_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve(&browser, ENGINE, || html(page("2026-12-18_no_results.html"))).await;
    let ctx = context(&browser);
    let summary = adapter()
        .run(&ctx, WebSearchInput { read: 3, ..WebSearchInput::new("zxqvjw kpfmhh 99817") })
        .await
        .unwrap();
    assert_eq!(summary.results, 0);
    assert!(ctx.results.lock().unwrap().is_empty());
    assert_eq!(ctx.captures.lock().unwrap().len(), 2);
    browser.close().await;
}

#[tokio::test]
async fn ui003_challenge_is_handed_to_the_operator() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let solved = Arc::new(AtomicBool::new(false));
    let seen = solved.clone();
    serve(&browser, ENGINE, move || {
        html(if seen.load(Ordering::SeqCst) { results_page() } else { page("2026-12-18_anomaly.html") })
    })
    .await;
    let pw = browser.page().clone();
    let ctx = context(&browser).with_handoff(move |_reason| {
        let (solved, pw) = (solved.clone(), pw.clone());
        Box::pin(async move {
            solved.store(true, Ordering::SeqCst);
            let _ = pw.inner().reload(None).await;
        })
    });
    let summary = adapter().run(&ctx, input(2, 0)).await.unwrap();
    let handoffs = ctx.handoffs.lock().unwrap().clone();
    assert_eq!(handoffs.len(), 1);
    assert!(handoffs[0].contains("Challenge"), "{handoffs:?}");
    assert_eq!(summary.results, 2);
    assert_eq!(ctx.captures.lock().unwrap().len(), 2); // only the real results page became evidence
    browser.close().await;
}

/// Seen live from a datacenter exit: a bare "If this persists, please email us" page.
#[tokio::test]
async fn an_outright_refusal_is_blocked_not_zero_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve(&browser, ENGINE, || html(page("2026-12-18_refused.html"))).await;
    let ctx = context(&browser);
    let err = adapter().run(&ctx, input(10, 0)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::Blocked);
    assert!(err.message.contains("refused this exit"), "{}", err.message);
    assert!(ctx.results.lock().unwrap().is_empty());
    assert!(ctx.captures.lock().unwrap().is_empty());
    assert!(ctx.handoffs.lock().unwrap().is_empty());
    browser.close().await;
}

#[tokio::test]
async fn read_mode_keeps_the_visible_text_of_result_pages_as_text_evidence() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let asked = record_requests(&browser).await;
    serve(&browser, ENGINE, || html(results_page())).await;
    serve(&browser, "https://en.wikipedia.org/**", || {
        html("<title>Café Sperl - Wikipedia</title><p>A café in Vienna.</p>")
    })
    .await;
    serve(&browser, "https://www.cafesperl.at/**", || html(page("page_cafe_sperl.html"))).await;
    let ctx = context(&browser);
    let summary = adapter().run(&ctx, input(5, 2)).await.unwrap();
    assert_eq!(browser.page().url(), "about:blank"); // the profile isn't left on a result site

    let read = read(&ctx);
    assert_eq!(hits(&ctx).len(), 5);
    let mut ranks: Vec<_> = read.keys().copied().collect();
    ranks.sort_unstable();
    assert_eq!(ranks, [1, 2]);
    assert_eq!((summary.results, summary.evidence), (7, 4));
    assert!(summary.message.contains("read 2 of 2"), "{}", summary.message);
    assert_eq!(ctx.tokens(), 1); // reading takes no search token

    let cafe = &read[&2];
    assert_eq!(cafe["error"], Value::Null);
    assert_eq!(cafe["final_url"], "https://www.cafesperl.at/?utm_source=ddg&utm_medium=organic");
    assert_eq!(cafe["title"], "Café Sperl | Wiener Kaffeehaus seit 1880");
    assert_eq!(cafe["truncated"], false);
    let sha = cafe["text_sha256"].as_str().unwrap().to_owned();
    {
        let captures = ctx.captures.lock().unwrap();
        let captured = captures.iter().find(|c| c.sha256 == sha).unwrap();
        assert_eq!(captured.options.mime.as_deref(), Some("text/plain"));
        assert_eq!(
            captured.options.source_url.as_ref(),
            cafe["final_url"].as_str().map(str::to_owned).as_ref()
        );
        assert_eq!(captured.options.original_name.as_deref(), Some("02-www.cafesperl.at.txt"));
    }
    let text = String::from_utf8(ctx.blob(&sha).unwrap()).unwrap();
    assert!(text.starts_with("Café Sperl | Wiener Kaffeehaus seit 1880\n\n"), "{text}");
    assert!(text.contains("Gumpendorfer Straße 11, 1060 Wien") && text.contains("Öffnungszeiten"));
    assert!(!text.contains("hidden promotional") && !text.contains("not visible text")); // only what shows
    assert!(!text.contains("\n\n\n"));
    assert_eq!(cafe["chars"].as_u64().unwrap(), text.chars().count() as u64);

    // The read page is in the graph with its text as proof (GRAPH-001); listed-only results are not.
    let entities = ctx.entities();
    let web: Vec<_> = entities.values().filter(|e| e.schema == "HdWebResult").collect();
    let docs: HashMap<_, _> =
        entities.values().filter(|e| e.schema == "HyperText").map(|e| (e.id.clone(), e)).collect();
    assert_eq!((web.len(), docs.len()), (2, 2));
    let sperl = web.iter().find(|e| e.props["canonicalUrl"] == ["https://www.cafesperl.at/"]).unwrap();
    assert_eq!(sperl.props["engines"], ["duckduckgo"]);
    assert_eq!(docs[&sperl.props["proof"][0]].props["contentHash"], [sha]);
    // The page's sub-resource on an internal host was refused before it left the browser.
    assert!(asked.lock().unwrap().iter().any(|u| u == "https://tiles.internal/pixel.gif"));
    browser.close().await;
}

/// 06 §8: a result link, a redirect or a script's navigation that points into the platform's own
/// network is refused before the request is sent; the run goes on with the other pages. A local
/// server stands in for an internal service and must never be reached.
#[tokio::test]
async fn internal_addresses_are_never_opened() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let reached = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let log = reached.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = vec![0; 200];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            log.lock().unwrap().push(buf[..n].to_vec());
            let reply = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<p>internal secret</p>";
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let results =
        results_page().replace("https://www.openstreetmap.org/node/1234567890", &format!("{local}/admin"));
    assert!(results.contains(&format!("{local}/admin")));
    serve(&browser, "https://html.duckduckgo.com/html/**", move || html(results.clone())).await;
    let to = format!("{local}/redirected");
    serve(&browser, "https://en.wikipedia.org/**", move || redirect(&to)).await; // into the internal network
    let script = format!("<title>t</title><p>moving</p><script>location.href = '{local}/scripted'</script>");
    serve(&browser, "https://www.cafesperl.at/**", move || html(script.clone())).await;
    let public = format!(
        r#"<title>ok</title><p>public page</p><img src="{local}/pixel.gif"><iframe src="http://redis:6379/"></iframe>"#
    );
    serve(&browser, "https://www.wien.info/**", move || html(public.clone())).await;

    let ctx = context(&browser);
    let summary = adapter().run(&ctx, input(5, 4)).await.unwrap();
    let read = read(&ctx);
    let mut ranks: Vec<_> = read.keys().copied().collect();
    ranks.sort_unstable();
    assert_eq!(ranks, [1, 2, 3, 4]);
    assert_eq!(read[&1]["text_sha256"], Value::Null); // the redirect
    assert!(error(&read[&1]).contains("internal address (127.0.0.1)"), "{}", read[&1]);
    assert_eq!(read[&2]["text_sha256"], Value::Null); // the script
    assert!(error(&read[&2]).contains("internal address"), "{}", read[&2]);
    assert_eq!(read[&3]["error"], Value::Null, "{}", read[&3]); // the public page, minus its internal parts
    assert!(read[&3]["text_sha256"].is_string());
    assert_eq!(read[&4]["url"], format!("{local}/admin")); // the link itself
    assert!(error(&read[&4]).contains("non-public address"), "{}", read[&4]);
    assert!(reached.lock().unwrap().is_empty()); // no request got as far as the internal service
    assert!(
        !ctx.blobs.lock().unwrap().values().any(|b| String::from_utf8_lossy(b).contains("internal secret"))
    );
    assert!(summary.message.contains("read 1 of 4"), "{}", summary.message);
    assert_eq!(summary.evidence, 3);
    server.abort();
    browser.close().await;
}

#[tokio::test]
async fn pages_that_cannot_be_read_are_reported_and_skipped() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    serve(&browser, ENGINE, || html(results_page())).await;
    serve(&browser, "https://en.wikipedia.org/**", || status(403, "<p>Forbidden</p>")).await;
    serve(&browser, "https://www.cafesperl.at/**", || html(r#"<div id="challenge-form">Verify</div>"#)).await;
    serve(&browser, "https://www.wien.info/**", || html("<title>Empty</title><body></body>")).await;
    serve(&browser, "https://www.openstreetmap.org/**", || html(format!("<p>{}</p>", "word ".repeat(100))))
        .await;
    // www.falter.at is left to the offline browser, which aborts it.
    let adapter = adapter();
    let mut config = FakeContext::new(&adapter).config;
    config.insert("read_max_chars".to_owned(), Value::from(40));
    let ctx = context(&browser).with_config(config);
    let summary = adapter.run(&ctx, input(5, 5)).await.unwrap();
    let read = read(&ctx);
    assert_eq!(error(&read[&1]), "HTTP 403");
    assert!(error(&read[&2]).contains("challenge page"), "{}", read[&2]);
    assert!(ctx.handoffs.lock().unwrap().is_empty()); // skipped, not handed over
    assert_eq!(error(&read[&3]), "the page shows no text");
    assert_eq!(read[&4]["error"], Value::Null);
    assert_eq!(read[&4]["truncated"], true);
    assert!(read[&4]["chars"].as_i64().unwrap() <= 41); // cut at the cap
    assert!(error(&read[&5]).starts_with("could not open"), "{}", read[&5]);
    assert!(summary.message.contains("read 1 of 5"), "{}", summary.message);
    assert_eq!(summary.results, 10);
    browser.close().await;
}

/// The live canary (08 §5): at least 3 results for a famous landmark, one of them on Wikipedia,
/// and one page read. Run by hand from the operator's exit, never in CI. On failure the captured
/// page and a screenshot of where the run stopped are kept in a temporary directory.
#[tokio::test]
#[ignore = "live: html.duckduckgo.com"]
async fn canary_a_well_known_place() {
    let dir = tempfile::tempdir().unwrap().keep();
    let session = live_browser(&dir.join("profile"), false).await.unwrap();
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(Arc::new(session.playwright_page().clone()));
    let outcome =
        adapter.run(&ctx, WebSearchInput { read: 1, ..WebSearchInput::new("\"Eiffel Tower\" Paris") }).await;
    let shot = BrowserPage::screenshot_png(session.playwright_page()).await;
    session.close().await;
    if let Ok(png) = shot {
        std::fs::write(dir.join("stopped.png"), png).unwrap();
    }
    let summary = outcome.unwrap_or_else(|e| panic!("{e}; screenshot in {}", dir.display()));
    let hits = hits(&ctx);
    if hits.len() < 3 {
        for capture in ctx.captures.lock().unwrap().iter().take(2) {
            let suffix = if capture.options.mime.as_deref() == Some("image/png") { "png" } else { "html" };
            if let Some(bytes) = ctx.blob(&capture.sha256) {
                std::fs::write(dir.join(format!("captured.{suffix}")), bytes).unwrap();
            }
        }
    }
    assert!(hits.len() >= 3, "{}; captured page in {}", summary.message, dir.display());
    assert!(hits.iter().any(|h| h["site_name"].as_str().unwrap_or_default().ends_with("wikipedia.org")));
    assert!(!read(&ctx).is_empty());
}
