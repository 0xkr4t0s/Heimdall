//! Named egress routes (06 §2) and the check that a route is up before anything runs on it.

use std::time::Duration;

use heimdall_core::{AdapterError, Settings};
use tokio::net::TcpStream;

use crate::pyurl::{py_repr, urlsplit};

/// A route as an adapter run uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoute {
    /// Recorded on runs; never the exit IP.
    pub label: String,
    /// No proxy means a direct connection.
    pub proxy: Option<String>,
    pub locale: Option<String>,
    pub timezone: Option<String>,
}

impl ResolvedRoute {
    pub fn new(label: impl Into<String>, proxy: Option<&str>) -> Self {
        Self { label: label.into(), proxy: proxy.map(str::to_owned), locale: None, timezone: None }
    }
}

/// The configured route of that name. An unknown name is a configuration error, never a direct
/// fallback.
pub fn route_for(settings: &Settings, route_name: &str) -> Result<ResolvedRoute, AdapterError> {
    let route = settings.egress_routes.get(route_name).ok_or_else(|| {
        AdapterError::not_configured(format!("egress route {} is not configured", py_repr(route_name)))
    })?;
    Ok(ResolvedRoute {
        label: route_name.to_owned(),
        proxy: route.proxy.clone(),
        locale: route.locale.clone(),
        timezone: route.timezone.clone(),
    })
}

/// The route onion services are reached over (06 §2). The name is fixed: a run's route label is what
/// says that it went over Tor.
pub const TOR_ROUTE: &str = "tor";

/// How long [`ensure_route_up`] waits for the proxy by default.
pub const ROUTE_CHECK_TIMEOUT: Duration = Duration::from_secs(3);

impl ResolvedRoute {
    /// Whether this is the Tor route: named [`TOR_ROUTE`], with a SOCKS5 proxy. A route of that name
    /// without a proxy, or with an HTTP one, isn't Tor.
    pub fn is_tor(&self) -> bool {
        let socks = |proxy: &str| {
            urlsplit(proxy).is_ok_and(|parts| matches!(parts.scheme.as_str(), "socks5" | "socks5h"))
        };
        self.label == TOR_ROUTE && self.proxy.as_deref().is_some_and(socks)
    }

    /// The host and port of the route's proxy, `None` for a direct route. A proxy URL without a
    /// host or a port is a configuration error.
    pub fn proxy_endpoint(&self) -> Result<Option<(String, u16)>, AdapterError> {
        let Some(proxy) = self.proxy.as_deref() else {
            return Ok(None);
        };
        let incomplete = || {
            AdapterError::not_configured(format!(
                "egress route {}: proxy URL needs host and port",
                self.label
            ))
        };
        // Where Python's urlsplit raises ValueError (bad brackets, a port that is no number), the
        // route is as unusable as one without a host.
        let parts = urlsplit(proxy).map_err(|_| incomplete())?;
        let host = parts.hostname().ok_or_else(incomplete)?;
        let port =
            parts.port().map_err(|_| incomplete())?.filter(|port| *port != 0).ok_or_else(incomplete)?;
        Ok(Some((host, port)))
    }
}

/// Checks that the route's proxy accepts connections. Direct routes are always up.
///
/// A proxy that refuses or doesn't answer in `timeout` is `SourceUnavailable("egress route <label>
/// down")`: the caller stops there and never connects directly (NFR-009).
pub async fn ensure_route_up(route: &ResolvedRoute, timeout: Duration) -> Result<(), AdapterError> {
    let Some((host, port)) = route.proxy_endpoint()? else {
        return Ok(());
    };
    match tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(_stream)) => Ok(()),
        Ok(Err(_)) | Err(_) => {
            Err(AdapterError::source_unavailable(format!("egress route {} down", route.label)))
        }
    }
}

/// Refuses any route but Tor. For adapters that must never run over another one, whatever route the
/// operator picked for them (06 §2); they call it before their first request.
pub fn require_tor(route: &ResolvedRoute) -> Result<(), AdapterError> {
    if route.is_tor() {
        return Ok(());
    }
    Err(AdapterError::not_configured(format!(
        "runs only over the {TOR_ROUTE} egress route, a SOCKS5 proxy, not over {}",
        py_repr(&route.label)
    )))
}
