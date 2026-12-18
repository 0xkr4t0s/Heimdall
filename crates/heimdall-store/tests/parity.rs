//! Parity with the Python reference (ADR-0043, ADR-0045): the fixtures in `tests/fixtures/` were
//! written by `scripts/rust_parity/store_fixtures.py` from the Python backend's own code, a
//! database Alembic built and audit rows `heimdall.audit.service` wrote, and this crate must agree
//! with them. Each test has a database of its own; without the test Postgres they pass without
//! running (`heimdall_store::testing`).

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use heimdall_store::Database;
use heimdall_store::audit::{self, ChainReport, Entry, append, verify_chain};
use heimdall_store::migrate::{ALEMBIC_HEAD, BASELINE_VERSION, MIGRATOR};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection};

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn schema_fixture() -> Value {
    fixture(include_str!("fixtures/schema.json"))
}

fn audit_fixture() -> Value {
    fixture(include_str!("fixtures/audit.json"))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn optional_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// The named queries of `describe_schema.sql`, in file order.
fn describe_queries() -> Vec<(String, String)> {
    let mut queries: Vec<(String, String)> = Vec::new();
    for line in include_str!("describe_schema.sql").lines() {
        if let Some(name) = line.strip_prefix("-- name: ") {
            queries.push((name.to_owned(), String::new()));
        } else if let Some((_, sql)) = queries.last_mut() {
            sql.push_str(line);
            sql.push('\n');
        }
    }
    queries
}

/// What the database looks like, as the fixture generator describes it.
async fn describe(conn: &mut PgConnection) -> Vec<(String, Vec<String>)> {
    sqlx::query("SELECT set_config('search_path', '', false)").execute(&mut *conn).await.unwrap();
    let mut described = Vec::new();
    for (name, sql) in describe_queries() {
        let lines: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql)).fetch_all(&mut *conn).await.unwrap();
        described.push((name, lines));
    }
    described
}

#[test]
fn the_baseline_stands_for_alembics_head() {
    assert_eq!(text(&schema_fixture()["alembic_head"]), ALEMBIC_HEAD);
}

#[tokio::test]
async fn the_baseline_builds_the_schema_alembic_builds() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let owner = test_db.owner();
    // Only the baseline: later migrations move the schema on from where Alembic left it.
    MIGRATOR.run_to(BASELINE_VERSION, owner.pool()).await.unwrap();

    let mut conn = owner.acquire().await.unwrap();
    let described = describe(&mut conn).await;
    drop(conn);

    let fixture = schema_fixture();
    let expected = fixture["objects"].as_object().unwrap();
    let names: Vec<&str> = described.iter().map(|(name, _)| name.as_str()).collect();
    let expected_names: Vec<&str> = expected.keys().map(String::as_str).collect();
    assert_eq!(sorted(names), sorted(expected_names));
    for (name, lines) in &described {
        let expected: Vec<&str> = expected[name].as_array().unwrap().iter().map(text).collect();
        assert_eq!(lines.iter().map(String::as_str).collect::<Vec<_>>(), expected, "{name}");
    }
    // The comparison would pass on two empty descriptions; it isn't one.
    assert_eq!(expected["tables"].as_array().unwrap().len(), 22);
    assert!(expected["columns"].as_array().unwrap().len() > 200);
    test_db.drop().await;
}

fn sorted(mut names: Vec<&str>) -> Vec<&str> {
    names.sort_unstable();
    names
}

fn chain_report(report: &Value) -> ChainReport {
    ChainReport {
        ok: report["ok"].as_bool().unwrap(),
        checked: report["checked"].as_u64().unwrap(),
        broken_at_id: report["broken_at_id"].as_i64(),
        reason: report["reason"].as_str().map(|reason| match reason {
            audit::PREV_HASH_MISMATCH => audit::PREV_HASH_MISMATCH,
            audit::CONTENT_MISMATCH => audit::CONTENT_MISMATCH,
            other => panic!("the reference gave a reason this crate doesn't have: {other}"),
        }),
    }
}

/// Puts rows the Python backend wrote into the table, byte for byte as Postgres held them, and
/// moves the id sequence past them as its inserts did.
async fn load(owner: &Database, rows: &[Value]) {
    for row in rows {
        sqlx::query(
            "INSERT INTO core.audit_log \
             (id, ts, actor, action, case_id, subject_type, subject_id, details, prev_hash, row_hash) \
             VALUES ($1, $2::timestamptz, $3, $4, $5, $6, $7, $8::jsonb, $9, $10)",
        )
        .bind(row["id"].as_i64().unwrap())
        .bind(text(&row["ts"]))
        .bind(text(&row["actor"]))
        .bind(text(&row["action"]))
        .bind(row["case_id"].as_str())
        .bind(row["subject_type"].as_str())
        .bind(row["subject_id"].as_str())
        .bind(text(&row["details"]))
        .bind(text(&row["prev_hash"]))
        .bind(text(&row["row_hash"]))
        .execute(owner.pool())
        .await
        .unwrap();
    }
    sqlx::query("SELECT setval('core.audit_log_id_seq', (SELECT max(id) FROM core.audit_log))")
        .execute(owner.pool())
        .await
        .unwrap();
}

fn rows(fixture: &Value, key: &str) -> Vec<Value> {
    fixture[key].as_array().unwrap().clone()
}

fn entry(entry: &Value) -> Entry {
    Entry {
        actor: text(&entry["actor"]).to_owned(),
        action: text(&entry["action"]).to_owned(),
        case_id: optional_text(&entry["case_id"]),
        subject_type: optional_text(&entry["subject_type"]),
        subject_id: optional_text(&entry["subject_id"]),
        details: entry.get("details").and_then(Value::as_object).cloned().unwrap_or_default(),
    }
}

#[test]
fn the_chain_constants_match_python() {
    let fixture = audit_fixture();
    assert_eq!(text(&fixture["genesis"]), audit::GENESIS);
    assert_eq!(fixture["lock_key"].as_i64().unwrap(), audit::LOCK_KEY);
}

#[tokio::test]
async fn a_chain_python_began_verifies_and_continues_here() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let fixture = audit_fixture();
    let python_rows = rows(&fixture, "rows");
    load(&test_db.owner(), &python_rows).await;
    let db = test_db.runtime();

    let mut conn = db.acquire().await.unwrap();
    assert_eq!(verify_chain(&mut conn).await.unwrap(), chain_report(&fixture["report"]));
    drop(conn);

    let mut tx = db.begin().await.unwrap();
    let next =
        append(&mut tx, Entry::new("operator", "case.create").detail("title", "from Rust")).await.unwrap();
    tx.commit().await.unwrap();
    let last = python_rows.last().unwrap();
    assert_eq!(next.prev_hash, text(&last["row_hash"]));
    assert_eq!(next.id, last["id"].as_i64().unwrap() + 1);

    let mut conn = db.acquire().await.unwrap();
    let report = verify_chain(&mut conn).await.unwrap();
    let checked = python_rows.len() as u64 + 1;
    assert_eq!(report, ChainReport { ok: true, checked, broken_at_id: None, reason: None });
    drop(conn);
    test_db.drop().await;
}

/// A stored row without its time and hashes: id, actor, action, case, subject type and id, details text.
type StoredFields = (i64, String, String, Option<String>, Option<String>, Option<String>, String);

#[tokio::test]
async fn the_same_entries_are_stored_as_python_stored_them() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let fixture = audit_fixture();
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    for entry in rows(&fixture, "entries").iter().map(entry) {
        append(&mut tx, entry).await.unwrap();
    }
    tx.commit().await.unwrap();

    // Everything but the time (and so the hashes) is the reference's row: the redacted details as
    // Postgres holds them, and nulls where nothing was given.
    let stored: Vec<StoredFields> = sqlx::query_as(
        "SELECT id, actor, action, case_id, subject_type, subject_id, details::text FROM core.audit_log ORDER BY id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    // The reference's rows for the same entries; its rows after them hold integers JSON can't
    // carry to this side, and `a_chain_python_began_verifies_and_continues_here` covers those.
    let entries = rows(&fixture, "entries").len();
    let expected: Vec<StoredFields> = rows(&fixture, "rows")
        .iter()
        .take(entries)
        .map(|row| {
            (
                row["id"].as_i64().unwrap(),
                text(&row["actor"]).to_owned(),
                text(&row["action"]).to_owned(),
                optional_text(&row["case_id"]),
                optional_text(&row["subject_type"]),
                optional_text(&row["subject_id"]),
                text(&row["details"]).to_owned(),
            )
        })
        .collect();
    assert_eq!(stored, expected);

    let mut conn = db.acquire().await.unwrap();
    let report = verify_chain(&mut conn).await.unwrap();
    assert_eq!(report, ChainReport { ok: true, checked: entries as u64, broken_at_id: None, reason: None });
    drop(conn);
    test_db.drop().await;
}

#[tokio::test]
async fn rows_python_reports_changed_are_reported_changed_here() {
    // A float of 1e16 or more is hashed by `append` as `1e+16`, kept by jsonb as a decimal and read
    // back as the integer 10000000000000000, so the row never verifies. The reference behaves this
    // way, and the port gives the same verdict on every row (listed in the R1 pull request).
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let fixture = audit_fixture();
    let mut python_rows = rows(&fixture, "rows");
    python_rows.extend(rows(&fixture, "quirk_rows"));
    load(&test_db.owner(), &python_rows).await;
    let db = test_db.runtime();

    let expected = chain_report(&fixture["report_with_quirks"]);
    assert_eq!(
        expected,
        ChainReport { ok: false, checked: 10, broken_at_id: Some(11), reason: Some(audit::CONTENT_MISMATCH) }
    );
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(verify_chain(&mut conn).await.unwrap(), expected);

    // Row by row, past the first break: the reference's verdict on each row alone.
    let stored = audit::read(&mut conn, 0, 100).await.unwrap();
    let verdicts: Vec<(i64, bool)> =
        stored.iter().map(|row| (row.id, row.content_hash() == row.row_hash)).collect();
    let python: Vec<(i64, bool)> = python_rows
        .iter()
        .map(|row| (row["id"].as_i64().unwrap(), row["verifies"].as_bool().unwrap()))
        .collect();
    assert_eq!(verdicts, python);
    assert_eq!(python.iter().filter(|(_, verifies)| !verifies).count(), 2);
    drop(conn);
    test_db.drop().await;

    // The same entries appended here behave the same: stored, and changed by the round trip.
    let Some(fresh) = TestDatabase::migrated().await else { return };
    let db = fresh.runtime();
    let mut tx = db.begin().await.unwrap();
    for entry in rows(&fixture, "quirk_entries").iter().map(entry) {
        append(&mut tx, entry).await.unwrap();
    }
    tx.commit().await.unwrap();
    let mut conn = db.acquire().await.unwrap();
    let stored = audit::read(&mut conn, 0, 100).await.unwrap();
    let verdicts: Vec<bool> = stored.iter().map(|row| row.content_hash() == row.row_hash).collect();
    assert_eq!(verdicts, [false, false, true]);
    let details: Vec<String> = sqlx::query_scalar("SELECT details::text FROM core.audit_log ORDER BY id")
        .fetch_all(db.pool())
        .await
        .unwrap();
    let python: Vec<String> =
        rows(&fixture, "quirk_rows").iter().map(|row| text(&row["details"]).to_owned()).collect();
    assert_eq!(details, python);
    drop(conn);
    fresh.drop().await;
}
