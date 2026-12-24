//! What the plan routes ask of the worker. The API contacts no provider itself (02 §5), so signing in,
//! signing out and listing models happen here, on the worker's side, through the AI egress route. No
//! code, token or key is part of a [`PlanTask`]: the worker reads them from the vault.

use std::time::Duration;

use async_trait::async_trait;
use heimdall_core::config::Settings;
use heimdall_core::errors::{AdapterError, ErrorClass};
use heimdall_egress::{ROUTE_CHECK_TIMEOUT, build_sdk_http_client, ensure_route_up, route_for};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};

use super::chatgpt::{self, AuthServer};
use super::provider::{PlanModel, PlanProvider};
use super::{Choice, PlanId};
use crate::policy::plan_provider;
use crate::types::AiError;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "task", rename_all = "snake_case")]
pub enum PlanTask {
    /// Exchange the code the browser brought back.
    SignIn,
    /// Ask OpenAI to end the session.
    Revoke,
    Models {
        plan: PlanId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PlanAnswer {
    Done {
        /// The provider did what was asked: `false` for a session it didn't confirm ending.
        confirmed: bool,
    },
    Models {
        models: Vec<PlanModel>,
    },
    Failed {
        class: String,
        message: String,
    },
}

impl PlanAnswer {
    fn failed(e: AiError) -> Self {
        Self::Failed { class: e.error_class().to_owned(), message: e.message }
    }
}

/// Carries a task to the worker and its answer back.
#[async_trait]
pub trait PlanDesk: Send + Sync {
    /// `Err` when no worker answered in time.
    async fn ask(&self, task: PlanTask) -> Result<PlanAnswer, AdapterError>;
}

/// A deployment without a worker to ask (tests of other routes).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDesk;

#[async_trait]
impl PlanDesk for NoDesk {
    async fn ask(&self, _task: PlanTask) -> Result<PlanAnswer, AdapterError> {
        Err(AdapterError::new(ErrorClass::SourceUnavailable, "the AI worker isn't running"))
    }
}

/// Do a task: the worker's side.
pub async fn perform<K: AsRef<str>, V: AsRef<str>>(
    db: &Database,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    task: &PlanTask,
) -> PlanAnswer {
    let done = match task {
        PlanTask::SignIn => sign_in(db, settings).await.map(|()| PlanAnswer::Done { confirmed: true }),
        PlanTask::Revoke => revoke(db, settings).await.map(|confirmed| PlanAnswer::Done { confirmed }),
        PlanTask::Models { plan } => {
            // Any model will do: the list doesn't depend on it.
            let choice = Choice { plan: *plan, model: String::new(), vision: false, hears: None };
            match plan_provider(db, settings, environ, &choice).await {
                Ok(provider) => list(&provider).await,
                Err(e) => Err(e),
            }
        }
    };
    done.unwrap_or_else(PlanAnswer::failed)
}

async fn list(provider: &PlanProvider) -> Result<PlanAnswer, AiError> {
    provider.models().await.map(|models| PlanAnswer::Models { models })
}

async fn server(settings: &Settings) -> Result<AuthServer, AiError> {
    let route = route_for(settings, &settings.ai.route)?;
    ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
    Ok(AuthServer::new(build_sdk_http_client(&route, TIMEOUT)?))
}

async fn sign_in(db: &Database, settings: &Settings) -> Result<(), AiError> {
    chatgpt::complete(db, settings.secrets_key.as_ref(), &server(settings).await?).await
}

async fn revoke(db: &Database, settings: &Settings) -> Result<bool, AiError> {
    chatgpt::revoke(db, settings.secrets_key.as_ref(), &server(settings).await?).await
}
