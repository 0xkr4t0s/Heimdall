//! `heimdall datasets refresh opensanctions` and `heimdall datasets status` (INV-006).

use heimdall_core::config::Settings;
use heimdall_core::timeutil::py_isoformat;
use heimdall_sanctions::{Outcome, Which, refresh as refresh_collections};

use super::runtime_db;
use crate::{CliError, Console};

/// Loads the configured collections, or brings them up to date. Exit code 1 when one failed.
pub async fn refresh(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    // Progress is printed as it comes; the closure can't borrow the console.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let say = move |line: &str| {
        let _ = tx.send(line.to_owned());
    };
    let refreshing = refresh_collections(&db, settings, Which::Configured, &say);
    tokio::pin!(refreshing);
    let result = loop {
        tokio::select! {
            biased;
            Some(line) = rx.recv() => console.echo(&line)?,
            result = &mut refreshing => break result,
        }
    };
    while let Ok(line) = rx.try_recv() {
        console.echo(&line)?;
    }
    db.close().await;
    let mut code = 0;
    for refreshed in result.map_err(CliError::failed)? {
        let dataset = refreshed.dataset;
        match refreshed.outcome {
            Ok(Outcome::Current { version }) => {
                console.echo(&format!("{dataset}: version {version} is the newest"))?;
            }
            Ok(Outcome::Loaded(l)) => console.echo(&format!(
                "{dataset}: version {} loaded: {} people and organisations, {} designations ({} written, {} removed)",
                l.version, l.entities, l.listings, l.written, l.removed
            ))?,
            Err(e) => {
                console.echo_err(&format!("{dataset}: failed: {e}"))?;
                code = 1;
            }
        }
    }
    Ok(code)
}

/// What is loaded.
pub async fn status(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    let loaded = async {
        let mut conn = db.acquire().await.map_err(CliError::failed)?;
        heimdall_sanctions::datasets(&mut conn).await.map_err(CliError::failed)
    }
    .await;
    db.close().await;
    let loaded = loaded?;
    if loaded.is_empty() {
        console.echo("no dataset loaded: run `heimdall datasets refresh opensanctions`")?;
    }
    for d in loaded {
        console.echo(&format!(
            "opensanctions {}: version {}, {} people and organisations, loaded {}, checked {}",
            d.name,
            d.version,
            d.entities,
            py_isoformat(d.loaded_at),
            py_isoformat(d.checked_at)
        ))?;
        if let Some(error) = d.last_error {
            console.echo(&format!("  the last refresh failed: {error}"))?;
        }
    }
    Ok(0)
}
