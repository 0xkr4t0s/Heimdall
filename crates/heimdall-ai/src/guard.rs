//! Secrets never reach a model (06 §7, NFR-008), ported from `heimdall/ai/guard.py`.
//!
//! Prompts are built only from evidence text, entities and notes, but a pasted note could still hold
//! a key. Before anything is sent, [`check_prompt`] refuses a prompt that contains any configured
//! secret.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use heimdall_core::config::Settings;
use regex::Regex;
use serde_json::Value;

use crate::conversation::Conversation;
use crate::prompts::RenderedPrompt;
use crate::pyurl;
use crate::types::AiError;

static SECRET_ENV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)pass(word)?|secret|token|api[_-]?key|private[_-]?key").expect("constant pattern")
});
/// Shorter values ("false", ports) would match ordinary text.
pub const MIN_LEN: usize = 8;

/// Every secret this process knows, as a set no prompt may contain.
pub type Secrets = BTreeSet<String>;

/// A setting or variable that looks like a URL but can't be split (Python's `urlsplit` raises
/// `ValueError` there, and the guard with it).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a secret setting holds a URL that can't be read")]
pub struct UnreadableSecretUrl;

/// Every secret this process knows: the secret settings, proxy passwords, and secret-named
/// `HEIMDALL_*` and `ANTHROPIC_*` variables of `environ` (the process's variables in production).
/// URLs among them add their passwords on their own too.
pub fn secret_values<K: AsRef<str>, V: AsRef<str>>(
    settings: &Settings,
    environ: impl IntoIterator<Item = (K, V)>,
) -> Result<Secrets, UnreadableSecretUrl> {
    let mut found: Secrets = BTreeSet::new();
    let secret_settings = [
        Some(&settings.db.url),
        settings.db.migration_url.as_ref(),
        settings.ai.anthropic_api_key.as_ref(),
        Some(&settings.redis_url),
        settings.secrets_key.as_ref(),
        settings.alerts.webhook_url.as_ref(),
        settings.alerts.webhook_token.as_ref(),
    ];
    found.extend(secret_settings.into_iter().flatten().map(|s| s.expose().to_owned()));
    for route in settings.egress_routes.values() {
        if let Some(proxy) = &route.proxy
            && let Some(password) = pyurl::password(proxy).map_err(|_| UnreadableSecretUrl)?
            && !password.is_empty()
        {
            found.insert(password);
        }
    }
    for (key, value) in environ {
        let key = key.as_ref();
        if (key.starts_with("HEIMDALL_") || key.starts_with("ANTHROPIC_")) && SECRET_ENV.is_match(key) {
            found.insert(value.as_ref().to_owned());
        }
    }
    let urls: Vec<String> = found.iter().filter(|v| v.contains("://")).cloned().collect();
    for value in urls {
        // Database and Redis URLs: their passwords on their own too.
        if let Some(password) = pyurl::password(&value).map_err(|_| UnreadableSecretUrl)?
            && !password.is_empty()
        {
            found.insert(password);
        }
    }
    Ok(found.into_iter().filter(|v| v.chars().count() >= MIN_LEN).collect())
}

/// Refuse a prompt that contains a configured secret. The error never says which.
pub fn check_prompt(prompt: &RenderedPrompt, secrets: &Secrets) -> Result<(), AiError> {
    let mut text = format!("{}\n{}", prompt.system, prompt.user);
    for image in &prompt.images {
        text.push('\n');
        text.push_str(image.label());
    }
    for sound in &prompt.sounds {
        text.push('\n');
        text.push_str(sound.label());
    }
    check_text(&prompt.id, &text, secrets)
}

/// [`check_prompt`] for a turn of a conversation: the system prompt, the tools and the whole history,
/// each text as the model reads it rather than as JSON writes it. The whole history, because a secret can
/// be configured after a conversation began.
pub fn check_conversation(conversation: &Conversation, secrets: &Secrets) -> Result<(), AiError> {
    check_text(conversation.prompt_id(), conversation.system(), secrets)?;
    let blocks = conversation.messages().iter().flat_map(|m| m.blocks());
    for block in conversation.tools().iter().chain(blocks) {
        check_value(conversation.prompt_id(), &block.to_value(), secrets)?;
    }
    Ok(())
}

fn check_value(id: &str, value: &Value, secrets: &Secrets) -> Result<(), AiError> {
    match value {
        Value::String(text) => check_text(id, text, secrets),
        Value::Array(items) => items.iter().try_for_each(|item| check_value(id, item, secrets)),
        Value::Object(fields) => fields.iter().try_for_each(|(name, field)| {
            // Picture bytes and what the API signed its reasoning with: long, and not text.
            if (name == "data" && fields.get("type").is_some_and(|t| t == "base64")) || name == "signature" {
                return Ok(());
            }
            check_text(id, name, secrets)?;
            check_value(id, field, secrets)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

/// [`check_prompt`] on the joined text, for callers that hold the parts (and tests).
pub fn check_text(id: &str, text: &str, secrets: &Secrets) -> Result<(), AiError> {
    if secrets.iter().any(|secret| text.contains(secret.as_str())) {
        return Err(AiError::invalid_input(format!(
            "{id}: the prompt contains a configured secret; it was not sent"
        )));
    }
    Ok(())
}
