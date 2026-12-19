//! The reference's `revimg_google_lens/test_adapter.py`, redone: parsing on the recorded pages,
//! hits, and the adapter's contract against a scripted page standing in for Google (the reference
//! routes real Chromium to saved pages; the Playwright calls themselves are tested against real
//! Chromium in `heimdall-browser`'s `tests/page_calls.rs`, including the `/goto` redirect read).
//! The reference's live canary needs a real browser profile and an operator; an adapter crate can't
//! reach a real browser (see the README).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::{context, crate_dir, page_text};
use heimdall_adapter_revimg_google_lens::{SEL, adapter, parse_exact, to_hit};
use heimdall_adapter_sdk::browser_kit::check_lock;
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use heimdall_adapter_sdk::{Adapter, AdapterKind, ErrorClass};
use heimdall_geoint_types::datetime::PyDateTime;
use serde_json::{Value, json};

const BASE: &str = "https://www.google.com/search?udm=48&vsrid=x";
const START: &str = "https://images.google.com/";
const READY: &str = "[aria-label=\"Search by image\"]";
const UPLOAD: &str = "text=/upload a file/i";
const RESULTS: &str = "#search, #rso";
const EXACT_TAB: &str = "a:has-text(\"Exact matches\")";
const ITEM: &str = "#rso a[href^=\"/goto\"]";
const CHALLENGE: &str = "text=/detected unusual traffic/i";

fn frame() -> String {
    let raw = std::fs::read(crate_dir().join("tests/fixtures/pages/2026-10-04_query_eiffel.jpg")).unwrap();
    heimdall_core::canonical::sha256_hex(&raw)
}

fn nov_3_2024() -> PyDateTime {
    PyDateTime::parse("2024-11-03T00:00:00Z").unwrap()
}

// ---- parsing the recorded pages ----

#[test]
fn mv003_parses_exact_matches() {
    let matches = parse_exact(&page_text("@2026-10-04_exact_eiffel.html"), &SEL, BASE, 100).unwrap();
    assert_eq!(matches.len(), 60);
    let first = &matches[0];
    assert!(first.goto.starts_with("https://www.google.com/goto?url="));
    assert!(first.page_title.as_deref().unwrap().starts_with("The Eiffel Tower: An Iconic Symbol"));
    assert_eq!(first.site_name.as_deref(), Some("Trip.com"));
    assert_eq!(first.published, Some(nov_3_2024()));
    assert_eq!((first.width, first.height), (Some(1079), Some(1438)));
    let wiki = &matches[1];
    assert_eq!(wiki.site_name.as_deref(), Some("Wikipedia"));
    assert_eq!(wiki.published, None);
    assert_eq!((wiki.width, wiki.height), (Some(330), Some(550)));
}

#[test]
fn noise_query_and_limits() {
    let matches = parse_exact(&page_text("@2026-10-04_exact_noise.html"), &SEL, BASE, 50).unwrap();
    assert_eq!(matches.len(), 50); // the default max_results
    assert!(matches.iter().any(|m| m.site_name.as_deref() == Some("Flickr")));
    assert!(parse_exact("<html><body><div id=rso></div></body></html>", &SEL, BASE, 50).unwrap().is_empty());
}

#[test]
fn hits_are_exact_matches_with_first_seen() {
    let m = &parse_exact(&page_text("@2026-10-04_exact_eiffel.html"), &SEL, BASE, 50).unwrap()[0];
    let e = "e".repeat(64);
    let hit =
        to_hit(m, "https://www.trip.com/moments/detail/x/?utm_source=g", 1, &frame(), Some(&e)).unwrap();
    assert_eq!((hit.engine.as_str(), hit.match_type.as_str()), ("google_lens", "exact"));
    assert_eq!(hit.first_seen, Some(nov_3_2024()));
    assert_eq!(hit.canonical_url, "https://www.trip.com/moments/detail/x");
    assert_eq!(Value::Object(hit.extra), json!({"evidence_sha256": e}));
}

#[test]
fn selectors_match_their_lock_and_the_manifest_is_the_reference() {
    assert_eq!(check_lock(&crate_dir()).unwrap(), None);
    let meta = adapter().meta().clone();
    assert_eq!(meta.name, "revimg_google_lens");
    assert_eq!(meta.kind, AdapterKind::Browser);
    assert_eq!(meta.rate_limit.per_seconds, 30.0);
}

// ---- contract: the adapter against a scripted Google ----

fn google(lens_visible: &[&str], extra: Value) -> Value {
    let mut s = json!({
        "start": "blank",
        "pages": {
            "blank": {"url": "about:blank", "html": "<html></html>"},
            "start": {"url": START, "html": "s", "visible": [READY]},
            "menu": {"url": START, "html": "m", "visible": [READY, UPLOAD]},
            "lens": {"url": "https://www.google.com/search?vsrid=x&udm=26", "html": "l", "visible": lens_visible},
            "exact": {"url": BASE, "html": "@2026-10-04_exact_eiffel.html", "visible": [RESULTS, ITEM]},
            "sorry": {"url": "https://www.google.com/sorry/index", "html": "@2026-10-04_unusual_traffic.html",
                      "visible": [CHALLENGE]},
        },
        "goto": {START: "start"},
        "clicks": {format!("start|{READY}"): "menu", format!("lens|{EXACT_TAB}"): "exact"},
        "chooser": {format!("menu|{UPLOAD}"): "lens"},
        "evidence_mime": "image/jpeg",
    });
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    s
}

#[tokio::test(start_paused = true)]
async fn mv003_contract_upload_exact_matches_capture_and_results() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, page) = context(&adapter(), &google(&[RESULTS, EXACT_TAB], json!({})), dir.path());
    let input = RevImgInput { image_sha256: frame(), max_results: 8 };
    let summary = adapter().run(&ctx, input).await.unwrap();
    assert_eq!(summary.results, 8);
    let requests = page.calls().iter().filter(|c| c[0] == "request").count();
    assert_eq!(requests, 8);
    let hits = ctx.results();
    assert_eq!(hits[0]["page_url"], "https://example.org/page-1");
    assert_eq!(hits[1]["page_url"], "https://example.org/page-2");
    assert!(hits.iter().all(|h| h["match_type"] == "exact" && h["engine"] == "google_lens"));
    assert_eq!(hits[0]["site_name"], "Trip.com");
    assert_eq!(hits[0]["first_seen"], "2024-11-03T00:00:00Z");
    let captures = ctx.captures();
    assert_eq!(captures.len(), 2);
    assert!(captures[1].options.source_url.as_deref().unwrap().contains("udm=48"));
    assert!(hits.iter().all(|h| h["extra"]["evidence_sha256"] == captures[1].sha256.as_str()));
    assert_eq!(ctx.tokens(), 1);
}

#[tokio::test(start_paused = true)]
async fn no_exact_matches_tab_means_zero_results() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, page) = context(&adapter(), &google(&[RESULTS], json!({})), dir.path());
    let summary = adapter().run(&ctx, RevImgInput { image_sha256: frame(), max_results: 50 }).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (0, 2));
    assert_eq!(ctx.captures().len(), 2);
    assert!(!page.calls().iter().any(|c| c[0] == "request"));
}

#[tokio::test(start_paused = true)]
async fn ui003_unusual_traffic_page_is_handed_to_the_operator() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = google(
        &[RESULTS, EXACT_TAB],
        json!({"chooser": {format!("menu|{UPLOAD}"): "sorry"}, "handoff": {"sorry": "lens"}}),
    );
    let (ctx, _page) = context(&adapter(), &scenario, dir.path());
    let summary = adapter().run(&ctx, RevImgInput { image_sha256: frame(), max_results: 3 }).await.unwrap();
    assert_eq!(ctx.handoffs().len(), 1);
    assert_eq!(summary.results, 3);
}

#[tokio::test(start_paused = true)]
async fn only_images_of_the_case_are_searched() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = google(&[RESULTS, EXACT_TAB], json!({"evidence_mime": "video/mp4"}));
    let (ctx, page) = context(&adapter(), &scenario, dir.path());
    let err = adapter().run(&ctx, RevImgInput { image_sha256: frame(), max_results: 3 }).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(page.calls().is_empty() && ctx.tokens() == 0);
}

#[tokio::test(start_paused = true)]
async fn a_bad_page_url_ends_the_run_as_the_reference_crashes() {
    let dir = tempfile::tempdir().unwrap();
    let scenario =
        google(&[RESULTS, EXACT_TAB], json!({"redirects": [{"status": 302, "location": "http://"}]}));
    let (ctx, _page) = context(&adapter(), &scenario, dir.path());
    let ctx = Arc::new(ctx);
    let run = {
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move {
            adapter().run(ctx.as_ref(), RevImgInput { image_sha256: frame(), max_results: 3 }).await
        })
    };
    let panic = run.await.unwrap_err().into_panic();
    let text = panic.downcast_ref::<String>().unwrap();
    assert!(text.starts_with("ValidationError: 1 validation error for RevImgHit\npage_url\n"), "{text}");
}
