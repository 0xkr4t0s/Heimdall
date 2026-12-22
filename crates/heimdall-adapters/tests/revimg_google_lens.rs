//! `revimg_google_lens` (card A25, MV-003) on headless Chromium: the contract tests of
//! `revimg_google_lens/test_adapter.py`, with saved pages answering Google's URLs, and the live
//! canary. They live here because an adapter crate may not depend on `heimdall-browser` (see
//! `revimg_yandex.rs`).
//!
//! The "Exact matches" page is served from a loopback server instead of `google.com`: its `/goto`
//! links are relative, so the adapter resolves them against that server, whose redirects it reads
//! for real (the browser context's request client isn't covered by `page.route`).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::FutureExt;
use heimdall_adapter_sdk::Adapter;
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapters::revimg_google_lens::{RevImgGoogleLens, adapter, resolve};
use heimdall_browser::testing::{FixtureBrowser, live_browser, try_fixture_browser};
use playwright_rs::protocol::{FulfillOptions, Route};
use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../adapters/heimdall-adapter-revimg-google-lens/tests/fixtures/pages")
}

fn page(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

fn query() -> PathBuf {
    fixtures().join("2026-10-04_query_eiffel.jpg")
}

fn input(max_results: i64) -> RevImgInput {
    RevImgInput { image_sha256: hex::encode(Sha256::digest(std::fs::read(query()).unwrap())), max_results }
}

const START: &str = r#"<!doctype html><title>Google Images</title>
<div aria-label="Search by image" role="button"
  onclick="document.getElementById('up').hidden = false">camera</div>
<div id="up" hidden><span onclick="document.getElementById('file').click()">upload a file</span>
<input id="file" type="file" hidden onchange="location.href='https://www.google.com/search?vsrid=x&udm=26'"></div>"#;
const LENS_NO_EXACT: &str = r#"<!doctype html><title>Google Search</title><div id="search"><div id="rso">
<a href="/search?udm=44">Visual matches</a></div></div>"#;

fn lens(exact_base: &str) -> String {
    format!(
        r#"<!doctype html><title>Google Search</title><div id="search"><div id="rso">
<a href="{exact_base}/search?udm=48&vsrid=x">Exact matches</a></div></div>"#
    )
}

/// The exact matches page, and Google's redirects: the n-th `/goto` link asked for leads to
/// `https://example.org/page-n`.
async fn exact_matches() -> ScriptedServer {
    let asked = AtomicUsize::new(0);
    let exact = page("2026-10-04_exact_eiffel.html");
    ScriptedServer::start(move |request| {
        if request.target.starts_with("/goto") {
            let n = asked.fetch_add(1, Ordering::SeqCst) + 1;
            Reply::status(302).header("Location", &format!("https://example.org/page-{n}"))
        } else if request.target.starts_with("/search?udm=48") {
            Reply::ok(exact.clone()).header("Content-Type", "text/html; charset=utf-8")
        } else {
            Reply::status(200)
        }
    })
    .await
    .unwrap()
}

fn gotos(server: &ScriptedServer) -> usize {
    server.targets().iter().filter(|t| t.starts_with("/goto")).count()
}

/// What answers Google's URLs: the start page, and the Lens results, whose first answer may be
/// another page (a challenge).
async fn google(browser: &FixtureBrowser, lens: String, first_results: Option<String>) {
    let served = Arc::new(AtomicUsize::new(0));
    browser
        .page()
        .inner()
        .route("https://*.google.com/**", move |route: Route| {
            let (served, lens, first) = (served.clone(), lens.clone(), first_results.clone());
            async move {
                let body = if route.request().url().starts_with("https://images.google.com/") {
                    START.to_owned()
                } else if let (0, Some(first)) = (served.fetch_add(1, Ordering::SeqCst), first) {
                    first
                } else {
                    lens
                };
                let options =
                    FulfillOptions::builder().status(200).content_type("text/html").body_string(body).build();
                route.fulfill(Some(options)).await
            }
        })
        .await
        .unwrap();
}

fn context(adapter: &RevImgGoogleLens, browser: &FixtureBrowser) -> FakeContext {
    let ctx = FakeContext::new(adapter).with_page(browser.sdk_page());
    ctx.add_evidence(&query(), "image/jpeg", "upload").unwrap();
    ctx
}

#[tokio::test]
async fn goto_links_resolve_from_the_redirect() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let server = exact_matches().await;
    let resolved = |path: &str| {
        let (url, page) = (format!("{}{path}", server.url()), browser.sdk_page());
        async move { resolve(page.as_ref(), &url).await.unwrap() }
    };
    assert_eq!(resolved("/goto?url=abc").await.as_deref(), Some("https://example.org/page-1"));
    assert_eq!(resolved("/plain").await, None);
    browser.close().await;
}

#[tokio::test]
async fn mv003_contract_upload_exact_matches_capture_and_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let server = exact_matches().await;
    google(&browser, lens(&server.url()), None).await;
    let adapter = adapter();
    let ctx = context(&adapter, &browser);
    let summary = adapter.run(&ctx, input(8)).await.unwrap();
    assert_eq!(summary.results, 8);
    assert_eq!(gotos(&server), 8);
    let hits = ctx.results();
    let captures = ctx.captures();
    let [_shot, html] = captures.as_slice() else { panic!("{} captures", captures.len()) };
    assert!(html.options.source_url.as_deref().unwrap().contains("udm=48"));
    assert_eq!(hits.len(), 8);
    for (i, hit) in hits.iter().enumerate() {
        assert_eq!(hit["page_url"], format!("https://example.org/page-{}", i + 1));
        assert_eq!(hit["match_type"], "exact");
        assert_eq!(hit["engine"], "google_lens");
        assert_eq!(hit["extra"]["evidence_sha256"], html.sha256.as_str());
    }
    assert_eq!(hits[0]["site_name"], "Trip.com");
    assert!(hits[0]["first_seen"].as_str().unwrap().starts_with("2024-11-03T00:00:00"));
    assert_eq!(ctx.tokens(), 1);
    browser.close().await;
}

#[tokio::test]
async fn no_exact_matches_tab_means_zero_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    google(&browser, LENS_NO_EXACT.to_owned(), None).await;
    let adapter = adapter();
    let ctx = context(&adapter, &browser);
    let summary = adapter.run(&ctx, input(50)).await.unwrap();
    assert_eq!(summary.results, 0);
    assert_eq!(ctx.captures().len(), 2);
    browser.close().await;
}

#[tokio::test]
async fn ui003_unusual_traffic_page_is_handed_to_the_operator() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let server = exact_matches().await;
    google(&browser, lens(&server.url()), Some(page("2026-10-04_unusual_traffic.html"))).await;
    let adapter = adapter();
    let pw = browser.page().clone();
    let ctx = context(&adapter, &browser).with_handoff(move |_reason| {
        let pw = pw.clone();
        async move {
            let _ = pw.inner().reload(None).await; // solved: Google sends the browser on to the results
        }
        .boxed()
    });
    let summary = adapter.run(&ctx, input(3)).await.unwrap();
    assert_eq!(ctx.handoffs().len(), 1);
    assert_eq!(summary.results, 3);
    browser.close().await;
}

/// The live canary (08 §5): at least 3 resolved pages for a famous public-domain photo. A fresh
/// profile usually meets Google's reCAPTCHA first: tick it in the browser window (the hand-off is the
/// operator's job); the run goes on after 60 s. A screenshot of where a failed run stopped is kept in
/// a temporary directory, printed in the message.
#[tokio::test]
#[ignore = "live: google.com"]
async fn canary_famous_public_domain_photo() {
    let dir = tempfile::tempdir().unwrap().keep();
    let session = live_browser(&dir.join("profile"), false).await.unwrap();
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(Arc::new(session.playwright_page().clone())).with_handoff(
        |reason| {
            async move {
                #[allow(clippy::print_stdout)] // a canary run by hand
                {
                    println!("\n>>> {reason}\n>>> Solve it in the browser window; continuing in 60 s.");
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            .boxed()
        },
    );
    ctx.add_evidence(&query(), "image/jpeg", "upload").unwrap();
    let outcome = adapter.run(&ctx, input(10)).await;
    let shot = session.playwright_page().screenshot_png().await;
    session.close().await;
    if let Ok(png) = shot {
        std::fs::write(dir.join("stopped.png"), png).unwrap();
    }
    let summary = outcome.unwrap_or_else(|e| panic!("{e}; screenshot in {}", dir.display()));
    assert!(summary.results >= 3, "{}; screenshot in {}", summary.message, dir.display());
}
