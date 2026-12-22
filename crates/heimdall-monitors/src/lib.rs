//! Layer 5 of the Heimdall backend (docs/02 §5.1, card W3.1, ADR-0041): monitors and alerts.
//!
//! A **monitor** (CORE-008) is one adapter with one input, run again on a schedule. A check is an
//! ordinary job, so it keeps the source's rate limit, egress route, evidence and audit. What it found
//! is compared with what earlier checks found, by the stable key of each result, and what is new,
//! changed or gone raises an **alert** (CORE-009).
//!
//! - [`watch`]: which adapters can be watched, and what makes two of their results the same thing.
//! - [`diff`]: what differs between two checks (pure).
//! - [`schedule`]: when the next check is due, and what a failed one means for it (pure).
//! - [`store`]: the monitors: create, list, change, delete.
//! - [`engine`]: the default worker's minute tick: settle the checks that ended, start the ones due.
//! - [`media`]: the photos and videos of new posts, on their way to the `new_video` recipe (CORE-015).
//! - [`alerts`]: raising, listing and marking them seen. Any crate above this one can raise one.
//! - [`integrity`]: the integrity check's alerts (EVD-005, CORE-006).
//! - [`looks`]: what a rule's work found about the alert that started it (GEO-031).
//! - [`push`]: the optional webhook.
//! - [`areas`]: aircraft and ships that enter, leave, go dark or loiter in an area (GEO-007).
//! - [`rules`]: an alert starts a recipe or the agent (CORE-016).
//! - [`routes`]: `/monitors`, `/monitor-kinds`, `/alerts`, `/area-alerts`, `/rules`, `/rule-kinds` and `/rule-starts`.

pub mod alerts;
pub mod areas;
pub mod diff;
pub mod engine;
pub mod integrity;
pub mod looks;
pub mod media;
pub mod push;
pub mod routes;
pub mod rules;
pub mod schedule;
pub mod store;
pub mod watch;

pub use alerts::{Alert, NewAlert, raise};
pub use engine::Engine;
pub use heimdall_core::config::AlertSeverity;
pub use media::{Media, MediaRecipe};
pub use routes::router;

/// What a call can fail with: a refusal the routes answer with, or a failure underneath.
pub use heimdall_jobs::JobError as Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;
