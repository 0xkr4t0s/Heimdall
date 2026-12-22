//! `heimdall datasets refresh opensanctions|reference` and `heimdall datasets status` (INV-006, INV-011).

use std::fmt::Display;

use heimdall_core::config::Settings;
use heimdall_core::timeutil::py_isoformat;
use heimdall_sanctions::{Outcome, Which, reference, refresh as refresh_collections};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::runtime_db;
use crate::{CliError, Console};

/// Waits for a refresh and prints its progress as it comes.
async fn told<T, E: Display>(
    console: &mut Console<'_>,
    mut lines: UnboundedReceiver<String>,
    refreshing: impl Future<Output = Result<T, E>>,
) -> Result<T, CliError> {
    tokio::pin!(refreshing);
    let result = loop {
        tokio::select! {
            biased;
            Some(line) = lines.recv() => console.echo(&line)?,
            result = &mut refreshing => break result,
        }
    };
    while let Ok(line) = lines.try_recv() {
        console.echo(&line)?;
    }
    result.map_err(CliError::failed)
}

/// What a refresh says, to be printed while it runs: it can't borrow the console.
fn progress() -> (impl Fn(&str) + Send + Sync, UnboundedReceiver<String>) {
    let (tx, rx) = unbounded_channel::<String>();
    let say = move |line: &str| {
        let _ = tx.send(line.to_owned());
    };
    (say, rx)
}

/// Loads the configured collections, or brings them up to date. Exit code 1 when one failed.
pub async fn refresh(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    let (say, lines) = progress();
    let done = told(console, lines, refresh_collections(&db, settings, Which::Configured, &say)).await;
    db.close().await;
    let mut code = 0;
    for refreshed in done? {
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

/// Loads the datasets of the reference shelf, or brings them up to date. Exit code 1 when one failed.
pub async fn refresh_reference(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    let (say, lines) = progress();
    let done = told(console, lines, reference::refresh(&db, settings, Which::Configured, &say)).await;
    db.close().await;
    let mut code = 0;
    for refreshed in done? {
        let dataset = refreshed.dataset;
        match refreshed.outcome {
            Ok(reference::Outcome::Current { version }) => {
                console.echo(&format!("{dataset}: version {version} is the newest"))?;
            }
            Ok(reference::Outcome::Loaded(l)) => console.echo(&format!(
                "{dataset}: version {} loaded: {} records, {} links ({} written, {} removed)",
                l.version, l.records, l.links, l.written, l.removed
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
        let lists = heimdall_sanctions::datasets(&mut conn).await.map_err(CliError::failed)?;
        let shelf = reference::datasets(&mut conn).await.map_err(CliError::failed)?;
        Ok::<_, CliError>((lists, shelf))
    }
    .await;
    db.close().await;
    let (lists, shelf) = loaded?;
    if lists.is_empty() && shelf.is_empty() {
        console.echo("no dataset loaded: run `heimdall datasets refresh opensanctions` or `heimdall datasets refresh reference`")?;
    }
    for d in lists {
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
    for d in shelf {
        console.echo(&format!(
            "reference {}: version {}, {} records and {} links, loaded {}, checked {}",
            d.name,
            d.version,
            d.records,
            d.links,
            py_isoformat(d.loaded_at),
            py_isoformat(d.checked_at)
        ))?;
        if let Some(error) = d.last_error {
            console.echo(&format!("  the last refresh failed: {error}"))?;
        }
    }
    Ok(0)
}
