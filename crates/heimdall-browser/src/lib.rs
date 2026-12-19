//! The browser runtime (04 §5, [ADR-0046](../../../docs/adr/0046-browser-runtime-playwright-rs.md)):
//! port of `browser/`.
//!
//! - [`profiles`]: persistent profiles on disk ([`ProfileStore`], which the CLI uses directly) and
//!   their leases, run statistics and recycle policy in Redis ([`ProfilePool`]).
//! - [`session`]: one Chromium per run on the run's leased profile and egress route, through
//!   Microsoft Playwright's driver (`playwright-rs`); [`PlaywrightSession`] is the SDK's
//!   `BrowserSession` and [`PlaywrightPage`] its `BrowserPage`.
//! - [`runtime`]: [`BrowserRuntime`], the browser worker's start and finish of a browser run.
//! - [`liveview`]: where a run's VNC server is, and the one-time live-view tokens (UI-003).
//! - [`testing`]: `fixture_browser`, `serve_fixtures` and `live_browser`.
//!
//! - [`routes`]: the hand-off and live-view routes (`POST /api/runs/{id}/handoff`, the WebSocket
//!   relay to the worker's VNC server), mounted by `heimdall-api`.
//!
//! The worker hands the runtime to the runner (`heimdall-worker`'s `wiring::browsers`).

pub mod liveview;
pub mod profiles;
pub mod routes;
pub mod runtime;
pub mod session;
pub mod testing;

pub use profiles::{Profile, ProfilePool, ProfileStats, ProfileStore};
pub use runtime::{BrowserLease, BrowserRuntime, BrowserStart, LEASE_SLACK_S};
pub use session::{PlaywrightPage, PlaywrightSession, open_session};
