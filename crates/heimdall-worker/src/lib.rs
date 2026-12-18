//! Layer 6 of the Heimdall backend (docs/02 §5.1, ADR-0043): the worker process. Port of
//! `heimdall/workers/` (`worker.py`, `collector.py`), with arq replaced by runs claimed from Postgres
//! (ADR-0044).
//!
//! - [`queues`]: what each of the four queues runs (`worker_settings(queue)`): concurrency, the job
//!   timeout, the tile requests of the default queue and the cron jobs.
//! - [`cron`]: arq's cron schedule (`next_cron`), on UTC.
//! - [`worker`]: [`Worker`] claims runs of its queue (`LISTEN heimdall_runs` and a poll) and runs each
//!   with [`heimdall_jobs::execute_run`]; recovers orphans at start; serves imagery tile requests;
//!   runs the weekly integrity check and the agent sweep; writes a health line; stops on a signal.
//! - [`integrity`]: the weekly check of every blob and of the audit chain (EVD-005, CORE-006).
//! - [`collector`]: the collector process's heartbeat (GEO-001/002 come with M5).
//! - [`wiring`]: the agent runtime's hook and sweep (card R20 adds its line here) and the browser
//!   runtime (card R25).
//!
//! The entry points the CLI (R22) calls are [`run`] (`heimdall worker --queue <q>`) and
//! [`run_collector`] (`heimdall collector`).

pub mod collector;
pub mod cron;
pub mod error;
pub mod integrity;
pub mod queues;
pub mod wiring;
pub mod worker;

pub use collector::run_collector;
pub use error::{Result, WorkerError};
pub use queues::{QueueSpec, UnknownQueue, spec};
pub use worker::{Worker, WorkerOptions, run, shutdown_signal};
