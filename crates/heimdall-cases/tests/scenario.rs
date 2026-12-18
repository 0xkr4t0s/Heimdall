//! The routes against the Python routes' own answers (docs/08 §8 rule 2). `scenario.json` holds
//! about 120 requests the reference answered over a database of made-up seed rows (written by
//! `scripts/rust_parity/cases_fixtures.py`): case and note lifecycles, every validation failure the
//! models give, deletes refused by evidence and jobs, and searches over entities, notes, evidence and
//! job results (kinds, case filter, languages, stemming, phrases, exclusions, paging, cursors). Here
//! the same seed is inserted, the same requests are played on [`heimdall_cases::router`], and every
//! answer must be the recorded one; then the audit rows they left must be the rows Python left.
#![allow(clippy::unwrap_used)]

mod common;

use heimdall_contract::json::Json;
use heimdall_contract::recording::{Response, ResponseBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use serde_json::Value;

/// actor, action, case_id, subject_type, subject_id, details
type AuditRow = (String, String, Option<String>, Option<String>, Option<String>, String);

const SCENARIO: &str = include_str!("fixtures/scenario.json");

#[tokio::test]
async fn core001_core007_routes_answer_as_the_python_routes_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let doc: Value = serde_json::from_str(SCENARIO).unwrap();
    {
        let mut conn = test_db.owner().acquire().await.unwrap();
        for stmt in doc["seed"].as_array().unwrap() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.as_str().unwrap().to_owned()))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
    }
    let recording = Recording::parse(SCENARIO).unwrap();
    let app = common::app(&test_db.runtime());
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    for exchange in &recording.exchanges {
        if let Some(diff) = common::play(&app, exchange, &mut vars).await {
            failures.push(diff);
        }
    }

    // The audit rows, compared with the same variables.
    let rows: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor, action, case_id, subject_type, subject_id, details::text FROM core.audit_log ORDER BY id",
    )
    .fetch_all(test_db.owner().pool())
    .await
    .unwrap();
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|(actor, action, case_id, subject_type, subject_id, details)| {
            serde_json::json!({
                "actor": actor, "action": action, "case_id": case_id, "subject_type": subject_type,
                "subject_id": subject_id, "details": serde_json::from_str::<Value>(&details).unwrap(),
            })
        })
        .collect();
    let expected = Response {
        status: 200,
        headers: Vec::new(),
        body: ResponseBody::Json(Json::parse(&doc["audit"].to_string()).unwrap()),
    };
    let answer =
        Answer { status: 200, headers: Vec::new(), body: Value::Array(rows).to_string().into_bytes() };
    for d in compare(&expected, &answer, &mut vars) {
        failures.push(format!("audit: {d}"));
    }
    test_db.drop().await;
    assert!(recording.exchanges.len() > 100);
    assert!(failures.is_empty(), "{} differences:\n{}", failures.len(), failures.join("\n"));
}
