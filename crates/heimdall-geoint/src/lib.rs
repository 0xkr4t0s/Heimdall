//! Geolocation investigations (docs/13; GEO-010 to GEO-014), ported from the Python reference's
//! `heimdall/geoint/` (`service.py`, `models.py`, `registry.py`) and the operator routes of
//! `api/routes/geoint.py` (card R14, ADR-0043).
//!
//! - [`service`]: investigations, clues, candidates and the trail; the solver pass every change
//!   triggers; confirming a candidate into the graph as an `HdGeolocation`.
//! - [`routes`]: the operator's routes, with [`routes::AgentHook`] for the two that hand over to the
//!   agent runtime (card R20), which owns the agent's own routes.
//! - [`bundle`]: the verification bundle a location is confirmed with (card MG.8b, new in Rust).
//! - [`check`]: the operator's marks on a place, clue by clue (card V4b, new in Rust).
//! - [`input`]: request bodies checked as the reference's pydantic models check them.
//! - [`registry`]: the geolocation skills registry and its lint (13 §5, GEO-013).
//!
//! `tests/scenario.rs` and `tests/registry.rs` hold the crate to fixtures the Python code wrote
//! (`scripts/rust_parity/geoint_fixtures.py`).

pub mod bundle;
pub mod check;
pub mod input;
pub mod picture;
pub mod pyval;
pub mod registry;
pub mod routes;
pub mod service;

pub use routes::{AgentHook, GeointRoutes, NoAgent, router};
pub use service::{GeointError, Writer};
