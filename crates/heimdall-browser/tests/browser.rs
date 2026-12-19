//! Real Chromium through Playwright (08 §3 Browser adapters): the browser_kit tests of
//! `tests/unit/test_browser.py` against the session's page, and the runtime's side of
//! `tests/integration/test_browser.py` (leased persistent profiles, the version on the run, the
//! live-view address, recycling). The runner's side of those tests (a browser run through a job)
//! is `heimdall-worker`'s, which holds both the runner and this runtime.
//!
//! The pages are `tests/fixtures/*.html` (the reference's `tests/fixtures/browser`), served on
//! loopback. A test passes without running where no browser can start, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1`; see `heimdall_browser::testing`. The runtime tests also need
//! the test Redis.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use heimdall_adapter_sdk::browser_kit::{BrowserPage, Selectors, WaitOptions, capture_page, wait_for_ready};
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, BrowserSession, ErrorClass, RunContext, RunSummary,
};
use heimdall_browser::liveview;
use heimdall_browser::testing::{FixtureServer, serve_fixtures, test_executable, try_fixture_browser};
use heimdall_browser::{BrowserRuntime, BrowserStart};
use heimdall_core::{Settings, new_id};
use heimdall_egress::ResolvedRoute;
use redis::aio::ConnectionManager;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    AdapterMeta::from_toml(
        "name = \"fixture_engine\"\nversion = \"1.0.0\"\nkind = \"browser\"\ntitle = \"Fixture engine\"\n\
         source_key = \"fixture\"\n",
    )
    .unwrap()
});

struct Engine;

#[async_trait]
impl Adapter for Engine {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, _ctx: &dyn RunContext, _input: CaseInput) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn sel() -> Selectors {
    Selectors::from_yaml(
        "version: 1\nverified_at: 2026-10-04\nconsent: ['button:has-text(\"Accept all\")']\n\
         challenge: ['form#captcha', 'text=/unusual traffic/i']\n",
    )
    .unwrap()
}

fn fast() -> WaitOptions {
    WaitOptions { poll: Duration::from_millis(100), ..WaitOptions::default() }
}

async fn site() -> FixtureServer {
    serve_fixtures(fixtures()).await.unwrap()
}

// ---------- browser_kit against real Chromium ----------

#[tokio::test]
async fn results_ready_and_page_captured() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page());
    browser.page().goto(&format!("{}/results.html", site.base)).await.unwrap();
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    let capture = capture_page(&ctx).await.unwrap();
    browser.close().await;
    assert_eq!(capture.screenshot.mime, "image/png");
    assert_eq!(capture.html_ref.mime, "text/html");
    let html = ctx.blob(capture.html_ref.sha256.as_str()).unwrap();
    assert!(String::from_utf8_lossy(&html).contains("https://example.org/b"));
    assert_eq!(capture.html.as_bytes(), html);
    let sources: Vec<_> = ctx.captures().into_iter().map(|c| c.options.source_url).collect();
    assert_eq!(sources, vec![Some(format!("{}/results.html", site.base)); 2]);
    assert!(ctx.handoffs().is_empty());
}

#[tokio::test]
async fn consent_is_dismissed() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page());
    browser.page().goto(&format!("{}/consent.html", site.base)).await.unwrap();
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    browser.close().await;
    assert!(ctx.log_lines().iter().any(|(_, event, _)| event == "browser.consent_dismissed"));
}

#[tokio::test]
async fn ui003_challenge_hands_off_then_resumes_on_the_solved_page() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let page = browser.page().clone();
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page()).with_handoff(move |_reason| {
        let page = page.clone();
        async move {
            page.evaluate("solve()").await.unwrap();
        }
        .boxed()
    });
    browser.page().goto(&format!("{}/challenge.html", site.base)).await.unwrap();
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    browser.close().await;
    let handoffs = ctx.handoffs();
    assert_eq!(handoffs.len(), 1);
    assert!(handoffs[0].contains("challenge.html"));
}

#[tokio::test]
async fn unsolved_challenge_raises_after_max_handoffs() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page()).with_handoff(|_| async {}.boxed());
    browser.page().goto(&format!("{}/challenge.html", site.base)).await.unwrap();
    let options = WaitOptions {
        max_handoffs: 2,
        settle: Duration::from_millis(500),
        poll: Duration::from_millis(100),
        ..WaitOptions::default()
    };
    let err = wait_for_ready(&ctx, &sel(), "#results", options).await.unwrap_err();
    browser.close().await;
    assert_eq!(err.class, ErrorClass::ChallengeRequired);
    assert_eq!(ctx.handoffs().len(), 2);
}

#[tokio::test]
async fn results_that_never_appear_time_out() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page());
    browser.page().goto(&format!("{}/blank.html", site.base)).await.unwrap();
    let options = WaitOptions { timeout: Duration::from_secs(1), ..fast() };
    let err = wait_for_ready(&ctx, &sel(), "#results", options).await.unwrap_err();
    browser.close().await;
    assert_eq!(err.class, ErrorClass::Timeout);
}

#[tokio::test]
async fn core005_wait_stops_on_cancellation() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page());
    browser.page().goto(&format!("{}/blank.html", site.base)).await.unwrap();
    ctx.cancelled.set();
    let err = wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap_err();
    browser.close().await;
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
}

#[tokio::test]
async fn ui003_a_challenge_that_clears_after_resume_is_not_handed_off_again() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let page = browser.page().clone();
    let ctx = FakeContext::new(&Engine).with_page(browser.sdk_page()).with_handoff(move |_| {
        let page = page.clone();
        async move {
            page.evaluate("setTimeout(solve, 1500)").await.unwrap();
        }
        .boxed()
    });
    browser.page().goto(&format!("{}/challenge.html", site.base)).await.unwrap();
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    browser.close().await;
    assert_eq!(ctx.handoffs().len(), 1);
}

#[tokio::test]
async fn offline_fixture_browser_refuses_the_internet() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let err = browser.page().goto("https://example.org/").await.unwrap_err();
    assert_eq!(browser.browser_version().map(|v| v.starts_with("chromium ")), Some(true));
    browser.close().await;
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert!(
        err.message.starts_with("Error: ") && err.message.contains("ERR_INTERNET_DISCONNECTED"),
        "{}",
        err.message
    );
}

#[tokio::test]
async fn playwright_selectors_work_on_the_page() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let site = site().await;
    let page = browser.page();
    page.goto(&format!("{}/challenge.html", site.base)).await.unwrap();
    assert!(page.is_visible("text=/unusual traffic/i").await.unwrap());
    assert!(page.is_visible("form#captcha").await.unwrap());
    assert!(!page.is_visible("#results").await.unwrap()); // hidden
    assert!(!page.is_visible("#nothing-here").await.unwrap()); // no wait for a missing element
    page.goto(&format!("{}/consent.html", site.base)).await.unwrap();
    page.click("button:has-text(\"Accept all\")").await.unwrap();
    assert!(page.content().await.unwrap().contains("<html"));
    assert!(page.url().ends_with("/consent.html"));
    let png = page.screenshot_png().await.unwrap();
    browser.close().await;
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
}

// ---------- the runtime: leased persistent profiles ----------

async fn redis() -> ConnectionManager {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

/// A runtime on its own profiles directory, as the browser worker would run it but headless and
/// without Chromium's sandbox (GitHub's runners restrict the user namespaces it needs; the image
/// runs it sandboxed, ADR-0012). `None` where no browser can start.
async fn runtime(profiles: &Path) -> Option<BrowserRuntime> {
    try_fixture_browser(true).await?.close().await;
    let mut settings = Settings::default();
    settings.browser.profiles_dir = profiles.to_owned();
    settings.browser.headless = true;
    settings.browser.sandbox = false;
    settings.browser.lease_wait_s = 1.0;
    settings.browser.live_view_host = Some("10.9.8.7".to_owned());
    Some(BrowserRuntime::new(&settings, redis().await).with_executable(test_executable()))
}

fn direct() -> ResolvedRoute {
    ResolvedRoute { label: "direct".to_owned(), proxy: None, locale: None, timezone: None }
}

fn start<'a>(source_key: &'a str, route: &'a ResolvedRoute, run_id: &'a str) -> BrowserStart<'a> {
    BrowserStart { source_key, min_profiles: 1, route, run_id, run_s: 60.0 }
}

async fn eval(session: &Arc<heimdall_browser::PlaywrightSession>, js: &str) -> serde_json::Value {
    session.playwright_page().evaluate(js).await.unwrap()
}

#[tokio::test]
async fn browser_run_uses_a_leased_persistent_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(rt) = runtime(tmp.path()).await else { return };
    let site = site().await;
    let key = format!("fixture-{}", new_id().to_lowercase());
    let route = direct();
    let run1 = new_id();

    let lease = rt.start(start(&key, &route, &run1)).await.unwrap();
    assert_eq!(lease.session.profile(), format!("{key}/0"));
    assert!(lease.session.browser_version().unwrap().starts_with("chromium ")); // NFR-012
    let address = liveview::lookup(&redis().await, &run1).await.unwrap().unwrap();
    assert_eq!((address.host.as_str(), address.port), ("10.9.8.7", 5900));
    assert_eq!(address.profile, format!("{key}/0"));
    assert_eq!(rt.pool.leased_by(&lease.profile).await.unwrap().as_deref(), Some(run1.as_str()));
    lease.session.page().goto(&format!("{}/results.html", site.base)).await.unwrap();
    eval(&lease.session, "localStorage.setItem('remember', 'from run 1')").await;
    let profile = lease.profile.clone();
    rt.finish(lease, true, None, true).await.unwrap();
    assert_eq!(rt.pool.leased_by(&profile).await.unwrap(), None); // released
    assert_eq!(liveview::lookup(&redis().await, &run1).await.unwrap(), None); // gone with the browser
    assert_eq!(rt.pool.stats(&profile).await.unwrap().runs, 1);

    let run2 = new_id();
    let lease = rt.start(start(&key, &route, &run2)).await.unwrap();
    lease.session.page().goto(&format!("{}/results.html", site.base)).await.unwrap();
    let remembered = eval(&lease.session, "localStorage.getItem('remember')").await;
    rt.finish(lease, true, None, false).await.unwrap(); // cancelled: not counted
    assert_eq!(remembered, "from run 1"); // same profile, kept state
    assert_eq!(rt.pool.stats(&profile).await.unwrap().runs, 1);
}

#[tokio::test]
async fn nfr009_the_route_sets_locale_and_timezone() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(rt) = runtime(tmp.path()).await else { return };
    let site = site().await;
    let key = format!("fixture-{}", new_id().to_lowercase());
    let route = ResolvedRoute {
        label: "vpn-de".to_owned(),
        proxy: None,
        locale: Some("de-DE".to_owned()),
        timezone: Some("Europe/Berlin".to_owned()),
    };
    let run = new_id();
    let lease = rt.start(start(&key, &route, &run)).await.unwrap();
    lease.session.page().goto(&format!("{}/blank.html", site.base)).await.unwrap();
    let seen = eval(
        &lease.session,
        "() => [navigator.language, Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.webdriver, innerWidth]",
    )
    .await;
    rt.finish(lease, true, None, true).await.unwrap();
    assert_eq!(seen, serde_json::json!(["de-DE", "Europe/Berlin", false, 1440]));
}

#[tokio::test]
async fn blocked_recycles_the_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(rt) = runtime(tmp.path()).await else { return };
    let key = format!("fixture-{}", new_id().to_lowercase());
    let route = direct();
    let run = new_id();
    let lease = rt.start(start(&key, &route, &run)).await.unwrap();
    let profile = lease.profile.clone();
    rt.finish(lease, false, Some("Blocked"), true).await.unwrap();
    let archived: Vec<String> = std::fs::read_dir(tmp.path().join(".archive"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(archived.len(), 1);
    assert!(archived[0].starts_with(&format!("{key}-0-")));
    assert!(profile.path.is_dir());
    assert_eq!(rt.pool.stats(&profile).await.unwrap().runs, 0);
    assert_eq!(rt.pool.leased_by(&profile).await.unwrap(), None);
}

#[tokio::test]
async fn a_browser_that_wont_start_releases_its_lease() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(rt) = runtime(tmp.path()).await else { return };
    let rt = rt.with_executable(Some(PathBuf::from("/nonexistent/chrome")));
    let key = format!("fixture-{}", new_id().to_lowercase());
    let route = direct();
    let run = new_id();
    let err = rt.start(start(&key, &route, &run)).await.err().unwrap();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert!(err.message.starts_with("browser failed to start: "), "{}", err.message);
    let profile = rt.pool.store.get(&key, 0).unwrap();
    assert_eq!(rt.pool.leased_by(&profile).await.unwrap(), None);
    assert_eq!(liveview::lookup(&redis().await, &run).await.unwrap(), None);
}

#[tokio::test]
async fn an_unusable_proxy_is_refused_before_a_profile_is_held() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(rt) = runtime(tmp.path()).await else { return };
    let key = format!("fixture-{}", new_id().to_lowercase());
    let route = ResolvedRoute {
        label: "tor".to_owned(),
        proxy: Some("socks5://u:p@tor:9050".to_owned()),
        locale: None,
        timezone: None,
    };
    let run = new_id();
    let err = rt.start(start(&key, &route, &run)).await.err().unwrap();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert_eq!(rt.pool.leased_by(&rt.pool.store.get(&key, 0).unwrap()).await.unwrap(), None);
}
