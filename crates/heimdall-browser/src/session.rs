//! Browser sessions for browser adapters (04 §5, 06 §2-3). Port of `browser/session.py`.
//!
//! One Chromium per run, launched on the run's leased profile with the run's egress route, so
//! cookies and consent state persist between runs while a crash or a hang never outlives its run
//! (NFR-003). Each session starts its own Playwright driver (a Node process the binding runs) and
//! stops it on close, as the reference starts and stops `async_playwright()` per session.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::BrowserSession;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, DevTools, LoadState, PageResponse, RedirectHop, RefusedUrls, RequestFilter, ResponseHandler,
    WaitUntil,
};
use heimdall_core::config::BrowserSettings;
use heimdall_core::{AdapterError, ErrorClass};
use heimdall_egress::{BrowserLaunchOptions, ResolvedRoute, browser_launch_options};
use playwright_rs::protocol::response::HeaderEntry;
use playwright_rs::protocol::{
    BrowserContext, BrowserContextOptions, CDPSession, GotoOptions, Page, Playwright, ProxySettings, Route,
    ScreenshotOptions, ScreenshotType, Viewport,
};
use serde_json::{Map, Value, json};
// Card A25's page calls.
use heimdall_adapter_sdk::browser_kit::RequestAnswer;
use playwright_rs::protocol::{FetchOptions, WaitForOptions, WaitForState};
use playwright_rs::protocol::{Request, ResponseObject};
use playwright_rs::server::channel_owner::ChannelOwner;

/// The first line of a Playwright error, as the reference quotes `str(exc).splitlines()[0]`.
fn first_line(e: &playwright_rs::Error) -> String {
    e.to_string().lines().next().unwrap_or_default().to_owned()
}

fn failed_to_start(e: &playwright_rs::Error) -> AdapterError {
    AdapterError::source_unavailable(format!("browser failed to start: {}", first_line(e)))
}

/// A Playwright error on a page call. The reference lets Playwright's own exception through, and
/// its run ends as `InternalError` (`Error: …` / `TimeoutError: …`). Rust adapters return an
/// [`AdapterError`], so a Playwright timeout is `Timeout` and anything else `SourceUnavailable`,
/// with the reference's message.
pub fn page_error(e: &playwright_rs::Error) -> AdapterError {
    match e {
        playwright_rs::Error::Timeout(_) | playwright_rs::Error::AssertionTimeout(_) => {
            AdapterError::timeout(format!("TimeoutError: {}", first_line(e)))
        }
        playwright_rs::Error::Context(_, inner) if matches!(**inner, playwright_rs::Error::Timeout(_)) => {
            AdapterError::timeout(format!("TimeoutError: {}", first_line(e)))
        }
        _ => AdapterError::source_unavailable(format!("Error: {}", first_line(e))),
    }
}

/// The page of a session: the SDK's [`BrowserPage`] over Playwright's `Page`.
#[derive(Clone)]
pub struct PlaywrightPage {
    page: Page,
    /// The DevTools session of [`BrowserPage::refuse_requests`] while it is on.
    guard: Arc<Mutex<Option<CDPSession>>>,
    /// The listener of [`BrowserPage::on_response`]; None while there is none. Playwright's page
    /// hears responses through one handler, added once, that calls whatever is here.
    responses: Arc<ResponseListener>,
}

#[derive(Default)]
struct ResponseListener {
    handler: Mutex<Option<ResponseHandler>>,
    subscribed: tokio::sync::Mutex<bool>,
}

impl PlaywrightPage {
    pub fn new(page: Page) -> Self {
        Self { page, guard: Arc::default(), responses: Arc::default() }
    }

    /// The Playwright page itself, for what the SDK's trait doesn't carry yet (tests, and the
    /// browser adapter cards that widen the trait, ADR-0046).
    pub fn inner(&self) -> &Page {
        &self.page
    }

    /// `page.evaluate(expression)`: a JavaScript expression or function, its JSON value back.
    pub async fn evaluate(&self, expression: &str) -> Result<Value, AdapterError> {
        self.page.evaluate::<Value>(expression, ()).await.map_err(|e| page_error(&e))
    }
}

#[async_trait]
impl BrowserPage for PlaywrightPage {
    fn url(&self) -> String {
        self.page.url()
    }

    async fn goto(&self, url: &str) -> Result<(), AdapterError> {
        self.page.goto(url, None).await.map(|_| ()).map_err(|e| page_error(&e))
    }

    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError> {
        self.page.locator(selector).first().is_visible().await.map_err(|e| page_error(&e))
    }

    async fn click(&self, selector: &str) -> Result<(), AdapterError> {
        self.page.locator(selector).first().click(None).await.map_err(|e| page_error(&e))
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        let options =
            ScreenshotOptions::builder().full_page(true).screenshot_type(ScreenshotType::Png).build();
        self.page.screenshot(options).await.map_err(|e| page_error(&e))
    }

    async fn content(&self) -> Result<String, AdapterError> {
        self.page.content().await.map_err(|e| page_error(&e))
    }

    async fn goto_until(&self, url: &str, wait_until: WaitUntil) -> Result<(), AdapterError> {
        self.page.goto(url, Some(goto_options(wait_until))).await.map(|_| ()).map_err(|e| page_error(&e))
    }

    async fn reload(&self, wait_until: WaitUntil) -> Result<(), AdapterError> {
        self.page.reload(Some(goto_options(wait_until))).await.map(|_| ()).map_err(|e| page_error(&e))
    }

    async fn count(&self, selector: &str) -> Result<usize, AdapterError> {
        self.page.locator(selector).count().await.map_err(|e| page_error(&e))
    }

    async fn set_input_files(&self, selector: &str, path: &Path) -> Result<(), AdapterError> {
        self.page
            .locator(selector)
            .first()
            .set_input_files(&path.to_path_buf(), None)
            .await
            .map_err(|e| page_error(&e))
    }

    async fn mouse_wheel(&self, delta_x: f64, delta_y: f64) -> Result<(), AdapterError> {
        self.page.mouse().wheel(delta_x, delta_y).await.map_err(|e| page_error(&e))
    }

    async fn wait_for_visible(&self, selector: &str, timeout: Duration) -> Result<bool, AdapterError> {
        let options = WaitForOptions::builder()
            .state(WaitForState::Visible)
            .timeout(timeout.as_secs_f64() * 1000.0)
            .build();
        match self.page.locator(selector).first().wait_for(options).await {
            Ok(()) => Ok(true),
            Err(e) if page_error(&e).class == ErrorClass::Timeout => Ok(false),
            Err(e) => Err(page_error(&e)),
        }
    }

    async fn wait_for_load_state(&self, state: WaitUntil) -> Result<(), AdapterError> {
        let state = match state {
            WaitUntil::Load => playwright_rs::protocol::WaitUntil::Load,
            WaitUntil::DomContentLoaded => playwright_rs::protocol::WaitUntil::DomContentLoaded,
        };
        self.page.wait_for_load_state(Some(state)).await.map_err(|e| page_error(&e))
    }

    async fn upload_via_file_chooser(
        &self,
        click: &str,
        path: &Path,
        timeout: Duration,
    ) -> Result<(), AdapterError> {
        let waiter = self
            .page
            .expect_file_chooser(Some(timeout.as_secs_f64() * 1000.0))
            .await
            .map_err(|e| page_error(&e))?;
        self.page.locator(click).first().click(None).await.map_err(|e| page_error(&e))?;
        let chooser = waiter.wait().await.map_err(|e| page_error(&e))?;
        chooser.set_files(&[path.to_path_buf()]).await.map_err(|e| page_error(&e))
    }

    async fn request_without_redirects(
        &self,
        url: &str,
        timeout: Duration,
    ) -> Result<RequestAnswer, AdapterError> {
        let context = self.page.context().map_err(|e| page_error(&e))?;
        let request = context.request().await.map_err(|e| page_error(&e))?;
        let mut options = FetchOptions::default();
        options.max_redirects = Some(0);
        options.timeout = Some(timeout.as_secs_f64() * 1000.0);
        let response = request.get(url, options).await.map_err(|e| page_error(&e))?;
        let location = response
            .headers()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.clone());
        Ok(RequestAnswer { status: response.status(), location })
    }

    async fn all_inner_texts(&self, selector: &str) -> Result<Vec<String>, AdapterError> {
        self.page.locator(selector).all_inner_texts().await.map_err(|e| page_error(&e))
    }

    async fn inner_text(&self, selector: &str) -> Result<String, AdapterError> {
        self.page.locator(selector).inner_text().await.map_err(|e| page_error(&e))
    }

    async fn evaluate_with(&self, script: &str, arg: Value) -> Result<Value, AdapterError> {
        self.page.evaluate::<Value>(script, arg).await.map_err(|e| page_error(&e))
    }

    async fn screenshot_jpeg(&self, quality: u8) -> Result<Vec<u8>, AdapterError> {
        let options =
            ScreenshotOptions::builder().screenshot_type(ScreenshotType::Jpeg).quality(quality).build();
        self.page.screenshot(options).await.map_err(|e| page_error(&e))
    }

    async fn goto_status(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Duration,
    ) -> Result<Option<u16>, AdapterError> {
        let mut options = goto_options(wait_until);
        options.timeout = Some(timeout);
        match self.page.goto(url, Some(options)).await {
            Ok(response) => Ok(response.map(|r| r.status())),
            Err(e) => Err(match page_error(&e) {
                timeout if timeout.class == ErrorClass::Timeout => timeout,
                _ => AdapterError::source_unavailable(error_text(&e)),
            }),
        }
    }

    async fn title(&self) -> Result<String, AdapterError> {
        self.page.title().await.map_err(|e| page_error(&e))
    }

    async fn evaluate(&self, expression: &str) -> Result<Value, AdapterError> {
        PlaywrightPage::evaluate(self, expression).await
    }

    async fn wait_for_load_state_within(
        &self,
        state: WaitUntil,
        timeout: Duration,
    ) -> Result<(), AdapterError> {
        let state = goto_options(state).wait_until;
        match tokio::time::timeout(timeout, self.page.wait_for_load_state(state)).await {
            Ok(done) => done.map_err(|e| page_error(&e)),
            Err(_) => Err(AdapterError::timeout(format!(
                "TimeoutError: page.wait_for_load_state: Timeout {}ms exceeded.",
                timeout.as_millis()
            ))),
        }
    }

    async fn refuse_requests(&self, refuse: RequestFilter, refused: RefusedUrls) -> Result<(), AdapterError> {
        // Two hooks, because neither sees everything: Playwright's routing covers every frame but
        // not redirect hops; the page's own DevTools session pauses those too.
        let context = self.page.context().map_err(|e| page_error(&e))?;
        let cdp = context.new_cdp_session(&self.page).await.map_err(|e| page_error(&e))?;
        let (filter, seen, session) = (refuse.clone(), refused.clone(), cdp.clone());
        cdp.on("Fetch.requestPaused", move |event: Value| {
            let (filter, seen, session) = (filter.clone(), seen.clone(), session.clone());
            async move {
                let id = event["requestId"].clone();
                let url = event["request"]["url"].as_str().unwrap_or_default().to_owned();
                let _ = if filter(&url) {
                    push(&seen, url);
                    let params = json!({"requestId": id, "errorReason": "BlockedByClient"});
                    session.send("Fetch.failRequest", Some(params)).await
                } else {
                    session.send("Fetch.continueRequest", Some(json!({"requestId": id}))).await
                };
                Ok(())
            }
        });
        let patterns = json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]});
        cdp.send("Fetch.enable", Some(patterns)).await.map_err(|e| page_error(&e))?;
        *self.guard.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cdp);
        self.page
            .route(GUARD_PATTERN, move |route: Route| {
                let (filter, seen) = (refuse.clone(), refused.clone());
                async move {
                    let url = route.request().url().to_owned();
                    if filter(&url) {
                        push(&seen, url);
                        route.abort(Some("blockedbyclient")).await
                    } else {
                        route.fallback(None).await
                    }
                }
            })
            .await
            .map_err(|e| page_error(&e))
    }

    async fn allow_requests(&self) {
        let _ = self.page.unroute(GUARD_PATTERN).await;
        let cdp = self.guard.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(cdp) = cdp {
            let _ = cdp.send("Fetch.disable", None).await;
            let _ = cdp.detach().await;
        }
    }

    async fn goto_response(
        &self,
        url: &str,
        wait_until: WaitUntil,
        timeout: Duration,
    ) -> Result<Option<Arc<dyn PageResponse>>, AdapterError> {
        let mut options = goto_options(wait_until);
        options.timeout = Some(timeout);
        match self.page.goto(url, Some(options)).await {
            Ok(None) => Ok(None),
            Ok(Some(response)) => {
                let main_frame = self.main_frame_guid().await;
                Ok(Some(Arc::new(PlaywrightResponse { inner: Inner::Navigation(response), main_frame })))
            }
            Err(e) => Err(match page_error(&e) {
                timeout if timeout.class == ErrorClass::Timeout => timeout,
                _ => AdapterError::source_unavailable(error_text(&e)),
            }),
        }
    }

    async fn wait_for_state(&self, state: LoadState, timeout: Duration) -> Result<(), AdapterError> {
        let wait_until = match state {
            LoadState::Load => playwright_rs::protocol::WaitUntil::Load,
            LoadState::DomContentLoaded => playwright_rs::protocol::WaitUntil::DomContentLoaded,
            LoadState::NetworkIdle => playwright_rs::protocol::WaitUntil::NetworkIdle,
        };
        // The binding's call takes no timeout of its own.
        match tokio::time::timeout(timeout, self.page.wait_for_load_state(Some(wait_until))).await {
            Ok(done) => done.map_err(|e| page_error(&e)),
            Err(_) => Err(AdapterError::timeout(format!(
                "TimeoutError: Timeout {}ms exceeded.",
                timeout.as_millis()
            ))),
        }
    }

    async fn on_response(&self, handler: ResponseHandler) -> Result<(), AdapterError> {
        let main_frame = self.main_frame_guid().await;
        *self.responses.handler.lock().unwrap_or_else(PoisonError::into_inner) = Some(handler);
        let mut subscribed = self.responses.subscribed.lock().await;
        if *subscribed {
            return Ok(());
        }
        // The binding has no way to take a handler off again, so this one stays for the page's
        // life and does nothing while no listener is set.
        let listener = Arc::clone(&self.responses);
        self.page
            .on_response(move |response| {
                let handler = listener.handler.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(handler) = handler {
                    let main_frame = main_frame.clone();
                    handler(Arc::new(PlaywrightResponse { inner: Inner::Event(response), main_frame }));
                }
                async { Ok(()) }
            })
            .await
            .map_err(|e| page_error(&e))?;
        *subscribed = true;
        Ok(())
    }

    fn remove_response_listener(&self) {
        *self.responses.handler.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    async fn devtools(&self) -> Result<Box<dyn DevTools>, AdapterError> {
        let context = self.page.context().map_err(|e| page_error(&e))?;
        let session = context.new_cdp_session(&self.page).await.map_err(|e| page_error(&e))?;
        Ok(Box::new(PlaywrightDevTools(session)))
    }

    fn viewport_size(&self) -> Option<(u32, u32)> {
        self.page.viewport_size().map(|v| (v.width, v.height))
    }

    async fn get_attribute(
        &self,
        selector: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<Option<String>, AdapterError> {
        // The binding's call waits for the element without a timeout of its own.
        let locator = self.page.locator(selector).first();
        match tokio::time::timeout(timeout, locator.get_attribute(name)).await {
            Ok(value) => value.map_err(|e| page_error(&e)),
            Err(_) => Err(AdapterError::timeout(format!(
                "TimeoutError: Locator.get_attribute: Timeout {}ms exceeded.",
                timeout.as_millis()
            ))),
        }
    }
}

/// The route [`BrowserPage::refuse_requests`] adds. `unroute` removes every handler of a pattern,
/// so a test's own handlers should use another pattern (a host's).
const GUARD_PATTERN: &str = "**/*";

fn push(refused: &RefusedUrls, url: String) {
    refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(url);
}

impl PlaywrightPage {
    /// The main frame's protocol id, to tell the page's own documents from its frames'.
    async fn main_frame_guid(&self) -> Option<String> {
        self.page.main_frame().await.ok().map(|frame| ChannelOwner::guid(&frame).to_owned())
    }
}

/// The first line of Playwright's own message, as Python's `str(exc).splitlines()[0]` reads it:
/// without the binding's prefix (`Protocol error: `).
pub fn error_text(e: &playwright_rs::Error) -> String {
    let text = match e {
        playwright_rs::Error::ProtocolError(message) => message.clone(),
        playwright_rs::Error::Context(_, inner) => return error_text(inner),
        other => other.to_string(),
    };
    text.lines().next().unwrap_or_default().to_owned()
}

/// A DevTools session: the SDK's [`DevTools`] over Playwright's `CDPSession`.
struct PlaywrightDevTools(CDPSession);

#[async_trait]
impl DevTools for PlaywrightDevTools {
    async fn send(&self, method: &str, params: Option<Value>) -> Result<Value, AdapterError> {
        let answer = self.0.send(method, params).await.map_err(|e| page_error(&e))?;
        // playwright-rs 0.22 hands back the CDP answer inside `result`.
        Ok(match answer {
            Value::Object(mut map) if map.len() == 1 && map.contains_key("result") => {
                map.remove("result").unwrap_or(Value::Null)
            }
            other => other,
        })
    }

    async fn detach(&self) -> Result<(), AdapterError> {
        self.0.detach().await.map_err(|e| page_error(&e))
    }
}

/// A response: the SDK's [`PageResponse`] over what Playwright hands a `response` listener, or what
/// `goto` returns.
struct PlaywrightResponse {
    inner: Inner,
    main_frame: Option<String>,
}

enum Inner {
    Event(ResponseObject),
    Navigation(playwright_rs::protocol::Response),
}

impl PlaywrightResponse {
    fn request(&self) -> Option<Request> {
        match &self.inner {
            Inner::Event(response) => {
                let parent = ChannelOwner::parent(response)?;
                parent.as_any().downcast_ref::<Request>().cloned()
            }
            Inner::Navigation(response) => response.request(),
        }
    }

    fn need_request(&self) -> Result<Request, AdapterError> {
        self.request().ok_or_else(|| AdapterError::source_unavailable("Error: the response has no request"))
    }
}

fn pairs(headers: Vec<HeaderEntry>) -> Vec<(String, String)> {
    headers.into_iter().map(|h| (h.name, h.value)).collect()
}

/// `header_value`: the values of one header, joined as Playwright joins them.
fn header_value(headers: &[HeaderEntry], name: &str) -> Option<String> {
    let values: Vec<&str> =
        headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value.as_str()).collect();
    if values.is_empty() {
        return None;
    }
    Some(values.join(if name.eq_ignore_ascii_case("set-cookie") { "\n" } else { ", " }))
}

#[async_trait]
impl PageResponse for PlaywrightResponse {
    fn url(&self) -> String {
        match &self.inner {
            Inner::Event(r) => r.url().to_owned(),
            Inner::Navigation(r) => r.url().to_owned(),
        }
    }

    fn status(&self) -> u16 {
        match &self.inner {
            Inner::Event(r) => r.status(),
            Inner::Navigation(r) => r.status(),
        }
    }

    fn status_text(&self) -> String {
        match &self.inner {
            Inner::Event(r) => r.status_text().to_owned(),
            Inner::Navigation(r) => r.status_text().to_owned(),
        }
    }

    fn method(&self) -> String {
        self.request().map(|r| r.method()).unwrap_or_default()
    }

    fn post_data(&self) -> Option<Vec<u8>> {
        self.request()?.post_data_buffer()
    }

    fn is_main_document(&self) -> Result<bool, AdapterError> {
        let request = self.need_request()?;
        let frame = request.frame().map(|f| ChannelOwner::guid(&f).to_owned());
        Ok(request.is_navigation_request() && frame.is_some() && frame == self.main_frame)
    }

    async fn request_headers(&self) -> Result<Vec<(String, String)>, AdapterError> {
        self.need_request()?.headers_array().await.map(pairs).map_err(|e| page_error(&e))
    }

    async fn headers(&self) -> Result<Vec<(String, String)>, AdapterError> {
        match &self.inner {
            Inner::Event(r) => r.raw_headers().await,
            Inner::Navigation(r) => r.headers_array().await,
        }
        .map(pairs)
        .map_err(|e| page_error(&e))
    }

    async fn body(&self) -> Result<Vec<u8>, AdapterError> {
        match &self.inner {
            Inner::Event(r) => r.body().await,
            Inner::Navigation(r) => r.body().await,
        }
        .map_err(|e| page_error(&e))
    }

    async fn redirected_from(&self) -> Result<Vec<RedirectHop>, AdapterError> {
        let mut chain = Vec::new();
        let mut previous = self.need_request()?.redirected_from();
        while let Some(request) = previous {
            let (status, location) = match request.response().await.map_err(|e| page_error(&e))? {
                Some(hop) => {
                    let headers = hop.headers_array().await.map_err(|e| page_error(&e))?;
                    (Some(hop.status()), header_value(&headers, "location"))
                }
                None => (None, None),
            };
            chain.push(RedirectHop { url: request.url(), status, location });
            previous = request.redirected_from();
        }
        Ok(chain)
    }

    async fn security_details(&self) -> Result<Option<Map<String, Value>>, AdapterError> {
        let details = match &self.inner {
            Inner::Event(r) => r.security_details().await,
            Inner::Navigation(r) => r.security_details().await,
        }
        .map_err(|e| page_error(&e))?;
        // Playwright's Python client hands over the keys the browser reported and no others.
        Ok(details.map(|d| {
            let mut map = Map::new();
            let mut put = |key: &str, value: Option<Value>| {
                if let Some(value) = value {
                    map.insert(key.to_owned(), value);
                }
            };
            put("issuer", d.issuer.map(Value::from));
            put("protocol", d.protocol.map(Value::from));
            put("subjectName", d.subject_name.map(Value::from));
            put("validFrom", d.valid_from.map(Value::from));
            put("validTo", d.valid_to.map(Value::from));
            map
        }))
    }
}

fn goto_options(wait_until: WaitUntil) -> GotoOptions {
    let mut options = GotoOptions::new();
    options.wait_until = Some(match wait_until {
        WaitUntil::Load => playwright_rs::protocol::WaitUntil::Load,
        WaitUntil::DomContentLoaded => playwright_rs::protocol::WaitUntil::DomContentLoaded,
    });
    options
}

/// What a browser adapter gets as `ctx.browser`.
pub struct PlaywrightSession {
    page: PlaywrightPage,
    context: BrowserContext,
    profile: String,
    browser_version: Option<String>,
    playwright: Option<Playwright>,
}

impl PlaywrightSession {
    /// A session over a page someone else launched (the test kit).
    pub(crate) fn from_parts(
        page: Page,
        context: BrowserContext,
        profile: String,
        browser_version: Option<String>,
        playwright: Option<Playwright>,
    ) -> Self {
        Self { page: PlaywrightPage::new(page), context, profile, browser_version, playwright }
    }

    pub fn playwright_page(&self) -> &PlaywrightPage {
        &self.page
    }

    pub fn context(&self) -> &BrowserContext {
        &self.context
    }

    /// Closes the browser and stops the driver; errors on the way are ignored, as in the reference.
    pub async fn close(&self) {
        let _ = self.context.close().await;
        if let Some(pw) = &self.playwright {
            let _ = pw.shutdown().await;
        }
    }
}

impl BrowserSession for PlaywrightSession {
    fn page(&self) -> &dyn BrowserPage {
        &self.page
    }

    fn profile(&self) -> &str {
        &self.profile
    }

    fn browser_version(&self) -> Option<&str> {
        self.browser_version.as_deref()
    }
}

/// Playwright's `launch_persistent_context` keyword arguments from the egress crate's options.
pub fn context_options(launch: &BrowserLaunchOptions, executable: Option<&Path>) -> BrowserContextOptions {
    let mut b = BrowserContextOptions::builder()
        .headless(launch.headless)
        .chromium_sandbox(launch.chromium_sandbox)
        .args(launch.args.clone())
        .locale(launch.locale.clone())
        .timezone_id(launch.timezone_id.clone())
        .viewport(Viewport { width: launch.viewport.width, height: launch.viewport.height })
        .accept_downloads(launch.accept_downloads)
        .timeout(f64::from(launch.timeout))
        .service_workers(launch.service_workers.clone());
    if let Some(proxy) = &launch.proxy {
        let mut p = ProxySettings::new(proxy.server.clone());
        p.bypass = Some(proxy.bypass.clone());
        p.username.clone_from(&proxy.username);
        p.password.clone_from(&proxy.password);
        b = b.proxy(p);
    }
    if let Some(path) = executable {
        b = b.executable_path(path.to_string_lossy().into_owned());
    }
    b.build()
}

/// Opens Chromium on the profile directory with the route's options. `executable` overrides the
/// Chromium the driver installed (tests on machines with another Chromium); production passes none.
pub async fn open_session(
    profile_dir: &Path,
    profile_label: &str,
    route: &ResolvedRoute,
    settings: &BrowserSettings,
    executable: Option<&PathBuf>,
) -> Result<PlaywrightSession, AdapterError> {
    let options =
        context_options(&browser_launch_options(route, settings)?, executable.map(PathBuf::as_path));
    let pw = Playwright::launch().await.map_err(|e| failed_to_start(&e))?;
    let context = match pw
        .chromium()
        .launch_persistent_context_with_options(profile_dir.to_string_lossy().into_owned(), options)
        .await
    {
        Ok(c) => c,
        Err(e) => {
            let _ = pw.shutdown().await;
            return Err(failed_to_start(&e));
        }
    };
    let started = async {
        let page = match context.pages().into_iter().next() {
            Some(p) => p,
            None => context.new_page().await?,
        };
        let version = version(&context, &page).await?;
        Ok::<_, playwright_rs::Error>((page, version))
    }
    .await;
    match started {
        Ok((page, version)) => {
            Ok(PlaywrightSession::from_parts(page, context, profile_label.to_owned(), version, Some(pw)))
        }
        Err(e) => {
            let _ = context.close().await;
            let _ = pw.shutdown().await;
            Err(failed_to_start(&e))
        }
    }
}

/// e.g. `chromium 153.0.8010.12` (NFR-012). A persistent context has no Browser object, so ask CDP.
pub(crate) async fn version(
    context: &BrowserContext,
    page: &Page,
) -> Result<Option<String>, playwright_rs::Error> {
    let cdp = context.new_cdp_session(page).await?;
    let answer = cdp.send("Browser.getVersion", None).await;
    let _ = cdp.detach().await;
    Ok(product_version(&answer?))
}

/// `Browser.getVersion`'s `product` ("Chrome/153.0.8010.12") as `chromium <number>`. playwright-rs
/// 0.22 hands back the CDP answer inside `result`; both shapes are read.
fn product_version(answer: &Value) -> Option<String> {
    let product = answer
        .get("product")
        .or_else(|| answer.get("result").and_then(|r| r.get("product")))
        .map(|p| match p {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let (_, number) = product.split_once('/')?;
    (!number.is_empty()).then(|| format!("chromium {number}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nfr012_version_is_read_from_the_cdp_product() {
        assert_eq!(
            product_version(&json!({"product": "Chrome/153.0.8010.12"})).as_deref(),
            Some("chromium 153.0.8010.12")
        );
        assert_eq!(
            product_version(&json!({"result": {"product": "HeadlessChrome/158.0.8127.88"}})).as_deref(),
            Some("chromium 158.0.8127.88")
        );
        assert_eq!(product_version(&json!({"product": "Chrome"})), None);
        assert_eq!(product_version(&json!({"product": "Chrome/"})), None);
        assert_eq!(product_version(&json!({})), None);
    }
}
