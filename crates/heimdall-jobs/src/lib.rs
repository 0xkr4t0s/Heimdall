//! Layer 4 of the Heimdall backend (docs/02 §5.1, ADR-0043): jobs and adapter runs. Port of
//! `heimdall/jobs/` and of the job, adapter, pivot and extraction routes of the Python API.
//!
//! - [`service`]: create, cancel, resume and finalise jobs (02 §6.1, CORE-003/004/005).
//! - [`queue`]: runs claimed from Postgres with `FOR UPDATE SKIP LOCKED` and `NOTIFY` (ADR-0044,
//!   migration 0021), in place of arq.
//! - [`runner`]: one run to its end in a worker: route check (fail closed), concurrency slot,
//!   supervision (cancel, timeout), retry or finish, the job's status after.
//! - [`context`]: the [`heimdall_adapter_sdk::RunContext`] the runner hands adapters, with
//!   [`llm`], [`geoint`] and [`skills`] for `ai` adapters.
//! - [`events`] and [`signals`]: run events in Postgres and on Redis pub/sub; the cancel and resume
//!   keys running workers poll.
//! - [`avatars`]: avatar runs for username searches, and the links between accounts sharing one.
//! - [`thumbs`], [`pivots`], [`findings`], [`canaries`], [`adapter_state`]: thumbnail runs for
//!   reverse-search jobs, pivots, `ctx.read_case`, live canary results, operator overrides.
//! - [`evidence_tools`], [`last_run`]: the tools that take an evidence item, and how a tool's or a
//!   recipe's last run on something ended (UI-011).
//! - [`routes`]: `router()` with the jobs, captures, adapters, pivots, evidence tools and extraction
//!   routes.
//! - [`agent`]: the hook the geolocation agent runtime (R20) plugs into.
//! - [`recipe`]: a server-side recipe's state on its job, and the hook `heimdall-recipes` plugs into.
//! - [`tile_queue`]: the API's imagery tile requests to the default-queue worker (13 §8), in place
//!   of the reference's arq task `fetch_tile`.
//!
//! The crate README lists where the port differs from the reference and what in the reference
//! looked wrong.

pub mod adapter_state;
pub mod agent;
pub mod avatars;
pub mod canaries;
pub mod context;
pub mod error;
pub mod events;
pub mod evidence_tools;
pub mod findings;
pub mod geoint;
pub mod helper_queue;
pub mod last_run;
pub mod llm;
pub mod models;
pub mod pivots;
pub mod plan_queue;
pub mod plate_keys;
pub mod pyval;
pub mod queue;
pub mod recipe;
pub mod routes;
pub mod runner;
pub mod service;
pub mod signals;
pub mod skills;
pub mod status;
pub mod thumbs;
pub mod tile_queue;

pub use error::{JobError, Result};
pub use queue::{Enqueuer, PgEnqueuer, RecordingEnqueuer};
pub use routes::{JobsState, router};
pub use runner::{Deps, execute_run, recover_orphans};
