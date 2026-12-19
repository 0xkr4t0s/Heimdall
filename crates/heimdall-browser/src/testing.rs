//! The browser test kit (04 §8): port of `fixture_browser`, `serve_fixtures` and `live_browser` from
//! `adapters/testing.py`.
//!
//! [`fixture_browser`] is a headless Chromium page for browser contract tests: wrap its session in
//! the SDK's `FakeContext::with_page` and point it at [`serve_fixtures`]. Offline (the default),
//! every request that isn't to loopback, `data:`, `about:` or `blob:` is aborted, so a saved page
//! can't reach the real site (08 §2.4). Production runs get their browser from the runtime;
//! adapters never launch one.
//!
//! Chromium comes from the Playwright driver's browser install (`playwright-rs`' bundled driver:
//! `npx playwright-core@<driver version> install chromium chromium-headless-shell`). On a machine
//! whose Chromium is another build, `HEIMDALL_TEST_CHROMIUM` names the executable to launch.
//! [`try_fixture_browser`] lets a test pass without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI), as the store's test kit does for Postgres.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use heimdall_adapter_sdk::BrowserSession;
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_core::config::BrowserSettings;
use heimdall_egress::ResolvedRoute;
use playwright_rs::LaunchOptions;
use playwright_rs::protocol::{Browser, Playwright};

use crate::session::{PlaywrightPage, PlaywrightSession, open_session};

const LOCAL: [&str; 5] = ["http://127.0.0.1", "http://localhost", "data:", "about:", "blob:"];

/// The Chromium a test launches instead of the driver's (`HEIMDALL_TEST_CHROMIUM`).
pub fn test_executable() -> Option<PathBuf> {
    std::env::var_os("HEIMDALL_TEST_CHROMIUM").filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn required() -> bool {
    std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").is_ok_and(|v| v == "1")
}

/// A browser for a test. Call [`FixtureBrowser::close`] at the end.
pub struct FixtureBrowser {
    pub session: Arc<PlaywrightSession>,
    browser: Option<Browser>,
    playwright: Playwright,
}

impl FixtureBrowser {
    pub fn page(&self) -> &PlaywrightPage {
        self.session.playwright_page()
    }

    /// The page as the SDK's trait object, for `FakeContext::with_page`.
    pub fn sdk_page(&self) -> Arc<dyn BrowserPage> {
        Arc::new(self.session.playwright_page().clone())
    }

    pub fn browser_version(&self) -> Option<&str> {
        self.session.browser_version()
    }

    pub async fn close(self) {
        self.session.close().await;
        if let Some(b) = &self.browser {
            let _ = b.close().await;
        }
        let _ = self.playwright.shutdown().await;
    }
}

/// `fixture_browser(offline=...)`: a headless Chromium with a fresh context and page.
pub async fn fixture_browser(offline: bool) -> Result<FixtureBrowser, playwright_rs::Error> {
    let pw = Playwright::launch().await?;
    let mut options = LaunchOptions::default().headless(true);
    if let Some(exe) = test_executable() {
        options = options.executable_path(exe.to_string_lossy().into_owned());
    }
    let browser = match pw.chromium().launch_with_options(options).await {
        Ok(b) => b,
        Err(e) => {
            let _ = pw.shutdown().await;
            return Err(e);
        }
    };
    let made = async {
        let context = browser.new_context().await?;
        if offline {
            context
                .route("**/*", |route| async move {
                    if LOCAL.iter().any(|p| route.request().url().starts_with(p)) {
                        route.continue_(None).await
                    } else {
                        route.abort(Some("internetdisconnected")).await
                    }
                })
                .await?;
        }
        let page = context.new_page().await?;
        Ok::<_, playwright_rs::Error>((context, page))
    }
    .await;
    match made {
        Ok((context, page)) => {
            let version = Some(format!("chromium {}", browser.version()));
            let session = PlaywrightSession::from_parts(page, context, "fixture/0".to_owned(), version, None);
            Ok(FixtureBrowser { session: Arc::new(session), browser: Some(browser), playwright: pw })
        }
        Err(e) => {
            let _ = browser.close().await;
            let _ = pw.shutdown().await;
            Err(e)
        }
    }
}

/// [`fixture_browser`], or `None` (the test passes without running) when no browser can start
/// here. With `HEIMDALL_TEST_REQUIRE_SERVICES=1` a browser that can't start fails the test.
pub async fn try_fixture_browser(offline: bool) -> Option<FixtureBrowser> {
    match fixture_browser(offline).await {
        Ok(b) => Some(b),
        Err(e) if required() => panic!("no browser for the test: {e}"),
        Err(e) => {
            tracing::warn!(error = %e, "no browser here; test skipped");
            None
        }
    }
}

/// `live_browser(profile_dir, headless=...)`: for live canaries only (`#[ignore = "live: …"]`,
/// never in CI): a real Chromium on a throwaway profile over the direct route, launched with the
/// browser worker's options.
pub async fn live_browser(
    profile_dir: &Path,
    headless: bool,
) -> Result<PlaywrightSession, heimdall_core::AdapterError> {
    let settings = BrowserSettings { headless, ..BrowserSettings::default() };
    let route = ResolvedRoute { label: "direct".to_owned(), proxy: None, locale: None, timezone: None };
    let session =
        open_session(profile_dir, "canary/0", &route, &settings, test_executable().as_ref()).await?;
    Ok(session)
}

/// `serve_fixtures(directory)`: serves the directory on 127.0.0.1 (allowed offline) until dropped.
pub struct FixtureServer {
    pub base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve_fixtures(directory: impl Into<PathBuf>) -> std::io::Result<FixtureServer> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let base = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let app = axum::Router::new().fallback_service(tower_http::services::ServeDir::new(directory.into()));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(FixtureServer { base, task })
}
