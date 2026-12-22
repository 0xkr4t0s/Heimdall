//! The weekly integrity check of the default worker (EVD-005, 05 §3; `verify_integrity_task`): every
//! blob a live evidence item refers to is hashed again, and the audit chain is verified (CORE-006).
//! What fails raises a critical alert (CORE-009).

use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::verify_all;
use heimdall_monitors::integrity as alerts;
use heimdall_store::Database;
use heimdall_store::audit::verify_chain;

use crate::Result;

/// What the check found (the reference's task result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    pub checked: usize,
    /// The hashes whose blob is missing or no longer hashes to its name, in hash order.
    pub failed: Vec<String>,
    pub chain_ok: bool,
}

/// Runs the check in one transaction and logs it: `audit.chain_broken` (the reference logged it at
/// `critical`, which the Rust logs have no level for: `error`) and `integrity.done`.
pub async fn verify_integrity(db: &Database, store: &FilesystemBlobStore) -> Result<IntegrityReport> {
    let mut tx = db.begin().await?;
    let outcomes = verify_all(&mut tx, store).await?;
    let chain = verify_chain(&mut tx).await?;
    alerts::raise_for_blobs(&mut tx, &outcomes).await?;
    alerts::raise_for_chain(&mut tx, &chain).await?;
    tx.commit().await?;
    let failed: Vec<String> = outcomes.iter().filter(|o| !o.ok).map(|o| o.sha256.clone()).collect();
    if !chain.ok {
        tracing::error!(broken_at_id = ?chain.broken_at_id, reason = ?chain.reason, "audit.chain_broken");
    }
    tracing::info!(checked = outcomes.len(), failed = failed.len(), chain_ok = chain.ok, "integrity.done");
    Ok(IntegrityReport { checked: outcomes.len(), failed, chain_ok: chain.ok })
}
