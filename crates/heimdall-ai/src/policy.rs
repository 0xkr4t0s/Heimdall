//! Per-case LLM policy (ADR-0010, AI-006), applied strictly. Ported from `heimdall/ai/policy.py`.
//!
//! - `hosted` (default): the Anthropic Claude API, or the subscription the operator chose in its place
//!   ([`crate::plans`]).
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
use heimdall_store::sqlx::{self, PgConnection};

use crate::claude::{ClaudeConfig, ClaudeProvider};
use crate::guard::{Secrets, secret_values};
use crate::keys::{self, KeyError};
use crate::ollama::{OllamaConfig, OllamaProvider};
use crate::plans::{self, Choice, HelperAccess, HelperProvider, PlanAuth, PlanConfig, PlanId, PlanProvider};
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
    build(settings, environ, anthropic_api_key, hosted_problem, Vec::new())
}

/// `held` are more secrets no prompt may contain.
fn build<K: AsRef<str>, V: AsRef<str>>(
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    anthropic_api_key: Option<&Secret>,
    hosted_problem: Option<String>,
    held: Vec<String>,
) -> Result<Providers, AiError> {
    let ai = &settings.ai;
    let mut secrets = secret_values(settings, environ).map_err(|e| AiError::not_configured(e.to_string()))?;
    secrets.extend(held);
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
///
/// A subscription chosen in Settings takes the Claude API's place. When it can't be used, there is no
/// hosted provider: a case's material goes to the company the operator picked, or nowhere. `helper` is
/// how one that runs on the operator's computer is asked.
pub async fn load_providers<K: AsRef<str>, V: AsRef<str>>(
    db: &Database,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    helper: &HelperAccess,
) -> Result<Providers, LoadError> {
    let environ: Vec<(String, String)> =
        environ.into_iter().map(|(k, v)| (k.as_ref().to_owned(), v.as_ref().to_owned())).collect();
    let master = settings.secrets_key.as_ref();
    let (key, choice, held) = {
        let mut conn = db.acquire().await?;
        let key = keys::get(&mut conn, master, ANTHROPIC_API_KEY).await;
        (key, plans::choice(&mut conn).await?, plans::stored_secrets(&mut conn, master).await?)
    };
    let (key, problem) = match key {
        Ok(stored) => (stored, None),
        Err(KeyError::Vault(e)) => (None, Some(e.to_string())),
        Err(KeyError::Database(e)) => return Err(e.into()),
    };
    let mut providers = build(settings, environ.iter().map(pair), key.as_ref(), problem, held)?;
    let Some(choice) = choice else { return Ok(providers) };
    providers.hosted = None;
    providers.hosted_key_source = None;
    providers.hosted_problem = None;
    let chosen = match choice {
        Ok(choice) => chosen_provider(db, settings, environ.iter().map(pair), &choice, helper).await,
        Err(e) => Err(AiError::not_configured(e.to_string())),
    };
    match chosen {
        Ok(provider) => providers.hosted = Some(provider),
        Err(e) => providers.hosted_problem = Some(e.message),
    }
    Ok(providers)
}

fn pair((k, v): &(String, String)) -> (&str, &str) {
    (k, v)
}

async fn chosen_provider<K: AsRef<str>, V: AsRef<str>>(
    db: &Database,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    choice: &Choice,
    helper: &HelperAccess,
) -> Result<Arc<dyn LlmProvider>, AiError> {
    let plan = choice.plan.plan();
    let Some(provider) = HelperProvider::new(plan, helper.clone()) else {
        return Ok(Arc::new(plan_provider(db, settings, environ, choice).await?));
    };
    let mut conn = db.acquire().await.map_err(plan_unreadable)?;
    if !plans::helper::signed_in(&mut conn, plan.id).await.map_err(plan_unreadable)? {
        return Err(AiError::not_configured(format!("{} isn't signed in; sign in in Settings", plan.name)));
    }
    let secrets = plan_secrets(&mut conn, settings, environ).await?;
    Ok(Arc::new(provider.asking(&choice.model, choice.vision, settings.ai.effort).guarding(secrets)))
}

fn plan_unreadable(e: sqlx::Error) -> AiError {
    tracing::error!(module = "ai", error = %e, "ai.plan_failed");
    AiError::source_unavailable("the AI provider's settings can't be read from the database")
}

/// Everything no prompt to a plan may contain.
async fn plan_secrets<K: AsRef<str>, V: AsRef<str>>(
    conn: &mut PgConnection,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
) -> Result<Secrets, AiError> {
    let master = settings.secrets_key.as_ref();
    let mut secrets = secret_values(settings, environ).map_err(|e| AiError::not_configured(e.to_string()))?;
    secrets.extend(plans::stored_secrets(conn, master).await.map_err(plan_unreadable)?);
    if let Ok(Some(key)) = keys::get(conn, master, ANTHROPIC_API_KEY).await {
        secrets.insert(key.expose().to_owned());
    }
    Ok(secrets)
}

/// The provider for a subscription or another company, reached over its API. `NotConfigured` when its key or sign-in is missing or can't be read.
pub async fn plan_provider<K: AsRef<str>, V: AsRef<str>>(
    db: &Database,
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
    choice: &Choice,
) -> Result<PlanProvider, AiError> {
    let master = settings.secrets_key.as_ref();
    let plan = choice.plan.plan();
    let mut conn = db.acquire().await.map_err(plan_unreadable)?;
    let secrets = plan_secrets(&mut conn, settings, environ).await?;
    let auth = if choice.plan == PlanId::ChatGpt {
        PlanAuth::ChatGpt { db: db.clone(), master: master.cloned() }
    } else {
        match keys::get(&mut conn, master, &choice.plan.secret_name()).await {
            Ok(Some(key)) => PlanAuth::Key(key),
            Ok(None) => {
                return Err(AiError::not_configured(format!(
                    "{} has no key; enter it in Settings",
                    plan.name
                )));
            }
            Err(KeyError::Vault(e)) => return Err(AiError::not_configured(e.to_string())),
            Err(KeyError::Database(e)) => return Err(plan_unreadable(e)),
        }
    };
    PlanProvider::new(PlanConfig {
        plan,
        model: choice.model.clone(),
        vision: choice.vision,
        hearing: choice.hearing(),
        auth,
        route: route_for(settings, &settings.ai.route)?,
        secrets,
        effort: settings.ai.effort,
        max_tokens: settings.ai.max_tokens,
        timeout: seconds(settings.ai.timeout_s),
    })
}
