//! Chromium flags and launch options for a route (04 §5.1, 06 §2).

use heimdall_core::AdapterError;
use heimdall_core::config::BrowserSettings;
use serde::Serialize;

use crate::pyurl::urlsplit;
use crate::route::ResolvedRoute;

/// Chromium flags for every browser context (06 §2, §8). WebRTC may only use the proxied path, so
/// it can't reveal the host's addresses; Chromium doesn't announce automation
/// (`navigator.webdriver`), which Bing and Google refuse (ADR-0014); the rest keeps Chromium from
/// phoning home outside the route.
pub const BROWSER_ARGS: [&str; 10] = [
    "--disable-blink-features=AutomationControlled",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-domain-reliability",
    "--disable-sync",
    "--no-default-browser-check",
    "--no-first-run",
    "--metrics-recording-only",
];

/// Over Tor Chromium's own resolver answers for no name but the proxy's, so nothing it would look up
/// itself (a DNS prefetch hint in a hostile page, say) can leave outside the route. Names go to the
/// SOCKS proxy, which resolves them at the exit; that doesn't pass this resolver.
fn tor_resolver_rules(route: &ResolvedRoute) -> Result<Option<String>, AdapterError> {
    if !route.is_tor() {
        return Ok(None);
    }
    let host = route.proxy_endpoint()?.map(|(host, _)| host).unwrap_or_default();
    Ok(Some(format!("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE {host}")))
}

/// The arguments of Playwright's `launch_persistent_context` on a route. Serialises to the keyword
/// arguments the Python reference passes, under the same names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserLaunchOptions {
    pub headless: bool,
    pub chromium_sandbox: bool,
    pub args: Vec<String>,
    pub locale: String,
    pub timezone_id: String,
    pub viewport: Viewport,
    pub accept_downloads: bool,
    /// Milliseconds to launch; a browser that won't start fails the run, not the worker.
    pub timeout: u32,
    pub service_workers: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<BrowserProxy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserProxy {
    pub server: String,
    pub bypass: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// Proxied routes resolve DNS at the exit: Chromium does that for HTTP proxies (CONNECT) and for
/// SOCKS5. Chromium can't authenticate to a SOCKS proxy, so such a route is refused rather than
/// used without its credentials.
pub fn browser_launch_options(
    route: &ResolvedRoute,
    browser: &BrowserSettings,
) -> Result<BrowserLaunchOptions, AdapterError> {
    // An empty route value falls back to the browser's, as Python's `or` does.
    let or = |value: &Option<String>, fallback: &str| {
        value.as_deref().filter(|value| !value.is_empty()).unwrap_or(fallback).to_owned()
    };
    let proxy = route.proxy.as_deref().map(|proxy| playwright_proxy(&route.label, proxy)).transpose()?;
    let args = BROWSER_ARGS.iter().map(|arg| (*arg).to_owned()).chain(tor_resolver_rules(route)?).collect();
    Ok(BrowserLaunchOptions {
        headless: browser.headless,
        chromium_sandbox: browser.sandbox,
        args,
        locale: or(&route.locale, &browser.locale),
        timezone_id: or(&route.timezone, &browser.timezone),
        viewport: Viewport { width: browser.viewport_width, height: browser.viewport_height },
        accept_downloads: false,
        timeout: 30_000,
        service_workers: "block".to_owned(),
        proxy,
    })
}

fn playwright_proxy(label: &str, proxy: &str) -> Result<BrowserProxy, AdapterError> {
    let unsupported =
        || AdapterError::not_configured(format!("egress route {label}: unsupported proxy for browsers"));
    // Where Python's urlsplit raises ValueError, the proxy is as unusable as an unsupported one.
    let parts = urlsplit(proxy).map_err(|_| unsupported())?;
    let scheme = match parts.scheme.as_str() {
        "socks5h" | "socks5" => "socks5",
        "http" => "http",
        "https" => "https",
        _ => return Err(unsupported()),
    };
    let host = parts.hostname().ok_or_else(unsupported)?;
    let port = parts.port().map_err(|_| unsupported())?.filter(|port| *port != 0).ok_or_else(unsupported)?;
    let mut out = BrowserProxy {
        server: format!("{scheme}://{host}:{port}"),
        bypass: String::new(),
        username: None,
        password: None,
    };
    if let Some(username) = parts.username().filter(|username| !username.is_empty()) {
        if scheme == "socks5" {
            return Err(AdapterError::not_configured(format!(
                "egress route {label}: browsers can't use SOCKS proxy credentials"
            )));
        }
        out.username = Some(username.to_owned());
        out.password = Some(parts.password().unwrap_or_default().to_owned());
    }
    Ok(out)
}
