//! Layer 6 of the Heimdall backend (docs/02 §5.1, card W2.6, ADR-0040): Heimdall as an MCP server
//! (CORE-014, docs/06 §12).
//!
//! An AI assistant the operator already uses reads cases and starts adapter and recipe runs through
//! `POST /api/mcp`. The server is off until the operator turns it on, takes only tokens made for it,
//! shows only cases whose AI policy allows hosted models, and records every call in the audit log.
//!
//! - [`access`]: the switch and the tokens.
//! - [`protocol`]: the messages, for both generations of MCP clients.
//! - [`endpoint`]: the HTTP side, and who gets in.
//! - [`tools`]: what an assistant can do. [`limits`]: how often.
//! - [`routes`]: the operator's side, in Settings.

pub mod access;
pub mod endpoint;
pub mod limits;
pub mod protocol;
pub mod routes;
pub mod tools;

use std::sync::Arc;

use heimdall_adapter_sdk::Registry;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::{Enqueuer, JobsState};
use heimdall_recipes::Recipes;
use heimdall_store::Database;
use redis::aio::ConnectionManager;

pub use endpoint::endpoint;
pub use routes::{openapi, router};

/// What the server works with.
#[derive(Clone)]
pub struct McpState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    pub store: FilesystemBlobStore,
    pub registry: Arc<Registry>,
    pub enqueuer: Arc<dyn Enqueuer>,
    pub recipes: Arc<Recipes>,
}

impl McpState {
    /// On what the job routes use.
    pub fn new(jobs: &JobsState) -> Self {
        Self {
            db: jobs.db.clone(),
            redis: jobs.redis.clone(),
            store: jobs.store.clone(),
            registry: jobs.registry.clone(),
            enqueuer: jobs.enqueuer.clone(),
            recipes: Arc::new(Recipes::new(jobs.registry.clone(), &jobs.settings.geoint)),
        }
    }
}
