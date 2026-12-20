//! The pure tests of `capture_page/test_adapter.py` that the parity fixtures don't already cover,
//! and the selectors' lock. Whole runs: `tests/parity.rs` (a scripted page) and
//! `crates/heimdall-adapters/tests/capture_page.rs` (headless Chromium).
#![allow(clippy::unwrap_used)]

mod common;

use heimdall_adapter_capture_page::{
    CaptureInput, CapturePage, Exchange, SEL, warc_request_headers, warc_response_headers,
};
use heimdall_adapter_sdk::{Adapter, AdapterInput};
use serde_json::json;

const FINAL: &str = "https://example.org/news/harbour-fire";

#[test]
fn the_selectors_match_their_lock() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(heimdall_adapter_sdk::browser_kit::check_lock(dir).unwrap(), None);
    assert_eq!(SEL.challenge.len(), 6);
    assert_eq!(SEL.at_str("archive_today.snapshot_time").unwrap(), "time[itemprop=\"pubdate\"]");
}

#[test]
fn the_manifest_is_a_noisy_capable_browser_adapter() {
    let adapter = CapturePage::default();
    let meta = adapter.meta();
    assert_eq!((meta.name.as_str(), meta.kind.as_str()), ("capture_page", "browser"));
    for key in [
        "load_timeout_s",
        "settle_s",
        "max_scrolls",
        "warc_max_mb",
        "spn_url",
        "archive_today_url",
        "archive_timeout_s",
    ] {
        assert!(meta.config.contains_key(key), "{key}");
    }
}

#[test]
fn warc_headers_describe_the_stored_body_and_drop_session_material() {
    let pairs = |raw: &[(&str, &str)]| raw.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let ex = Exchange {
        url: format!("{FINAL}?a=1"),
        method: "GET".to_owned(),
        request_headers: pairs(&[(":authority", "example.org"), ("Cookie", "sid=secret"), ("Accept", "*/*")]),
        status: 200,
        status_text: "OK".to_owned(),
        response_headers: pairs(&[
            ("Content-Encoding", "gzip"),
            ("Content-Length", "10"),
            ("Set-Cookie", "a=1"),
        ]),
        body: Some(b"decoded body".to_vec()),
        seen_at: common::datetime("2026-10-10T00:00:00+00:00"),
        post_data: None,
    };
    let resp = warc_response_headers(&ex);
    assert_eq!(resp.get_header("Content-Encoding"), None);
    assert_eq!(resp.get_header("Content-Length"), Some("12"));
    assert_eq!(resp.get_header("Set-Cookie"), Some("a=1")); // what the server sent stays
    let req = warc_request_headers(&ex).unwrap();
    assert!(req.to_str().starts_with("GET /news/harbour-fire?a=1 HTTP/1.1\r\n"), "{}", req.to_str());
    assert_eq!((req.get_header("Cookie"), req.get_header(":authority")), (None, None));
    assert_eq!(req.get_header("Host"), Some("example.org"));
}

#[test]
fn input_refuses_internal_hosts_and_archive_is_noisy() {
    for url in
        ["http://10.0.0.5/", "http://redis:6379/", "http://127.0.0.1:8080/api", "http://printer.local/"]
    {
        let errors = CaptureInput::validate(&json!({"url": url})).unwrap_err();
        assert_eq!(errors.len(), 1, "{url}");
        assert!(errors[0].msg.starts_with("Value error, refusing "), "{url}: {}", errors[0].msg);
    }
    let adapter = CapturePage::default();
    let plain = CaptureInput::validate(&json!({"url": FINAL})).unwrap();
    assert_eq!(plain, CaptureInput { url: FINAL.to_owned(), archive: false });
    assert!(!adapter.noisy(&plain));
    assert!(adapter.noisy(&CaptureInput::validate(&json!({"url": FINAL, "archive": true})).unwrap()));
}
