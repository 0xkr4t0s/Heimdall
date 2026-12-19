//! The Python tests of `revimg_yandex/test_adapter.py` that need no browser (08 §2): parsing the
//! recorded pages, the Sites URL, the selector lock and refusing a query that isn't image evidence.
//! The contract tests on headless Chromium are in `heimdall-adapters` (`tests/revimg_yandex.rs`),
//! which may use `heimdall-browser`; the live canary is there too.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use heimdall_adapter_revimg_yandex::{SEL, adapter, parse_sites, sites_url};
use heimdall_adapter_sdk::browser_kit::check_lock;
use heimdall_adapter_sdk::revimg_kit::RevImgInput;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};

const BASE: &str = "https://yandex.com/images/search?cbir_id=1&cbir_page=sites";

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn page(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

fn frame() -> String {
    hex::encode(Sha256::digest(std::fs::read(fixtures().join("2026-10-04_query_eiffel.jpg")).unwrap()))
}

#[test]
fn mv003_parses_the_pages_that_contain_the_image() {
    let evidence = "e".repeat(64);
    let hits = parse_sites(&page("2026-10-04_sites_eiffel.html"), &SEL, &frame(), BASE, Some(&evidence), 50)
        .unwrap();
    assert_eq!(hits.len(), 20);
    let first = &hits[0];
    assert!(first.engine == "yandex" && first.rank == 1 && first.frame_sha256 == frame());
    assert_eq!(first.site_name.as_deref(), Some("pinterest.com"));
    assert!(first.page_title.as_deref().is_some_and(|t| !t.is_empty()));
    assert!(first.page_url.starts_with("https://www.pinterest.com/"));
    assert!(!first.canonical_url.contains("utm_")); // 03 §3: tracking params dropped
    assert!(first.image_url.as_deref().unwrap().starts_with("https://i.pinimg.com/"));
    assert!(first.thumb_url.as_deref().unwrap().starts_with("https://avatars.mds.yandex.net/"));
    assert_eq!((first.width, first.height), (Some(474), Some(877)));
    assert_eq!(first.extra["evidence_sha256"], evidence.as_str());
    assert_eq!(hits.iter().map(|h| h.rank).collect::<Vec<_>>(), (1..=20).collect::<Vec<_>>());
}

#[test]
fn noise_query_still_parses_lazy_rows() {
    let hits = parse_sites(&page("2026-10-04_sites_noise.html"), &SEL, &frame(), BASE, None, 50).unwrap();
    assert_eq!(hits.len(), 20);
    assert!(hits.iter().all(|h| h.match_type == "unknown"));
    assert!(hits.iter().any(|h| h.site_name.as_deref() == Some("dreamstime.com")));
}

#[test]
fn max_results_and_empty_pages() {
    assert_eq!(
        parse_sites(&page("2026-10-04_sites_eiffel.html"), &SEL, &frame(), BASE, None, 5).unwrap().len(),
        5
    );
    assert!(parse_sites("<html><body></body></html>", &SEL, &frame(), BASE, None, 50).unwrap().is_empty());
}

#[test]
fn sites_url_from_the_results_url() {
    let url =
        "https://yandex.com/images/search?rpt=imageview&cbir_id=4716859%2Fabc&cbir_page=search-by-image";
    assert_eq!(
        sites_url(url).unwrap().as_deref(),
        Some("https://yandex.com/images/search?rpt=imageview&cbir_id=4716859%2Fabc&cbir_page=sites")
    );
    assert_eq!(sites_url("https://yandex.com/images/").unwrap(), None);
}

#[test]
fn the_selectors_match_their_lock() {
    assert_eq!(check_lock(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap(), None);
    assert_eq!(SEL.version, 1);
}

#[tokio::test]
async fn rejects_queries_that_are_not_image_evidence_of_the_case() {
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter);
    let input = RevImgInput { image_sha256: "0".repeat(64), max_results: 50 };
    let err = adapter.run(&ctx, input).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("no evidence"), "{}", err.message);

    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("note.txt");
    std::fs::write(&text, "not an image").unwrap();
    let item = ctx.add_evidence(&text, "text/plain", "upload").unwrap();
    let input = RevImgInput { image_sha256: item.reference.sha256.to_string(), max_results: 50 };
    let err = adapter.run(&ctx, input).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("not an image"), "{}", err.message);
    assert_eq!(ctx.tokens(), 0); // rejected before any request
}
