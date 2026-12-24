//! The plans that are reached through the provider's own program (card S2): Claude Code, GitHub Copilot
//! and Grok. The local helper runs it on the operator's computer, in a sealed container, signed in by the
//! operator. The sign-in never comes to Heimdall.
//!
//! The helper's connection ends in the API process, and AI runs in a worker, so [`HelperDesk`] has two
//! implementations: on the connection itself (`heimdall-helper-link`), and a relay to it
//! (`heimdall-jobs`).

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_core::config::Effort;
use heimdall_core::errors::ErrorClass;
use heimdall_helper_protocol::ask::{
    Answer as Answered, AnswerEnd, Ask, AskModels, Models, Picture, Provider,
};
use heimdall_helper_protocol::coding::Bytes;
use heimdall_helper_protocol::{Action, Failure, FailureCode, MAX_MESSAGE};
use heimdall_imaging::assert_metadata_free;
use heimdall_store::sqlx::{self, PgConnection};
use serde_json::{Value, json};

use super::provider::{Answer, Held, KEY_PLAN_CHARS, PlanModel, cut_off, system_with};
use super::{Plan, PlanId, Reach};
use crate::claude::effort_name;
use crate::guard::{Secrets, check_prompt};
use crate::prompts::RenderedPrompt;
use crate::provider::{LlmProvider, OutputSchema};
use crate::types::{AiError, Completion, Provenance, ProviderName, Structured, Usage};

/// What fits a message to the helper, with room for what JSON adds.
const MAX_QUESTION: usize = MAX_MESSAGE / 8 * 7;

/// Who asks, for the audit log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HelperCaller {
    /// `operator`, `system` or `adapter:<name>`.
    pub actor: String,
    pub case_id: Option<String>,
}

/// Asks the local helper for one of its actions and waits for the end. Dropping the call stops the work.
#[async_trait]
pub trait HelperDesk: Send + Sync {
    async fn call(&self, caller: &HelperCaller, action: &str, input: Value) -> Result<Value, Failure>;
}

/// No helper to ask.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHelper;

#[async_trait]
impl HelperDesk for NoHelper {
    async fn call(&self, _caller: &HelperCaller, _action: &str, _input: Value) -> Result<Value, Failure> {
        Err(Failure::new(FailureCode::NotConnected, "the local helper can't be asked from here"))
    }
}

/// The helper, and who asks it.
#[derive(Clone)]
pub struct HelperAccess {
    pub desk: Arc<dyn HelperDesk>,
    pub caller: HelperCaller,
}

impl HelperAccess {
    pub fn none() -> Self {
        let caller = HelperCaller { actor: "system".to_owned(), case_id: None };
        Self { desk: Arc::new(NoHelper), caller }
    }

    async fn call<A: Action>(&self, input: &A) -> Result<A::Output, Failure> {
        let unreadable = |e: serde_json::Error| {
            tracing::warn!(module = "ai", action = A::NAME, error = %e, "ai.helper_unreadable");
            Failure::new(FailureCode::Internal, "the local helper's answer can't be read")
        };
        let input = serde_json::to_value(input).map_err(unreadable)?;
        serde_json::from_value(self.desk.call(&self.caller, A::NAME, input).await?).map_err(unreadable)
    }
}

// --- whether the operator signed in ---------------------------------------------------------------

/// The row of `core.setting` that says the operator signed in to this plan. The sign-in itself is on
/// their computer, and only asking the program would tell whether it still holds.
fn setting_key(id: PlanId) -> String {
    format!("ai.plan_signed_in.{}", id.as_str())
}

pub async fn signed_in(conn: &mut PgConnection, id: PlanId) -> Result<bool, sqlx::Error> {
    let row =
        sqlx::query_scalar!(r#"SELECT value AS "value!" FROM core.setting WHERE key = $1"#, setting_key(id));
    Ok(row.fetch_optional(conn).await?.is_some())
}

pub async fn set_signed_in(
    conn: &mut PgConnection,
    id: PlanId,
    accepted_risk: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        setting_key(id),
        json!({ "accepted_risk": accepted_risk }),
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether there was a sign-in to forget.
pub async fn forget_sign_in(conn: &mut PgConnection, id: PlanId) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM core.setting WHERE key = $1", setting_key(id)).execute(conn).await?;
    Ok(done.rows_affected() > 0)
}

// --- the provider ---------------------------------------------------------------------------------

/// Such a plan behind [`LlmProvider`]: one container per answer.
pub struct HelperProvider {
    plan: &'static Plan,
    provider: Provider,
    model: String,
    vision: bool,
    effort: Effort,
    secrets: Secrets,
    helper: HelperAccess,
}

impl HelperProvider {
    /// `None` for a plan that has an API.
    pub fn new(plan: &'static Plan, helper: HelperAccess) -> Option<Self> {
        let Reach::Helper(provider) = plan.reach else { return None };
        Some(Self {
            plan,
            provider,
            model: String::new(),
            vision: false,
            effort: Effort::High,
            secrets: Secrets::new(),
            helper,
        })
    }

    #[must_use]
    pub fn asking(mut self, model: &str, vision: bool, effort: Effort) -> Self {
        model.clone_into(&mut self.model);
        self.vision = vision;
        self.effort = effort;
        self
    }

    /// What no prompt may contain.
    #[must_use]
    pub fn guarding(mut self, secrets: Secrets) -> Self {
        self.secrets = secrets;
        self
    }

    pub fn secrets(&self) -> &Secrets {
        &self.secrets
    }

    /// The models the operator's account can use.
    pub async fn models(&self) -> Result<Vec<PlanModel>, AiError> {
        let Models { models } = self
            .helper
            .call(&AskModels { provider: self.provider })
            .await
            .map_err(|failure| self.failed(failure))?;
        let models = models.into_iter();
        Ok(models
            .map(|m| PlanModel {
                id: m.id,
                name: m.name,
                vision: Some(m.vision),
                hears: Some(false),
                price: None,
            })
            .collect())
    }

    fn question(&self, prompt: &RenderedPrompt, schema: Option<&OutputSchema<'_>>) -> Result<Ask, AiError> {
        check_prompt(prompt, &self.secrets)?;
        prompt.assert_silent(&self.model)?;
        let mut pictures = Vec::new();
        for image in &prompt.images {
            assert_metadata_free(image.data())?;
            pictures.push(Picture {
                label: image.label().to_owned(),
                media_type: image.media_type().as_str().to_owned(),
                data: Bytes(image.data().to_vec()),
            });
        }
        let system = system_with(prompt, schema);
        let size = system.len()
            + prompt.user.len()
            // As base64.
            + pictures.iter().map(|p| p.data.0.len().div_ceil(3) * 4 + p.label.len()).sum::<usize>();
        if size > MAX_QUESTION {
            return Err(AiError::invalid_input("the pictures and the text are too large to ask at once"));
        }
        Ok(Ask {
            provider: self.provider,
            model: self.model.clone(),
            system,
            prompt: prompt.user.clone(),
            pictures,
            // Every model of Claude Code takes one. With the others it depends on the model, so theirs
            // think as hard as they do by default.
            effort: (self.provider == Provider::Claude).then(|| effort_name(self.effort).to_owned()),
        })
    }

    async fn ask(&self, question: &Ask) -> Result<Answer, AiError> {
        let Answered { text, model, usage, end } =
            self.helper.call(question).await.map_err(|failure| self.failed(failure))?;
        let count = |n: u64| i64::try_from(n).ok();
        let usage = usage.map_or_else(Usage::default, |u| Usage {
            input_tokens: count(u.input_tokens),
            output_tokens: count(u.output_tokens),
            cost_micros: None,
        });
        match end {
            AnswerEnd::Complete => Ok(Answer { text, model, usage }),
            AnswerEnd::CutOff => Err(cut_off().with_usage(usage)),
            AnswerEnd::Refused => {
                let e = AiError::model_refused(format!("{} declined the request", self.plan.name));
                Err(e.with_usage(usage))
            }
        }
    }

    /// What the operator, and the run, make of a failure.
    fn failed(&self, failure: Failure) -> AiError {
        let name = self.plan.name;
        // The program's own words can repeat what it was sent.
        let words = if self.secrets.iter().any(|s| failure.message.contains(s.as_str())) {
            "it gave an error that can't be shown".to_owned()
        } else {
            failure.message
        };
        match failure.code {
            FailureCode::NotSignedIn => {
                AiError::not_configured(format!("{name} isn't signed in; sign in again in Settings"))
            }
            FailureCode::PlanLimit => AiError::adapter(
                ErrorClass::Blocked,
                format!(
                    "{name} says its usage limit is reached; see {} or choose another provider in Settings",
                    self.plan.manage_url
                ),
            ),
            FailureCode::NotPaired | FailureCode::NotAllowed => {
                AiError::not_configured(format!("{name} runs through the local helper: {words}"))
            }
            FailureCode::UnknownAction => AiError::not_configured(format!(
                "the local helper is too old for {name}; install it again from this version of Heimdall"
            )),
            FailureCode::BadInput => AiError::invalid_input(format!("{name}: {words}")),
            FailureCode::TimedOut => AiError::timeout(format!("{name}: {words}")),
            _ => AiError::source_unavailable(format!("{name}: {words}")),
        }
    }

    fn provenance(&self, answer: &Answer, prompt: &RenderedPrompt) -> Provenance {
        Provenance {
            provider: self.name(),
            model: answer.model.clone().unwrap_or_else(|| self.model.clone()),
            prompt: prompt.id.clone(),
        }
    }
}

#[async_trait]
impl LlmProvider for HelperProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Plan(self.plan.id)
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn hosted(&self) -> bool {
        true
    }

    fn input_chars(&self) -> Option<i64> {
        Some(KEY_PLAN_CHARS)
    }

    fn vision(&self) -> bool {
        self.vision
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    /// The programs take no limit for an answer, so `max_tokens` isn't passed on.
    async fn complete(
        &self,
        prompt: &RenderedPrompt,
        _max_tokens: Option<u32>,
    ) -> Result<Completion, AiError> {
        let answer = self.ask(&self.question(prompt, None)?).await?;
        let provenance = self.provenance(&answer, prompt);
        Ok(Completion { text: answer.text, provenance, usage: answer.usage })
    }

    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        _max_tokens: Option<u32>,
    ) -> Result<Structured, AiError> {
        let question = self.question(prompt, Some(schema))?;
        let mut held = Held::to(prompt, schema);
        for _ in 0..Held::TIMES {
            if let Some((data, answer)) = held.take(self.ask(&question).await)? {
                let provenance = self.provenance(&answer, prompt);
                return Ok(Structured { data, thinking: Vec::new(), provenance, usage: answer.usage });
            }
        }
        Err(held.failed())
    }

    async fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        Err(AiError::not_configured("embeddings run on the local model (ADR-0010)"))
    }
}
