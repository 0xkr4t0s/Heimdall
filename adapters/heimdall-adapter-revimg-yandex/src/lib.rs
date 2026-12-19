//! `revimg_yandex` (MV-003, card A24): reverse image search on Yandex Images through its web UI
//! (04 §5.3). Port of `backend/heimdall/adapters/revimg_yandex/`.
//!
//! Flow: open Yandex Images → upload the query image → wait for the search-by-image page (a CAPTCHA
//! is handed to the operator) → open its "Sites" page (pages that contain the image) → scroll for
//! more → capture the page as evidence → parse the hits from that same HTML.

pub mod parse;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, Selectors, WaitOptions, WaitUntil, capture_page, pause_default, wait_for_ready,
};
use heimdall_adapter_sdk::revimg_kit::{RevImgInput, query_image};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, cancelled, emit_result,
};
use serde_json::Value;
use tokio::time::Instant;

pub use parse::{ENGINE, parse_sites, sites_url};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The DOM knowledge, a copy of the reference's `selectors.yaml` (its lock is beside it).
pub const SELECTORS_YAML: &str = include_str!("../selectors.yaml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("revimg_yandex's adapter.toml is valid")
});

/// `SEL`: the adapter's selectors.
pub static SEL: LazyLock<Selectors> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    Selectors::from_yaml(SELECTORS_YAML).expect("revimg_yandex's selectors.yaml is valid")
});

/// `MAX_SCROLLS`.
pub const MAX_SCROLLS: usize = 10;
/// `LIST_TIMEOUT_S`: how long the Sites list may keep showing loading placeholders, per attempt.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(45);

/// What the catalogue holds.
pub fn adapter() -> RevImgYandex {
    RevImgYandex { list_timeout: LIST_TIMEOUT }
}

/// The adapter. Its result is the SDK's `RevImgHit`.
#[derive(Debug, Clone)]
pub struct RevImgYandex {
    list_timeout: Duration,
}

impl RevImgYandex {
    /// Another `LIST_TIMEOUT_S`, as the reference's tests patch it.
    #[must_use]
    pub fn with_list_timeout(mut self, timeout: Duration) -> Self {
        self.list_timeout = timeout;
        self
    }
}

fn config_str(ctx: &dyn RunContext, key: &str) -> String {
    match ctx.config().get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[async_trait]
impl Adapter for RevImgYandex {
    type Input = RevImgInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: RevImgInput) -> Result<RunSummary, AdapterError> {
        let sel = &*SEL;
        let image = query_image(ctx, &input).await?;
        let page = ctx.browser()?.page();
        ctx.rate().acquire().await?; // one search
        ctx.progress(5.0, "Opening Yandex Images").await?;
        page.goto_until(&config_str(ctx, "start_url"), WaitUntil::DomContentLoaded).await?;
        wait_for_ready(ctx, sel, sel.at_str("start.ready")?, WaitOptions::default()).await?;
        pause_default().await;

        ctx.progress(15.0, "Uploading the image").await?;
        page.set_input_files(sel.at_str("start.file_input")?, &image.path).await?;
        let long = WaitOptions { timeout: Duration::from_secs(90), ..WaitOptions::default() };
        wait_for_ready(ctx, sel, sel.at_str("results.ready")?, long).await?;
        let url = page.url();
        let Some(target) = sites_url(&url).map_err(AdapterError::parse_error)? else {
            return Err(AdapterError::parse_error(format!("search-by-image page without a cbir_id: {url}")));
        };
        pause_default().await;

        ctx.progress(40.0, "Opening the pages that contain the image").await?;
        page.goto_until(&target, WaitUntil::DomContentLoaded).await?;
        wait_for_ready(ctx, sel, sel.at_str("results.sites_ready")?, WaitOptions::default()).await?;
        self.wait_for_list(ctx, page, sel).await?;
        let wanted = usize::try_from(input.max_results).unwrap_or(0);
        let found = load_more(ctx, page, sel.at_str("results.item")?, wanted).await?;
        ctx.progress(70.0, &format!("Found {found} pages; capturing them")).await?;

        let capture = capture_page(ctx).await?;
        let hits = parse_sites(
            &capture.html,
            sel,
            &input.image_sha256,
            &page.url(),
            Some(capture.html_ref.sha256.as_str()),
            wanted,
        )?;
        for hit in &hits {
            emit_result(ctx, hit).await?;
        }
        let n = hits.len();
        ctx.progress(100.0, &format!("{n} results")).await?;
        Ok(RunSummary {
            message: format!("{n} pages contain the image"),
            results: i64::try_from(n).unwrap_or(i64::MAX),
            evidence: 2,
            tool_version: None,
        })
    }
}

impl RevImgYandex {
    /// `_wait_for_list`: until the Sites list has items, or the page has finished loading without
    /// any. The page can show its frame and then re-render into loading placeholders, so neither
    /// "the page is there" nor "no items yet" means "no results". Placeholders that outlast the list
    /// timeout get one reload; if they're still there, the run fails as `SourceUnavailable`
    /// (retried) rather than reporting a false "nothing found".
    async fn wait_for_list(
        &self,
        ctx: &dyn RunContext,
        page: &dyn BrowserPage,
        sel: &Selectors,
    ) -> Result<(), AdapterError> {
        let (item, loading, done) =
            (sel.at_str("results.item")?, sel.at_str("results.loading")?, sel.at_str("results.sites_ready")?);
        let mut reloaded = false;
        let mut deadline = Instant::now() + self.list_timeout;
        loop {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            if page.count(item).await? > 0 {
                return Ok(());
            }
            if page.count(loading).await? == 0 && page.count(done).await? > 0 {
                return Ok(()); // loaded, and Yandex found no pages
            }
            if Instant::now() > deadline {
                if reloaded {
                    return Err(AdapterError::source_unavailable(
                        "Yandex kept showing loading placeholders instead of results",
                    ));
                }
                ctx.log().warning("yandex.results_stuck_loading", &[("url", Value::String(page.url()))]);
                reloaded = true;
                page.reload(WaitUntil::DomContentLoaded).await?;
                deadline = Instant::now() + self.list_timeout;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// `_load_more`: scrolls until `wanted` items are on the page or two scrolls in a row add nothing.
async fn load_more(
    ctx: &dyn RunContext,
    page: &dyn BrowserPage,
    item: &str,
    wanted: usize,
) -> Result<usize, AdapterError> {
    let mut count = page.count(item).await?;
    let mut still = 0;
    for _ in 0..MAX_SCROLLS {
        if count >= wanted || still >= 2 || ctx.cancelled().is_set() {
            break;
        }
        page.mouse_wheel(0.0, 4000.0).await?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let new = page.count(item).await?;
        still = if new == count { still + 1 } else { 0 };
        count = new;
    }
    Ok(count)
}
