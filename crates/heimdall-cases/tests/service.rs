//! The Python tests of cases, notes and search, redone (docs/08 §8 rule 1): `test_search.py` and the
//! case and note parts of `test_api.py`. Rows other crates write (evidence, entities, job results)
//! are inserted as those crates leave them.
#![allow(clippy::unwrap_used)]

mod common;

use axum::Router;
use heimdall_cases::search::{self, Detail};
use heimdall_cases::service::{self, CaseChanges};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use serde_json::{Value, json};

const OCR: &str = "ПОРТ ОДЕСА\nGrain Terminal 3\nميناء";
const VTT_TEXT: &str = "The tugs were running late at the grain terminal. Smoke over berth seven.";

async fn exec(db: &Database, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(db.pool()).await.unwrap();
}

async fn make_case(db: &Database, title: &str) -> String {
    let mut tx = db.begin().await.unwrap();
    let case = service::create_case(&mut tx, title, "", &[], "hosted").await.unwrap();
    tx.commit().await.unwrap();
    case.id
}

async fn note(db: &Database, case_id: &str, body: &str) -> String {
    let mut tx = db.begin().await.unwrap();
    let note = service::create_note(&mut tx, case_id, body, None).await.unwrap();
    tx.commit().await.unwrap();
    note.id
}

/// An evidence item with search text, as `heimdall-evidence` captures derived text.
async fn evidence(db: &Database, case_id: &str, sha: &str, name: &str, op: &str, text: &str) {
    sqlx::query(
        "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin, adapter, \
         transform, text_content) VALUES ($1, $2, 1, 'text/plain', $3, now(), 'derived', $4, $5, $6)",
    )
    .bind(sha)
    .bind(case_id)
    .bind(name)
    .bind(format!("media_{op}"))
    .bind(json!({"op": op}))
    .bind(text)
    .execute(db.pool())
    .await
    .unwrap();
}

async fn result(db: &Database, case_id: &str, adapter: &str, kind: &str, payload: Value) -> String {
    let (job, run, id) = (heimdall_core::new_id(), heimdall_core::new_id(), heimdall_core::new_id());
    sqlx::query("INSERT INTO jobs.job (id, case_id, input, status) VALUES ($1, $2, '{}', 'succeeded')")
        .bind(&job)
        .bind(case_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue, status) \
         VALUES ($1, $2, $3, '1.0.0', $4, '{}', 'default', 'succeeded')",
    )
    .bind(&run)
    .bind(&job)
    .bind(adapter)
    .bind("0".repeat(64))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
        .bind(&id)
        .bind(&run)
        .bind(kind)
        .bind(payload)
        .execute(db.pool())
        .await
        .unwrap();
    id
}

async fn find(
    db: &Database,
    q: &str,
    case_id: Option<&str>,
    kinds: Option<&[&str]>,
) -> Vec<(String, String)> {
    let kinds: Option<Vec<String>> = kinds.map(|k| k.iter().map(|s| (*s).to_owned()).collect());
    let mut conn = db.acquire().await.unwrap();
    let page = search::search(&mut conn, q, case_id, kinds.as_deref(), 20, 0).await.unwrap();
    page.items.into_iter().map(|h| (h.kind, h.title)).collect()
}

fn pair(kind: &str, title: &str) -> (String, String) {
    (kind.to_owned(), title.to_owned())
}

#[tokio::test]
async fn core007_finds_notes_ocr_transcripts_and_results() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let case_id = make_case(&db, "Harbour fire").await;
    let other = make_case(&db, "Unrelated").await;
    note(&db, &case_id, "# Berth 7\n\nCrane signage near the grain terminal.").await;
    note(&db, &other, "A terminal in another case.").await;
    let (ocr, vtt) = ("b".repeat(64), "c".repeat(64));
    evidence(&db, &case_id, &ocr, "frame.ocr.txt", "ocr", OCR).await;
    evidence(&db, &case_id, &vtt, "clip.vtt", "transcribe", VTT_TEXT).await;
    let payload =
        json!({"title": "Fire at the grain terminal", "page_url": "https://news.example/fire", "rank": 1});
    result(&db, &case_id, "revimg_yandex", "RevImgHit", payload).await;
    // OCR results carry the same text as the OCR evidence: found once, as evidence.
    result(&db, &case_id, "media_ocr", "OcrText", json!({"text": "Grain Terminal 3", "lines": []})).await;

    let mut conn = db.acquire().await.unwrap();
    let page = search::search(&mut conn, "grain terminal", Some(&case_id), None, 20, 0).await.unwrap();
    drop(conn);
    let kinds: std::collections::BTreeSet<&str> = page.items.iter().map(|h| h.kind.as_str()).collect();
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), ["evidence", "note", "result"]);
    assert!(page.items.iter().any(|h| h.id == ocr) && page.items.iter().any(|h| h.id == vtt));
    assert!(page.items.len() == 4 && page.items.iter().all(|h| h.case_title == "Harbour fire"));
    let n = page.items.iter().find(|h| h.kind == "note").unwrap();
    assert_eq!(n.title, "Berth 7");
    let matched: Vec<String> =
        n.snippet.iter().filter(|s| s.matched).map(|s| s.text.to_lowercase()).collect();
    assert_eq!(matched, ["grain", "terminal"]);
    let transcript = page.items.iter().find(|h| h.id == vtt).unwrap();
    assert!(matches!(&transcript.detail, Detail::Evidence { op: Some(op), .. } if op == "transcribe"));
    assert_eq!(transcript.title, "clip.vtt");
    let r = page.items.iter().find(|h| h.kind == "result").unwrap();
    assert_eq!(r.title, "RevImgHit");
    assert!(
        matches!(&r.detail, Detail::Result { adapter: Some(a), job_id: Some(_), run_id: Some(_), .. } if a == "revimg_yandex")
    );

    // Across cases unless filtered; by kind when asked.
    assert!(find(&db, "terminal", None, None).await.contains(&pair("note", "A terminal in another case.")));
    assert_eq!(find(&db, "terminal", Some(&case_id), Some(&["note"])).await, [pair("note", "Berth 7")]);
    for kind in ["evidence", "result"] {
        let hits = find(&db, "terminal", Some(&case_id), Some(&[kind])).await;
        assert!(!hits.is_empty() && hits.iter().all(|(k, _)| k == kind), "{kind}");
    }
    t.drop().await;
}

#[tokio::test]
async fn core007_words_as_written_and_stemmed() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let case_id = make_case(&db, "Case").await;
    evidence(&db, &case_id, &"b".repeat(64), "frame.ocr.txt", "ocr", OCR).await;
    evidence(&db, &case_id, &"c".repeat(64), "clip.vtt", "transcribe", VTT_TEXT).await;
    // MV-016: Cyrillic and Arabic OCR text is found in any letter case.
    assert_eq!(find(&db, "одеса", None, None).await, [pair("evidence", "frame.ocr.txt")]);
    assert_eq!(find(&db, "ميناء", None, None).await, [pair("evidence", "frame.ocr.txt")]);
    // AI-005: English is stemmed, so "run" finds "running" in the transcript.
    assert_eq!(find(&db, "run", None, None).await, [pair("evidence", "clip.vtt")]);
    assert_eq!(find(&db, "\"berth seven\"", None, None).await, [pair("evidence", "clip.vtt")]);
    assert_eq!(find(&db, "terminal -smoke", None, None).await, [pair("evidence", "frame.ocr.txt")]);
    assert!(find(&db, "!!!", None, None).await.is_empty());
    t.drop().await;
}

#[tokio::test]
async fn core007_tombstoned_evidence_is_not_found() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let case_id = make_case(&db, "Case").await;
    evidence(&db, &case_id, &"b".repeat(64), "frame.ocr.txt", "ocr", OCR).await;
    assert_eq!(find(&db, "terminal", None, None).await.len(), 1);
    exec(&t.owner(), "UPDATE evidence.item SET deleted_at = now(), tombstone_reason = 'wrong frame'").await;
    assert!(find(&db, "terminal", None, None).await.is_empty());
    t.drop().await;
}

#[tokio::test]
async fn core007_pages() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let case_id = make_case(&db, "Case").await;
    for i in 0..5 {
        note(&db, &case_id, &format!("Vessel sighting {i}")).await;
    }
    let mut seen = Vec::new();
    let mut offset = Some(0);
    while let Some(at) = offset {
        let mut conn = db.acquire().await.unwrap();
        let page = search::search(&mut conn, "vessel", None, None, 2, at).await.unwrap();
        seen.extend(page.items.into_iter().map(|h| h.id));
        offset = page.next_offset;
    }
    let unique: std::collections::BTreeSet<&String> = seen.iter().collect();
    assert!(seen.len() == 5 && unique.len() == 5);
    t.drop().await;
}

#[tokio::test]
async fn core007_finds_entities_by_their_live_statements() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let (db, owner) = (t.runtime(), t.owner());
    let case_id = make_case(&db, "Harbour fire").await;
    let statement = |id: i64, entity: &str, prop: &str, value: &str, extra: &str| {
        format!(
            "INSERT INTO graph.statement (id, key, entity_id, case_id, prop, prop_type, value, origin, observed_at, \
             first_seen, last_seen, ai_status) VALUES ({id}, '{id:040}', '{entity}', '{case_id}', '{prop}', 'string', \
             '{value}', 'operator', now(), now(), now(), {extra})"
        )
    };
    exec(
        &owner,
        &format!(
            "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption) VALUES \
         ('hd-u-tug', '{case_id}', 'Vessel', 'Vessel', 'Grain Runner'), \
         ('hd-u-ai', '{case_id}', 'Person', 'Person', 'Grain Proposal'), \
         ('hd-u-page', '{case_id}', 'HdWebResult', 'HdWebResult', 'Fire at the terminal')"
        ),
    )
    .await;
    for sql in [
        statement(1, "hd-u-tug", "name", "Grain Runner", "NULL"),
        statement(2, "hd-u-tug", "notes", "Seen at the grain terminal", "NULL"),
        // An AI proposal waiting for the operator is not searchable (AI-001).
        statement(3, "hd-u-ai", "name", "Grain Proposal", "'proposed'"),
        statement(4, "hd-u-page", "canonicalUrl", "https://news.example/fire", "NULL"),
        statement(5, "hd-u-page", "title", "Fire at the terminal", "NULL"),
    ] {
        exec(&owner, &sql).await;
    }
    assert_eq!(find(&db, "grain", Some(&case_id), None).await, [pair("entity", "Grain Runner")]);
    let mut conn = db.acquire().await.unwrap();
    let kinds = ["entity".to_owned()];
    let found =
        search::search(&mut conn, "grain terminal", Some(&case_id), Some(&kinds), 20, 0).await.unwrap().items;
    drop(conn);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "hd-u-tug");
    assert_eq!(found[0].detail, Detail::Entity { entity_schema: Some("Vessel".into()) });
    // The snippet is the entity's values that match: here its notes, not its name.
    let text: String = found[0].snippet.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(text, "Seen at the grain terminal");
    let both = find(&db, "terminal", Some(&case_id), Some(&["entity"])).await;
    assert_eq!(both.len(), 2);
    assert!(
        both.contains(&pair("entity", "Grain Runner"))
            && both.contains(&pair("entity", "Fire at the terminal"))
    );

    // Retracted values and merged entities are not found.
    exec(&owner, "UPDATE graph.statement SET retracted_at = now() WHERE id = 5").await;
    assert!(!find(&db, "fire", Some(&case_id), None).await.iter().any(|(k, _)| k == "entity"));
    exec(&owner, "UPDATE graph.entity SET merged_into = 'hd-u-page' WHERE id = 'hd-u-tug'").await;
    assert!(find(&db, "grain", Some(&case_id), None).await.is_empty());
    t.drop().await;
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let answer = common::send(app, method, uri, &headers, body.map(|b| b.to_string().into_bytes())).await;
    let value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    (answer.status, value)
}

#[tokio::test]
async fn core001_case_lifecycle_and_notes() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let app = common::app(&t.runtime());
    let (status, case) = call(
        &app,
        "POST",
        "/api/cases",
        Some(json!({"title": "Harbour fire", "tags": ["Media", "media", " "]})),
    )
    .await;
    assert_eq!(status, 201);
    assert!(case["status"] == "open" && case["tags"] == json!(["media"]));
    let cid = case["id"].as_str().unwrap();
    let (_, renamed) =
        call(&app, "PATCH", &format!("/api/cases/{cid}"), Some(json!({"title": "Grain terminal fire"})))
            .await;
    assert_eq!(renamed["title"], "Grain terminal fire");
    let (_, n) =
        call(&app, "POST", &format!("/api/cases/{cid}/notes"), Some(json!({"body_md": "# Berth 7"}))).await;
    let nid = n["id"].as_str().unwrap();
    let (status, _) =
        call(&app, "PATCH", &format!("/api/notes/{nid}"), Some(json!({"body_md": "# Berth 7 signage"})))
            .await;
    assert_eq!(status, 200);
    let (_, notes) = call(&app, "GET", &format!("/api/cases/{cid}/notes"), None).await;
    assert_eq!(notes["items"][0]["body_md"], "# Berth 7 signage");
    let (_, archived) =
        call(&app, "PATCH", &format!("/api/cases/{cid}"), Some(json!({"status": "archived"}))).await;
    assert_eq!(archived["status"], "archived");
    let (_, listed) = call(&app, "GET", "/api/cases?status=archived", None).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(call(&app, "DELETE", &format!("/api/cases/{cid}"), None).await.0, 204);
    assert_eq!(call(&app, "GET", &format!("/api/cases/{cid}"), None).await.0, 404);
    t.drop().await;
}

#[tokio::test]
async fn validation_errors_are_problem_details() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let app = common::app(&t.runtime());
    let (status, body) = call(&app, "POST", "/api/cases", Some(json!({"title": ""}))).await;
    assert_eq!(status, 422);
    assert_eq!(body["title"], "Invalid input");
    assert_eq!(body["errors"][0]["loc"][1], "title");
    t.drop().await;
}

#[tokio::test]
async fn ai006_case_llm_policy_and_06_noisy_toggle_are_audited() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let app = common::app(&t.runtime());
    let (_, case) = call(&app, "POST", "/api/cases", Some(json!({"title": "Default policy"}))).await;
    assert!(case["llm_policy"] == "hosted" && case["noisy_actions"] == false);
    let (_, sensitive) =
        call(&app, "POST", "/api/cases", Some(json!({"title": "S", "llm_policy": "local_only"}))).await;
    assert_eq!(sensitive["llm_policy"], "local_only");
    let uri = format!("/api/cases/{}", case["id"].as_str().unwrap());
    let (status, patched) =
        call(&app, "PATCH", &uri, Some(json!({"llm_policy": "disabled", "noisy_actions": true}))).await;
    assert!(status == 200 && patched["llm_policy"] == "disabled" && patched["noisy_actions"] == true);
    assert_eq!(call(&app, "PATCH", &uri, Some(json!({"llm_policy": "default"}))).await.0, 422);
    let details: Vec<(String,)> = sqlx::query_as(
        "SELECT details::text FROM core.audit_log WHERE case_id = $1 AND action = 'case.update'",
    )
    .bind(case["id"].as_str().unwrap())
    .fetch_all(t.owner().pool())
    .await
    .unwrap();
    let details: Vec<Value> = details.iter().map(|(d,)| serde_json::from_str(d).unwrap()).collect();
    assert_eq!(details, [json!({"llm_policy": "disabled", "noisy_actions": true})]);
    t.drop().await;
}

#[tokio::test]
async fn core001_delete_is_refused_while_the_case_has_evidence_and_leaves_no_audit_row() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let case_id = make_case(&db, "Held").await;
    evidence(&db, &case_id, &"b".repeat(64), "frame.ocr.txt", "ocr", OCR).await;
    let app = common::app(&db);
    let (status, body) = call(&app, "DELETE", &format!("/api/cases/{case_id}"), None).await;
    assert_eq!(
        (status, body["detail"].as_str().unwrap()),
        (409, "this case has jobs or evidence; archive it instead")
    );
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM core.audit_log WHERE action = 'case.delete'")
        .fetch_one(t.owner().pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    // In the service, the refusal leaves the transaction usable.
    let mut tx = db.begin().await.unwrap();
    assert!(service::delete_case(&mut tx, &case_id).await.is_err());
    let updated = service::update_case(
        &mut tx,
        &case_id,
        &CaseChanges { status: Some("archived".into()), ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(updated.status, "archived");
    tx.rollback().await.unwrap();
    t.drop().await;
}

#[tokio::test]
async fn core007_search_endpoint() {
    let Some(t) = TestDatabase::migrated().await else { return };
    let db = t.runtime();
    let app = common::app(&db);
    let (_, case) = call(&app, "POST", "/api/cases", Some(json!({"title": "Harbour fire"}))).await;
    let cid = case["id"].as_str().unwrap();
    call(
        &app,
        "POST",
        &format!("/api/cases/{cid}/notes"),
        Some(json!({"body_md": "Tug *Volna* left berth 7 at dawn."})),
    )
    .await;
    for i in 0..2 {
        let sha = format!("{i}").repeat(64);
        evidence(
            &db,
            cid,
            &sha,
            &format!("log{i}.txt"),
            "upload",
            &format!("Harbour log {i}: tug Volna sighted"),
        )
        .await;
    }
    let (_, first) = call(&app, "GET", "/api/search?q=volna&limit=2", None).await;
    let cursor = first["next_cursor"].as_str().unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let (_, rest) = call(&app, "GET", &format!("/api/search?q=volna&limit=2&cursor={cursor}"), None).await;
    assert!(rest["next_cursor"].is_null());
    let mut kinds: Vec<&str> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(rest["items"].as_array().unwrap())
        .map(|h| h["kind"].as_str().unwrap())
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["evidence", "evidence", "note"]);
    let (_, notes) = call(&app, "GET", &format!("/api/search?q=volna&kind=note&case_id={cid}"), None).await;
    assert_eq!(notes["items"].as_array().unwrap().len(), 1);
    // A cursor belongs to its query; an empty query is invalid input.
    assert_eq!(call(&app, "GET", &format!("/api/search?q=tug&cursor={cursor}"), None).await.0, 400);
    assert_eq!(call(&app, "GET", "/api/search?q=", None).await.0, 422);
    t.drop().await;
}
