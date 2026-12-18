//! The case and note routes against the API recording (`heimdall-contract`, card R7): the exchanges
//! that call them are replayed, in order, on [`heimdall_cases::router`], and every answer must be the
//! recorded one, ids and times held to the values and forms they first had.
//!
//! The recording is one sitting with the whole API. Two other things it does matter here, and are
//! played by inserting rows: the first evidence upload into the case (which makes the case refuse its
//! delete) and the operator's first entity (which notes are then written on). The search exchanges
//! need the whole API's data and are left out; `scenario.rs` holds this crate's own search recording.
#![allow(clippy::unwrap_used)]

mod common;

use heimdall_contract::Recording;
use heimdall_contract::json::Json;
use heimdall_contract::recording::ResponseBody;
use heimdall_contract::vars::Vars;
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;

fn ours(name: &str) -> bool {
    (name.starts_with("cases/") && name != "cases/list-signed-out")
        || name.starts_with("notes/")
        || name.starts_with("ai/case-policy")
        || matches!(name, "resolution/case" | "resolution/other-case")
}

/// The id an emulated answer gives: the recorded `id` with its variable filled from `value`.
fn bind(response: &ResponseBody, value: &str, vars: &mut Vars) {
    let ResponseBody::Json(json) = response else { panic!("a JSON answer") };
    let Some(Json::String(template)) = json.get("id") else { panic!("an id") };
    let fake = heimdall_contract::recording::Response {
        status: 201,
        headers: Vec::new(),
        body: ResponseBody::Json(Json::Object(vec![("id".into(), Json::String(template.clone()))])),
    };
    let answer = heimdall_contract::Answer {
        status: 201,
        headers: Vec::new(),
        body: format!(r#"{{"id":"{value}"}}"#).into_bytes(),
    };
    let differences = heimdall_contract::compare(&fake, &answer, vars);
    assert!(differences.is_empty(), "{differences:?}");
}

#[tokio::test]
async fn core001_case_and_note_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let owner = test_db.owner();
    let app = common::served(&test_db.runtime());
    let recording = Recording::bundled().unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let (mut played, mut evidence, mut entity) = (0, false, false);
    for exchange in &recording.exchanges {
        let name = exchange.name.as_str();
        if name.starts_with("evidence/upload") && exchange.response.status == 201 && !evidence {
            evidence = true;
            let case_id = common::fill(&exchange.request.path, &vars).split('/').nth(3).unwrap().to_owned();
            sqlx::query(
                "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin) \
                 VALUES ($1, $2, 1, 'image/png', now(), 'upload')",
            )
            .bind("0".repeat(64))
            .bind(case_id)
            .execute(owner.pool())
            .await
            .unwrap();
            continue;
        }
        if name == "graph/create-domain" && !entity {
            entity = true;
            let case_id = common::fill(&exchange.request.path, &vars).split('/').nth(3).unwrap().to_owned();
            let id = "hd-x-emulated-domain";
            sqlx::query("INSERT INTO graph.entity (id, case_id, schema, base_schema, caption) VALUES ($1, $2, 'HdDomain', 'HdDomain', 'Example.com')")
                .bind(id)
                .bind(case_id)
                .execute(owner.pool())
                .await
                .unwrap();
            bind(&exchange.response.body, id, &mut vars);
            continue;
        }
        if !ours(name) || name.starts_with("framework/") {
            continue;
        }
        played += 1;
        if let Some(diff) = common::play(&app, exchange, &mut vars).await {
            failures.push(diff);
        }
    }
    test_db.drop().await;
    assert!(evidence && entity);
    assert!(played >= 35, "only {played} exchanges played");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}
