//! HTTP clients for external sources. This is the one place in the workspace that builds one
//! (`clippy.toml` disallows the constructors everywhere else).

use std::time::Duration;

use heimdall_core::AdapterError;
use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, Proxy};

use crate::pyurl::urlsplit;
use crate::route::ResolvedRoute;

pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

/// The redirects httpx follows before it gives up.
const MAX_REDIRECTS: usize = 20;

/// What a caller may set on a client from [`build_http_client`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpClientOptions {
    /// Applies to connecting and to each wait for data, as httpx's single timeout does; it is not
    /// a limit on the whole request.
    pub timeout: Duration,
    pub user_agent: String,
}

impl Default for HttpClientOptions {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(30), user_agent: DEFAULT_USER_AGENT.to_owned() }
    }
}

/// A builder that uses only the configured route, never ambient proxy environment variables.
pub(crate) fn builder_for(route: &ResolvedRoute) -> Result<ClientBuilder, AdapterError> {
    // The one allowed constructor: every HTTP client in the workspace starts here (06 §2).
    #[allow(clippy::disallowed_methods)]
    let builder = Client::builder().no_proxy();
    // As httpx does: a client keeps the cookies it is sent for its lifetime (one run), and speaks
    // HTTP/1.1 only.
    let builder = builder.cookie_store(true).http1_only();
    let Some(proxy) = route.proxy.as_deref() else {
        return Ok(builder);
    };
    // The messages leave the URL out: it can hold the proxy's credentials.
    let unsupported =
        || AdapterError::not_configured(format!("egress route {}: unsupported proxy URL", route.label));
    // The schemes httpx takes. Anything else is refused here, so that no client is ever built
    // that would leave the proxy out and connect directly.
    let scheme = urlsplit(proxy).map_err(|_| unsupported())?.scheme;
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(unsupported());
    }
    // httpx hands the host name to a SOCKS5 proxy under `socks5://` as well as `socks5h://`, so
    // DNS resolves at the exit either way (06 §2). reqwest resolves locally for `socks5://`.
    // The scheme was read the way Python reads it: leading spaces and any tab or newline dropped.
    let cleaned: String = proxy
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let rest = &cleaned[scheme.len()..];
    let proxy = if scheme == "socks5" { format!("socks5h{rest}") } else { format!("{scheme}{rest}") };
    let proxy = Proxy::all(proxy.as_str()).map_err(|_| unsupported())?;
    Ok(builder.proxy(proxy))
}

pub(crate) fn finish(route: &ResolvedRoute, builder: ClientBuilder) -> Result<Client, AdapterError> {
    builder.build().map_err(|_| {
        AdapterError::not_configured(format!("egress route {}: HTTP client could not be built", route.label))
    })
}

/// The client adapters get: the route's proxy, the browser-like user agent, redirects followed.
pub fn build_http_client(route: &ResolvedRoute, options: &HttpClientOptions) -> Result<Client, AdapterError> {
    let builder = builder_for(route)?
        .connect_timeout(options.timeout)
        .read_timeout(options.timeout)
        .user_agent(options.user_agent.as_str())
        .redirect(Policy::limited(MAX_REDIRECTS));
    finish(route, builder)
}

/// Client for vendor SDKs that take their own HTTP client (the Anthropic SDK, ADR-0010).
///
/// Same rules as [`build_http_client`]: only the route's proxy, never ambient proxy environment
/// variables. No redirects, 15 s to connect, `timeout` (300 s in the reference) for each wait.
pub fn build_sdk_http_client(route: &ResolvedRoute, timeout: Duration) -> Result<Client, AdapterError> {
    let builder = builder_for(route)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(timeout)
        .redirect(Policy::none());
    finish(route, builder)
}
