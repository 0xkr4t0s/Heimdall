//! `ctx.llm` for `ai` adapters (ADR-0024): the case's LLM, chosen by its `llm_policy` (ADR-0010).
//! Port of `jobs/llm.py`.
//!
//! The policy is read again right before every call, so switching a case to `local_only` or
//! `disabled` stops a running extraction before its next chunk leaves (ADR-0010: strict, fail
//! closed). A run never moves to another provider part way: if the policy no longer allows the one
//! it started on, it fails. Each call takes one of the adapter's rate-limit tokens.
//!
//! Every call is a row of the spend ledger (AI-011, `heimdall_ai::ledger`), written before the
//! provider is called: a hosted call that would cross a cap is refused there (`SpendCapReached`),
//! and the row is settled with the provider's token counts after.
//!
//! The three AI error classes core has no class for (`ModelRefused`, `AiDisabled`,
//! `SpendCapReached`) reach the adapter as `Blocked` (`AiError::into_adapter_error`); their real
//! name is kept in the run's [`Failure`] and the runner stores it as the run's `error_class`, as
//! the reference does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use futures::future::BoxFuture;
use heimdall_adapter_sdk::context::LlmRequest;
use heimdall_adapter_sdk::{LlmReply, LlmSession, RateGate};
use heimdall_ai::ledger::{self, Call, LedgerError};
use heimdall_ai::policy::Providers;
use heimdall_ai::prompts::{self, Prompts};
use heimdall_ai::{AiError, AiErrorClass, LlmProvider, OutputSchema};
use heimdall_core::config::AiSettings;
use heimdall_core::sound::{Hearing, Sound};
use heimdall_core::{AdapterError, ErrorClass};
use heimdall_imaging::{ImageLimits, prepare_image};
use heimdall_store::Database;
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::context::Failure;

/// Builds the providers on first use: by default from the settings, with the key stored in
/// Settings (`load_providers`).
pub type ProvidersFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Providers, String>> + Send + Sync>;

pub struct WorkerLlm {
    db: Database,
    case_id: String,
    adapter: String,
    job_id: String,
    run_id: String,
    ai: AiSettings,
    rate: Arc<dyn RateGate>,
    make: ProvidersFn,
    prompts: Prompts,
    providers: OnceCell<Arc<Providers>>,
    provider: Mutex<Option<Arc<dyn LlmProvider>>>,
    failure: Arc<Failure>,
}

/// Why a call of [`WorkerLlm::ask`] has no answer.
#[derive(Debug)]
pub enum AskError {
    /// The model or its provider. Nothing is noted for the run yet: see [`WorkerLlm::ai_error`].
    Ai(AiError),
    Adapter(AdapterError),
}

impl From<AdapterError> for AskError {
    fn from(e: AdapterError) -> Self {
        Self::Adapter(e)
    }
}

/// Who the calls are for.
pub struct LlmRun {
    pub case_id: String,
    pub adapter: String,
    pub job_id: String,
    pub run_id: String,
}

impl WorkerLlm {
    pub fn new(
        db: Database,
        run: LlmRun,
        ai: AiSettings,
        rate: Arc<dyn RateGate>,
        make: ProvidersFn,
        failure: Arc<Failure>,
    ) -> Self {
        Self {
            db,
            case_id: run.case_id,
            adapter: run.adapter,
            job_id: run.job_id,
            run_id: run.run_id,
            ai,
            rate,
            make,
            prompts: Prompts::shipped(),
            providers: OnceCell::new(),
            provider: Mutex::new(None),
            failure,
        }
    }

    /// An AI error as the adapter sees it; the real class is kept for the run.
    pub fn ai_error(&self, err: AiError) -> AdapterError {
        if !matches!(err.class, AiErrorClass::Adapter(_)) {
            self.failure.ai_class(err.class.as_str(), &err.message);
        }
        err.into_adapter_error()
    }

    /// The settings its calls are counted and capped by.
    pub fn settings(&self) -> &AiSettings {
        &self.ai
    }

    pub fn prompts(&self) -> &Prompts {
        &self.prompts
    }

    /// The case's model, once the adapter's rate limit allows a call: for the runtime's session, which
    /// takes its turns itself (AI-012). The case's policy is read after the wait, right before anything
    /// is sent.
    pub async fn next_call(&self) -> Result<Arc<dyn LlmProvider>, AdapterError> {
        self.rate.acquire().await?;
        self.get().await
    }

    /// The case's model as its policy allows now.
    pub async fn get(&self) -> Result<Arc<dyn LlmProvider>, AdapterError> {
        let policy: Option<String> = {
            let mut conn = self.db.acquire().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
            sqlx::query_scalar!(r#"SELECT llm_policy FROM core."case" WHERE id = $1"#, self.case_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(|e| self.failure.internal("DatabaseError", e))?
        };
        let providers = self
            .providers
            .get_or_try_init(|| async { (self.make)().await.map(Arc::new) })
            .await
            .map_err(|e| self.failure.internal("ProvidersError", e))?;
        // Fails closed (ADR-0010).
        let provider =
            providers.for_policy(policy.as_deref().unwrap_or("disabled")).map_err(|e| self.ai_error(e))?;
        let mut current = self.provider.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(previous) = current.as_ref()
            && !Arc::ptr_eq(previous, &provider)
        {
            return Err(self.ai_error(AiError::ai_disabled(
                "the case's LLM policy changed during this run; nothing more was sent",
            )));
        }
        *current = Some(provider.clone());
        Ok(provider)
    }

    /// One structured call of the case's model, for a caller that goes on without its answer when the
    /// model refuses or its output isn't what `accepts` takes (the runtime's reader, AI-013).
    pub async fn ask(
        &self,
        request: LlmRequest,
        accepts: &(dyn Fn(&Value) -> bool + Send + Sync),
    ) -> Result<LlmReply<Value>, AskError> {
        let version = request.version.map(|v| u64::try_from(v).unwrap_or(0));
        let rendered = self
            .prompts
            .load(&request.prompt, version)
            .and_then(|p| prompts::render(&p, &request.values))
            .map_err(|e| AdapterError::invalid_input(e.to_string()))?;
        // Re-encoded before anything else, so an undecodable picture fails without spending a token.
        let mut images = Vec::new();
        if !request.images.is_empty() {
            let limits = self.get().await?.image_limits();
            for image in &request.images {
                let image = prepare_image(&image.data, &image.label, limits)?;
                images.push(image);
            }
        }
        let sounds: Result<Vec<Sound>, AdapterError> =
            request.sounds.iter().map(|s| Sound::read(&s.label, &s.data)).collect();
        let rendered = rendered.with_images(images).with_sounds(sounds?);
        self.rate.acquire().await?;
        let provider = self.get().await?; // after the wait for a token, right before anything is sent
        if !rendered.images.is_empty() && !provider.vision() {
            return Err(AdapterError::not_configured(format!(
                "the case's model ({}) can't take images",
                provider.model()
            ))
            .into());
        }
        if !rendered.sounds.is_empty() && provider.hearing().is_none() {
            return Err(AdapterError::not_configured(format!(
                "the case's model ({}) can't take sound",
                provider.model()
            ))
            .into());
        }
        let call = Call {
            case_id: Some(self.case_id.clone()),
            job_id: Some(self.job_id.clone()),
            run_id: Some(self.run_id.clone()),
            question_id: None,
            adapter: self.adapter.clone(),
            provider: provider.name().as_str().to_owned(),
            model: provider.model().to_owned(),
            hosted: provider.hosted(),
        };
        // Committed before anything is sent: refused here when a cap would be crossed (AI-011).
        let row_id = {
            let mut tx = self.db.begin().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
            let row = match ledger::reserve(&mut tx, &self.ai, &call, &rendered).await {
                Ok(row) => row,
                Err(LedgerError::SpendCapReached(message)) => {
                    return Err(AskError::Ai(AiError::spend_cap_reached(message)));
                }
                Err(e) => return Err(self.failure.internal("LedgerError", e).into()),
            };
            tx.commit().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
            row
        };
        let schema = OutputSchema {
            name: &request.schema_name,
            json_schema: &request.schema,
            accepts,
            thinking: request.thinking,
        };
        let out = match provider.structured(&rendered, &schema, None).await {
            Ok(out) => out,
            Err(err) => {
                self.after_error(row_id, &err).await?;
                return Err(AskError::Ai(err));
            }
        };
        {
            let mut tx = self.db.begin().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
            ledger::settle(&mut tx, &self.ai, row_id, Some(&out.provenance.model), Some(&out.usage))
                .await
                .map_err(|e| self.failure.internal("LedgerError", e))?;
            tx.commit().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
        }
        let provenance: BTreeMap<String, String> =
            out.provenance.as_pairs().into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        Ok(LlmReply {
            data: out.data,
            thinking: out.thinking,
            provenance,
            input_tokens: out.usage.input_tokens,
            output_tokens: out.usage.output_tokens,
        })
    }

    /// A reply that was refused, cut off or unreadable was still paid for: it stays in the
    /// ledger, with the provider's numbers when the error carries them and the estimate otherwise.
    /// A call that never reached the model (route down, timeout, rejected key) is taken back out.
    async fn after_error(&self, row_id: i64, err: &AiError) -> Result<(), AdapterError> {
        let mut tx = self.db.begin().await.map_err(|e| self.failure.internal("DatabaseError", e))?;
        let paid = err.usage.is_some()
            || matches!(
                err.class,
                AiErrorClass::Adapter(ErrorClass::ParseError) | AiErrorClass::ModelRefused
            );
        if paid {
            ledger::settle(&mut tx, &self.ai, row_id, None, err.usage.as_ref())
                .await
                .map_err(|e| self.failure.internal("LedgerError", e))?;
        } else {
            ledger::release(&mut tx, row_id).await.map_err(|e| self.failure.internal("DatabaseError", e))?;
        }
        tx.commit().await.map_err(|e| self.failure.internal("DatabaseError", e))
    }

    pub async fn aclose(&self) {
        if let Some(providers) = self.providers.get() {
            providers.aclose().await;
        }
    }
}

#[async_trait]
impl LlmSession for WorkerLlm {
    async fn input_chars(&self) -> Result<Option<i64>, AdapterError> {
        Ok(self.get().await?.input_chars())
    }

    async fn hosted(&self) -> Result<bool, AdapterError> {
        Ok(self.get().await?.hosted())
    }

    async fn vision(&self) -> Result<bool, AdapterError> {
        Ok(self.get().await?.vision())
    }

    async fn image_limits(&self) -> Result<ImageLimits, AdapterError> {
        Ok(self.get().await?.image_limits())
    }

    async fn hearing(&self) -> Result<Option<Hearing>, AdapterError> {
        Ok(self.get().await?.hearing())
    }

    async fn converses(&self) -> Result<bool, AdapterError> {
        Ok(self.get().await?.converses())
    }

    async fn structured_value(&self, request: LlmRequest) -> Result<LlmReply<Value>, AdapterError> {
        // The SDK reads the output into the adapter's type.
        self.ask(request, &|_: &Value| true).await.map_err(|e| match e {
            AskError::Ai(e) => self.ai_error(e),
            AskError::Adapter(e) => e,
        })
    }
}
