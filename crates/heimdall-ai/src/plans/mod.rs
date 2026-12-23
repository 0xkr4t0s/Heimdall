//! Coding subscriptions as the hosted model (AI-014, ADR-0060): the operator's own ChatGPT, OpenCode,
//! MiniMax, Kimi, GLM, Qwen, Claude, Copilot or Grok plan in place of the Claude API.
//!
//! - [`PLANS`] is the catalogue. A plan is reached with the provider's documented sign-in ([`chatgpt`])
//!   or with the key the provider gives subscribers, and Heimdall always names itself. The last three
//!   are asked through the provider's own program, which the local helper runs ([`helper`]).
//! - One plan at a time can be chosen ([`Choice`]). It takes the place of the Claude API for every
//!   `hosted` case. When it can't be used, AI runs fail: nothing falls back to another provider, because
//!   that would send a case's material to a company the operator didn't pick.
//! - A plan whose provider doesn't clearly allow this use ([`Standing`]) shows the provider's own words,
//!   and its key is only taken together with the operator's acceptance of them.
//! - The routes never contact a provider. They ask the local helper, or hand a [`PlanTask`] to the worker
//!   ([`desk`]), which does the talking through the AI egress route.

pub mod chatgpt;
pub mod desk;
pub mod helper;
mod provider;
pub mod routes;

use heimdall_core::plates;
use heimdall_core::secret::Secret;
use heimdall_helper_protocol::ask::Provider;
use heimdall_store::sqlx::{self, PgConnection};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::guard;
use crate::keys::{self, KeyError};

pub use desk::{NoDesk, PlanAnswer, PlanDesk, PlanTask};
pub use helper::{HelperAccess, HelperCaller, HelperDesk, HelperProvider, NoHelper};
pub use provider::{PlanAuth, PlanConfig, PlanModel, PlanProvider};

/// The row of `core.setting` that holds the [`Choice`].
pub const SETTING_KEY: &str = "ai.plan";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanId {
    ChatGpt,
    OpenCode,
    MiniMax,
    Kimi,
    Glm,
    Qwen,
    ClaudeCode,
    Copilot,
    Grok,
}

impl PlanId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt",
            Self::OpenCode => "opencode",
            Self::MiniMax => "minimax",
            Self::Kimi => "kimi",
            Self::Glm => "glm",
            Self::Qwen => "qwen",
            Self::ClaudeCode => "claudecode",
            Self::Copilot => "copilot",
            Self::Grok => "grok",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        PLANS.iter().map(|p| p.id).find(|id| id.as_str() == text)
    }

    pub fn plan(self) -> &'static Plan {
        // The catalogue's test holds every id to one entry.
        PLANS.iter().find(|p| p.id == self).unwrap_or(&PLANS[0])
    }

    /// The name its key is sealed under.
    pub fn secret_name(self) -> String {
        format!("plan_key_{}", self.as_str())
    }
}

/// What the provider says about using the plan from an app like this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Allowed,
    Unclear,
    /// The provider says no. Off until the operator overrides it for their own account.
    RuledOut,
}

/// A subscription Heimdall can run on.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub id: PlanId,
    pub name: &'static str,
    /// Who receives the case's material.
    pub company: &'static str,
    pub standing: Standing,
    /// The provider's words, and what follows from them.
    pub says: &'static str,
    pub says_url: &'static str,
    /// Where the operator sees what is left of the plan.
    pub manage_url: &'static str,
    pub reach: Reach,
}

impl Plan {
    /// It is connected with a key; the others with a sign-in.
    pub fn takes_key(&self) -> bool {
        self.id != PlanId::ChatGpt && matches!(self.reach, Reach::Api { .. })
    }
}

/// How Heimdall gets to the plan's models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The provider's API: Responses for ChatGPT, Chat Completions for the others.
    Api { base_url: &'static str, models_url: &'static str },
    /// The provider's own program, run by the local helper on the operator's computer ([`helper`]).
    Helper(Provider),
}

pub const PLANS: [Plan; 9] = [
    Plan {
        id: PlanId::ChatGpt,
        name: "ChatGPT",
        company: "OpenAI",
        standing: Standing::Allowed,
        says: "OpenAI offers this sign-in for open-source and locally hosted apps. Requests count \
               against your ChatGPT plan, Codex included.",
        says_url: "https://developers.openai.com/siwc/token-sharing-open-source",
        manage_url: "https://chatgpt.com/settings/usage",
        reach: Reach::Api {
            base_url: "https://api.openai.com/v1",
            models_url: "https://api.openai.com/v1/models",
        },
    },
    Plan {
        id: PlanId::OpenCode,
        name: "OpenCode Go",
        company: "OpenCode",
        standing: Standing::Unclear,
        says: "OpenCode says Go is \"designed for OpenCode and other coding agents that produce similar \
               types of requests\". It doesn't rule out other apps, and it watches for abuse.",
        says_url: "https://opencode.ai/docs/go",
        manage_url: "https://opencode.ai/console",
        reach: Reach::Api {
            base_url: "https://opencode.ai/inference/go/openai/v1",
            models_url: "https://opencode.ai/inference/go/v1/models",
        },
    },
    Plan {
        id: PlanId::MiniMax,
        name: "MiniMax Token Plan",
        company: "MiniMax",
        standing: Standing::Unclear,
        says: "MiniMax says the plan is \"designed for individual, interactive developer use\" and \
               recommends pay-as-you-go for production. Automated batches may be slowed down.",
        says_url: "https://platform.minimax.io/docs/token-plan/faq",
        manage_url: "https://platform.minimax.io",
        reach: Reach::Api {
            base_url: "https://api.minimax.io/v1",
            models_url: "https://api.minimax.io/v1/models",
        },
    },
    Plan {
        id: PlanId::Kimi,
        name: "Kimi Code",
        company: "Moonshot AI",
        standing: Standing::Unclear,
        says: "Kimi says membership is \"designed specifically for programming scenarios\" and points to \
               its pay-as-you-go platform for your own product.",
        says_url: "https://www.kimi.com/en-cn/help/kimi-code/membership-guide",
        manage_url: "https://www.kimi.com/code",
        reach: Reach::Api {
            base_url: "https://api.kimi.ai/coding/v1",
            models_url: "https://api.kimi.ai/coding/v1/models",
        },
    },
    Plan {
        id: PlanId::Glm,
        name: "GLM Coding Plan",
        company: "Z.ai",
        standing: Standing::RuledOut,
        says: "Z.ai says the plan \"may only be used within\" its officially supported tools, and Heimdall \
               isn't one. It may limit or freeze the account, and ban it after more than three violations.",
        says_url: "https://docs.z.ai/devpack/usage-policy",
        manage_url: "https://z.ai/manage-apikey/subscription",
        reach: Reach::Api {
            base_url: "https://api.z.ai/api/coding/paas/v4",
            models_url: "https://api.z.ai/api/coding/paas/v4/models",
        },
    },
    Plan {
        id: PlanId::Qwen,
        name: "Qwen Coding Plan",
        company: "Alibaba Cloud",
        standing: Standing::RuledOut,
        says: "Alibaba Cloud says the plan \"can only be used in coding tools\" and counts \"custom \
               application backends\" as abuse. It may suspend the plan or revoke the key.",
        says_url: "https://www.alibabacloud.com/help/en/model-studio/coding-plan",
        manage_url: "https://modelstudio.console.alibabacloud.com",
        reach: Reach::Api {
            base_url: "https://coding-intl.dashscope.aliyuncs.com/v1",
            models_url: "https://coding-intl.dashscope.aliyuncs.com/v1/models",
        },
    },
    Plan {
        id: PlanId::ClaudeCode,
        name: "Claude Code",
        company: "Anthropic",
        standing: Standing::Unclear,
        says: "Anthropic lets you sign in to the unmodified Claude Code with your own plan, also where another \
               product runs it, and Heimdall does no more than run it for you. But it also says the sign-in is \
               for \"ordinary use\" of its own apps and that other apps should use an API key. It may limit the \
               account without notice.",
        says_url: "https://code.claude.com/docs/en/legal-and-compliance",
        manage_url: "https://claude.ai/settings/usage",
        reach: Reach::Helper(Provider::Claude),
    },
    Plan {
        id: PlanId::Copilot,
        name: "GitHub Copilot",
        company: "GitHub",
        standing: Standing::Allowed,
        says: "GitHub offers the Copilot SDK for building Copilot into other apps. Requests count against \
               your Copilot plan.",
        says_url: "https://github.com/github/copilot-sdk",
        manage_url: "https://github.com/settings/copilot",
        reach: Reach::Helper(Provider::Copilot),
    },
    Plan {
        id: PlanId::Grok,
        name: "Grok",
        company: "xAI",
        standing: Standing::Allowed,
        says: "xAI offers Grok Build's headless mode for scripts and other programs. Requests count against \
               your Grok plan.",
        says_url: "https://docs.grok.com/build/cli/headless-scripting",
        manage_url: "https://grok.com",
        reach: Reach::Helper(Provider::Grok),
    },
];

/// The plan that stands in for the Claude API, and the model asked of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub plan: PlanId,
    pub model: String,
    /// The model takes pictures. The operator says so: the providers' model lists don't.
    pub vision: bool,
}

/// The chosen plan. `Err` when a choice is stored that this version can't read: that isn't "none", or
/// the Claude API would quietly take over.
pub async fn choice(
    conn: &mut PgConnection,
) -> Result<Option<Result<Choice, UnreadableChoice>>, sqlx::Error> {
    let row =
        sqlx::query_scalar!(r#"SELECT value AS "value!" FROM core.setting WHERE key = $1"#, SETTING_KEY)
            .fetch_optional(conn)
            .await?;
    Ok(row.map(|value| serde_json::from_value(value).map_err(|_| UnreadableChoice)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the subscription chosen in Settings can't be read; choose it again")]
pub struct UnreadableChoice;

pub async fn choose(conn: &mut PgConnection, choice: &Choice) -> Result<(), sqlx::Error> {
    let value = json!({"plan": choice.plan, "model": choice.model, "vision": choice.vision});
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        SETTING_KEY,
        value,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Back to the Claude API; whether a plan was chosen.
pub async fn unchoose(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM core.setting WHERE key = $1", SETTING_KEY).execute(conn).await?;
    Ok(done.rows_affected() > 0)
}

/// Every stored credential that opens, of the plans and the number plate services, for the guard: none
/// of them may appear in a prompt, whichever provider gets it.
pub async fn stored_secrets(
    conn: &mut PgConnection,
    master: Option<&Secret>,
) -> Result<Vec<String>, sqlx::Error> {
    let mut found = Vec::new();
    for plan in PLANS.iter().filter(|p| p.takes_key()) {
        match keys::get(conn, master, &plan.id.secret_name()).await {
            Ok(Some(key)) => found.push(key.expose().to_owned()),
            Ok(None) | Err(KeyError::Vault(_)) => {}
            Err(KeyError::Database(e)) => return Err(e),
        }
    }
    for service in plates::SERVICES.iter().filter(|s| s.key.is_some()) {
        match keys::get(conn, master, &service.secret_name()).await {
            // One of them can be a short username, which would match ordinary words.
            Ok(Some(key)) if key.expose().chars().count() >= guard::MIN_LEN => {
                found.push(key.expose().to_owned());
            }
            Ok(_) | Err(KeyError::Vault(_)) => {}
            Err(KeyError::Database(e)) => return Err(e),
        }
    }
    match chatgpt::session(conn, master).await {
        Ok(Some(session)) => found.extend(session.tokens.into_iter().flat_map(|t| [t.access, t.refresh])),
        Ok(None) | Err(KeyError::Vault(_)) => {}
        Err(KeyError::Database(e)) => return Err(e),
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai014_every_plan_is_in_the_catalogue_once() {
        for id in [
            PlanId::ChatGpt,
            PlanId::OpenCode,
            PlanId::MiniMax,
            PlanId::Kimi,
            PlanId::Glm,
            PlanId::Qwen,
            PlanId::ClaudeCode,
            PlanId::Copilot,
            PlanId::Grok,
        ] {
            assert_eq!(PLANS.iter().filter(|p| p.id == id).count(), 1);
            assert_eq!(id.plan().id, id);
            assert_eq!(PlanId::parse(id.as_str()), Some(id));
            assert_eq!(serde_json::to_value(id).unwrap(), id.as_str());
        }
        assert_eq!(PlanId::parse("claude"), None);
        for plan in &PLANS {
            let mut urls = vec![plan.says_url, plan.manage_url];
            if let Reach::Api { base_url, models_url } = plan.reach {
                urls.extend([base_url, models_url]);
            }
            assert!(urls.iter().all(|url| url.starts_with("https://")), "{urls:?}");
            assert!(!plan.says.contains("  "), "{}", plan.says);
        }
    }
}
