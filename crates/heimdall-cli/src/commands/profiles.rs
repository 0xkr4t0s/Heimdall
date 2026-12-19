//! `heimdall profiles list/add/recycle` (10-runbook §6), over `heimdall-browser`'s profile store
//! and pool. Run in the browser worker's container, where the profiles are.

use heimdall_browser::profiles::describe;
use heimdall_browser::{ProfilePool, ProfileStore};
use heimdall_core::config::Settings;
use time::OffsetDateTime;

use crate::{CliError, Console};

/// `_profile_pool()`: the store under `browser.profiles_dir` and the pool on Redis. The Redis
/// connection is made on first use, as `Redis.from_url` does, so `add` never touches Redis.
fn pool(settings: &Settings) -> Result<ProfilePool, CliError> {
    let store = ProfileStore::new(&settings.browser.profiles_dir, settings.browser.archive_keep_days);
    let client = redis::Client::open(settings.redis_url.expose())
        .map_err(|e| CliError::failed(format!("redis: {e}")))?;
    let redis = redis::aio::ConnectionManager::new_lazy_with_config(
        client,
        redis::aio::ConnectionManagerConfig::new(),
    )
    .map_err(|e| CliError::failed(format!("redis: {e}")))?;
    Ok(ProfilePool::new(store, redis, settings.browser.clone()))
}

/// `datetime.isoformat(timespec="seconds")` of an aware datetime.
fn iso_seconds(at: OffsetDateTime) -> String {
    let (h, m, _) = at.offset().as_hms();
    let sign = if at.offset().is_negative() { '-' } else { '+' };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        h.unsigned_abs(),
        m.unsigned_abs()
    )
}

/// `heimdall profiles list`: every profile with its age, run count, failures in a row and lease.
pub async fn list(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let pool = pool(settings)?;
    let store = &pool.store;
    for key in store.source_keys().map_err(CliError::failed)? {
        for index in store.indexes(&key).map_err(CliError::failed)? {
            let profile = store.get(&key, index).map_err(CliError::failed)?;
            let info = describe(store, &profile);
            let stats = pool.stats(&profile).await.map_err(CliError::failed)?;
            let leased = pool.leased_by(&profile).await.map_err(CliError::failed)?;
            let created = info.created_at.map_or_else(|| "?".to_owned(), iso_seconds);
            let using = leased.map(|run| format!("in use by run {run}")).unwrap_or_default();
            console.echo(&format!(
                "{:24} created {created:25} runs {:<5} failures {:<3} {using}",
                profile.label(),
                stats.runs,
                stats.consecutive_failures
            ))?;
        }
    }
    Ok(0)
}

/// `heimdall profiles add SOURCE_KEY`: one more profile for a source.
pub fn add(source_key: &str, console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let store = ProfileStore::new(&settings.browser.profiles_dir, settings.browser.archive_keep_days);
    let profile = store.add(source_key).map_err(CliError::failed)?;
    console.echo(&format!("created {}", profile.label()))?;
    Ok(0)
}

/// `heimdall profiles recycle SOURCE_KEY [--index N] [--force]`: archive and start fresh. A
/// profile in use is skipped without `--force`, and any skip exits 1.
pub async fn recycle(
    source_key: &str,
    index: Option<i64>,
    force: bool,
    console: &mut Console<'_>,
    settings: &Settings,
) -> Result<u8, CliError> {
    let pool = pool(settings)?;
    let indexes = match index {
        Some(i) => vec![i],
        None => pool.store.indexes(source_key).map_err(CliError::failed)?,
    };
    let mut busy = 0;
    for i in indexes {
        let profile = pool.store.get(source_key, i).map_err(CliError::failed)?;
        if let Some(holder) = pool.leased_by(&profile).await.map_err(CliError::failed)?
            && !holder.is_empty()
            && !force
        {
            console.echo(&format!("{} is in use by run {holder}; skipped (use --force)", profile.label()))?;
            busy += 1;
            continue;
        }
        let archived = pool.recycle(&profile).await.map_err(CliError::failed)?;
        let note = archived.map(|p| format!(" (old profile in {})", p.display())).unwrap_or_default();
        console.echo(&format!("recycled {}{note}", profile.label()))?;
    }
    Ok(u8::from(busy > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_seconds_is_pythons() {
        let at = time::macros::datetime!(2026-12-19 00:05:09.123456 +00:00);
        assert_eq!(iso_seconds(at), "2026-12-19T00:05:09+00:00");
        let at = time::macros::datetime!(2026-12-19 00:05:09 -05:30);
        assert_eq!(iso_seconds(at), "2026-12-19T00:05:09-05:30");
    }
}
