//! Shared helpers for browser adapters (04 §5): port of `adapters/browser_kit.py`.
//!
//! - [`Selectors`]: the adapter's `selectors.yaml` (04 §5.2), checked against its `selectors.lock`
//!   so a selector change can't ship without a version bump ([`check_lock`], [`write_lock`]).
//! - [`wait_for_ready`]: waits for the results while dismissing consent screens; a challenge hands
//!   the page to the operator (`ctx.needs_human`, UI-003) and the page is checked again after resume.
//! - [`extract_items`]: applies `selectors.yaml` field specs to saved HTML (pure, so a parser can
//!   use it on fixtures without a browser).
//! - [`pause`], [`first_match`], [`dismiss_consent`], [`capture_page`].
//!
//! The page itself is the [`BrowserPage`] trait: `heimdall-browser` (card R25) implements it over a
//! real Chromium; tests implement it over a scripted page.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_core::AdapterError;
use heimdall_core::canonical::sha256_hex;
use heimdall_core::evidence::EvidenceRef;
use serde_json::{Map, Value};
use tokio::time::Instant;

use crate::cancelled;
use crate::context::{CaptureData, CaptureOptions, RunContext};
use crate::css::SelectorList;
use crate::html::Document;
use crate::pyjson::dumps_sorted;
use crate::pystr::{collapse_space, repr, strip};
use crate::pyurl::urljoin;
use crate::pyyaml::{PyValue, safe_load};

pub const SELECTORS_FILE: &str = "selectors.yaml";
pub const LOCK_FILE: &str = "selectors.lock";
/// Metadata; everything else in `selectors.yaml` is DOM knowledge.
const UNHASHED: [&str; 2] = ["version", "verified_at"];

/// A page of the run's browser, as browser adapters and these helpers use it (Playwright's `Page`).
#[async_trait]
pub trait BrowserPage: Send + Sync {
    /// `page.url`.
    fn url(&self) -> String;
    /// `page.goto(url)`.
    async fn goto(&self, url: &str) -> Result<(), AdapterError>;
    /// `page.locator(selector).first.is_visible()`: no waiting. Playwright selectors (`text=`,
    /// `:has-text()`) are allowed here.
    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError>;
    /// `page.locator(selector).first.click()`.
    async fn click(&self, selector: &str) -> Result<(), AdapterError>;
    /// `page.screenshot(full_page=True, type="png")`.
    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError>;
    /// `page.content()`: the rendered HTML.
    async fn content(&self) -> Result<String, AdapterError>;

    // The calls below were added by the browser adapter cards that use them (ADR-0046). A page
    // that doesn't carry one (a test's scripted page) answers `NotConfigured`.

    /// `page.goto(url, wait_until=…)` (card A24).
    async fn goto_until(&self, url: &str, wait_until: WaitUntil) -> Result<(), AdapterError> {
        match wait_until {
            WaitUntil::Load => self.goto(url).await,
            WaitUntil::DomContentLoaded => Err(unsupported("goto(wait_until='domcontentloaded')")),
        }
    }
    /// `page.reload(wait_until=…)` (card A24).
    async fn reload(&self, wait_until: WaitUntil) -> Result<(), AdapterError> {
        let _ = wait_until;
        Err(unsupported("reload"))
    }
    /// `page.locator(selector).count()`: no waiting (card A24).
    async fn count(&self, selector: &str) -> Result<usize, AdapterError> {
        let _ = selector;
        Err(unsupported("locator.count"))
    }
    /// `page.locator(selector).first.set_input_files(path)` (card A24).
    async fn set_input_files(&self, selector: &str, path: &Path) -> Result<(), AdapterError> {
        let _ = (selector, path);
        Err(unsupported("set_input_files"))
    }
    /// `page.mouse.wheel(delta_x, delta_y)` (card A24).
    async fn mouse_wheel(&self, delta_x: f64, delta_y: f64) -> Result<(), AdapterError> {
        let _ = (delta_x, delta_y);
        Err(unsupported("mouse.wheel"))
    }
    /// `page.locator(selector).first.wait_for(timeout=…)` (state `visible`): true once visible,
    /// false when Playwright's timeout ran out first (card A25).
    async fn wait_for_visible(&self, selector: &str, timeout: Duration) -> Result<bool, AdapterError> {
        let _ = (selector, timeout);
        Err(unsupported("locator.wait_for"))
    }
    /// `page.wait_for_load_state(state)` (card A25).
    async fn wait_for_load_state(&self, state: WaitUntil) -> Result<(), AdapterError> {
        let _ = state;
        Err(unsupported("wait_for_load_state"))
    }
    /// `async with page.expect_file_chooser(timeout=…) as chooser: page.locator(click).first.click()`,
    /// then `(await chooser.value).set_files(path)` (card A25).
    async fn upload_via_file_chooser(
        &self,
        click: &str,
        path: &Path,
        timeout: Duration,
    ) -> Result<(), AdapterError> {
        let _ = (click, path, timeout);
        Err(unsupported("expect_file_chooser"))
    }
    /// `page.context.request.get(url, max_redirects=0, timeout=…)` through the browser context's
    /// request client (the run's egress route and cookies): the status and the `location` header
    /// (card A25).
    async fn request_without_redirects(
        &self,
        url: &str,
        timeout: Duration,
    ) -> Result<RequestAnswer, AdapterError> {
        let _ = (url, timeout);
        Err(unsupported("context.request.get"))
    }
    /// `page.locator(selector).all_inner_texts()`: every match, no waiting (card A26).
    async fn all_inner_texts(&self, selector: &str) -> Result<Vec<String>, AdapterError> {
        let _ = selector;
        Err(unsupported("locator.all_inner_texts"))
    }
    /// `page.locator(selector).inner_text()`: the one match, waited for (card A26).
    async fn inner_text(&self, selector: &str) -> Result<String, AdapterError> {
        let _ = selector;
        Err(unsupported("locator.inner_text"))
    }
    /// `page.evaluate(script, arg)`: a JavaScript function called with `arg`, its JSON value back
    /// (card A26).
    async fn evaluate_with(&self, script: &str, arg: Value) -> Result<Value, AdapterError> {
        let _ = (script, arg);
        Err(unsupported("evaluate"))
    }
    /// `page.screenshot(type="jpeg", quality=quality)`: the viewport (card A26).
    async fn screenshot_jpeg(&self, quality: u8) -> Result<Vec<u8>, AdapterError> {
        let _ = quality;
        Err(unsupported("screenshot(type='jpeg')"))
    }
    /// `response = await page.goto(url, wait_until=…, timeout=…)`: the response's status, None when
    /// the navigation had none (`about:blank`, a move within the same document). Running out of
    /// time is `Timeout`; any other failure is `SourceUnavailable` whose message is the first line
    /// of Playwright's error, without a prefix (`str(exc).splitlines()[0]`) (card A27).
    async fn goto_status(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Duration,
    ) -> Result<Option<u16>, AdapterError> {
        let _ = (url, wait_until, timeout);
        Err(unsupported("goto(timeout=…)"))
    }
    /// `page.title()` (card A27).
    async fn title(&self) -> Result<String, AdapterError> {
        Err(unsupported("title"))
    }
    /// `page.evaluate(expression)`: a JavaScript expression or function, its JSON value back
    /// (card A27).
    async fn evaluate(&self, expression: &str) -> Result<Value, AdapterError> {
        let _ = expression;
        Err(unsupported("evaluate"))
    }
    /// `page.wait_for_load_state(state, timeout=…)` (card A27).
    async fn wait_for_load_state_within(
        &self,
        state: WaitUntil,
        timeout: Duration,
    ) -> Result<(), AdapterError> {
        let _ = (state, timeout);
        Err(unsupported("wait_for_load_state(timeout=…)"))
    }
    /// Until [`BrowserPage::allow_requests`], fails every request of the page whose URL `refuse`
    /// holds before it is sent (Chromium's `BlockedByClient`), and appends its URL to `refused`:
    /// the page's own address, sub-resources, frames, a script's navigation and each hop of a
    /// redirect (06 §8). Playwright's routing doesn't see redirect hops, so an implementation
    /// also pauses requests through the page's DevTools session (card A27).
    async fn refuse_requests(&self, refuse: RequestFilter, refused: RefusedUrls) -> Result<(), AdapterError> {
        let _ = (refuse, refused);
        Err(unsupported("route"))
    }
    /// Ends [`BrowserPage::refuse_requests`]. Errors on the way are ignored (card A27).
    async fn allow_requests(&self) {}
    /// `response = await page.goto(url, wait_until=…, timeout=…)`: the response itself, None when
    /// the navigation had none (`about:blank`, a move within the same document). Running out of
    /// time is `Timeout`; any other failure is `SourceUnavailable` whose message is the first line
    /// of Playwright's error, without a prefix (`str(exc).splitlines()[0]`) (card A23).
    async fn goto_response(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Duration,
    ) -> Result<Option<Arc<dyn PageResponse>>, AdapterError> {
        let _ = (url, wait_until, timeout);
        Err(unsupported("goto(timeout=…)"))
    }
    /// `page.wait_for_load_state(state, timeout=…)`, `networkidle` included (card A23).
    async fn wait_for_state(&self, state: LoadState, timeout: Duration) -> Result<(), AdapterError> {
        let _ = (state, timeout);
        Err(unsupported("wait_for_load_state(timeout=…)"))
    }
    /// `page.on("response", handler)`: `handler` is called with every response the page receives
    /// from now on, in order, until [`BrowserPage::remove_response_listener`]. One listener at a
    /// time; a second call replaces the first (card A23).
    async fn on_response(&self, handler: ResponseHandler) -> Result<(), AdapterError> {
        let _ = handler;
        Err(unsupported("on('response')"))
    }
    /// `page.remove_listener("response", handler)` (card A23).
    fn remove_response_listener(&self) {}
    /// `page.context.new_cdp_session(page)`: a DevTools session of this page (card A23).
    async fn devtools(&self) -> Result<Box<dyn DevTools>, AdapterError> {
        Err(unsupported("new_cdp_session"))
    }
    /// `page.viewport_size`: width and height, None without a fixed viewport (card A23).
    fn viewport_size(&self) -> Option<(u32, u32)> {
        None
    }
    /// `page.locator(selector).first.get_attribute(name, timeout=…)`: waits for the element
    /// (card A23).
    async fn get_attribute(
        &self,
        selector: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<Option<String>, AdapterError> {
        let _ = (selector, name, timeout);
        Err(unsupported("locator.get_attribute"))
    }
}

/// Which request URLs [`BrowserPage::refuse_requests`] fails.
pub type RequestFilter = std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// The URLs [`BrowserPage::refuse_requests`] failed, in order.
pub type RefusedUrls = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// What [`BrowserPage::request_without_redirects`] read from the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAnswer {
    pub status: u16,
    /// `response.headers.get("location")`.
    pub location: Option<String>,
}

/// A response the page received, with the request it answers (Playwright's `Response` and its
/// `Request`), as `capture_page` records them (card A23).
#[async_trait]
pub trait PageResponse: Send + Sync {
    /// `response.url`.
    fn url(&self) -> String;
    /// `response.status`.
    fn status(&self) -> u16;
    /// `response.status_text`.
    fn status_text(&self) -> String;
    /// `response.request.method`.
    fn method(&self) -> String;
    /// `response.request.post_data_buffer`.
    fn post_data(&self) -> Option<Vec<u8>>;
    /// `request.is_navigation_request() and request.frame == page.main_frame`: the response of a
    /// document of the page itself. An error where Playwright raises (a request without a frame).
    fn is_main_document(&self) -> Result<bool, AdapterError>;
    /// `await response.request.headers_array()`: name and value, as sent.
    async fn request_headers(&self) -> Result<Vec<(String, String)>, AdapterError>;
    /// `await response.headers_array()`: name and value, as received, duplicates kept.
    async fn headers(&self) -> Result<Vec<(String, String)>, AdapterError>;
    /// `await response.body()`: the decoded body.
    async fn body(&self) -> Result<Vec<u8>, AdapterError>;
    /// The redirects that led here, nearest first: `request.redirected_from`, then its own, each
    /// with its response's status and `Location` (`await hop.header_value("location")`).
    async fn redirected_from(&self) -> Result<Vec<RedirectHop>, AdapterError>;
    /// `await response.security_details()`: `issuer`, `protocol`, `subjectName`, `validFrom` and
    /// `validTo` as Playwright names them; None for a response not served over TLS.
    async fn security_details(&self) -> Result<Option<Map<String, Value>>, AdapterError>;
}

/// One redirect on the way to a response ([`PageResponse::redirected_from`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectHop {
    /// The redirected request's URL.
    pub url: String,
    /// Its response's status, None when it has no response.
    pub status: Option<u16>,
    /// Its response's `Location` header.
    pub location: Option<String>,
}

/// What [`BrowserPage::on_response`] calls. It must not block: `capture_page` starts a task per
/// response.
pub type ResponseHandler = Arc<dyn Fn(Arc<dyn PageResponse>) + Send + Sync>;

/// A DevTools (CDP) session of a page (Playwright's `CDPSession`).
#[async_trait]
pub trait DevTools: Send + Sync {
    /// `await cdp.send(method, params)`: the command's result.
    async fn send(&self, method: &str, params: Option<Value>) -> Result<Value, AdapterError>;
    /// `await cdp.detach()`.
    async fn detach(&self) -> Result<(), AdapterError>;
}

/// A load state [`BrowserPage::wait_for_state`] waits for (Playwright's `wait_for_load_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    /// The `load` event.
    Load,
    /// The `DOMContentLoaded` event.
    DomContentLoaded,
    /// No network connection for 500 ms.
    NetworkIdle,
}

/// When a navigation counts as done (Playwright's `wait_until`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaitUntil {
    /// The `load` event, Playwright's default.
    #[default]
    Load,
    /// The `DOMContentLoaded` event.
    DomContentLoaded,
}

fn unsupported(call: &str) -> AdapterError {
    AdapterError::not_configured(format!("this page has no {call}"))
}

// ---------- selectors.yaml ----------

/// `selectors.yaml`. Engine-specific sections (`upload`, `results`, …) are kept as they were read.
#[derive(Debug, Clone, PartialEq)]
pub struct Selectors {
    pub version: i64,
    /// `YYYY-MM-DD`.
    pub verified_at: String,
    pub consent: Vec<String>,
    pub challenge: Vec<String>,
    /// `model_dump()`: every key, the model's fields in their checked form.
    dump: PyValue,
}

fn not_configured(message: impl Into<String>) -> AdapterError {
    AdapterError::not_configured(message)
}

impl Selectors {
    /// `Selectors.model_validate(data)` on what `yaml.safe_load` read.
    pub fn from_value(data: &PyValue) -> Result<Self, AdapterError> {
        let PyValue::Dict(items) = data else {
            return Err(not_configured(
                "selectors: Input should be a valid dictionary or instance of Selectors",
            ));
        };
        let mut errors = Vec::new();
        let version = match data.get("version") {
            None => {
                errors.push("version: Field required".to_owned());
                0
            }
            Some(v) => match heimdall_geoint_types::lax::int(&py_to_json(v)) {
                Ok(n)
                    if !matches!(
                        v,
                        PyValue::Date(_) | PyValue::DateTime(_) | PyValue::List(_) | PyValue::Dict(_)
                    ) =>
                {
                    n
                }
                Ok(_) => {
                    errors.push("version: Input should be a valid integer".to_owned());
                    0
                }
                Err(e) => {
                    errors.push(format!("version: {e}"));
                    0
                }
            },
        };
        let verified_at = match data.get("verified_at") {
            None => {
                errors.push("verified_at: Field required".to_owned());
                String::new()
            }
            Some(v) => match lax_date(v) {
                Some(d) => d,
                None => {
                    errors.push("verified_at: Input should be a valid date".to_owned());
                    String::new()
                }
            },
        };
        let mut list = |key: &str| match data.get(key) {
            None => Vec::new(),
            Some(PyValue::List(items)) => {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match item {
                        PyValue::Str(s) => out.push(s.clone()),
                        _ => errors.push(format!("{key}.{i}: Input should be a valid string")),
                    }
                }
                out
            }
            Some(_) => {
                errors.push(format!("{key}: Input should be a valid list"));
                Vec::new()
            }
        };
        let consent = list("consent");
        let challenge = list("challenge");
        if !errors.is_empty() {
            return Err(not_configured(format!("invalid {SELECTORS_FILE}: {}", errors.join("; "))));
        }
        let mut dump = items.clone();
        for (k, v) in &mut dump {
            match k {
                PyValue::Str(s) if s == "version" => *v = PyValue::Int(version.to_string()),
                PyValue::Str(s) if s == "verified_at" => *v = PyValue::Date(verified_at.clone()),
                PyValue::Str(s) if s == "consent" => {
                    *v = PyValue::List(consent.iter().cloned().map(PyValue::Str).collect())
                }
                PyValue::Str(s) if s == "challenge" => {
                    *v = PyValue::List(challenge.iter().cloned().map(PyValue::Str).collect())
                }
                _ => {}
            }
        }
        for (key, default) in [("consent", &consent), ("challenge", &challenge)] {
            if data.get(key).is_none() {
                dump.push((
                    PyValue::Str(key.to_owned()),
                    PyValue::List(default.iter().cloned().map(PyValue::Str).collect()),
                ));
            }
        }
        Ok(Self { version, verified_at, consent, challenge, dump: PyValue::Dict(dump) })
    }

    /// Reads `selectors.yaml` text, e.g. `include_str!("../selectors.yaml")`.
    pub fn from_yaml(text: &str) -> Result<Self, AdapterError> {
        Self::from_value(&read_mapping(text, SELECTORS_FILE)?)
    }

    /// `sel.at("results.ready")`: a nested value by dotted path; a missing one is `NotConfigured`.
    pub fn at(&self, path: &str) -> Result<&PyValue, AdapterError> {
        let mut node = &self.dump;
        for part in path.split('.') {
            node = match node {
                PyValue::Dict(_) => node.get(part),
                _ => None,
            }
            .ok_or_else(|| not_configured(format!("{SELECTORS_FILE} has no {}", repr(path))))?;
        }
        Ok(node)
    }

    /// [`Selectors::at`] for a value that must be text.
    pub fn at_str(&self, path: &str) -> Result<&str, AdapterError> {
        match self.at(path)? {
            PyValue::Str(s) => Ok(s),
            _ => Err(not_configured(format!("{SELECTORS_FILE}: {} is not text", repr(path)))),
        }
    }

    /// [`Selectors::at`] for a list of selectors.
    pub fn at_list(&self, path: &str) -> Result<Vec<String>, AdapterError> {
        match self.at(path)? {
            PyValue::List(items) => items
                .iter()
                .map(|i| match i {
                    PyValue::Str(s) => Ok(s.clone()),
                    _ => Err(not_configured(format!(
                        "{SELECTORS_FILE}: {} holds a value that is not text",
                        repr(path)
                    ))),
                })
                .collect(),
            _ => Err(not_configured(format!("{SELECTORS_FILE}: {} is not a list", repr(path)))),
        }
    }
}

/// Pydantic's lax `date`: a date, a `YYYY-MM-DD` string, or a datetime at midnight.
fn lax_date(value: &PyValue) -> Option<String> {
    let valid = |text: &str| {
        let format = time::macros::format_description!("[year]-[month]-[day]");
        time::Date::parse(text, &format).ok().map(|_| text.to_owned())
    };
    match value {
        PyValue::Date(d) => Some(d.clone()),
        PyValue::Str(s) if s.len() == 10 => valid(s),
        PyValue::DateTime(dt) => {
            let (date, time_part) = dt.split_at(10.min(dt.len()));
            let clock = time_part.trim_start();
            (clock.starts_with("00:00:00") && !clock.starts_with("00:00:00.")).then(|| date.to_owned())
        }
        _ => None,
    }
}

/// A YAML value as JSON (dates as their text, numbers past `i64` as text, NaN as null).
pub fn py_to_json(value: &PyValue) -> Value {
    match value {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => Value::Bool(*b),
        PyValue::Int(i) => i.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::String(i.clone())),
        PyValue::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        PyValue::Str(s) | PyValue::Date(s) | PyValue::DateTime(s) => Value::String(s.clone()),
        PyValue::List(items) => Value::Array(items.iter().map(py_to_json).collect()),
        PyValue::Dict(items) => {
            let mut map = Map::new();
            for (k, v) in items {
                let key = match k {
                    PyValue::Str(s) => s.clone(),
                    other => py_to_json(other).to_string(),
                };
                map.insert(key, py_to_json(v));
            }
            Value::Object(map)
        }
    }
}

fn read_mapping(text: &str, shown: &str) -> Result<PyValue, AdapterError> {
    let data = safe_load(text).map_err(|e| not_configured(format!("{shown}: {e}")))?;
    if !matches!(data, PyValue::Dict(_)) {
        return Err(not_configured(format!("{shown} is not a mapping")));
    }
    Ok(data)
}

fn read_dir(directory: &Path) -> Result<PyValue, AdapterError> {
    let path = directory.join(SELECTORS_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| not_configured(format!("{}: {}", path.display(), e.kind())))?;
    read_mapping(&text, &path.display().to_string())
}

/// `load_selectors`: the adapter directory's selectors.
pub fn load_selectors(directory: &Path) -> Result<Selectors, AdapterError> {
    Selectors::from_value(&read_dir(directory)?)
}

/// `fingerprint`: SHA-256 of `json.dumps(content, sort_keys=True, default=str)` over every key but
/// `version` and `verified_at`.
pub fn fingerprint(data: &PyValue) -> Result<String, AdapterError> {
    let PyValue::Dict(items) = data else {
        return Err(not_configured(format!("{SELECTORS_FILE} is not a mapping")));
    };
    let content: Vec<(PyValue, PyValue)> = items
        .iter()
        .filter(|(k, _)| !matches!(k, PyValue::Str(s) if UNHASHED.contains(&s.as_str())))
        .cloned()
        .collect();
    let text = dumps_sorted(&PyValue::Dict(content))
        .map_err(|e| not_configured(format!("{SELECTORS_FILE}: {e}")))?;
    Ok(sha256_hex(text))
}

/// Python's `==` between a value YAML gave and one JSON gave, for the lock's version.
fn py_eq(a: Option<&PyValue>, b: Option<&Value>) -> bool {
    fn number(v: &PyValue) -> Option<f64> {
        match v {
            PyValue::Bool(b) => Some(f64::from(u8::from(*b))),
            PyValue::Int(i) => i.parse().ok(),
            PyValue::Float(f) => Some(*f),
            _ => None,
        }
    }
    fn json_number(v: &Value) -> Option<f64> {
        match v {
            Value::Bool(b) => Some(f64::from(u8::from(*b))),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    match (a, b) {
        (None | Some(PyValue::None), None | Some(Value::Null)) => true,
        (Some(PyValue::Int(i)), Some(Value::Number(n))) if n.is_i64() || n.is_u64() => *i == n.to_string(),
        (Some(x), Some(y)) => match (number(x), json_number(y)) {
            (Some(p), Some(q)) => p == q,
            _ => match (x, y) {
                (PyValue::Str(s), Value::String(t)) => s == t,
                (PyValue::List(_) | PyValue::Dict(_), _) => py_to_json(x) == *y,
                _ => false,
            },
        },
        _ => false,
    }
}

fn dir_name(directory: &Path) -> String {
    directory.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `check_lock`: None when `selectors.lock` matches `selectors.yaml`, else what is wrong.
pub fn check_lock(directory: &Path) -> Result<Option<String>, AdapterError> {
    let data = read_dir(directory)?;
    let name = dir_name(directory);
    let lock_path = directory.join(LOCK_FILE);
    let lock_text = match std::fs::read_to_string(&lock_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(format!("{name}: no {LOCK_FILE}; run `heimdall selectors-lock {name}`")));
        }
        Err(e) => return Err(not_configured(format!("{}: {}", lock_path.display(), e.kind()))),
    };
    let lock: Value = serde_json::from_str(&lock_text)
        .map_err(|e| not_configured(format!("{}: {e}", lock_path.display())))?;
    let lock = lock
        .as_object()
        .ok_or_else(|| not_configured(format!("{} is not an object", lock_path.display())))?;
    let same_version = py_eq(data.get("version"), lock.get("version"));
    if lock.get("sha256").and_then(Value::as_str) == Some(fingerprint(&data)?.as_str()) && same_version {
        return Ok(None);
    }
    if same_version {
        return Ok(Some(format!("{name}: selectors changed without a version bump")));
    }
    Ok(Some(format!("{name}: version bumped; run `heimdall selectors-lock {name}`")))
}

/// `write_lock`: records the current selectors and returns what was written. Refuses
/// (`InvalidInput`) when they changed but the version did not.
pub fn write_lock(directory: &Path) -> Result<Value, AdapterError> {
    let data = read_dir(directory)?;
    let name = dir_name(directory);
    let lock_path = directory.join(LOCK_FILE);
    let sha = fingerprint(&data)?;
    let version = data.get("version").cloned().unwrap_or(PyValue::None);
    if let Ok(text) = std::fs::read_to_string(&lock_path) {
        let old: Value = serde_json::from_str(&text)
            .map_err(|e| not_configured(format!("{}: {e}", lock_path.display())))?;
        let old_sha = old.get("sha256");
        if old_sha != Some(&Value::String(sha.clone())) && py_eq(Some(&version), old.get("version")) {
            return Err(AdapterError::invalid_input(format!(
                "{name}: bump `version` in {SELECTORS_FILE} first"
            )));
        }
    }
    let version_text = match &version {
        PyValue::List(_) | PyValue::Dict(_) | PyValue::Date(_) | PyValue::DateTime(_) => {
            return Err(not_configured(format!("{SELECTORS_FILE}: version is not a number")));
        }
        other => dumps_sorted(other).map_err(not_configured)?,
    };
    let text = format!("{{\n  \"version\": {version_text},\n  \"sha256\": \"{sha}\"\n}}\n");
    std::fs::write(&lock_path, text)
        .map_err(|e| not_configured(format!("{}: {}", lock_path.display(), e.kind())))?;
    let mut out = Map::new();
    out.insert("version".to_owned(), py_to_json(&version));
    out.insert("sha256".to_owned(), Value::String(sha));
    Ok(Value::Object(out))
}

// ---------- reading saved pages ----------

/// One field of a result item in `selectors.yaml`, e.g. `{ sel: 'a', attr: 'href' }` or
/// `{ sel: '.t', text: true }`. Plain CSS only: [`extract_items`] runs it on saved HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    /// Empty: the item itself.
    pub sel: String,
    pub attr: Option<String>,
    pub text: bool,
}

impl FieldSpec {
    /// `FieldSpec.model_validate(spec)`.
    pub fn from_value(name: &str, spec: &PyValue) -> Result<Self, AdapterError> {
        let bad = |what: &str| not_configured(format!("{SELECTORS_FILE}: field {name}: {what}"));
        if !matches!(spec, PyValue::Dict(_)) {
            return Err(bad("Input should be a valid dictionary or instance of FieldSpec"));
        }
        let sel = match spec.get("sel") {
            Some(PyValue::Str(s)) => s.clone(),
            Some(_) => return Err(bad("sel: Input should be a valid string")),
            None => return Err(bad("sel: Field required")),
        };
        let attr = match spec.get("attr") {
            None | Some(PyValue::None) => None,
            Some(PyValue::Str(s)) => Some(s.clone()),
            Some(_) => return Err(bad("attr: Input should be a valid string")),
        };
        let text = match spec.get("text") {
            None => false,
            Some(v @ (PyValue::Bool(_) | PyValue::Int(_) | PyValue::Float(_) | PyValue::Str(_))) => {
                heimdall_geoint_types::lax::boolean(&py_to_json(v)).map_err(|e| bad(&format!("text: {e}")))?
            }
            Some(_) => return Err(bad("text: Input should be a valid boolean")),
        };
        Ok(Self { sel, attr, text })
    }
}

/// One result item: each field's value, in the order the specs name them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row(pub Vec<(String, Option<String>)>);

impl Row {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.as_deref())
    }
}

fn field(
    doc: &Document,
    item: usize,
    spec: &FieldSpec,
    selector: Option<&SelectorList>,
    base_url: &str,
) -> Result<Option<String>, AdapterError> {
    let node = match selector {
        Some(sel) => match doc.select_first(item, sel) {
            Some(n) => n,
            None => return Ok(None),
        },
        None => item,
    };
    if let Some(attr) = &spec.attr {
        let Some(value) = doc.attr(node, attr).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        let value = strip(value);
        if attr == "href" || attr == "src" {
            return urljoin(base_url, value).map(Some).map_err(AdapterError::parse_error);
        }
        return Ok(Some(value.to_owned()));
    }
    let text = collapse_space(&doc.text(node, " "));
    let text = strip(&text);
    Ok(if text.is_empty() { None } else { Some(text.to_owned()) })
}

/// `extract_items`: every element matching `item`, as its fields' values. Relative and
/// protocol-relative `href`/`src` values are resolved against `base_url` as Python's `urljoin`
/// resolves them. Missing fields are None. `fields` is the mapping `selectors.yaml` holds
/// (`sel.at("results.fields")`).
pub fn extract_items(
    html: &str,
    item: &str,
    fields: &PyValue,
    base_url: &str,
) -> Result<Vec<Row>, AdapterError> {
    let PyValue::Dict(entries) = fields else {
        return Err(not_configured(format!("{SELECTORS_FILE}: fields is not a mapping")));
    };
    let mut specs = Vec::new();
    for (k, v) in entries {
        let name = match k {
            PyValue::Str(s) => s.clone(),
            other => py_to_json(other).to_string(),
        };
        let spec = FieldSpec::from_value(&name, v)?;
        let selector = if spec.sel.is_empty() {
            None
        } else {
            Some(SelectorList::parse(&spec.sel).map_err(|e| not_configured(e.to_string()))?)
        };
        specs.push((name, spec, selector));
    }
    let items = SelectorList::parse(item).map_err(|e| not_configured(e.to_string()))?;
    let doc = Document::parse(html);
    let mut rows = Vec::new();
    for node in doc.select(doc.root(), &items) {
        let mut row = Vec::with_capacity(specs.len());
        for (name, spec, selector) in &specs {
            row.push((name.clone(), field(&doc, node, spec, selector.as_ref(), base_url)?));
        }
        rows.push(Row(row));
    }
    Ok(rows)
}

// ---------- driving the page ----------

/// `pause`: a human-paced gap between UI actions (04 §5.1), uniformly between the two bounds.
pub async fn pause(low: Duration, high: Duration) {
    let span = high.saturating_sub(low).as_secs_f64();
    let wait = low.as_secs_f64() + rand::random::<f64>() * span;
    tokio::time::sleep(Duration::from_secs_f64(wait)).await;
}

/// The reference's default pause, 0.5 to 2.5 s.
pub async fn pause_default() {
    pause(Duration::from_millis(500), Duration::from_millis(2500)).await;
}

/// `first_match`: the first selector with a visible match on the page right now, without waiting.
pub async fn first_match(
    page: &dyn BrowserPage,
    selectors: &[String],
) -> Result<Option<String>, AdapterError> {
    for selector in selectors {
        if page.is_visible(selector).await? {
            return Ok(Some(selector.clone()));
        }
    }
    Ok(None)
}

/// `dismiss_consent`: clicks the first visible consent button; false when there is none.
pub async fn dismiss_consent(page: &dyn BrowserPage, selectors: &[String]) -> Result<bool, AdapterError> {
    let Some(selector) = first_match(page, selectors).await? else {
        return Ok(false);
    };
    page.click(&selector).await?;
    Ok(true)
}

/// The keyword arguments of [`wait_for_ready`], with the reference's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitOptions {
    pub timeout: Duration,
    pub max_handoffs: u32,
    pub poll: Duration,
    pub settle: Duration,
}

impl Default for WaitOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
            max_handoffs: 2,
            poll: Duration::from_millis(500),
            settle: Duration::from_secs(10),
        }
    }
}

/// `wait_for_ready`: waits until `ready` is visible (04 §5.3 step 3).
///
/// Consent screens are dismissed. A challenge pauses the run for the operator; after they resume,
/// the page gets up to `settle` to leave the challenge (a solved CAPTCHA usually redirects), then the
/// wait starts over. More than `max_handoffs` challenges in one wait are `ChallengeRequired`;
/// nothing ready by the deadline is `Timeout`; a cancelled run stops at once.
pub async fn wait_for_ready(
    ctx: &dyn RunContext,
    sel: &Selectors,
    ready: &str,
    options: WaitOptions,
) -> Result<(), AdapterError> {
    let page = ctx.browser()?.page();
    let mut handoffs = 0;
    let mut deadline = Instant::now() + options.timeout;
    // After a resume: don't count a challenge that is still going away.
    let mut settle_until: Option<Instant> = None;
    loop {
        if ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        if page.is_visible(ready).await? {
            return Ok(());
        }
        if dismiss_consent(page, &sel.consent).await? {
            ctx.log().info("browser.consent_dismissed", &[("url", Value::String(page.url()))]);
            pause_default().await;
            continue;
        }
        let challenge = first_match(page, &sel.challenge).await?;
        if challenge.is_some() && settle_until.is_some_and(|until| Instant::now() < until) {
            tokio::time::sleep(options.poll).await;
            continue;
        }
        if let Some(challenge) = challenge {
            if handoffs >= options.max_handoffs {
                return Err(AdapterError::challenge_required(format!(
                    "challenge still shown after {handoffs} hand-offs: {challenge}"
                )));
            }
            handoffs += 1;
            let url = page.url();
            ctx.log().info(
                "browser.challenge",
                &[("url", Value::String(url.clone())), ("selector", Value::String(challenge))],
            );
            ctx.needs_human(&format!("Challenge on {url}. Solve it in the live view, then resume."), 600)
                .await?;
            let until = Instant::now() + options.settle;
            settle_until = Some(until);
            deadline = until + options.timeout;
            continue;
        }
        if Instant::now() > deadline {
            return Err(AdapterError::timeout(format!(
                "{} did not appear within {}s",
                repr(ready),
                crate::pyfloat::format_g(options.timeout.as_secs_f64())
            )));
        }
        tokio::time::sleep(options.poll).await;
    }
}

/// What [`capture_page`] stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCapture {
    pub screenshot: EvidenceRef,
    pub html_ref: EvidenceRef,
    /// Exactly what was stored, so parsing reads the evidence, not a later DOM.
    pub html: String,
}

/// `capture_page`: screenshot (full page, PNG) and rendered HTML of the current page as evidence
/// (04 §5.3 step 5).
pub async fn capture_page(ctx: &dyn RunContext) -> Result<PageCapture, AdapterError> {
    let page = ctx.browser()?.page();
    let url = page.url();
    let png = page.screenshot_png().await?;
    let html = page.content().await?;
    let options = |mime: &str, name: &str| CaptureOptions {
        mime: Some(mime.to_owned()),
        source_url: Some(url.clone()),
        original_name: Some(name.to_owned()),
        ..CaptureOptions::default()
    };
    let screenshot = ctx.capture(CaptureData::Bytes(png), options("image/png", "page.png")).await?;
    let html_ref =
        ctx.capture(CaptureData::Bytes(html.clone().into_bytes()), options("text/html", "page.html")).await?;
    Ok(PageCapture { screenshot, html_ref, html })
}
