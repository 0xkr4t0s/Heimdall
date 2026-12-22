//! The alerts of an integrity check (EVD-005, CORE-006): the weekly one in the default worker,
//! `heimdall verify` and the Verify button. All raise them in the transaction that records the check.
//!
//! They are never cleared by a later check that passes: a file that was wrong once is worth a look
//! whatever it says now.

use std::collections::HashMap;

use heimdall_core::config::AlertSeverity;
use heimdall_evidence::service::VerifyOutcome;
use heimdall_store::audit::ChainReport;
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::alerts::{AlertKind, NewAlert, raise};

/// The most files one alert names.
const MAX_NAMED: usize = 50;

/// Raises one critical alert for the files that failed, if any did. A check of a single file has its
/// own alert, so it doesn't replace what a full check found.
pub async fn raise_for_blobs(conn: &mut PgConnection, outcomes: &[VerifyOutcome]) -> Result<(), sqlx::Error> {
    let failed: Vec<&VerifyOutcome> = outcomes.iter().filter(|o| !o.ok).collect();
    let Some(first) = failed.first() else { return Ok(()) };
    let named = &failed[..failed.len().min(MAX_NAMED)];
    let hashes: Vec<String> = named.iter().map(|o| o.sha256.clone()).collect();
    let mut cases: HashMap<String, Vec<Value>> = HashMap::new();
    let rows = sqlx::query!(
        r#"SELECT i.sha256, c.id, c.title FROM evidence.item i JOIN core."case" c ON c.id = i.case_id
           WHERE i.sha256 = ANY($1::varchar[]) AND i.deleted_at IS NULL ORDER BY i.sha256, c.id"#,
        &hashes
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        cases.entry(row.sha256).or_default().push(json!({"id": row.id, "title": row.title}));
    }
    let files: Vec<Value> = named
        .iter()
        .map(|o| {
            let cases = cases.remove(&o.sha256).unwrap_or_default();
            json!({"sha256": o.sha256, "detail": o.detail, "cases": cases})
        })
        .collect();
    let title = match failed.len() {
        1 => format!("Integrity check failed for 1 file: {}", first.detail.as_deref().unwrap_or_default()),
        n => format!("Integrity check failed for {n} files"),
    };
    let single = format!("integrity:{}", first.sha256);
    raise(
        conn,
        NewAlert {
            kind: AlertKind::Integrity,
            severity: AlertSeverity::Critical,
            title,
            payload: json!({"checked": outcomes.len(), "failed": failed.len(), "files": files}),
            monitor_id: None,
            case_id: None,
            dedupe_key: Some(if outcomes.len() == 1 { &single } else { "integrity:blobs" }),
        },
    )
    .await?;
    Ok(())
}

/// Raises a critical alert when the audit log's chain is broken.
pub async fn raise_for_chain(conn: &mut PgConnection, chain: &ChainReport) -> Result<(), sqlx::Error> {
    if chain.ok {
        return Ok(());
    }
    let reason = chain.reason.map(|r| r.to_string());
    raise(
        conn,
        NewAlert {
            kind: AlertKind::Audit,
            severity: AlertSeverity::Critical,
            title: "The audit log's hash chain is broken".to_owned(),
            payload: json!({"broken_at_id": chain.broken_at_id, "reason": reason, "checked": chain.checked}),
            monitor_id: None,
            case_id: None,
            dedupe_key: Some("integrity:chain"),
        },
    )
    .await?;
    Ok(())
}
