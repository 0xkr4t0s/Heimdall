//! `verify` (EVD-005, CORE-006) and `search reindex` (CORE-007).

use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{index_text, verify_all, verify_blob};
use heimdall_monitors::integrity as alerts;
use heimdall_store::audit::verify_chain;

use super::{runtime_db, settings};
use crate::{CliError, Console};

/// `index_text`'s batch, as Python's default `limit`.
const REINDEX_BATCH: i64 = 500;

fn blob_store(settings: &Settings) -> Result<FilesystemBlobStore, CliError> {
    FilesystemBlobStore::new(&settings.evidence_dir)
        .map_err(|e| CliError::failed(format!("evidence directory {}: {e}", settings.evidence_dir.display())))
}

/// `heimdall verify --all | --sha256 HASH`: exit 1 when a blob or the chain fails, which also raises
/// an alert (CORE-009).
pub async fn verify(
    all: bool,
    sha256: Option<&str>,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    // `sha256 or None`: an empty value counts as not given.
    let sha256 = sha256.filter(|s| !s.is_empty());
    if !all && sha256.is_none() {
        return Err(CliError::usage("use --all or --sha256"));
    }
    let settings = settings(environ)?;
    let db = runtime_db(&settings)?;
    let store = blob_store(&settings)?;
    let checked = async {
        let mut bad = 0u32;
        let mut tx = db.begin().await.map_err(CliError::failed)?;
        let outcomes = match sha256 {
            Some(h) => vec![verify_blob(&mut tx, &store, h).await.map_err(CliError::failed)?],
            None => verify_all(&mut tx, &store).await.map_err(CliError::failed)?,
        };
        alerts::raise_for_blobs(&mut tx, &outcomes).await.map_err(CliError::failed)?;
        for o in &outcomes {
            let line = format!(
                "{} {} {}",
                if o.ok { "ok  " } else { "FAIL" },
                o.sha256,
                o.detail.as_deref().unwrap_or("")
            );
            console.echo(line.trim_end())?;
            bad += u32::from(!o.ok);
        }
        if all {
            let chain = verify_chain(&mut tx).await.map_err(CliError::failed)?;
            alerts::raise_for_chain(&mut tx, &chain).await.map_err(CliError::failed)?;
            let mut line =
                format!("audit chain: {} ({} rows)", if chain.ok { "ok" } else { "BROKEN" }, chain.checked);
            if !chain.ok {
                let id = chain.broken_at_id.map_or_else(|| "None".to_owned(), |id| id.to_string());
                line.push_str(&format!(", first break at id {id}: {}", chain.reason.unwrap_or("None")));
            }
            console.echo(&line)?;
            bad += u32::from(!chain.ok);
        }
        tx.commit().await.map_err(CliError::failed)?;
        Ok::<_, CliError>(bad)
    }
    .await;
    db.close().await;
    Ok(if checked? > 0 { 1 } else { 0 })
}

/// `heimdall search reindex`: batches of 500 until none are left, one line per batch.
pub async fn search_reindex(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    let store = blob_store(settings)?;
    let indexed = async {
        let mut total = 0usize;
        loop {
            let mut tx = db.begin().await.map_err(CliError::failed)?;
            let done = index_text(&mut tx, &store, REINDEX_BATCH).await.map_err(CliError::failed)?;
            tx.commit().await.map_err(CliError::failed)?;
            if done == 0 {
                return Ok::<_, CliError>(total);
            }
            total += done;
            console.echo(&format!("indexed {total} evidence items"))?;
        }
    }
    .await;
    db.close().await;
    console.echo(&format!("done: {} evidence items looked at", indexed?))?;
    Ok(0)
}
