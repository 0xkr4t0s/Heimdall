//! The audit log against a real Postgres (CORE-006, 05 §3): the tests of the Python backend's
//! `tests/integration/test_audit.py`, and what the port adds around transactions and writers that
//! run at the same time. Each test has a database of its own; without the test Postgres they pass
//! without running (`heimdall_store::testing`).

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use heimdall_store::Database;
use heimdall_store::audit::{
    self, AuditError, CONTENT_MISMATCH, ChainReport, Entry, GENESIS, PREV_HASH_MISMATCH, append, verify_chain,
};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

async fn report(db: &Database) -> ChainReport {
    let mut conn = db.acquire().await.unwrap();
    verify_chain(&mut conn).await.unwrap()
}

async fn count(db: &Database) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM core.audit_log").fetch_one(db.pool()).await.unwrap()
}

/// What Postgres says when a statement is refused.
async fn refusal(db: &Database, statement: &'static str) -> String {
    let err = sqlx::query(statement).execute(db.pool()).await.unwrap_err();
    err.as_database_error().unwrap().message().to_owned()
}

#[tokio::test]
async fn core006_chain_verifies_after_appends() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    assert_eq!(report(&db).await, ChainReport { ok: true, checked: 0, broken_at_id: None, reason: None });

    let mut tx = db.begin().await.unwrap();
    let first =
        append(&mut tx, Entry::new("operator", "case.create").case("c1").detail("title", "A")).await.unwrap();
    let second = append(&mut tx, Entry::new("system", "evidence.verify").detail("ok", true).detail("n", 1.5))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(first.prev_hash, GENESIS);
    assert_eq!(second.prev_hash, first.row_hash);
    assert_eq!(first.row_hash, first.content_hash());
    assert_eq!(report(&db).await, ChainReport { ok: true, checked: 2, broken_at_id: None, reason: None });
    test_db.drop().await;
}

#[tokio::test]
async fn core006_details_are_redacted() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    let entry = Entry::new("operator", "auth.login").detail("password", "pw").detail("user", "op");
    let row = append(&mut tx, entry).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(row.details, json!({"password": "[redacted]", "user": "op"}));
    let stored: Value = sqlx::query_scalar("SELECT details FROM core.audit_log WHERE id = $1")
        .bind(row.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(stored, row.details);
    test_db.drop().await;
}

#[tokio::test]
async fn core006_runtime_role_cannot_modify_audit_rows() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    append(&mut tx, Entry::new("operator", "case.create")).await.unwrap();
    tx.commit().await.unwrap();

    for statement in
        ["UPDATE core.audit_log SET action = 'x'", "DELETE FROM core.audit_log", "TRUNCATE core.audit_log"]
    {
        assert_eq!(refusal(&db, statement).await, "permission denied for table audit_log");
    }
    // The owner holds the rights, and the trigger still refuses it.
    let owner = test_db.owner();
    for (statement, operation) in [
        ("UPDATE core.audit_log SET action = 'x'", "UPDATE"),
        ("DELETE FROM core.audit_log", "DELETE"),
        ("TRUNCATE core.audit_log", "TRUNCATE"),
    ] {
        assert_eq!(
            refusal(&owner, statement).await,
            format!("core.audit_log is append-only ({operation} blocked)")
        );
    }
    assert_eq!(count(&db).await, 1);
    assert!(report(&db).await.ok);
    test_db.drop().await;
}

#[tokio::test]
async fn core006_tampering_is_reported_at_the_exact_row() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    append(&mut tx, Entry::new("operator", "case.create").detail("title", "before")).await.unwrap();
    let target =
        append(&mut tx, Entry::new("operator", "case.update").detail("title", "original")).await.unwrap();
    append(&mut tx, Entry::new("operator", "case.archive")).await.unwrap();
    tx.commit().await.unwrap();

    let superuser = test_db.superuser();
    let tamper = "UPDATE core.audit_log SET details = $1 WHERE id = $2";
    sqlx::query("ALTER TABLE core.audit_log DISABLE TRIGGER audit_log_no_update_delete")
        .execute(superuser.pool())
        .await
        .unwrap();
    sqlx::query(tamper)
        .bind(json!({"title": "forged"}))
        .bind(target.id)
        .execute(superuser.pool())
        .await
        .unwrap();

    assert_eq!(
        report(&db).await,
        ChainReport { ok: false, checked: 1, broken_at_id: Some(target.id), reason: Some(CONTENT_MISMATCH) }
    );
    assert_eq!(CONTENT_MISMATCH, "row content does not match row_hash");

    // Put back, the chain holds again.
    sqlx::query(tamper)
        .bind(json!({"title": "original"}))
        .bind(target.id)
        .execute(superuser.pool())
        .await
        .unwrap();
    assert_eq!(report(&db).await, ChainReport { ok: true, checked: 3, broken_at_id: None, reason: None });
    test_db.drop().await;
}

#[tokio::test]
async fn core006_a_removed_row_is_reported_at_the_row_after_it() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    append(&mut tx, Entry::new("operator", "case.create")).await.unwrap();
    let removed = append(&mut tx, Entry::new("operator", "evidence.delete")).await.unwrap();
    let after = append(&mut tx, Entry::new("operator", "case.archive")).await.unwrap();
    tx.commit().await.unwrap();

    let superuser = test_db.superuser();
    sqlx::query("ALTER TABLE core.audit_log DISABLE TRIGGER audit_log_no_update_delete")
        .execute(superuser.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM core.audit_log WHERE id = $1")
        .bind(removed.id)
        .execute(superuser.pool())
        .await
        .unwrap();

    assert_eq!(
        report(&db).await,
        ChainReport { ok: false, checked: 1, broken_at_id: Some(after.id), reason: Some(PREV_HASH_MISMATCH) }
    );
    assert_eq!(PREV_HASH_MISMATCH, "prev_hash does not match the previous row");
    test_db.drop().await;
}

#[tokio::test]
async fn core006_an_append_belongs_to_the_callers_transaction() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();

    // No transaction: refused, because the lock would be gone before the row is written.
    let mut conn = db.acquire().await.unwrap();
    let refused = append(&mut conn, Entry::new("operator", "case.create")).await;
    assert!(matches!(refused, Err(AuditError::NotInTransaction)));
    drop(conn);
    assert_eq!(count(&db).await, 0);

    // Rolled back with the change it records.
    let mut tx = db.begin().await.unwrap();
    append(&mut tx, Entry::new("operator", "case.create")).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(count(&db).await, 0);

    // Dropped without a commit: the same.
    let mut tx = db.begin().await.unwrap();
    append(&mut tx, Entry::new("operator", "case.create")).await.unwrap();
    drop(tx);
    assert_eq!(count(&db).await, 0);

    // The next row starts the chain, since nothing before it was kept.
    let mut tx = db.begin().await.unwrap();
    let kept = append(&mut tx, Entry::new("operator", "case.create")).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(kept.prev_hash, GENESIS);
    assert_eq!(report(&db).await.checked, 1);
    test_db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core006_writers_at_the_same_time_keep_one_chain() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let writers: Vec<_> = (0..8)
        .map(|writer| {
            let db = db.clone();
            tokio::spawn(async move {
                for step in 0..5 {
                    let mut tx = db.begin().await.unwrap();
                    let entry = Entry::new(format!("adapter:w{writer}"), "run.finish").detail("step", step);
                    append(&mut tx, entry).await.unwrap();
                    tx.commit().await.unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }

    assert_eq!(report(&db).await, ChainReport { ok: true, checked: 40, broken_at_id: None, reason: None });
    // Every row names a different predecessor: no fork.
    let predecessors: i64 = sqlx::query_scalar("SELECT count(DISTINCT prev_hash) FROM core.audit_log")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(predecessors, 40);
    test_db.drop().await;
}

#[tokio::test]
async fn core006_the_chain_is_read_in_batches() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    for step in 0..7 {
        append(&mut tx, Entry::new("system", "audit.verify").detail("step", step)).await.unwrap();
    }
    tx.commit().await.unwrap();

    let mut conn = db.acquire().await.unwrap();
    for batch in [1, 2, 3, 7, 8, 1000] {
        let report = audit::verify_chain_in_batches(&mut conn, batch).await.unwrap();
        assert_eq!(
            report,
            ChainReport { ok: true, checked: 7, broken_at_id: None, reason: None },
            "batch {batch}"
        );
    }
    drop(conn);
    test_db.drop().await;
}

#[tokio::test]
async fn core011_a_cases_rows_can_be_checked_without_the_others() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let mut tx = db.runtime().begin().await.unwrap();
    for (n, case) in ["a", "b", "a"].into_iter().enumerate() {
        append(&mut tx, Entry::new("operator", "case.update").case(case).detail("n", n)).await.unwrap();
    }
    let rows = audit::read_case(&mut tx, "a").await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].id < rows[1].id && rows.iter().all(|r| r.case_id.as_deref() == Some("a")));
    // Case b's row lies between them.
    assert!(rows[1].prev_hash != rows[0].row_hash);
    for row in &rows {
        assert_eq!(row.content_hash(), row.row_hash);
        let canonical: Value = serde_json::from_str(&row.canonical_row()).unwrap();
        assert_eq!(canonical["prev_hash"], row.prev_hash.as_str());
    }
    drop(tx);
    db.drop().await;
}
