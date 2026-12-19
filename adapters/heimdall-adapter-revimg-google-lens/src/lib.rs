//! `revimg_google_lens`: reverse image search on Google Lens through its web UI (MV-003, 04 §5.3,
//! card A25). Port of `backend/heimdall/adapters/revimg_google_lens/`.
//!
//! Flow: open Google Images → camera button → "upload a file" → wait for the Lens results (a
//! reCAPTCHA is handed to the operator) → open "Exact matches" → capture the page as evidence →
//! parse the matches from that HTML → resolve each match's `/goto` link to the page it names.
//!
//! Resolving reads only the redirect's `Location` header (no redirects followed), through the
//! browser context's request client, so it uses the run's egress route and cookies and never
//! touches the destination sites themselves.

pub mod parse;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, Selectors, WaitOptions, WaitUntil, capture_page, pause, pause_default, wait_for_ready,
};
use heimdall_adapter_sdk::revimg_kit::{RevImgInput, query_image};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result};
use serde_json::{Value, json};

pub use parse::{ENGINE, ExactMatch, ParseFailure, Uncaught, parse_date, parse_exact, resolved_url, to_hit};

/// The manifest, a copy of the reference's `adapter.toml` (the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The reference's `selectors.yaml` (its lock is checked by the tests).
pub const SELECTORS_YAML: &str = include_str!("../selectors.yaml");

/// The page adds its tabs after the first paint.
pub const EXACT_TAB_WAIT: Duration = Duration::from_secs(15);
const CHOOSER_TIMEOUT: Duration = Duration::from_secs(15);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("revimg_google_lens's adapter.toml is valid")
});

/// `SEL`: the adapter's selectors.
pub static SEL: LazyLock<Selectors> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant file; the tests read it
    Selectors::from_yaml(SELECTORS_YAML).expect("revimg_google_lens's selectors.yaml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> RevImgGoogleLens {
    RevImgGoogleLens
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RevImgGoogleLens;

fn at(path: &str) -> Result<&'static str, AdapterError> {
    SEL.at_str(path)
}

fn wait(timeout_s: u64) -> WaitOptions {
    WaitOptions { timeout: Duration::from_secs(timeout_s), ..WaitOptions::default() }
}

#[async_trait]
impl Adapter for RevImgGoogleLens {
    type Input = RevImgInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: RevImgInput) -> Result<RunSummary, AdapterError> {
        let image = query_image(ctx, &input).await?;
        let page = ctx.browser()?.page();
        ctx.rate().acquire().await?; // one search
        ctx.progress(5.0, "Opening Google Images").await?;
        let Some(start_url) = ctx.config().get("start_url").map(py_str) else {
            Uncaught { exception: "KeyError", message: "'start_url'".to_owned() }.raise()
        };
        page.goto_until(&start_url, WaitUntil::DomContentLoaded).await?;
        wait_for_ready(ctx, &SEL, at("start.ready")?, wait(60)).await?;
        pause_default().await;

        ctx.progress(15.0, "Uploading the image").await?;
        page.click(at("start.camera_button")?).await?;
        pause(Duration::from_millis(500), Duration::from_millis(1500)).await;
        page.upload_via_file_chooser(at("start.upload_link")?, &image.path, CHOOSER_TIMEOUT).await?;
        wait_for_ready(ctx, &SEL, at("results.ready")?, wait(90)).await?;

        let exact = at("results.exact_tab")?;
        page.wait_for_visible(exact, EXACT_TAB_WAIT).await?; // a timeout is no error here
        if page.count(exact).await? == 0 {
            capture_page(ctx).await?;
            return Ok(summary("Google showed no exact matches".to_owned(), 0));
        }
        pause_default().await;
        ctx.progress(35.0, "Opening the exact matches").await?;
        page.click(exact).await?;
        page.wait_for_load_state(WaitUntil::DomContentLoaded).await?;
        wait_for_ready(ctx, &SEL, at("results.item")?, wait(60)).await?;

        let capture = capture_page(ctx).await?;
        let max_results = usize::try_from(input.max_results).unwrap_or(usize::MAX);
        let matches = match parse_exact(&capture.html, &SEL, &page.url(), max_results) {
            Ok(m) => m,
            Err(ParseFailure::Uncaught(u)) => u.raise(),
            Err(ParseFailure::Adapter(e)) => return Err(e),
        };
        let n = matches.len();
        ctx.progress(50.0, &format!("Found {n} exact matches; resolving their pages")).await?;
        let mut hits: i64 = 0;
        for (i, m) in matches.iter().enumerate() {
            let i = i + 1;
            if ctx.cancelled().is_set() {
                break;
            }
            match resolve(page, &m.goto).await? {
                None => ctx.log().warning("google_lens.unresolved", &[("position", json!(i))]),
                Some(url) if url.contains("google.") && url.contains("/sorry/") => {
                    ctx.log().warning("google_lens.challenge_while_resolving", &[("resolved", json!(hits))]);
                    break; // keep what we have; the next run will meet the challenge up front
                }
                Some(url) => {
                    hits += 1;
                    let hit =
                        to_hit(m, &url, hits, &input.image_sha256, Some(capture.html_ref.sha256.as_str()))
                            .unwrap_or_else(|e| {
                                let (exception, message) = if e.is_validation() {
                                    ("ValidationError", e.message())
                                } else {
                                    ("ValueError", e.message())
                                };
                                Uncaught { exception, message }.raise()
                            });
                    emit_result(ctx, &hit).await?;
                    #[allow(clippy::cast_precision_loss)] // at most 200 matches
                    let pct = 50.0 + (50 * i) as f64 / n as f64;
                    ctx.progress(pct, &format!("{hits} pages")).await?;
                }
            }
            pause(Duration::from_millis(300), Duration::from_millis(900)).await;
        }
        Ok(summary(format!("{hits} pages contain the image"), hits))
    }
}

fn summary(message: String, results: i64) -> RunSummary {
    RunSummary { message, results, evidence: 2, tool_version: None }
}

/// `resolve`: the page a Google `/goto` link points to, from its redirect, without following it.
pub async fn resolve(page: &dyn BrowserPage, goto: &str) -> Result<Option<String>, AdapterError> {
    let answer = page.request_without_redirects(goto, RESOLVE_TIMEOUT).await?;
    Ok(resolved_url(answer.status, answer.location.as_deref()))
}

/// `str(value)` for a config value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        other => other.to_string(),
    }
}
