//! Coding subscriptions as the hosted model (AI-014, ADR-0060): the operator's own ChatGPT, OpenCode,
//! MiniMax, Kimi, GLM or Qwen plan in place of the Claude API.
//!
//! - [`PLANS`] is the catalogue. A plan is reached with the provider's documented sign-in ([`chatgpt`])
//!   or with the key the provider gives subscribers, and Heimdall always names itself.
//! - One plan at a time can be chosen ([`Choice`]). It takes the place of the Claude API for every
//!   `hosted` case. When it can't be used, AI runs fail: nothing falls back to another provider, because
//!   that would send a case's material to a company the operator didn't pick.
//! - A plan whose provider doesn't clearly allow this use ([`Standing`]) shows the provider's own words,
//!   and its key is only taken together with the operator's acceptance of them.
//! - The routes never contact a provider. They hand a [`PlanTask`] to the worker
//!   ([`desk`]), which does the talking through the AI egress route.

pub mod chatgpt;
pub mod desk;
mod provider;
pub mod routes;

use heimdall_core::secret::Secret;
use heimdall_store::sqlx::{self, PgConnection};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::keys::{self, KeyError};

pub use desk::{NoDesk, PlanAnswer, PlanDesk, PlanTask};
pub use provider::{PlanAuth, PlanConfig, PlanProvider};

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
    /// The base of the API: Responses for ChatGPT, Chat Completions for the others.
    pub base_url: &'static str,
    pub models_url: &'static str,
}

pub const PLANS: [Plan; 6] = [
    Plan {
        id: PlanId::ChatGpt,
        name: "ChatGPT",
        company: "OpenAI",
        standing: Standing::Allowed,
        says: "OpenAI offers this sign-in for open-source and locally hosted apps. Requests count \
               against your ChatGPT plan, Codex included.",
        says_url: "https://developers.openai.com/siwc/token-sharing-open-source",
        manage_url: "https://chatgpt.com/settings/usage",
        base_url: "https://api.openai.com/v1",
        models_url: "https://api.openai.com/v1/models",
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
        base_url: "https://opencode.ai/inference/go/openai/v1",
        models_url: "https://opencode.ai/inference/go/v1/models",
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
        base_url: "https://api.minimax.io/v1",
        models_url: "https://api.minimax.io/v1/models",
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
        base_url: "https://api.kimi.ai/coding/v1",
        models_url: "https://api.kimi.ai/coding/v1/models",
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
        base_url: "https://api.z.ai/api/coding/paas/v4",
        models_url: "https://api.z.ai/api/coding/paas/v4/models",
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
        base_url: "https://coding-intl.dashscope.aliyuncs.com/v1",
        models_url: "https://coding-intl.dashscope.aliyuncs.com/v1/models",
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

/// Every stored plan credential that opens, for the guard: none of them may appear in a prompt,
/// whichever provider gets it.
pub async fn stored_secrets(
    conn: &mut PgConnection,
    master: Option<&Secret>,
) -> Result<Vec<String>, sqlx::Error> {
    let mut found = Vec::new();
    for plan in PLANS.iter().filter(|p| p.id != PlanId::ChatGpt) {
        match keys::get(conn, master, &plan.id.secret_name()).await {
            Ok(Some(key)) => found.push(key.expose().to_owned()),
            Ok(None) | Err(KeyError::Vault(_)) => {}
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
        for id in
            [PlanId::ChatGpt, PlanId::OpenCode, PlanId::MiniMax, PlanId::Kimi, PlanId::Glm, PlanId::Qwen]
        {
            assert_eq!(PLANS.iter().filter(|p| p.id == id).count(), 1);
            assert_eq!(id.plan().id, id);
            assert_eq!(PlanId::parse(id.as_str()), Some(id));
            assert_eq!(serde_json::to_value(id).unwrap(), id.as_str());
        }
        assert_eq!(PlanId::parse("claude"), None);
        for plan in &PLANS {
            for url in [plan.says_url, plan.manage_url, plan.base_url, plan.models_url] {
                assert!(url.starts_with("https://"), "{url}");
            }
            assert!(!plan.says.contains("  "), "{}", plan.says);
        }
    }
}
