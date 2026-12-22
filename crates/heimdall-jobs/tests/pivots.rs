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

/// INV-005: a company offers its LEI and its register number, each read from one member of a merged
/// cluster, so a number never goes with another member's country.
#[tokio::test]
async fn inv005_company_identifiers_give_company_id_values() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let mut conn = db.runtime().acquire().await.unwrap();
    let state = |entity: &str, prop: &str, prop_type: &str, value: &str| Statement {
        entity_id: entity.to_owned(),
        prop: prop.to_owned(),
        prop_type: prop_type.to_owned(),
        value: value.to_owned(),
        ..content_hash("")
    };
    let mut proposal = state("e3", "leiCode", "identifier", "213800LH1BZH3DI6G760");
    proposal.ai_status = Some("proposed".to_owned());
    let statements = [
        state("e1", "leiCode", "identifier", "529900T8BM49AURSDO55"),
        state("e2", "jurisdiction", "country", "gb"),
        state("e2", "registrationNumber", "identifier", "00445790"),
        state("e1", "registrationNumber", "identifier", "77"),
        proposal,
    ];
    let values = pivot_values(&mut conn, &entity(), Some(&statements)).await.unwrap();
    let ids: Vec<&str> = values.iter().filter(|v| v.kind == "CompanyId").map(|v| v.value.as_str()).collect();
    assert_eq!(ids, ["lei:529900T8BM49AURSDO55", "gb:00445790"]);
}
