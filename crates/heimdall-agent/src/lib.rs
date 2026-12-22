//! Layer 5 of the Rust backend (card R20, ADR-0043): the geolocation agent runtime (13 §4, §6;
//! GEO-011, GEO-014; ADR-0033). Ported from `backend/heimdall/jobs/agent.py` and
//! `backend/heimdall/geoint/agent.py`, and the agent routes of `api/routes/geoint.py`.
//!
//! - [`runtime::AgentRuntime`]: rounds and tool calls as jobs, autopilot and step mode, the
//!   outside-tool gate, the budget (with the AI spend ledger), `advance` and `sweep`.
//! - [`rules`]: what it decides with that needs no database (tool list, auto tools, repeated
//!   requests, cutting results for the next round).
//! - [`session`]: an investigation as one stored conversation (AI-012, ADR-0049).
//! - [`routes::router`]: the operator's control routes, which `heimdall-api` mounts.
//! - [`unattended`]: an investigation a rule of the operator's starts (CORE-016).
//! - The runtime implements `heimdall_jobs::agent::AgentHook` (the worker hands it to the runner
//!   as `Deps::agent`) and `heimdall_geoint::AgentHook` (the investigation routes' `agent`).

pub mod guard;
pub mod hooks;
pub mod routes;
pub mod rules;
pub mod runtime;
pub mod session;
pub mod testing;
pub mod unattended;

pub use routes::{AgentRoutes, router};
pub use runtime::{AgentRuntime, PlanDecision};
pub use unattended::Unattended;
