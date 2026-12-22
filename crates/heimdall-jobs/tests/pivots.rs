//! The `Text` pivot kind (GRAPH-007, card W1.6), which the Python reference doesn't have: offered for
//! a text evidence item and for no other.
#![allow(clippy::unwrap_used)]

use heimdall_ftm::PropertyType;
use heimdall_graph::models::{Entity, Statement};
use heimdall_jobs::pivots::{PivotValue, pivot_values};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use time::OffsetDateTime;

const CASE: &str = "01JF0000000000000000000CA1";

fn entity() -> Entity {
    let now = OffsetDateTime::UNIX_EPOCH;
    Entity {
        id: "e1".to_owned(),
        case_id: CASE.to_owned(),
        schema: "HyperText".to_owned(),
        base_schema: "HyperText".to_owned(),
        caption: String::new(),
        fingerprint: None,
        merged_into: None,
        created_at: now,
        updated_at: now,
    }
}

fn content_hash(sha256: &str) -> Statement {
    let now = OffsetDateTime::UNIX_EPOCH;
    Statement {
        id: 1,
        key: "k".to_owned(),
        entity_id: "e1".to_owned(),
        case_id: CASE.to_owned(),
        prop: "contentHash".to_owned(),
        prop_type: PropertyType::Checksum.to_string(),
        value: sha256.to_owned(),
        value_norm: None,
        lang: None,
        origin: "adapter".to_owned(),
        adapter: None,
        run_id: None,
        evidence_sha256: None,
        confidence: 1.0,
        observed_at: now,
        first_seen: now,
        last_seen: now,
        ai_status: None,
        ai_meta: None,
        retracted_at: None,
    }
}

#[tokio::test]
async fn graph007_an_email_value_is_offered_as_an_address() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();
    let email = |value: &str, ai_status: Option<&str>| Statement {
        prop: "email".to_owned(),
        prop_type: PropertyType::Email.to_string(),
        ai_status: ai_status.map(str::to_owned),
        ..content_hash(value)
    };
    let statements = [
        email("alice@example.com", None),
        email("alice@example.com", None),
        email("guess@example.com", Some("proposed")),
        email("bob@example.com", Some("accepted")),
    ];
    let values = pivot_values(&mut conn, &entity(), Some(&statements)).await.unwrap();
    let expected = ["alice@example.com", "bob@example.com"]
        .map(|v| PivotValue { kind: "EmailAddress".to_owned(), value: v.to_owned() });
    assert_eq!(values, expected);
}

#[tokio::test]
async fn graph007_text_evidence_is_offered_as_text() {
    let Some(db) = TestDatabase::migrated().await else { return };
    sqlx::raw_sql(
        r#"INSERT INTO core."case" (id, title, description, status, noisy_actions, llm_policy, created_at, updated_at)
           VALUES ('01JF0000000000000000000CA1', 'c', '', 'open', false, 'hosted', now(), now())"#,
    )
    .execute(db.owner().pool())
    .await
    .unwrap();
    let pool = db.runtime();
    for (digit, mime, kinds) in [
        ("a", "text/html", &["Text", "Evidence"][..]),
        ("b", "image/png", &["Image", "Evidence"]),
        ("c", "application/pdf", &["Evidence"]),
    ] {
        let sha = digit.repeat(64);
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin)
             VALUES ($1, $2, 1, $3, now(), 'upload')",
        )
        .bind(&sha)
        .bind(CASE)
        .bind(mime)
        .execute(db.owner().pool())
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let values = pivot_values(&mut conn, &entity(), Some(&[content_hash(&sha)])).await.unwrap();
        let expected: Vec<PivotValue> =
            kinds.iter().map(|k| PivotValue { kind: (*k).to_owned(), value: sha.clone() }).collect();
        assert_eq!(values, expected, "{mime}");
    }
}
