//! `revimg_yandex` (card A24, MV-003) on headless Chromium: the contract tests of
//! `revimg_yandex/test_adapter.py`, with the saved pages answering Yandex's URLs through
//! `page.route(...)` in an offline browser, and the live canary.
//!
//! They live here because an adapter crate may not depend on `heimdall-browser`; this catalogue
//! (layer 4) may. A test passes without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI); see `heimdall_browser::testing`.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures::FutureExt;
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use heimdall_adapters::revimg_yandex::{RevImgYandex, adapter};
use heimdall_browser::testing::{FixtureBrowser, live_browser, try_fixture_browser};
use playwright_rs::protocol::{FulfillOptions, Route};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/heimdall-adapter-revimg-yandex/tests/fixtures")
}

fn page(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

fn query() -> PathBuf {
    fixtures().join("2026-10-04_query_eiffel.jpg")
}

fn frame() -> String {
    hex::encode(Sha256::digest(std::fs::read(query()).unwrap()))
}

const START: &str = r#"<!doctype html><title>Yandex Images</title>
<button aria-label="Image search">Image search</button>
<input type="file"
  onchange="location.href='/images/search?rpt=imageview&cbir_id=1%2Fx&cbir_page=search-by-image'">"#;
const CAPTCHA: &str =
    r#"<!doctype html><title>Are you not a robot?</title><div class="CheckboxCaptcha">I'm not a robot</div>"#;

/// `_late_list`: the list items replace a loading placeholder after `delay_ms`, longer than the
/// scroll loop's patience, so only the explicit wait for the list finds them.
fn late_list(html: &str, delay_ms: u64) -> String {
    let start = html.find(r#"<ul class="CbirSites-Items""#).unwrap();
    let end = start + html[start..].find("</ul>").unwrap() + "</ul>".len();
    let script = format!(
        "<script>setTimeout(() => {{ document.getElementById('placeholder').remove(); \
         const t = document.getElementById('late'); t.replaceWith(t.content.cloneNode(true)); }}, {delay_ms})</script>"
    );
    let placeholder = r#"<div id="placeholder" class="CbirSitesSkeleton">loading</div>"#;
    format!(
        r#"{}{placeholder}<template id="late">{}</template>{script}{}"#,
        &html[..start],
        &html[start..end],
        &html[end..]
    )
}

/// `_frame_then_placeholders`: the Sites frame shows, then disappears after 1 s, leaving the
/// recorded loading placeholders.
fn frame_then_placeholders(html: &str) -> String {
    let at = html.find("<body").unwrap();
    let body_end = at + html[at..].find('>').unwrap() + 1;
    let frame = r#"<div id="frame" class="CbirSitesPage">Sites</div>"#;
    let script = "<script>setTimeout(() => document.getElementById('frame').remove(), 1000)</script>";
    format!("{}{frame}{script}{}", &html[..body_end], &html[body_end..])
}

fn without_list(html: &str) -> String {
    let start = html.find(r#"<ul class="CbirSites-Items""#).unwrap();
    let end = start + html[start..].find("</ul>").unwrap() + "</ul>".len();
    format!("{}{}", &html[..start], &html[end..])
}

/// What answers Yandex's URLs: the Sites page, the results page (asked each time), or the start page.
#[derive(Clone)]
struct Yandex {
    results: Arc<dyn Fn() -> String + Send + Sync>,
    sites: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Yandex {
    fn new(results: impl Fn() -> String + Send + Sync + 'static, sites: String) -> Self {
        Self { results: Arc::new(results), sites: Arc::new(move || sites.clone()) }
    }

    async fn serve(self, browser: &FixtureBrowser) {
        browser
            .page()
            .inner()
            .route("https://yandex.com/**", move |route: Route| {
                let this = self.clone();
                async move {
                    let url = route.request().url().to_owned();
                    let body = if url.contains("cbir_page=sites") {
                        (this.sites)()
                    } else if url.contains("cbir_page=") {
                        (this.results)()
                    } else {
                        START.to_owned()
                    };
                    let options = FulfillOptions::builder()
                        .status(200)
                        .content_type("text/html")
                        .body_string(body)
                        .build();
                    route.fulfill(Some(options)).await
                }
            })
            .await
            .unwrap();
    }
}

fn context(adapter: &RevImgYandex, browser: &FixtureBrowser) -> FakeContext {
    let ctx = FakeContext::new(adapter).with_page(browser.sdk_page());
    ctx.add_evidence(&query(), "image/jpeg", "upload").unwrap();
    ctx
}

fn input(max_results: i64) -> RevImgInput {
    RevImgInput { image_sha256: frame(), max_results }
}

#[tokio::test]
async fn mv003_contract_upload_sites_capture_and_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    Yandex::new(|| page("2026-10-04_results_eiffel.html"), page("2026-10-04_sites_eiffel.html"))
        .serve(&browser)
        .await;
    let adapter = adapter();
    let ctx = context(&adapter, &browser);
    let summary = adapter.run(&ctx, input(10)).await.unwrap();
    assert_eq!(summary.results, 10);
    let results = ctx.results.lock().unwrap().clone();
    assert_eq!(results.len(), 10);
    assert!(results.iter().all(|r| r["engine"] == "yandex"));
    {
        let captures = ctx.captures.lock().unwrap();
        let [shot, html] = captures.as_slice() else { panic!("{} captures", captures.len()) };
        assert_eq!(shot.options.mime.as_deref(), Some("image/png"));
        assert_eq!(html.options.mime.as_deref(), Some("text/html"));
        assert!(html.options.source_url.as_deref().unwrap().contains("cbir_page=sites"));
        assert!(results.iter().all(|r| r["extra"]["evidence_sha256"] == Value::String(html.sha256.clone())));
    }
    assert_eq!(ctx.tokens(), 1); // one search, one rate-limit token
    assert_eq!(ctx.progress_calls.lock().unwrap().last().unwrap().0, 100.0);
    browser.close().await;
}

#[tokio::test]
async fn waits_for_a_sites_list_that_renders_late() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let slow = late_list(&page("2026-10-04_sites_eiffel.html"), 5000);
    Yandex::new(|| page("2026-10-04_results_eiffel.html"), slow).serve(&browser).await;
    let adapter = adapter();
    let ctx = context(&adapter, &browser);
    let summary = adapter.run(&ctx, input(5)).await.unwrap();
    assert_eq!(summary.results, 5);
    browser.close().await;
}

#[tokio::test]
async fn placeholders_that_never_clear_fail_as_unavailable_not_as_no_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let stuck = frame_then_placeholders(&page("2026-10-04_sites_still_loading.html"));
    assert!(stuck.contains(r#"id="frame""#));
    let loads = Arc::new(AtomicUsize::new(0));
    let counted = loads.clone();
    let yandex = Yandex {
        results: Arc::new(|| page("2026-10-04_results_eiffel.html")),
        sites: Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            stuck.clone()
        }),
    };
    yandex.serve(&browser).await;
    let adapter = adapter().with_list_timeout(Duration::from_secs(1));
    let ctx = context(&adapter, &browser);
    let err = adapter.run(&ctx, input(50)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert!(err.message.contains("loading placeholders"), "{}", err.message);
    assert_eq!(loads.load(Ordering::SeqCst), 2); // one reload before giving up
    assert!(ctx.results.lock().unwrap().is_empty());
    browser.close().await;
}

#[tokio::test]
async fn a_loaded_page_without_matches_is_zero_results() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let empty = without_list(&page("2026-10-04_sites_eiffel.html"));
    Yandex::new(|| page("2026-10-04_results_eiffel.html"), empty).serve(&browser).await;
    let adapter = adapter();
    let ctx = context(&adapter, &browser);
    let summary = adapter.run(&ctx, input(50)).await.unwrap();
    assert_eq!(summary.results, 0);
    assert_eq!(ctx.captures.lock().unwrap().len(), 2);
    browser.close().await;
}

#[tokio::test]
async fn ui003_captcha_is_handed_to_the_operator() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let solved = Arc::new(AtomicBool::new(false));
    let seen = solved.clone();
    Yandex::new(
        move || {
            if seen.load(Ordering::SeqCst) {
                page("2026-10-04_results_eiffel.html")
            } else {
                CAPTCHA.to_owned()
            }
        },
        page("2026-10-04_sites_eiffel.html"),
    )
    .serve(&browser)
    .await;
    let adapter = adapter();
    let pw = browser.page().clone();
    let ctx = context(&adapter, &browser).with_handoff(move |_reason| {
        let (solved, pw) = (solved.clone(), pw.clone());
        async move {
            solved.store(true, Ordering::SeqCst);
            let _ = pw.inner().reload(None).await;
        }
        .boxed()
    });
    let summary = adapter.run(&ctx, input(3)).await.unwrap();
    assert_eq!(ctx.handoffs.lock().unwrap().len(), 1);
    assert_eq!(summary.results, 3);
    browser.close().await;
}

/// The live canary (08 §5): at least 3 pages for a famous public-domain photo. Run by hand on the
/// owner's machine, never in CI. On failure the captured page and a screenshot of where the run
/// stopped are kept in a temporary directory, printed in the message.
#[tokio::test]
#[ignore = "live: yandex.com"]
async fn canary_famous_public_domain_photo() {
    let dir = tempfile::tempdir().unwrap().keep();
    let session = live_browser(&dir.join("profile"), false).await.unwrap();
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(Arc::new(session.playwright_page().clone()));
    ctx.add_evidence(&query(), "image/jpeg", "upload").unwrap();
    let outcome = adapter.run(&ctx, input(20)).await;
    let shot =
        heimdall_adapter_sdk::browser_kit::BrowserPage::screenshot_png(session.playwright_page()).await;
    session.close().await;
    if let Ok(png) = shot {
        std::fs::write(dir.join("stopped.png"), png).unwrap();
    }
    let summary = outcome.unwrap_or_else(|e| panic!("{e}; screenshot in {}", dir.display()));
    if summary.results < 3 {
        for capture in ctx.captures.lock().unwrap().iter() {
            let suffix = if capture.options.mime.as_deref() == Some("image/png") { "png" } else { "html" };
            if let Some(bytes) = ctx.blob(&capture.sha256) {
                std::fs::write(dir.join(format!("captured.{suffix}")), bytes).unwrap();
            }
        }
    }
    assert!(summary.results >= 3, "{}; captured page in {}", summary.message, dir.display());
}
