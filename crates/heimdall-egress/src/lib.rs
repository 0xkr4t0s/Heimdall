//! Layer 1 (docs/02 §5.1, ADR-0043): egress routing and the central rate limits.
//!
//! Every outbound connection is built here (06 §2, NFR-009). Adapters get a client from
//! [`build_http_client`]; `clippy.toml` fails the build of any other crate that constructs one.
//! A route that is down fails closed: `SourceUnavailable`, never a direct fallback.
//!
//! - [`route`]: named routes from settings, and the check that a route's proxy is up.
//! - [`client`]: HTTP clients that use the route's proxy and nothing from the environment.
//! - [`websocket`]: WebSocket connections, opened through such a client.
//! - [`public_url`]: refuses URLs that point inside the platform's own network (06 §8), and onion
//!   addresses anywhere but on the Tor route.
//! - [`tool_env`]: the environment a bundled CLI tool runs in (04 §6).
//! - [`browser`]: Chromium flags and launch options for a route (04 §5.1).
//! - [`ratelimit`]: the Redis token bucket and the concurrency leases (NFR-005).
//!
//! Ported from `backend/heimdall/core/egress.py` and `core/ratelimit.py` with the behaviour kept.

pub mod browser;
pub mod client;
pub mod public_url;
pub mod ratelimit;
pub mod route;
pub mod tool_env;
pub mod websocket;

mod pyurl;

pub use browser::{BROWSER_ARGS, BrowserLaunchOptions, BrowserProxy, Viewport, browser_launch_options};
pub use client::{DEFAULT_USER_AGENT, HttpClientOptions, build_http_client, build_sdk_http_client};
pub use public_url::{check_public_url, check_url_on, is_onion_url};
pub use ratelimit::{ConcurrencyLimiter, LimitError, RateLimit, RateLimiter};
pub use route::{ROUTE_CHECK_TIMEOUT, ResolvedRoute, TOR_ROUTE, ensure_route_up, require_tor, route_for};
pub use tokio_tungstenite::tungstenite;
pub use tool_env::{tool_env, tool_env_from};
pub use websocket::{WebSocket, connect_websocket};
