//! The scripted page of the parity generator (`scripts/rust_parity/capture_page_fixtures.py`), call
//! for call: its state changes with the adapter's calls, never with time, so the adapter's waits run
//! on tokio's paused clock as the reference's run on the generator's virtual clock. A real Chromium
//! is tested in `crates/heimdall-adapters/tests/capture_page.rs`; an adapter crate may not depend on
//! `heimdall-browser`.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use heimdall_adapter_capture_page::{Exchange, SEL, WarcEnv};
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, DevTools, LoadState, PageResponse, RedirectHop, ResponseHandler, WaitUntil,
};
use heimdall_adapter_sdk::{AdapterError, Cancelled};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// A parity fixture; `CAPTURE_PAGE_PARITY_DIR` names a generated set (`--fuzz N --out DIR`).
pub fn fixture_text(name: &str) -> String {
    let dir = std::env::var("CAPTURE_PAGE_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/parity", env!("CARGO_MANIFEST_DIR")));
    std::fs::read_to_string(format!("{dir}/{name}")).unwrap()
}

pub fn fixture(name: &str) -> Value {
    serde_json::from_str(&fixture_text(name)).unwrap()
}

pub fn b64(raw: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(raw)
}

pub fn unb64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(text).unwrap()
}

pub fn datetime(text: &str) -> OffsetDateTime {
    OffsetDateTime::parse(text, &Rfc3339).unwrap()
}

/// The generator's `Counter`: `start + n * step` for the n-th call.
pub fn counter(spec: &Value) -> Arc<dyn Fn() -> OffsetDateTime + Send + Sync> {
    let start = datetime(spec["start"].as_str().unwrap());
    let step = spec["step_us"].as_i64().unwrap();
    let n = AtomicU64::new(0);
    Arc::new(move || {
        let n = i64::try_from(n.fetch_add(1, Ordering::SeqCst)).unwrap();
        start + time::Duration::microseconds(n * step)
    })
}

/// The generator's `patch_warcio`: the warcinfo date and the record ids from counters.
pub fn warc_env(clock: &Value) -> WarcEnv {
    let n = AtomicU64::new(0);
    WarcEnv {
        now: counter(clock),
        uuid: Arc::new(move || {
            format!("{:08x}-1111-4111-8111-111111111111", n.fetch_add(1, Ordering::SeqCst) + 1)
        }),
    }
}

/// Each gzip member of a WARC file, decompressed.
pub fn members(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let mut decoder = flate2::bufread::GzDecoder::new(rest);
        let mut record = Vec::new();
        decoder.read_to_end(&mut record).unwrap();
        rest = decoder.into_inner();
        out.push(record);
    }
    out
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|kv| (kv[0].as_str().unwrap().to_owned(), kv[1].as_str().unwrap().to_owned()))
        .collect()
}

/// The generator's `exchange_from`.
pub fn exchange(spec: &Value) -> Exchange {
    Exchange {
        url: spec["url"].as_str().unwrap().to_owned(),
        method: spec["method"].as_str().unwrap().to_owned(),
        request_headers: pairs(&spec["request_headers"]),
        status: u16::try_from(spec["status"].as_u64().unwrap()).unwrap(),
        status_text: spec["status_text"].as_str().unwrap().to_owned(),
        response_headers: pairs(&spec["response_headers"]),
        body: spec["body"].as_str().map(unb64),
        seen_at: datetime(spec["seen_at"].as_str().unwrap()),
        post_data: spec["post_data"].as_str().map(unb64),
    }
}

/// A Playwright error as the page calls report it: `TimeoutError` is the Timeout class, any other
/// SourceUnavailable; the message is `Type: message` (`prefixed`) or Playwright's own.
fn playwright_error(spec: &Value, prefixed: bool) -> AdapterError {
    let (kind, message) = (spec["type"].as_str().unwrap(), spec["message"].as_str().unwrap());
    let text = if prefixed { format!("{kind}: {message}") } else { message.to_owned() };
    if kind == "TimeoutError" { AdapterError::timeout(text) } else { AdapterError::source_unavailable(text) }
}

fn closed() -> AdapterError {
    AdapterError::source_unavailable("Error: Target page, context or browser has been closed")
}

fn millis(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

struct State {
    calls: Vec<Value>,
    track: String,
    polls: usize,
    listener: Option<ResponseHandler>,
    cancelled_on: HashSet<String>,
}

/// The page the adapter drives. Its state is a track of pages; each look for a challenge (the
/// first challenge selector) after the first moves one page on, a hand-off changes the track.
pub struct ScriptPage {
    sc: Value,
    me: Weak<ScriptPage>,
    state: Mutex<State>,
    /// The run's cancel flag, once the context exists.
    pub cancel: OnceLock<Cancelled>,
}

impl ScriptPage {
    pub fn new(sc: &Value) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            sc: sc.clone(),
            me: me.clone(),
            state: Mutex::new(State {
                calls: Vec::new(),
                track: "blank".to_owned(),
                polls: 0,
                listener: None,
                cancelled_on: HashSet::new(),
            }),
            cancel: OnceLock::new(),
        })
    }

    pub fn calls(&self) -> Vec<Value> {
        self.state.lock().unwrap().calls.clone()
    }

    fn page_state(&self) -> Value {
        let s = self.state.lock().unwrap();
        let track = self.sc["tracks"][&s.track].as_array().unwrap();
        track[s.polls.saturating_sub(1).min(track.len() - 1)].clone()
    }

    fn trace(&self, entry: Value) {
        self.state.lock().unwrap().calls.push(entry);
    }

    fn called(&self, name: &str, entry: Value) -> Result<(), AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(entry);
        if self.sc["cancel_on"].as_str() == Some(name) && s.cancelled_on.insert(name.to_owned()) {
            self.cancel.get().unwrap().set();
        }
        match self.sc["fail"].get(name) {
            Some(fail) => Err(playwright_error(fail, true)),
            None => Ok(()),
        }
    }

    fn response(&self, index: &Value) -> Arc<dyn PageResponse> {
        let index = usize::try_from(index.as_u64().unwrap()).unwrap();
        Arc::new(ScriptResponse { spec: self.sc["responses"][index].clone() })
    }

    pub fn fire(&self, key: &str) {
        let listener = self.state.lock().unwrap().listener.clone();
        let Some(listener) = listener else { return };
        for index in self.sc["events"][key].as_array().map(Vec::as_slice).unwrap_or_default() {
            listener(self.response(index));
        }
    }

    fn switch(&self, track: &str) {
        if self.sc["tracks"].get(track).is_some() {
            let mut s = self.state.lock().unwrap();
            s.track = track.to_owned();
            s.polls = 0;
        }
    }

    /// The operator's turn during a hand-off.
    pub fn operator(&self) {
        let archive = self.state.lock().unwrap().track.starts_with("archive");
        self.switch(if archive { "archive_after_handoff" } else { "after_handoff" });
        self.fire("handoff");
        if self.sc["handoff"]["cancel"].as_bool() == Some(true) {
            self.cancel.get().unwrap().set();
        }
    }

    /// `page.goto`: the outcome, with the error as the generator's script names it.
    fn navigate(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Option<Duration>,
    ) -> Result<Option<Arc<dyn PageResponse>>, Value> {
        let archive = url.contains("/submit/");
        let wait = match wait_until {
            WaitUntil::Load => "load",
            WaitUntil::DomContentLoaded => "domcontentloaded",
        };
        self.trace(json!(["goto", url, wait, timeout.map(millis)]));
        self.switch(if archive { "archive" } else { "main" });
        self.fire(if archive { "archive_goto" } else { "goto" });
        let outcome = &self.sc[if archive { "archive_goto" } else { "goto" }];
        let name = if archive { "goto_archive" } else { "goto" };
        if self.called(name, json!(["goto.done"])).is_err() {
            return Err(self.sc["fail"][name].clone());
        }
        if let Some(error) = outcome.get("error") {
            return Err(error.clone());
        }
        Ok(if outcome["response"].is_null() { None } else { Some(self.response(&outcome["response"])) })
    }
}

#[async_trait]
impl BrowserPage for ScriptPage {
    fn url(&self) -> String {
        self.page_state()["url"].as_str().unwrap().to_owned()
    }

    async fn goto(&self, _url: &str) -> Result<(), AdapterError> {
        Err(AdapterError::parse_error("capture_page asks for the response or names what to wait for"))
    }

    async fn goto_until(&self, url: &str, wait_until: WaitUntil) -> Result<(), AdapterError> {
        self.navigate(url, wait_until, None).map(|_| ()).map_err(|e| playwright_error(&e, true))
    }

    async fn goto_response(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Duration,
    ) -> Result<Option<Arc<dyn PageResponse>>, AdapterError> {
        self.navigate(url, wait_until, Some(timeout)).map_err(|e| playwright_error(&e, false))
    }

    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError> {
        if selector == SEL.challenge[0] {
            self.state.lock().unwrap().polls += 1;
        }
        self.called("is_visible", json!(["is_visible", selector]))?;
        Ok(self.page_state()["visible"].as_array().unwrap().iter().any(|v| v == selector))
    }

    async fn click(&self, _selector: &str) -> Result<(), AdapterError> {
        Err(AdapterError::parse_error("capture_page clicks nothing"))
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        self.called("screenshot", json!(["screenshot"]))?;
        Ok(unb64(self.sc["png"].as_str().unwrap()))
    }

    async fn content(&self) -> Result<String, AdapterError> {
        self.called("content", json!(["content"]))?;
        Ok(self.page_state()["html"].as_str().unwrap().to_owned())
    }

    async fn title(&self) -> Result<String, AdapterError> {
        self.called("title", json!(["title"]))?;
        Ok(self.page_state()["title"].as_str().unwrap().to_owned())
    }

    async fn evaluate_with(&self, script: &str, arg: Value) -> Result<Value, AdapterError> {
        if script == "navigator.userAgent" {
            self.called("evaluate_ua", json!(["evaluate", "navigator.userAgent", arg]))?;
            return Ok(self.sc["user_agent"].clone());
        }
        assert!(script.contains("window.scrollBy(0, window.innerHeight)"), "{script}");
        self.fire("scroll");
        self.called("evaluate_scroll", json!(["evaluate", "scroll", arg]))?;
        Ok(Value::Null)
    }

    async fn wait_for_state(&self, state: LoadState, timeout: Duration) -> Result<(), AdapterError> {
        let state = match state {
            LoadState::Load => "load",
            LoadState::DomContentLoaded => "domcontentloaded",
            LoadState::NetworkIdle => "networkidle",
        };
        self.called("wait_for_load_state", json!(["wait_for_load_state", state, millis(timeout)]))
    }

    async fn on_response(&self, handler: ResponseHandler) -> Result<(), AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(json!(["on_response"]));
        s.listener = Some(handler);
        Ok(())
    }

    fn remove_response_listener(&self) {
        let mut s = self.state.lock().unwrap();
        s.calls.push(json!(["remove_response_listener"]));
        s.listener = None;
    }

    async fn devtools(&self) -> Result<Box<dyn DevTools>, AdapterError> {
        self.called("cdp.new", json!(["new_cdp_session"]))?;
        Ok(Box::new(ScriptCdp(self.me.upgrade().unwrap())))
    }

    fn viewport_size(&self) -> Option<(u32, u32)> {
        let side = |v: &Value| u32::try_from(v.as_u64().unwrap()).unwrap();
        self.sc["viewport"].as_array().map(|v| (side(&v[0]), side(&v[1])))
    }

    async fn get_attribute(
        &self,
        selector: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<Option<String>, AdapterError> {
        self.called("get_attribute", json!(["get_attribute", selector, name, millis(timeout)]))?;
        Ok(self.page_state()["attr"].as_str().map(str::to_owned))
    }
}

struct ScriptCdp(Arc<ScriptPage>);

#[async_trait]
impl DevTools for ScriptCdp {
    async fn send(&self, method: &str, params: Option<Value>) -> Result<Value, AdapterError> {
        self.0.called(&format!("cdp.{method}"), json!(["cdp.send", method, params]))?;
        Ok(if method == "Page.captureSnapshot" { self.0.sc["mhtml"].clone() } else { json!({}) })
    }

    async fn detach(&self) -> Result<(), AdapterError> {
        self.0.called("cdp.detach", json!(["cdp.detach"]))
    }
}

struct ScriptResponse {
    spec: Value,
}

#[async_trait]
impl PageResponse for ScriptResponse {
    fn url(&self) -> String {
        self.spec["url"].as_str().unwrap().to_owned()
    }

    fn status(&self) -> u16 {
        u16::try_from(self.spec["status"].as_u64().unwrap()).unwrap()
    }

    fn status_text(&self) -> String {
        self.spec["status_text"].as_str().unwrap().to_owned()
    }

    fn method(&self) -> String {
        self.spec["method"].as_str().unwrap().to_owned()
    }

    fn post_data(&self) -> Option<Vec<u8>> {
        self.spec["post_data"].as_str().map(unb64)
    }

    fn is_main_document(&self) -> Result<bool, AdapterError> {
        match &self.spec["is_main"] {
            Value::Bool(main) => Ok(*main),
            _ => Err(AdapterError::source_unavailable(
                "Error: Frame for this navigation request is not available",
            )),
        }
    }

    async fn request_headers(&self) -> Result<Vec<(String, String)>, AdapterError> {
        if self.spec["request_headers"] == "error" {
            Err(closed())
        } else {
            Ok(pairs(&self.spec["request_headers"]))
        }
    }

    async fn headers(&self) -> Result<Vec<(String, String)>, AdapterError> {
        if self.spec["headers"] == "error" { Err(closed()) } else { Ok(pairs(&self.spec["headers"])) }
    }

    async fn body(&self) -> Result<Vec<u8>, AdapterError> {
        match &self.spec["body"] {
            Value::String(s) if s == "hang" => std::future::pending().await,
            Value::String(_) => Err(AdapterError::source_unavailable(
                "Error: Response body is unavailable for redirect responses",
            )),
            body => Ok(unb64(body["b64"].as_str().unwrap())),
        }
    }

    async fn redirected_from(&self) -> Result<Vec<RedirectHop>, AdapterError> {
        Ok(self.spec["redirects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hop| RedirectHop {
                url: hop["url"].as_str().unwrap().to_owned(),
                status: hop["status"].as_u64().map(|s| u16::try_from(s).unwrap()),
                // A hop without a response has no headers to read.
                location: hop["location"].as_str().filter(|_| !hop["status"].is_null()).map(str::to_owned),
            })
            .collect())
    }

    async fn security_details(&self) -> Result<Option<Map<String, Value>>, AdapterError> {
        match &self.spec["security"] {
            Value::String(_) => Err(closed()),
            details => Ok(details.as_object().cloned()),
        }
    }
}
