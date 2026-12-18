//! Secrets never reach a model (06 §7, NFR-008), ported from `heimdall/ai/guard.py`.
//!
//! Prompts are built only from evidence text, entities and notes, but a pasted note could still hold
//! a key. Before anything is sent, [`check_prompt`] refuses a prompt that contains any configured
//! secret.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use heimdall_core::config::Settings;
use regex::Regex;

use crate::prompts::RenderedPrompt;
use crate::pyurl;
use crate::types::AiError;

static SECRET_ENV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)pass(word)?|secret|token|api[_-]?key|private[_-]?key").expect("constant pattern")
});
/// Shorter values ("false", ports) would match ordinary text.
const MIN_LEN: usize = 8;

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
    check_text(&prompt.id, &text, secrets)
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
