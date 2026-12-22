//! The runtime behind the two hooks the lower crates call: `heimdall_jobs::agent::AgentHook` (the
//! worker that ends an investigation's job advances it, ADR-0033; a round's `ctx.geoint.tools`,
//! `finish_round` and `ctx.session`) and `heimdall_geoint::AgentHook` (closing an investigation or
//! confirming a candidate stops the agent).

use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use heimdall_adapter_sdk::{AdapterError, SessionEnd};
use heimdall_geoint::service::GeointError;
use heimdall_geoint_types::ToolBox;
use heimdall_jobs::agent::{AgentError, RoundEnd, SessionRun};

use crate::runtime::AgentRuntime;

fn to_agent_error(err: GeointError) -> AgentError {
    match err {
        GeointError::Refused { detail, .. } => AgentError::Refused(detail),
        other => AgentError::Failed(other.to_string()),
    }
}

#[async_trait]
impl heimdall_jobs::agent::AgentHook for AgentRuntime {
    async fn advance(&self, investigation_id: &str) -> Result<(), AgentError> {
        AgentRuntime::advance(self, investigation_id).await.map_err(to_agent_error)
    }

    async fn tools(&self, investigation_id: &str, case_id: &str) -> Result<ToolBox, AgentError> {
        AgentRuntime::tools(self, investigation_id, Some(case_id)).await.map_err(to_agent_error)
    }

    async fn finish_round(&self, end: RoundEnd) -> Result<(), AgentError> {
        AgentRuntime::finish_round(self, end).await.map_err(to_agent_error)
    }

    async fn session(&self, run: SessionRun<'_>) -> Result<SessionEnd, AdapterError> {
        crate::session::run(self, run).await
    }
}

impl heimdall_geoint::AgentHook for AgentRuntime {
    fn advance<'a>(
        &'a self,
        investigation_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), GeointError>> + Send + 'a>> {
        Box::pin(AgentRuntime::advance(self, investigation_id))
    }
}
