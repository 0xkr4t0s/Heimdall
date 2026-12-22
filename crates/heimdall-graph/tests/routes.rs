//! The graph routes, with the Python API tests that cover them brought across (`tests/integration/
//! test_api.py`, `test_ai_extract.py`). The answers' exact bytes are held to the Python API's by
//! `tests/contract.rs`; these tests check behaviour across requests.
#![allow(clippy::unwrap_used)]

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_ftm::Props;
use heimdall_graph::service::{self, Source, WriteOptions};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use serde_json::{Value, json};
use tower::ServiceExt;

struct Api {
    app: Router,
    db: TestDatabase,
}

struct Answer {
    status: u16,
    body: Value,
}

impl Api {
    async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let app =
            Router::new().nest("/api", heimdall_graph::routes::router::<Database>()).with_state(db.runtime());
        Some(Self { app, db })
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> Answer {
        let mut req = Request::builder().method(method).uri(uri);
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
        Answer { status, body }
    }

    async fn get(&self, uri: &str) -> Answer {
        self.send("GET", uri, None).await
    }

    async fn post(&self, uri: &str, body: Value) -> Answer {
        self.send("POST", uri, Some(body)).await
    }

    async fn case(&self, title: &str) -> String {
        let id = heimdall_core::new_id();
        let mut conn = self.db.owner().acquire().await.unwrap();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
            .bind(&id)
            .bind(title)
            .execute(&mut *conn)
            .await
            .unwrap();
        id
    }

    async fn entity(&self, case_id: &str, schema: &str, properties: Value) -> Value {
        let r = self
            .post(
                &format!("/api/cases/{case_id}/entities"),
                json!({"schema": schema, "properties": properties}),
            )
            .await;
        assert_eq!(r.status, 201, "{}", r.body);
        r.body
    }
}

fn ids(items: &Value) -> Vec<&str> {
    items.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect()
}

fn statement<'a>(entity: &'a Value, prop: &str) -> &'a Value {
    entity["statements"].as_array().unwrap().iter().find(|st| st["prop"] == prop).unwrap()
}

#[tokio::test]
async fn graph002_operator_entities_statements_graph() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Graph").await;
    let other = api.case("Other").await;
    let domain = api.entity(&cid, "HdDomain", json!({"name": ["Example.com"], "registrar": ["Gandi"]})).await;
    assert_eq!(domain["schema"], "HdDomain");
    assert_eq!(domain["caption"], "Example.com");
    assert!(domain["statements"].as_array().unwrap().iter().all(|st| st["origin"] == "operator"));
    let ip = api.entity(&cid, "HdIpAddress", json!({"ipAddress": ["192.0.2.1"]})).await;
    let link =
        api.entity(&cid, "HdResolvesTo", json!({"domain": [domain["id"]], "ipAddress": [ip["id"]]})).await;
    let bad = api
        .post(
            &format!("/api/cases/{cid}/entities"),
            json!({"schema": "HdDomain", "properties": {"name": ["not a domain!"]}}),
        )
        .await;
    assert_eq!(bad.status, 422);
    assert!(bad.body["detail"].as_str().unwrap().contains("domain"));

    let d = domain["id"].as_str().unwrap();
    let graph = api.get(&format!("/api/cases/{cid}/graph?root={d}")).await.body;
    let mut nodes = ids(&graph["nodes"]);
    nodes.sort_unstable();
    let mut want = vec![d, ip["id"].as_str().unwrap()];
    want.sort_unstable();
    assert_eq!(nodes, want);
    assert_eq!(
        graph["edges"],
        json!([{"source_id": d, "target_id": ip["id"], "rel_entity_id": link["id"], "schema": "HdResolvesTo", "prop": null, "directed": true}])
    );
    assert_eq!(api.get(&format!("/api/cases/{other}/graph?root={d}")).await.status, 404);

    let registrar = statement(&domain, "registrar")["id"].clone();
    let patched = api
        .send(
            "PATCH",
            &format!("/api/entities/{d}"),
            Some(json!({"add": {"nameservers": ["ns1.example.net"]}, "retract": [registrar]})),
        )
        .await
        .body;
    assert_eq!(patched["properties"], json!({"name": ["Example.com"], "nameservers": ["ns1.example.net"]}));
    let listed = api.get(&format!("/api/cases/{cid}/entities?schema=HdDomain")).await.body;
    assert_eq!(ids(&listed["items"]), vec![d]);
    api.db.drop().await;
}

#[tokio::test]
async fn graph002_a_failed_request_changes_nothing() {
    // One transaction per request (`api/deps.py`): the statement added before the bad retraction
    // is rolled back with it.
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Rollback").await;
    let domain = api.entity(&cid, "HdDomain", json!({"name": ["example.com"]})).await;
    let d = domain["id"].as_str().unwrap();
    let r = api
        .send(
            "PATCH",
            &format!("/api/entities/{d}"),
            Some(json!({"add": {"registrar": ["Gandi"]}, "retract": [999_999]})),
        )
        .await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(r.body["detail"], "statement not found");
    let after = api.get(&format!("/api/entities/{d}")).await.body;
    assert_eq!(after["properties"], json!({"name": ["example.com"]}));
    api.db.drop().await;
}

#[tokio::test]
async fn graph005_graph_view_filters() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Pivots").await;
    let image = api
        .entity(&cid, "Image", json!({"fileName": ["photo.png"], "contentHash": ["A".repeat(64)], "sourceUrl": ["https://example.com/photo.png"]}))
        .await;
    let person = api.entity(&cid, "Person", json!({"name": ["Jo"]})).await;
    let whole = api.get(&format!("/api/cases/{cid}/graph")).await.body;
    let mut nodes = ids(&whole["nodes"]);
    nodes.sort_unstable();
    let mut want = vec![image["id"].as_str().unwrap(), person["id"].as_str().unwrap()];
    want.sort_unstable();
    assert_eq!(nodes, want);
    assert_eq!(whole["truncated"], false);
    assert!(whole["nodes"].as_array().unwrap().iter().all(|n| n["depth"] == 0));
    let none = api.get(&format!("/api/cases/{cid}/graph?source=revimg_yandex")).await.body;
    assert_eq!(none["nodes"], json!([]));
    let filtered =
        api.get(&format!("/api/cases/{cid}/graph?source=operator&since=2000-01-01T00:00:00Z")).await.body;
    assert_eq!(filtered["nodes"].as_array().unwrap().len(), 2);
    let later = api.get(&format!("/api/cases/{cid}/graph?since=2999-01-01")).await.body;
    assert_eq!(later["nodes"], json!([]));
    let facets = api.get(&format!("/api/cases/{cid}/graph/facets")).await.body;
    assert_eq!(facets["schemata"], json!({"Image": 1, "Person": 1}));
    assert_eq!(facets["sources"], json!({"operator": 2}));
    api.db.drop().await;
}

#[tokio::test]
async fn graph005_source_values_are_capped() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Caps").await;
    let r = api.get(&format!("/api/cases/{cid}/graph?source={}", "x".repeat(81))).await;
    assert_eq!(r.status, 422);
    assert_eq!(
        r.body["errors"],
        json!([{"loc": ["query", "source", 0], "msg": "String should have at most 80 characters"}])
    );
    let many: Vec<String> = (0..51).map(|i| format!("source=s{i}")).collect();
    let r = api.get(&format!("/api/cases/{cid}/graph?{}", many.join("&"))).await;
    assert_eq!(
        r.body["errors"],
        json!([{"loc": ["query", "source"], "msg": "List should have at most 50 items after validation, not 51"}])
    );
    api.db.drop().await;
}

#[tokio::test]
async fn graph003_graph004_merge_suggestions_merge_split_undo() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("People").await;
    let jane = api.entity(&cid, "Person", json!({"name": ["Jane Doe"], "birthDate": ["1980-02-03"]})).await;
    let twin = api
        .entity(&cid, "Person", json!({"name": ["Jane Doe"], "birthDate": ["1980-02-03"], "alias": ["JD"]}))
        .await;
    let by_mail = api.entity(&cid, "Person", json!({"name": ["J"], "email": ["jd@example.com"]})).await;
    let same_mail = api.entity(&cid, "Person", json!({"name": ["Jay"], "email": ["JD@example.com"]})).await;
    assert_eq!(same_mail["id"], by_mail["id"]);
    assert_eq!(same_mail["merged_into"], Value::Null);
    let holders: std::collections::BTreeSet<&str> = same_mail["statements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|st| st["entity_id"].as_str().unwrap())
        .collect();
    assert_eq!(holders.len(), 2);

    let suggestions = api.get(&format!("/api/cases/{cid}/merge-suggestions")).await.body["items"].clone();
    assert_eq!(suggestions.as_array().unwrap().len(), 1);
    let s = &suggestions[0];
    assert_eq!(s["reason"], "same name and birth date");
    let mut pair = [s["entity_a"]["id"].as_str().unwrap(), s["entity_b"]["id"].as_str().unwrap()];
    pair.sort_unstable();
    let mut want = [jane["id"].as_str().unwrap(), twin["id"].as_str().unwrap()];
    want.sort_unstable();
    assert_eq!(pair, want);
    let sid = s["id"].as_str().unwrap();
    let accepted = api.send("POST", &format!("/api/cases/{cid}/merge-suggestions/{sid}/accept"), None).await;
    assert_eq!(accepted.status, 204);
    let again = api.send("POST", &format!("/api/cases/{cid}/merge-suggestions/{sid}/reject"), None).await;
    assert_eq!(again.status, 409);
    let merged_twin = api.get(&format!("/api/entities/{}", twin["id"].as_str().unwrap())).await.body;
    assert_eq!(merged_twin["merged_into"], jane["id"]);

    let company = api.entity(&cid, "Company", json!({"name": ["Acme"]})).await;
    let bad = api.post("/api/entities/merge", json!({"keep": jane["id"], "merge": [company["id"]]})).await;
    assert_eq!(bad.status, 422);
    let merged = api.post("/api/entities/merge", json!({"keep": jane["id"], "merge": [by_mail["id"]]})).await;
    assert_eq!(merged.status, 200);
    let detail = merged.body;
    assert_eq!(detail["properties"]["email"], json!(["jd@example.com", "JD@example.com"]));
    assert_eq!(detail["properties"]["alias"], json!(["JD"]));

    let j = jane["id"].as_str().unwrap();
    let history = api.get(&format!("/api/entities/{j}/merges")).await.body["items"].clone();
    let firsts: Vec<(&Value, &Value)> =
        history.as_array().unwrap().iter().take(2).map(|m| (&m["merged"]["id"], &m["actor"])).collect();
    assert_eq!(firsts, vec![(&by_mail["id"], &json!("operator")), (&twin["id"], &json!("operator"))]);
    let mid = history[0]["id"].as_str().unwrap();
    let undone = api.send("POST", &format!("/api/merges/{mid}/undo"), None).await;
    assert_eq!(undone.status, 200);
    assert!(undone.body["undone_at"].is_string());
    assert_eq!(api.send("POST", &format!("/api/merges/{mid}/undo"), None).await.status, 409);
    assert_eq!(api.send("POST", "/api/merges/nope/undo", None).await.status, 404);

    let alias = statement(&detail, "alias")["id"].clone();
    let split = api.post(&format!("/api/entities/{j}/split"), json!({"statement_ids": [alias]})).await;
    assert_eq!(split.status, 201);
    assert_eq!(split.body["schema"], "Person");
    assert_eq!(split.body["caption"], "JD");
    let after = api.get(&format!("/api/entities/{j}")).await.body;
    assert!(after["properties"].get("alias").is_none());
    let bad_split = api.post(&format!("/api/entities/{j}/split"), json!({"statement_ids": [alias]})).await;
    assert_eq!(bad_split.status, 422);
    api.db.drop().await;
}

#[tokio::test]
async fn graph006_cross_case_matches_over_api() {
    let Some(api) = Api::new().await else { return };
    let cids = [api.case("Harbour fire").await, api.case("Grain fraud").await];
    let mut made = Vec::new();
    for cid in &cids {
        made.push(api.entity(cid, "Vessel", json!({"name": ["Grain Runner"], "imoNumber": ["9074729"]})).await["id"].clone());
    }
    let listed = api.get(&format!("/api/cases/{}/cross-case-matches", cids[0])).await.body;
    assert_eq!(
        listed["items"],
        json!([{
            "entity": {"id": made[0], "schema": "Vessel", "caption": "Grain Runner"},
            "matches": [{
                "entity": {"id": made[1], "schema": "Vessel", "caption": "Grain Runner"},
                "case_id": cids[1],
                "case_title": "Grain fraud",
                "reason": "same strong identifier",
            }],
        }])
    );
    let links =
        api.get(&format!("/api/entities/{}/cross-case-matches", made[1].as_str().unwrap())).await.body;
    let pairs: Vec<(&Value, &Value)> =
        links["items"].as_array().unwrap().iter().map(|m| (&m["entity"]["id"], &m["case_id"])).collect();
    assert_eq!(pairs, vec![(&made[0], &json!(cids[0]))]);
    assert_eq!(api.get("/api/cases/nope/cross-case-matches").await.status, 404);
    api.db.drop().await;
}

/// AI statements as the extraction adapter states them, for the proposals routes.
async fn propose(api: &Api, case_id: &str) -> String {
    let job = heimdall_core::new_id();
    let run = heimdall_core::new_id();
    let mut conn = api.db.owner().acquire().await.unwrap();
    sqlx::query("INSERT INTO jobs.job (id, case_id, input) VALUES ($1, $2, '{}')")
        .bind(&job)
        .bind(case_id)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue) \
         VALUES ($1, $2, 'ai_extract', '1', 'x', '{}', 'ai')",
    )
    .bind(&run)
    .bind(&job)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    let meta =
        json!({"provider": "fake", "model": "m1", "prompt": "extract.v1"}).as_object().unwrap().clone();
    let source = Source::for_run("ai_extract", "ai", &run, None, Some(0.7), Some(meta));
    let db = api.db.runtime();
    let mut tx = db.begin().await.unwrap();
    let person: Props = [("name", vec!["Ann Lee"])].into_iter().collect();
    let written =
        service::write_entity(&mut tx, case_id, "Person", &person, &source, WriteOptions::default())
            .await
            .unwrap();
    let account: Props =
        [("username", vec!["ann"]), ("owner", vec![written.entity.id.as_str()])].into_iter().collect();
    service::write_entity(&mut tx, case_id, "UserAccount", &account, &source, WriteOptions::default())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    run
}

#[tokio::test]
async fn ai001_ai002_review_accept_edit_and_reject() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Extract").await;
    propose(&api, &cid).await;
    let listed = api.get(&format!("/api/cases/{cid}/ai/proposals")).await.body["items"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    let by_schema = |schema: &str| {
        listed.as_array().unwrap().iter().find(|p| p["entity_schema"] == schema).unwrap().clone()
    };
    let person = by_schema("Person");
    let account = by_schema("UserAccount");
    assert_eq!(person["model"], "m1");
    assert_eq!(person["prompt"], "extract.v1");
    assert_eq!(person["entity_live"], false);
    assert_eq!(account["targets"], json!({person["entity_id"].as_str().unwrap(): "Ann Lee"}));
    // The proposed entity is not in the graph until accepted (AI-001).
    assert_eq!(api.get(&format!("/api/cases/{cid}/entities")).await.body["items"], json!([]));

    let name = statement(&person, "name")["id"].as_i64().unwrap();
    let accepted = api
        .post(
            &format!("/api/ai/proposals/{}/accept", person["id"].as_str().unwrap()),
            json!({"edits": {name.to_string(): "Ann B. Lee"}}),
        )
        .await;
    assert_eq!(accepted.status, 200, "{}", accepted.body);
    assert_eq!(accepted.body["properties"], json!({"name": ["Ann B. Lee"]}));
    let rejected = api
        .send("POST", &format!("/api/ai/proposals/{}/reject", account["id"].as_str().unwrap()), None)
        .await;
    assert_eq!(rejected.body, json!({"rejected": 2}));
    assert_eq!(api.get(&format!("/api/cases/{cid}/ai/proposals")).await.body["items"], json!([]));
    api.db.drop().await;
}

#[tokio::test]
async fn ai001_bad_accept_requests() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Extract").await;
    propose(&api, &cid).await;
    let listed = api.get(&format!("/api/cases/{cid}/ai/proposals")).await.body["items"].clone();
    let account =
        listed.as_array().unwrap().iter().find(|p| p["entity_schema"] == "UserAccount").unwrap().clone();
    let pid = account["id"].as_str().unwrap();
    let link = statement(&account, "owner")["id"].as_i64().unwrap();
    let r = api
        .post(&format!("/api/ai/proposals/{pid}/accept"), json!({"edits": {link.to_string(): "someone"}}))
        .await;
    assert_eq!(r.status, 422);
    assert!(r.body["detail"].as_str().unwrap().contains("links can't be edited"));
    let r = api.post(&format!("/api/ai/proposals/{pid}/accept"), json!({"statement_ids": [999_999]})).await;
    assert_eq!(r.status, 422);
    assert_eq!(api.post("/api/ai/proposals/nope/accept", json!({})).await.status, 404);
    let r = api.send("POST", &format!("/api/ai/proposals/{pid}/accept"), None).await;
    assert_eq!(r.body["errors"], json!([{"loc": ["body"], "msg": "Field required"}]));
    api.db.drop().await;
}

#[tokio::test]
async fn entities_merge_is_also_an_entity_id_for_get_and_patch() {
    // Starlette tries routes in order: `GET /entities/merge` reaches the entity route.
    let Some(api) = Api::new().await else { return };
    let r = api.get("/api/entities/merge").await;
    assert_eq!((r.status, r.body["detail"].as_str()), (404, Some("entity not found")));
    let r = api.send("PATCH", "/api/entities/merge", Some(json!({}))).await;
    assert_eq!((r.status, r.body["detail"].as_str()), (404, Some("entity not found")));
    let r = api.post("/api/entities/merge/split", json!({"statement_ids": [1]})).await;
    assert_eq!((r.status, r.body["detail"].as_str()), (404, Some("entity not found")));
    api.db.drop().await;
}

#[tokio::test]
async fn inv003_accounts_sharing_an_avatar_are_suggested_never_merged() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case("Avatars").await;
    let mut accounts = Vec::new();
    for service in ["GitHub", "Reddit", "Steam"] {
        let a = api.entity(&cid, "UserAccount", json!({"username": ["alice"], "service": [service]})).await;
        accounts.push(a["id"].as_str().unwrap().to_owned());
    }
    let suggestions = format!("/api/cases/{cid}/merge-suggestions");
    assert_eq!(
        api.get(&suggestions).await.body["items"],
        json!([]),
        "a shared username alone suggests nothing"
    );

    let link = |a: usize, b: usize| json!({"subject": [accounts[a]], "object": [accounts[b]], "phashDistance": ["2"]});
    let first = api.entity(&cid, "HdSameAvatar", link(0, 1)).await;
    let again = api.entity(&cid, "HdSameAvatar", link(1, 0)).await;
    assert_eq!(first["id"], again["id"], "one link whichever account is named first");
    api.entity(&cid, "HdSameAvatar", link(0, 2)).await;
    let open = api.get(&suggestions).await.body["items"].clone();
    let open = open.as_array().unwrap();
    assert_eq!(open.len(), 2);
    assert!(open.iter().all(|s| s["reason"] == "same avatar"));

    // Accepted: one account, and no link from it to itself.
    let of = |id: &str| {
        let names = |s: &Value, key: &str| s[key]["id"] == id;
        open.iter().find(|s| names(s, "entity_a") || names(s, "entity_b")).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let accept = format!("/api/cases/{cid}/merge-suggestions/{}/accept", of(&accounts[1]));
    let accepted = api.send("POST", &accept, None).await;
    assert!(accepted.status < 300, "{}", accepted.body);
    let graph = api.get(&format!("/api/cases/{cid}/graph")).await.body;
    let edges = graph["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_ne!(edges[0]["source_id"], edges[0]["target_id"]);

    // Rejected: stating the link again doesn't ask again.
    let reject = format!("/api/cases/{cid}/merge-suggestions/{}/reject", of(&accounts[2]));
    let rejected = api.send("POST", &reject, None).await;
    assert!(rejected.status < 300, "{}", rejected.body);
    api.entity(&cid, "HdSameAvatar", link(1, 2)).await;
    assert_eq!(api.get(&suggestions).await.body["items"], json!([]));
}

/// INV-005, GRAPH-003: one company known by its LEI from one source and by its register number from
/// another is one entity; different LEIs and other countries stay apart.
#[tokio::test]
async fn inv005_an_lei_record_and_a_register_record_of_one_company_merge() {
    let Some(api) = Api::new().await else { return };
    let case = api.case("c").await;
    let by_number = api
        .entity(
            &case,
            "Company",
            json!({"name": ["Harbour Trading Ltd"], "jurisdiction": ["gb"], "registrationNumber": ["01234567"]}),
        )
        .await;
    let abroad = api
        .entity(
            &case,
            "Company",
            json!({"name": ["Autre"], "jurisdiction": ["fr"], "registrationNumber": ["01234567"]}),
        )
        .await;
    let by_lei = api
        .entity(
            &case,
            "Company",
            json!({"name": ["HARBOUR TRADING LIMITED"], "leiCode": ["529900T8BM49AURSDO55"],
                   "jurisdiction": ["GB"], "registrationNumber": ["01 234 567"]}),
        )
        .await;
    assert_eq!(by_lei["id"], by_number["id"], "{by_lei}");
    assert_ne!(abroad["id"], by_number["id"]);
    // Another LEI under the same number is another company; the number's owner is not touched.
    let other = api
        .entity(
            &case,
            "Company",
            json!({"name": ["Other"], "leiCode": ["213800LH1BZH3DI6G760"], "jurisdiction": ["gb"],
                   "registrationNumber": ["01234567"]}),
        )
        .await;
    assert_ne!(other["id"], by_number["id"]);
    // Read again by its LEI alone, it is still the merged one.
    let again =
        api.entity(&case, "Company", json!({"name": ["Harbour"], "leiCode": ["529900T8BM49AURSDO55"]})).await;
    assert_eq!(again["id"], by_number["id"]);
    // Two German courts give out the same number: it doesn't make the two companies one.
    let hrb = json!({"name": ["Hafen GmbH"], "jurisdiction": ["de"], "registrationNumber": ["HRB 1234"]});
    let hamburg = api.entity(&case, "Company", hrb).await;
    let munich = api
        .entity(
            &case,
            "Company",
            json!({"name": ["Berg GmbH"], "leiCode": ["5493001KJTIIGC8Y1R12"], "jurisdiction": ["de"],
                   "registrationNumber": ["HRB 1234"]}),
        )
        .await;
    assert_ne!(munich["id"], hamburg["id"]);
}

/// The same record of a source read twice is one entity, though nothing identifies it in the world.
#[tokio::test]
async fn inv005_an_entity_without_a_strong_identifier_is_found_again_by_its_record() {
    let Some(api) = Api::new().await else { return };
    let case = api.case("c").await;
    let source = Source::operator();
    let mut conn = api.db.runtime().begin().await.unwrap();
    let mut props = Props::new();
    props.set("name", ["Jane Example"]);
    let mut ids = Vec::new();
    for record in ["officer:1", "officer:1", "officer:2"] {
        let options = WriteOptions {
            unkeyed_id: Some(heimdall_ftm::record_id(&case, "Person", "inv_company", record)),
            ..WriteOptions::default()
        };
        let written =
            service::write_entity(&mut conn, &case, "Person", &props, &source, options).await.unwrap();
        ids.push(written.entity.id);
    }
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    assert!(ids[0].starts_with("hd-r-"));
}
