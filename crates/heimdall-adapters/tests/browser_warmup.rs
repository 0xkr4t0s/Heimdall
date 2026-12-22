//! `browser_warmup` (card A22, UI-003) on headless Chromium: the contract test of
//! `browser_warmup/test_adapter.py` on a saved page, and the live canary. They live here because an
//! adapter crate may not depend on `heimdall-browser` (see `revimg_yandex.rs`).
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput};
use heimdall_adapters::browser_warmup::{WarmupInput, adapter};
use heimdall_browser::testing::{live_browser, serve_fixtures, try_fixture_browser};
use serde_json::json;

#[tokio::test]
async fn opens_the_start_page_and_waits_for_the_operator() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let server =
        serve_fixtures(Path::new(env!("CARGO_MANIFEST_DIR")).join("../heimdall-browser/tests/fixtures"))
            .await
            .unwrap();
    let start = format!("{}/consent.html", server.base);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (log, page) = (seen.clone(), browser.page().clone());
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(browser.sdk_page()).with_handoff(move |_reason| {
        log.lock().unwrap().push(page.inner().url());
        async {}.boxed()
    });
    let input = WarmupInput::validate(&json!({"adapter": "revimg_yandex", "start_url": start})).unwrap();
    let summary = adapter.run(&ctx, input).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [start]);
    assert!(ctx.handoffs()[0].contains("revimg_yandex"));
    assert_eq!(ctx.results().len(), 1);
    assert_eq!(summary.results, 1);
    browser.close().await;
}

/// The live canary (08 §5): the real browser, launched with the worker's options, opens a stable
/// public page and hands it over; the stand-in operator resumes at once.
#[tokio::test]
#[ignore = "live: example.com"]
async fn canary_opens_a_public_page() {
    let dir = tempfile::tempdir().unwrap();
    let session = live_browser(&dir.path().join("profile"), true).await.unwrap();
    let titles = Arc::new(Mutex::new(Vec::new()));
    let (log, page) = (titles.clone(), session.playwright_page().clone());
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(Arc::new(session.playwright_page().clone())).with_handoff(
        move |_reason| {
            let (log, page) = (log.clone(), page.clone());
            async move {
                let title = page.inner().title().await.unwrap();
                log.lock().unwrap().push(title);
            }
            .boxed()
        },
    );
    let input =
        WarmupInput::validate(&json!({"adapter": "revimg_yandex", "start_url": "https://example.com/"}))
            .unwrap();
    let outcome = adapter.run(&ctx, input).await;
    session.close().await;
    assert_eq!(outcome.unwrap().results, 1);
    assert_eq!(*titles.lock().unwrap(), ["Example Domain"]);
}
