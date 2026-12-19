//! A scripted page for runs (the generator's `ScriptPage`, `scripts/rust_parity/
//! revimg_google_lens_fixtures.py`): the pages the browser can be on, what `goto`, clicks, the file
//! chooser and the operator's hand-off lead to, and what each `/goto` request answers. It records
//! the page calls in the reference's words, so the two call logs compare as they are.
#![allow(dead_code, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{BrowserPage, RequestAnswer, WaitUntil};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{AdapterError, Cancelled};
use serde_json::{Map, Value, json};

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A recorded page (`@name`) or the HTML itself.
pub fn page_text(name_or_html: &str) -> String {
    match name_or_html.strip_prefix('@') {
        Some(name) => std::fs::read_to_string(crate_dir().join("tests/fixtures/pages").join(name)).unwrap(),
        None => name_or_html.to_owned(),
    }
}

struct State {
    at: String,
    calls: Vec<Value>,
    requests: usize,
    chooser: Option<String>,
}

pub struct ScriptPage {
    s: Value,
    state: Mutex<State>,
    cancelled: Mutex<Option<Cancelled>>,
}

fn ms(d: Duration) -> Value {
    json!(u64::try_from(d.as_millis()).unwrap())
}

/// A Playwright `TimeoutError` as `heimdall-browser` reports it.
fn timeout(message: &str) -> AdapterError {
    AdapterError::timeout(format!("TimeoutError: {message}"))
}

/// A Playwright `Error` as `heimdall-browser` reports it.
fn error(message: &str) -> AdapterError {
    AdapterError::source_unavailable(format!("Error: {message}"))
}

impl ScriptPage {
    pub fn new(scenario: &Value) -> Arc<Self> {
        let at = scenario.get("start").and_then(Value::as_str).unwrap_or("blank").to_owned();
        Arc::new(Self {
            s: scenario.clone(),
            state: Mutex::new(State { at, calls: Vec::new(), requests: 0, chooser: None }),
            cancelled: Mutex::new(None),
        })
    }

    /// The run's cancel flag, set after the scenario's `cancel_after_requests`-th request.
    pub fn cancel_through(&self, cancelled: Cancelled) {
        *self.cancelled.lock().unwrap() = Some(cancelled);
    }

    pub fn calls(&self) -> Vec<Value> {
        self.state.lock().unwrap().calls.clone()
    }

    fn table(&self, key: &str) -> Map<String, Value> {
        self.s.get(key).and_then(Value::as_object).cloned().unwrap_or_default()
    }

    fn page(&self, at: &str) -> Value {
        self.s["pages"][at].clone()
    }

    fn visible(&self, at: &str, selector: &str) -> bool {
        self.page(at)
            .get("visible")
            .and_then(Value::as_array)
            .is_some_and(|v| v.iter().any(|s| s.as_str() == Some(selector)))
    }

    fn record(&self, call: Value) {
        self.state.lock().unwrap().calls.push(call);
    }

    fn raise_if(&self, key: &str) -> Result<(), AdapterError> {
        match self.table("errors").get(key).and_then(Value::as_str) {
            Some(m) if m.starts_with("Timeout") => Err(timeout(m)),
            Some(m) => Err(error(m)),
            None => Ok(()),
        }
    }

    /// The operator's hand-off: where solving the challenge on the current page leads.
    pub fn hand_off(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(target) = self.table("handoff").get(&st.at).and_then(Value::as_str) {
            st.at = target.to_owned();
        }
    }

    fn click_inner(&self, selector: &str) -> Result<(), AdapterError> {
        self.record(json!(["click", selector]));
        let at = self.state.lock().unwrap().at.clone();
        self.raise_if(&format!("click|{at}|{selector}"))?;
        if !self.visible(&at, selector) {
            return Err(timeout("Timeout 30000ms exceeded."));
        }
        let key = format!("{at}|{selector}");
        if self.table("chooser").contains_key(&key) {
            self.state.lock().unwrap().chooser = Some(key);
            return Ok(());
        }
        if let Some(target) = self.table("clicks").get(&key).and_then(Value::as_str) {
            self.state.lock().unwrap().at = target.to_owned();
        }
        Ok(())
    }
}

#[async_trait]
impl BrowserPage for ScriptPage {
    fn url(&self) -> String {
        let at = self.state.lock().unwrap().at.clone();
        self.page(&at)["url"].as_str().unwrap().to_owned()
    }

    async fn goto(&self, url: &str) -> Result<(), AdapterError> {
        self.goto_until(url, WaitUntil::Load).await
    }

    async fn goto_until(&self, url: &str, wait_until: WaitUntil) -> Result<(), AdapterError> {
        let until = match wait_until {
            WaitUntil::Load => "load",
            WaitUntil::DomContentLoaded => "domcontentloaded",
        };
        self.record(json!(["goto", url, until]));
        self.raise_if(&format!("goto|{url}"))?;
        let Some(target) = self.table("goto").get(url).and_then(Value::as_str).map(str::to_owned) else {
            return Err(error(&format!("net::ERR_NAME_NOT_RESOLVED at {url}")));
        };
        self.state.lock().unwrap().at = target;
        Ok(())
    }

    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError> {
        let at = self.state.lock().unwrap().at.clone();
        Ok(self.visible(&at, selector))
    }

    async fn click(&self, selector: &str) -> Result<(), AdapterError> {
        self.click_inner(selector)
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        self.record(json!(["screenshot", true, "png"]));
        let at = self.state.lock().unwrap().at.clone();
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(format!("shot of {at}").as_bytes());
        Ok(png)
    }

    async fn content(&self) -> Result<String, AdapterError> {
        self.record(json!(["content"]));
        let at = self.state.lock().unwrap().at.clone();
        Ok(page_text(self.page(&at)["html"].as_str().unwrap()))
    }

    async fn count(&self, selector: &str) -> Result<usize, AdapterError> {
        self.record(json!(["count", selector]));
        let at = self.state.lock().unwrap().at.clone();
        let page = self.page(&at);
        let counted = page.get("counts").and_then(|c| c.get(selector)).and_then(Value::as_u64);
        Ok(counted.map_or(usize::from(self.visible(&at, selector)), |n| usize::try_from(n).unwrap()))
    }

    async fn wait_for_visible(&self, selector: &str, wait: Duration) -> Result<bool, AdapterError> {
        self.record(json!(["wait_for", selector, ms(wait)]));
        let at = self.state.lock().unwrap().at.clone();
        Ok(self.visible(&at, selector))
    }

    async fn wait_for_load_state(&self, state: WaitUntil) -> Result<(), AdapterError> {
        let state = match state {
            WaitUntil::Load => "load",
            WaitUntil::DomContentLoaded => "domcontentloaded",
        };
        self.record(json!(["wait_for_load_state", state]));
        let at = self.state.lock().unwrap().at.clone();
        self.raise_if(&format!("load|{at}"))
    }

    async fn upload_via_file_chooser(
        &self,
        click: &str,
        path: &Path,
        wait: Duration,
    ) -> Result<(), AdapterError> {
        self.record(json!(["expect_file_chooser", ms(wait)]));
        self.state.lock().unwrap().chooser = None;
        self.click_inner(click)?;
        let Some(key) = self.state.lock().unwrap().chooser.clone() else {
            return Err(timeout(&format!(
                "Timeout {}ms exceeded while waiting for event \"filechooser\"",
                wait.as_millis()
            )));
        };
        self.record(json!(["set_files", path.file_name().unwrap().to_string_lossy()]));
        let target = self.table("chooser")[&key].as_str().unwrap().to_owned();
        self.state.lock().unwrap().at = target;
        Ok(())
    }

    async fn request_without_redirects(
        &self,
        url: &str,
        wait: Duration,
    ) -> Result<RequestAnswer, AdapterError> {
        self.record(json!(["request", url, 0, ms(wait)]));
        let n = {
            let mut st = self.state.lock().unwrap();
            st.requests += 1;
            st.requests
        };
        if self.s.get("cancel_after_requests").and_then(Value::as_u64) == Some(n as u64)
            && let Some(c) = self.cancelled.lock().unwrap().as_ref()
        {
            c.set();
        }
        let answers = self.s.get("redirects").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(answer) = answers.get(n - 1) else {
            return Ok(RequestAnswer {
                status: 302,
                location: Some(format!("https://example.org/page-{n}")),
            });
        };
        if let Some(e) = answer.get("error").and_then(Value::as_str) {
            return Err(error(e));
        }
        Ok(RequestAnswer {
            status: u16::try_from(answer["status"].as_u64().unwrap()).unwrap(),
            location: answer.get("location").and_then(Value::as_str).map(str::to_owned),
        })
    }
}

/// A fake context over the scripted page, with the query image as evidence when the scenario has
/// one (copied to `dir`, as the generator copies it to a temporary directory).
pub fn context(
    adapter: &dyn heimdall_adapter_sdk::DynAdapter,
    scenario: &Value,
    dir: &Path,
) -> (FakeContext, Arc<ScriptPage>) {
    let page = ScriptPage::new(scenario);
    let operator = Arc::clone(&page);
    let mut ctx = FakeContext::new(adapter).with_page(page.clone()).with_handoff(move |_reason| {
        operator.hand_off();
        Box::pin(async {})
    });
    if let Some(config) = scenario.get("config").and_then(Value::as_object) {
        ctx = ctx.with_config(config.clone());
    }
    page.cancel_through(ctx.cancelled.clone());
    if let Some(mime) = scenario.get("evidence_mime").and_then(Value::as_str) {
        let query = dir.join("2026-10-04_query_eiffel.jpg");
        if !query.exists() {
            std::fs::copy(crate_dir().join("tests/fixtures/pages/2026-10-04_query_eiffel.jpg"), &query)
                .unwrap();
        }
        ctx.add_evidence(&query, mime, "upload").unwrap();
    }
    (ctx, page)
}
