//! `heimdall ai-check` (ADR-0010) and the providers as the workers see them.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::{Duration, Instant};

use heimdall_ai::AiError;
use heimdall_ai::plans::HelperCaller;
use heimdall_ai::policy::{KeySource, LoadError, Providers, build_providers, load_providers};
use heimdall_ai::prompts::{Prompts, render};
use heimdall_ai::pystr::py_strip;
use heimdall_core::config::Settings;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection};

use super::runtime_db;
use crate::{CliError, Console};

/// How long the database gets to answer before the command treats it as unreachable. asyncpg
/// failed at once on a refused connection; sqlx's pool retries for its acquire timeout instead.
const REACH_TIMEOUT: Duration = Duration::from_secs(5);

/// Python's exception class name for a database that can't be reached, which the note shows.
fn unreachable_name(err: &sqlx::Error) -> &'static str {
    match err {
        sqlx::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        sqlx::Error::Io(_) | sqlx::Error::Tls(_) => "OSError",
        sqlx::Error::PoolTimedOut => "TimeoutError",
        sqlx::Error::Database(_) => "ProgrammingError",
        _ => "OperationalError",
    }
}

/// One connection, to find out whether the database answers at all.
async fn reach(settings: &Settings) -> Result<(), &'static str> {
    let options =
        PgConnectOptions::from_str(settings.db.connect_url().expose()).map_err(|_| "ArgumentError")?;
    match tokio::time::timeout(REACH_TIMEOUT, options.connect()).await {
        Err(_) => Err("TimeoutError"),
        Ok(Err(e)) => Err(unreachable_name(&e)),
        Ok(Ok(conn)) => {
            let _ = conn.close().await;
            Ok(())
        }
    }
}

/// `_providers(policy)`: a key stored in Settings wins, and one this shell can't decrypt (no or
/// another HEIMDALL_SECRETS_KEY) fails closed. Only when the database can't be reached, as from a
/// checkout, is the environment's key used, and the output says so.
pub async fn providers(
    policy: &str,
    console: &mut Console<'_>,
    settings: &Settings,
    environ: &[(String, String)],
) -> Result<Providers, CliError> {
    let env = environ.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let loaded = match reach(settings).await {
        Err(name) => Err(name),
        Ok(()) => {
            let db = runtime_db(settings)?;
            let caller = HelperCaller { actor: "operator".to_owned(), case_id: None };
            let helper = heimdall_jobs::helper_queue::access(settings, caller);
            let loaded = load_providers(&db, settings, env.clone(), &helper).await;
            // Not closed: a ChatGPT session is renewed through it.
            match loaded {
                Ok(p) => Ok(p),
                Err(LoadError::Database(e)) => Err(unreachable_name(&e)),
                Err(LoadError::Ai(e)) => return Err(ai_failure(&e)),
            }
        }
    };
    let providers = match loaded {
        Ok(p) => p,
        Err(name) => {
            console.echo(&format!(
                "note: the database can't be reached ({name}), so a key entered in Settings isn't checked"
            ))?;
            build_providers(settings, env, None, None).map_err(|e| ai_failure(&e))?
        }
    };
    if policy == "hosted"
        && let Some(source) = providers.hosted_key_source
    {
        let from = match source {
            KeySource::Settings => "Settings",
            KeySource::Environment => "HEIMDALL_AI__ANTHROPIC_API_KEY",
        };
        console.echo(&format!("Anthropic key: from {from}"))?;
    }
    Ok(providers)
}

/// An `AdapterError` Python let escape (a traceback, exit 1).
fn ai_failure(err: &AiError) -> CliError {
    CliError::failed(format!("{}: {}", err.class.as_str(), err.message))
}

/// `heimdall ai-check [--policy hosted|local_only] [--embed]`: exit 0 when the reply names the word
/// it was asked to repeat.
pub async fn ai_check(
    policy: &str,
    embed: bool,
    console: &mut Console<'_>,
    settings: &Settings,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    let providers = providers(policy, console, settings, environ).await?;
    let outcome = check(policy, embed, console, &providers).await;
    providers.aclose().await;
    outcome
}

/// Temporary: `PlanProvider::probe` on the plan chosen in Settings.
pub async fn ai_probe(
    console: &mut Console<'_>,
    settings: &Settings,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    let providers = providers("hosted", console, settings, environ).await?;
    let hosted = providers.for_policy("hosted").map_err(|e| ai_failure(&e))?;
    let Some(plan) = hosted.as_any().downcast_ref::<heimdall_ai::plans::PlanProvider>() else {
        return Err(CliError::failed("the hosted AI isn't a plan reached over an API"));
    };
    for line in plan.probe().await {
        console.echo(&line)?;
    }
    Ok(0)
}

async fn check(
    policy: &str,
    embed: bool,
    console: &mut Console<'_>,
    providers: &Providers,
) -> Result<u8, CliError> {
    let provider = match providers.for_policy(policy) {
        Ok(provider) => provider,
        Err(e) => return fail(console, &e),
    };
    let prompt = Prompts::shipped()
        .load("ping", None)
        .and_then(|p| render(&p, &BTreeMap::from([("word".to_owned(), "heimdall".to_owned())])))
        .map_err(CliError::failed)?;
    let started = Instant::now();
    let out = match provider.complete(&prompt, Some(2000)).await {
        Ok(out) => out,
        Err(e) => return fail(console, &e),
    };
    let took = started.elapsed();
    let ok = out.text.to_lowercase().contains("heimdall");
    let p = &out.provenance;
    let reply: String = py_strip(&out.text).chars().take(80).collect();
    console.echo(&format!(
        "{} {} {} {} {:.1}s: {reply}",
        if ok { "ok  " } else { "ODD " },
        p.provider.as_str(),
        p.model,
        p.prompt,
        took.as_secs_f64()
    ))?;
    if embed {
        let embedded = async { providers.embedder_for(policy)?.embed(&["heimdall".to_owned()]).await };
        match embedded.await {
            Ok(vectors) => {
                let dims = vectors.first().map_or(0, Vec::len);
                console.echo(&format!("ok   embeddings: {dims} dimensions"))?;
            }
            Err(e) => return fail(console, &e),
        }
    }
    Ok(if ok { 0 } else { 1 })
}

/// `FAIL <class>: <message>`, exit 1.
fn fail(console: &mut Console<'_>, err: &AiError) -> Result<u8, CliError> {
    console.echo(&format!("FAIL {}: {}", err.class.as_str(), err.message))?;
    Ok(1)
}
