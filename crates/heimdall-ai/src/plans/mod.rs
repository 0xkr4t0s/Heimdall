//! Coding subscriptions as the hosted model (AI-014, ADR-0060): the operator's own ChatGPT, OpenCode,
//! MiniMax, Kimi, GLM, Qwen, Claude, Copilot or Grok plan in place of the Claude API. The other
//! companies' APIs that bill by the token (AI-017, ADR-0074) are chosen the same way: OpenRouter, OpenAI,
//! Gemini and Mistral. What sets them apart is their [`Billing`].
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
use heimdall_core::sound::Hearing;
use heimdall_helper_protocol::ask::Provider;
use heimdall_store::sqlx::{self, PgConnection};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::guard;
use crate::keys::{self, KeyError};

pub use desk::{NoDesk, PlanAnswer, PlanDesk, PlanTask};
pub use helper::{HelperAccess, HelperCaller, HelperDesk, HelperProvider, NoHelper};
pub use provider::{ListedPrice, PlanAuth, PlanConfig, PlanModel, PlanProvider};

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
    OpenRouter,
    OpenAi,
    Gemini,
    Mistral,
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
            Self::OpenRouter => "openrouter",
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::Mistral => "mistral",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        PLANS.iter().map(|p| p.id).find(|id| id.as_str() == text)
    }

    pub fn plan(self) -> &'static Plan {
        // The catalogue's test holds every id to one entry.
        PLANS.iter().find(|p| p.id == self).unwrap_or(&PLANS[0])
    }

    /// How much sound a question to a model that hears can carry over this provider, or `None` when the
    /// provider takes none (AI-018). It is the connection that decides: the same model takes sound with
    /// an OpenAI key and not with a ChatGPT sign-in, which refused it when tried on 2026-12-24
    /// (<https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations>).
    pub const fn sound(self) -> Option<Hearing> {
        match self {
            // The documented limit of a recording. It fits the 50 MiB an inline one may have.
            Self::OpenAi => Some(Hearing { max_s: 1200.0 }),
            // A whole request may have 20 MB: this is 8 MB of it, and the pictures need room too. OpenRouter
            // passes much of its sound on to Gemini.
            Self::Gemini | Self::OpenRouter => Some(Hearing { max_s: 180.0 }),
            _ => None,
        }
    }

    /// Whether `model` takes sound over this provider. `listed` is what the provider's list says; OpenAI's
    /// and Gemini's say nothing, so their documentation of 2026-12-24 is written down here.
    pub fn hears(self, model: &str, listed: Option<bool>) -> Option<bool> {
        if self.sound().is_none() {
            return Some(false);
        }
        listed.or_else(|| match self {
            Self::OpenAi => {
                let rest = model.strip_prefix("gpt-6.3-astra");
                Some(rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("-20")))
            }
            Self::Gemini => Some(model.starts_with("gemini-")),
            _ => None,
        })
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

/// What a call costs the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    /// Nothing beyond the plan: its tokens count, dollars don't.
    Subscription,
    /// By the token, so the dollar caps hold as they do for the Claude API.
    PerToken,
}

/// A subscription, or an API billed by the token, that Heimdall can run on.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub id: PlanId,
    pub name: &'static str,
    /// Who receives the case's material.
    pub company: &'static str,
    pub billing: Billing,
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
    /// The provider's API: Responses for ChatGPT and OpenAI, Chat Completions for the others.
    Api { base_url: &'static str, models_url: &'static str },
    /// The provider's own program, run by the local helper on the operator's computer ([`helper`]).
    Helper(Provider),
}

pub const PLANS: [Plan; 13] = [
    Plan {
        id: PlanId::ChatGpt,
        name: "ChatGPT",
        company: "OpenAI",
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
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
        billing: Billing::Subscription,
        standing: Standing::Allowed,
        says: "xAI offers Grok Build's headless mode for scripts and other programs. Requests count against \
               your Grok plan.",
        says_url: "https://docs.grok.com/build/cli/headless-scripting",
        manage_url: "https://grok.com",
        reach: Reach::Helper(Provider::Grok),
    },
    Plan {
        id: PlanId::OpenRouter,
        name: "OpenRouter",
        company: "OpenRouter and the company that runs the model",
        billing: Billing::PerToken,
        standing: Standing::Allowed,
        says: "One key for several hundred models of many companies, paid from credit you load. Heimdall \
               only lets OpenRouter pass a request to companies that don't collect it, so some models may \
               have nobody left to run them.",
        says_url: "https://openrouter.ai/docs/guides/privacy/data-collection",
        manage_url: "https://openrouter.ai/credits",
        reach: Reach::Api {
            base_url: "https://openrouter.ai/api/v1",
            // The models the key's own privacy settings allow. The plain list answers without a key.
            models_url: "https://openrouter.ai/api/v1/models/user",
        },
    },
    Plan {
        id: PlanId::OpenAi,
        name: "OpenAI API",
        company: "OpenAI",
        billing: Billing::PerToken,
        standing: Standing::Allowed,
        says: "OpenAI's GPT models with an API key, billed apart from a ChatGPT plan. OpenAI says it doesn't \
               train on API data unless you opt in, and keeps it up to 30 days to look for abuse.",
        says_url: "https://developers.openai.com/api/docs/guides/your-data",
        manage_url: "https://platform.openai.com/usage",
        reach: Reach::Api {
            base_url: "https://api.openai.com/v1",
            models_url: "https://api.openai.com/v1/models",
        },
    },
    Plan {
        id: PlanId::Gemini,
        name: "Gemini API",
        company: "Google",
        billing: Billing::PerToken,
        standing: Standing::Allowed,
        says: "Google's Gemini models with a key from AI Studio. Use a key of a project with billing turned \
               on: in most countries Google uses what you send on the free quota to improve its products, and \
               people may read it.",
        says_url: "https://ai.google.dev/gemini-api/terms",
        manage_url: "https://aistudio.google.com/usage",
        reach: Reach::Api {
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
            models_url: "https://generativelanguage.googleapis.com/v1beta/openai/models",
        },
    },
    Plan {
        id: PlanId::Mistral,
        name: "Mistral API",
        company: "Mistral AI",
        billing: Billing::PerToken,
        standing: Standing::Allowed,
        says: "Models of a French company. In its free mode Mistral may train on what you send; turn that \
               off in its console, or use pay-as-you-go and check the setting there.",
        says_url: "https://help.mistral.ai/en/articles/347617-do-you-use-my-user-data-to-train-your-artificial-intelligence-models",
        manage_url: "https://console.mistral.ai",
        reach: Reach::Api {
            base_url: "https://api.mistral.ai/v1",
            models_url: "https://api.mistral.ai/v1/models",
        },
    },
];

/// The plan that stands in for the Claude API, and the model asked of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub plan: PlanId,
    pub model: String,
    /// The model takes pictures. The operator says so: the providers' model lists don't.
    pub vision: bool,
    /// The model takes sound, as the operator says. `None` in a choice made before this was asked.
    #[serde(default)]
    pub hears: Option<bool>,
}

impl Choice {
    /// How much sound the chosen model takes over the chosen provider.
    pub fn hearing(&self) -> Option<Hearing> {
        self.plan.sound().filter(|_| self.plan.hears(&self.model, self.hears) == Some(true))
    }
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
#[error("the AI provider chosen in Settings can't be read; choose it again")]
pub struct UnreadableChoice;

pub async fn choose(conn: &mut PgConnection, choice: &Choice) -> Result<(), sqlx::Error> {
    let value =
        json!({"plan": choice.plan, "model": choice.model, "vision": choice.vision, "hears": choice.hears});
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
            PlanId::OpenRouter,
            PlanId::OpenAi,
            PlanId::Gemini,
            PlanId::Mistral,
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
