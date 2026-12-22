//! The Python tests of `browser_warmup/test_adapter.py`, redone on the SDK's `FakeContext` (04 §8,
//! 08 §2). The stand-in page of `common` takes the place of the fixture page in headless Chromium.
//! The live canary (a real Chromium opening example.com) needs `heimdall-browser`, which an adapter
//! crate may not depend on; it stays with the adapter canaries on the owner's machine.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::StandInPage;
use heimdall_adapter_browser_warmup::{HANDOFF_TIMEOUT_S, WarmupInput, WarmupResult, adapter};
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext};
use heimdall_adapter_sdk::{Adapter, AdapterInput, AdapterKind, DynAdapter, ErrorClass, RunContext};
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn ui003_borrows_the_target_adapters_browser() {
    let warmup = adapter();
    assert_eq!(
        Adapter::browser_of(&warmup, &WarmupInput::new("revimg_yandex")),
        Some("revimg_yandex".to_owned())
    );
    let valid = warmup.validate_input(&json!({"adapter": "revimg_yandex"})).unwrap();
    assert_eq!(DynAdapter::browser_of(&warmup, &valid), Some("revimg_yandex".to_owned()));
    assert_eq!(Adapter::meta(&warmup).kind, AdapterKind::Browser);
    assert_eq!(Adapter::meta(&warmup).name, "browser_warmup");
}

#[test]
fn ui003_adapter_name_is_validated() {
    let errors = WarmupInput::validate(&json!({"adapter": "../etc"})).unwrap_err();
    assert_eq!(errors[0].to_string(), "adapter: String should match pattern '^[a-z0-9_]{1,80}$'");
}

#[tokio::test]
async fn ui003_opens_the_start_page_and_waits_for_the_operator() {
    let page = StandInPage::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (page_for_operator, seen_by_operator) = (page.clone(), seen.clone());
    let ctx = FakeContext::new(&adapter()).with_page(page.clone()).with_handoff(move |_reason| {
        seen_by_operator.lock().unwrap().push(page_for_operator.url());
        Box::pin(async {})
    });
    let input = WarmupInput::validate(
        &json!({"adapter": "revimg_yandex", "start_url": "http://127.0.0.1:8000/consent.html"}),
    )
    .unwrap();
    let summary = Adapter::run(&adapter(), &ctx, input).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), ["http://127.0.0.1:8000/consent.html"]);
    assert!(ctx.handoffs()[0].contains("revimg_yandex"));
    let results: Vec<WarmupResult> =
        ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    assert_eq!(results, [WarmupResult { profile: "fixture/0".to_owned() }]);
    assert_eq!(summary.results, 1);
    assert_eq!(summary.message, "warmed up fixture/0");
}

#[tokio::test]
async fn ui003_names_the_leased_profile_and_stops_when_cancelled() {
    let page = StandInPage::new();
    let browser =
        FakeBrowser { page: page.clone(), profile: "revimg_yandex/3".to_owned(), browser_version: None };
    let ctx = Arc::new(FakeContext::new(&adapter()).with_browser(browser));
    let summary = Adapter::run(&adapter(), ctx.as_ref(), WarmupInput::new("revimg_yandex")).await.unwrap();
    assert!(page.visited().is_empty(), "no start page, no navigation");
    assert_eq!(
        ctx.handoffs(),
        ["Warm up the revimg_yandex profile (revimg_yandex/3): accept any consent screens and do one \
          search by hand, then resume."]
    );
    assert_eq!(summary.message, "warmed up revimg_yandex/3");

    let ctx = FakeContext::new(&adapter()).with_page(StandInPage::new());
    ctx.cancelled().set();
    let summary = Adapter::run(&adapter(), &ctx, WarmupInput::new("web_search")).await.unwrap();
    assert_eq!(summary.message, "cancelled before the warm-up was finished");
    assert_eq!((summary.results, ctx.results().len(), ctx.handoffs().len()), (0, 0, 1));
    assert_eq!(HANDOFF_TIMEOUT_S, 1800);
}

#[tokio::test]
async fn ui003_a_page_that_fails_to_open_fails_the_run_before_the_hand_off() {
    let page = StandInPage::failing(ErrorClass::Timeout, "the page did not load in time");
    let ctx = FakeContext::new(&adapter()).with_page(page);
    let input =
        WarmupInput::validate(&json!({"adapter": "web_search", "start_url": "https://example.com"})).unwrap();
    let error = Adapter::run(&adapter(), &ctx, input).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::Timeout);
    assert!(ctx.handoffs().is_empty());
}

#[tokio::test]
async fn ti004_an_onion_start_page_opens_over_tor_only() {
    let url = format!("http://{}.onion/", "a".repeat(56));
    let page = StandInPage::new();
    let ctx = FakeContext::new(&adapter()).with_page(page.clone());
    let input = WarmupInput::validate(&json!({"adapter": "web_search", "start_url": url})).unwrap();
    let error = Adapter::run(&adapter(), &ctx, input).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::NotConfigured);
    assert!(page.visited().is_empty() && ctx.handoffs().is_empty());
}
