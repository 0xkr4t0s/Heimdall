//! The page calls browser adapter cards added to the SDK's `BrowserPage` (ADR-0046), against real
//! Chromium: card A25's file-chooser upload, `wait_for`, `wait_for_load_state` and the redirect read
//! of `/goto` links (`revimg_google_lens`'s `test_goto_links_resolve_from_the_redirect`).
//!
//! Pages are served on loopback. A test passes without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (see `heimdall_browser::testing`).
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use heimdall_adapter_sdk::browser_kit::{BrowserPage, RequestAnswer, WaitUntil};
use heimdall_browser::testing::try_fixture_browser;

const UPLOAD: &str = r#"<!doctype html><title>Upload</title>
<span id="pick" onclick="document.getElementById('file').click()">upload a file</span>
<input id="file" type="file" hidden
  onchange="document.title = this.files[0].name; document.getElementById('done').hidden = false">
<div id="done" hidden>uploaded</div>"#;

struct Site {
    base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn site() -> Site {
    let app = axum::Router::new()
        .route("/upload", get(|| async { Html(UPLOAD) }))
        .route(
            "/goto",
            get(|| async {
                (StatusCode::FOUND, [(header::LOCATION, "https://destination.example/page")]).into_response()
            }),
        )
        .route("/plain", get(|| async { "plain" }));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Site { base, task }
}

#[tokio::test]
async fn goto_links_resolve_from_the_redirect_without_following_it() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let page = browser.page();
    let goto = format!("{}/goto?url=abc", site.base);
    assert_eq!(
        page.request_without_redirects(&goto, Duration::from_secs(15)).await.unwrap(),
        RequestAnswer { status: 302, location: Some("https://destination.example/page".to_owned()) }
    );
    let plain = format!("{}/plain", site.base);
    assert_eq!(
        page.request_without_redirects(&plain, Duration::from_secs(15)).await.unwrap(),
        RequestAnswer { status: 200, location: None }
    );
    browser.close().await;
}

#[tokio::test]
async fn a_file_chooser_upload_and_the_waits() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let page = browser.page();
    page.goto_until(&format!("{}/upload", site.base), WaitUntil::DomContentLoaded).await.unwrap();
    page.wait_for_load_state(WaitUntil::DomContentLoaded).await.unwrap();
    assert!(!page.wait_for_visible("#done", Duration::from_millis(300)).await.unwrap());

    let file = tempfile::Builder::new().suffix(".jpg").tempfile().unwrap();
    std::fs::write(file.path(), b"not really a jpeg").unwrap();
    page.upload_via_file_chooser("text=/upload a file/i", file.path(), Duration::from_secs(15))
        .await
        .unwrap();
    assert!(page.wait_for_visible("#done", Duration::from_secs(5)).await.unwrap());
    let title = browser.page().evaluate("document.title").await.unwrap();
    assert_eq!(title, file.path().file_name().unwrap().to_string_lossy().as_ref());

    // Clicking something that opens no chooser: Playwright's timeout.
    let err =
        page.upload_via_file_chooser("#done", file.path(), Duration::from_millis(500)).await.unwrap_err();
    assert_eq!(err.class, heimdall_adapter_sdk::ErrorClass::Timeout, "{err}");
    browser.close().await;
}
