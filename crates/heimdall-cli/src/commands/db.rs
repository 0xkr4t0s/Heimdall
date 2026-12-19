//! `heimdall migrate` and `heimdall db`: sqlx's migrations as the schema owner (ADR-0045). Alembic
//! upgraded to any revision; sqlx runs forward to the newest, so `migrate` takes only `head`.

use heimdall_core::config::Settings;
use heimdall_store::Database;
use heimdall_store::migrate::{self, BASELINE_VERSION};

use crate::{CliError, Console};

fn owner(settings: &Settings) -> Result<Database, CliError> {
    migrate::owner(&settings.db).map_err(|e| CliError::failed(format!("database: {e}")))
}

fn versions(list: &[i64]) -> String {
    if list.is_empty() {
        "none".to_owned()
    } else {
        list.iter().map(|v| format!("{v:04}")).collect::<Vec<_>>().join(", ")
    }
}

/// `heimdall migrate [head]` / `heimdall db migrate`: prints `migrated to head`, as Python did.
pub async fn migrate(revision: &str, console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    if revision != "head" {
        return Err(CliError::usage(format!(
            "{revision}: migrations only run forward to the newest, so the revision is `head`"
        )));
    }
    let db = owner(settings)?;
    let ran = migrate::run(&db).await;
    db.close().await;
    let ran = ran.map_err(CliError::failed)?;
    if !ran.is_empty() {
        // Alembic logged each upgrade on the error stream; stdout keeps Python's one line.
        console.echo_err(&format!("ran {}", versions(&ran)))?;
    }
    console.echo(&format!("migrated to {revision}"))?;
    Ok(0)
}

/// `heimdall db adopt`.
pub async fn adopt(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = owner(settings)?;
    let adoption = migrate::adopt(&db).await;
    db.close().await;
    let adoption = adoption.map_err(CliError::failed)?;
    if adoption.already_adopted {
        console.echo("already adopted")?;
    } else {
        console.echo(&format!(
            "adopted: the baseline ({BASELINE_VERSION:04}) is recorded as applied, Alembic's head {}",
            migrate::ALEMBIC_HEAD
        ))?;
    }
    console.echo(&format!("ran {}", versions(&adoption.ran)))?;
    Ok(0)
}

/// `heimdall db status`: exit 0 when nothing is pending, 1 otherwise (so a deploy check can use it).
pub async fn status(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = owner(settings)?;
    let status = migrate::status(&db).await;
    db.close().await;
    let status = status.map_err(CliError::failed)?;
    console.echo(&format!("applied: {}", versions(&status.applied)))?;
    console.echo(&format!("pending: {}", versions(&status.pending)))?;
    if let Some(revision) = &status.alembic_revision {
        let next = if status.applied.contains(&BASELINE_VERSION) {
            "adopted"
        } else {
            "not adopted yet: run `heimdall db adopt`"
        };
        console.echo(&format!("built by the Python backend (Alembic revision {revision}), {next}"))?;
    }
    Ok(if status.pending.is_empty() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_listed_as_their_files_are_named() {
        assert_eq!(versions(&[]), "none");
        assert_eq!(versions(&[12, 21]), "0012, 0021");
    }
}
