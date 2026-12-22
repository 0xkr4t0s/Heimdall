//! The geolocation agent runtime's hook (13 §4, ADR-0033). The runtime is card R20
//! (`heimdall-agent`, layer 5), above this crate; it plugs in here. The reference's `AgentRuntime`
//! is called from three places in this crate:
//!
//! - the runner and the cancel route, once an investigation's job has ended (`advance`);
//! - `ctx.geoint.tools` and `ctx.geoint.finish_round` of a round's run.
//!
//! `ctx.session` (AI-012) goes there too: a round that carries on the investigation's session.
//!
//! [`NoAgent`] is what a process without the runtime gets: advancing does nothing, and a round's
//! calls fail as the reference fails a run that has no runtime.

use std::time::Instant;

use async_trait::async_trait;
use heimdall_adapter_sdk::{RunContext, SessionAgent, SessionEnd};
use heimdall_core::AdapterError;
use heimdall_geoint_types::{ToolBox, ToolRequest};

use crate::context::Failure;
use crate::llm::WorkerLlm;

/// What a round asks for when it ends.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundEnd {
    pub investigation_id: String,
    pub case_id: String,
    pub job_id: String,
    pub run_id: String,
    pub tool_calls: Vec<ToolRequest>,
    pub done: Option<String>,
}

/// A run that carries on its investigation's session (`ctx.session`).
pub struct SessionRun<'a> {
    pub ctx: &'a dyn RunContext,
    /// The case's model, under its policy.
    pub llm: &'a WorkerLlm,
    pub adapter: &'a str,
    pub investigation_id: &'a str,
    pub agent: &'a dyn SessionAgent,
    /// When the runner stops the run.
    pub deadline: Instant,
    pub failure: &'a Failure,
}

/// A refusal of the runtime (the reference's `GeointError`, shown to the adapter as `ParseError`)
/// or a failure underneath.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Failed(String),
}

#[async_trait]
pub trait AgentHook: Send + Sync {
    /// The investigation's job has ended: decide what happens next. Errors are logged by the
    /// caller, never raised to it (the run is done; the runtime's sweep tries again).
    async fn advance(&self, investigation_id: &str) -> Result<(), AgentError>;
    /// The tools on offer now and what is left of the budget.
    async fn tools(&self, investigation_id: &str, case_id: &str) -> Result<ToolBox, AgentError>;
    /// Ends a round with the tool calls it asks for, or `done`.
    async fn finish_round(&self, end: RoundEnd) -> Result<(), AgentError>;
    /// Carries on the session until it waits or is done, and ends the round with it.
    async fn session(&self, run: SessionRun<'_>) -> Result<SessionEnd, AdapterError>;
}

/// No agent runtime in this process.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAgent;

const NO_RUNTIME: &str = "geoint: this run has no agent runtime";

#[async_trait]
impl AgentHook for NoAgent {
    async fn advance(&self, _investigation_id: &str) -> Result<(), AgentError> {
        Ok(())
    }

    async fn tools(&self, _investigation_id: &str, _case_id: &str) -> Result<ToolBox, AgentError> {
        Err(AgentError::Failed(NO_RUNTIME.to_owned()))
    }

    async fn finish_round(&self, _end: RoundEnd) -> Result<(), AgentError> {
        Err(AgentError::Failed(NO_RUNTIME.to_owned()))
    }

    async fn session(&self, _run: SessionRun<'_>) -> Result<SessionEnd, AdapterError> {
        Err(AdapterError::parse_error(NO_RUNTIME))
    }
}

/// How `ctx.geoint` reports a runtime's answer to an adapter.
pub fn to_adapter_error(what: &str, err: AgentError) -> AdapterError {
    match err {
        AgentError::Refused(detail) => AdapterError::parse_error(format!("geoint {what}: {detail}")),
        AgentError::Failed(message) => AdapterError::parse_error(message),
    }
}
