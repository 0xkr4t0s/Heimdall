//! Per-case LLM policy (ADR-0010, AI-006), applied strictly. Ported from `heimdall/ai/policy.py`.
//!
//! - `hosted` (default): the Anthropic Claude API.
//! - `local_only`: only the local model. If none is configured the task fails; it never falls back
//!   to the hosted API.
//! - `disabled`: no AI at all for the case.
//!
//! Embeddings always run locally (ADR-0010), and not at all for `disabled` cases. The Anthropic key
//! entered in Settings (ADR-0028) wins over `HEIMDALL_AI__ANTHROPIC_API_KEY`.

use std::sync::Arc;
use std::time::Duration;

use heimdall_core::config::Settings;
use heimdall_core::secret::Secret;
use heimdall_core::vault::ANTHROPIC_API_KEY;
use heimdall_egress::route_for;
use heimdall_store::Database;
use heimdall_store::sqlx;

use crate::claude::{ClaudeConfig, ClaudeProvider};
use crate::guard::secret_values;
use crate::keys::{self, KeyError};
use crate::ollama::{OllamaConfig, OllamaProvider};
use crate::provider::LlmProvider;
use crate::types::AiError;

pub const LLM_POLICIES: [&str; 3] = ["hosted", "local_only", "disabled"];
pub const DEFAULT_POLICY: &str = "hosted";

/// Where the hosted provider's key comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Settings,
    Environment,
}

impl KeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Environment => "environment",
        }
    }
}

/// The providers this deployment has configured.
#[derive(Clone, Default)]
pub struct Providers {
    pub hosted: Option<Arc<dyn LlmProvider>>,
    pub local: Option<Arc<dyn LlmProvider>>,
    /// Why there is no hosted provider, when it isn't just a missing key.
    pub hosted_problem: Option<String>,
    pub hosted_key_source: Option<KeySource>,
}

impl std::fmt::Debug for Providers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Providers")
            .field("hosted", &self.hosted.as_ref().map(|p| p.model().to_owned()))
            .field("local", &self.local.as_ref().map(|p| p.model().to_owned()))
            .field("hosted_problem", &self.hosted_problem)
            .field("hosted_key_source", &self.hosted_key_source)
            .finish()
    }
}

impl Providers {
    pub fn for_policy(&self, policy: &str) -> Result<Arc<dyn LlmProvider>, AiError> {
        match policy {
            "hosted" => self.hosted.clone().ok_or_else(|| {
                AiError::not_configured(self.hosted_problem.clone().unwrap_or_else(|| {
                    "no Anthropic API key is set (in Settings, or HEIMDALL_AI__ANTHROPIC_API_KEY); set one, or \
                     switch the case to local_only"
                        .to_owned()
                }))
            }),
            "local_only" => self.local.clone().ok_or_else(|| {
                AiError::not_configured("this case is local-only and no local model is set (HEIMDALL_AI__OLLAMA_URL)")
            }),
            // "disabled", and anything unknown: fail closed.
            _ => Err(AiError::ai_disabled("AI is turned off for this case")),
        }
    }

    pub fn embedder_for(&self, policy: &str) -> Result<Arc<dyn LlmProvider>, AiError> {
        if policy != "hosted" && policy != "local_only" {
            return Err(AiError::ai_disabled("AI is turned off for this case"));
        }
        self.local.clone().ok_or_else(|| {
            AiError::not_configured("embeddings need the local model (HEIMDALL_AI__OLLAMA_URL)")
        })
    }

    pub async fn aclose(&self) {
        for provider in [&self.hosted, &self.local].into_iter().flatten() {
            provider.aclose().await;
        }
    }
}

fn seconds(s: f64) -> Duration {
    Duration::try_from_secs_f64(s).unwrap_or(Duration::MAX)
}

/// The providers this deployment has configured. Nothing is contacted here.
///
/// `anthropic_api_key` is the key stored in Settings ([`load_providers`]); without it the
/// environment's is used, unless `hosted_problem` says the stored one can't be read.
pub fn build_providers<K: AsRef<str>, V: AsRef<str>>(
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    anthropic_api_key: Option<&Secret>,
    hosted_problem: Option<String>,
) -> Result<Providers, AiError> {
    let ai = &settings.ai;
    let mut secrets = secret_values(settings, environ).map_err(|e| AiError::not_configured(e.to_string()))?;
    let mut source = None;
    let mut key: Option<Secret> = None;
    if let Some(stored) = anthropic_api_key.filter(|k| !k.is_empty()) {
        secrets.insert(stored.expose().to_owned());
        source = Some(KeySource::Settings);
        key = Some(stored.clone());
    } else if let Some(env_key) = &ai.anthropic_api_key
        && hosted_problem.is_none()
        && !env_key.is_empty()
    {
        source = Some(KeySource::Environment);
        key = Some(env_key.clone());
    }
    let mut hosted: Option<Arc<dyn LlmProvider>> = None;
    if let Some(api_key) = key {
        let route = route_for(settings, &ai.route)?;
        hosted = Some(Arc::new(ClaudeProvider::new(ClaudeConfig {
            api_key,
            model: ai.model.clone(),
            route,
            secrets: secrets.clone(),
            effort: ai.effort,
            max_tokens: ai.max_tokens,
            timeout: seconds(ai.timeout_s),
            refusal_fallback: ai.refusal_fallback,
        })?));
    }
    let mut local: Option<Arc<dyn LlmProvider>> = None;
    if let Some(url) = ai.ollama_url.as_deref().filter(|u| !u.is_empty()) {
        local = Some(Arc::new(OllamaProvider::new(OllamaConfig {
            url: url.to_owned(),
            model: ai.ollama_model.clone(),
            embed_model: ai.ollama_embed_model.clone(),
            vision_model: ai.ollama_vision_model.clone(),
            secrets,
            max_tokens: ai.max_tokens,
            num_ctx: ai.ollama_num_ctx,
            timeout: seconds(ai.ollama_timeout_s),
        })?));
    }
    let hosted_key_source = if hosted.is_some() { source } else { None };
    Ok(Providers { hosted, local, hosted_problem, hosted_key_source })
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error(transparent)]
    Ai(#[from] AiError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// [`build_providers`] with the key stored in Settings, if there is one. A stored key that can't be
/// decrypted leaves the hosted provider out (fail closed) rather than quietly using another key.
pub async fn load_providers<K: AsRef<str>, V: AsRef<str>>(
    db: &Database,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
) -> Result<Providers, LoadError> {
    let mut conn = db.acquire().await?;
    match keys::get(&mut conn, settings.secrets_key.as_ref(), ANTHROPIC_API_KEY).await {
        Ok(stored) => Ok(build_providers(settings, environ, stored.as_ref(), None)?),
        Err(KeyError::Vault(e)) => Ok(build_providers(settings, environ, None, Some(e.to_string()))?),
        Err(KeyError::Database(e)) => Err(e.into()),
    }
}
