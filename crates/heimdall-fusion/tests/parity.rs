//! Fusion against what the Python reference did (docs/08 §8 rule 2). Fixtures come from
//! `scripts/rust_parity/fusion_fixtures.py`:
//!
//! - `hits.json`: stored payloads read as `RevImgHit.model_validate` reads them, or refused.
//! - `fuse.json`: `fuse` on those hits (the golden set, the unit-test cases, seeded random ones),
//!   and `domain_of`.
//! - `scenarios.json`: the three routes on a database, each answer and the graph and audit rows
//!   after each write.
//!
//! `FUSION_PARITY_DIR` points at a set generated elsewhere (`--random N --scenarios M --seed S
//! --out DIR`); `FUSION_PARITY_ONLY=<name>` runs one scenario.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use base64::Engine as _;
use heimdall_core::config::FusionSettings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_fusion::url::domain_of;
use heimdall_fusion::{FusionState, RevImgHit, Thumb, fuse, router};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

fn fixture(name: &str) -> Value {
    let dir = std::env::var("FUSION_PARITY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

#[test]
fn stored_hits_read_as_pydantic_reads_them() {
    let cases = fixture("hits.json");
    let mut failures = Vec::new();
    for (i, case) in cases["cases"].as_array().unwrap().iter().enumerate() {
        let got = RevImgHit::validate(&case["payload"]).ok().map(|h| serde_json::to_value(h).unwrap());
        let want = case["hit"].clone();
        if got.clone().unwrap_or(Value::Null) != want {
            failures.push(format!(
                "case {i}: {}\n  rust:   {}\n  python: {want}\n  why: {:?}",
                case["payload"],
                got.unwrap_or(Value::Null),
                RevImgHit::validate(&case["payload"]).err()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases["cases"].as_array().unwrap().len(),
        failures.join("\n")
    );
}

fn weights(value: &Value) -> FusionSettings {
    if value.is_null() { FusionSettings::default() } else { serde_json::from_value(value.clone()).unwrap() }
}

fn thumbs(value: &Value) -> HashMap<String, Thumb> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(url, t)| {
            let text = |k: &str| t.get(k).and_then(Value::as_str).map(str::to_owned);
            (
                url.clone(),
                Thumb { sha256: text("sha256").unwrap(), phash: text("phash"), run_id: text("run_id") },
            )
        })
        .collect()
}

#[test]
fn fusion_matches_python_on_the_golden_set_and_every_case() {
    let fixture = fixture("fuse.json");
    let mut failures = Vec::new();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.iter().any(|c| c["name"] == "golden"), "the golden set is the gate");
    for case in cases {
        let hits: Vec<RevImgHit> =
            case["hits"].as_array().unwrap().iter().filter_map(|p| RevImgHit::validate(p).ok()).collect();
        let got = match fuse(&hits, &thumbs(&case["thumbs"]), &weights(&case["weights"])) {
            Ok(groups) => serde_json::to_value(groups).unwrap(),
            Err(_) => json!({"error": true}),
        };
        let mut want = case["groups"].clone();
        if want.get("error").is_some() {
            want = json!({"error": true});
        }
        if got != want {
            failures.push(format!("{}:\n  rust:   {got}\n  python: {want}", case["name"]));
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}

#[test]
fn golden_top_group() {
    let fixture = fixture("fuse.json");
    let golden = fixture["cases"].as_array().unwrap().iter().find(|c| c["name"] == "golden").unwrap();
    let hits: Vec<RevImgHit> =
        golden["hits"].as_array().unwrap().iter().map(|p| RevImgHit::validate(p).unwrap()).collect();
    let groups = fuse(&hits, &thumbs(&golden["thumbs"]), &FusionSettings::default()).unwrap();
    let top = &groups[0];
    assert_eq!(top.page_title.as_deref(), Some("Story"));
    assert_eq!(top.domain.as_deref(), Some("example.com"));
    assert_eq!((top.score.engines, top.score.frames, top.score.exact, top.score.total), (3, 3, true, 11.0));
    assert_eq!(top.hints, vec![("yandex".to_owned(), vec!["A story about it".to_owned()])]);
    assert_eq!(groups[1].urls, ["https://mirror.example.net/copy", "https://blog.example.org/post"]);
    assert_eq!(groups.iter().map(|g| g.hits.len()).sum::<usize>(), hits.len());
}

#[test]
fn domain_of_matches_python() {
    let fixture = fixture("fuse.json");
    for pair in fixture["domain_of"].as_array().unwrap() {
        let got = match domain_of(pair[0].as_str().unwrap()) {
            Ok(d) => json!(d),
            Err(_) => json!({"error": "ValueError"}),
        };
        assert_eq!(got, pair[1], "{}", pair[0]);
    }
}

// --- scenarios ----------------------------------------------------------------------------------

const TABLES: &str = "graph.merge_log, graph.merge_suggestion, graph.edge, graph.statement, graph.entity, \
                      evidence.item, jobs.run_result, jobs.adapter_run, jobs.job, core.case";

async fn send(app: &Router, op: &Value) -> Value {
    let request = match op["op"].as_str().unwrap() {
        "fusion" => Request::get(format!("/fusion/{}", op["job"].as_str().unwrap())).body(Body::empty()),
        "graph" => Request::post(format!("/fusion/{}/graph", op["job"].as_str().unwrap()))
            .header("content-type", "application/json")
            .body(Body::from(json!({"key": op["key"]}).to_string())),
        "thumb" => {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("case_id", op["case"].as_str().unwrap())
                .append_pair("url", op["url"].as_str().unwrap())
                .finish();
            Request::get(format!("/thumbs?{query}")).body(Body::empty())
        }
        other => panic!("{other}"),
    }
    .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers: Vec<Value> = response
        .headers()
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "last-modified" | "etag"))
        .map(|(k, v)| json!([k.as_str(), v.to_str().unwrap()]))
        .collect();
    let content_type = response.headers().get("content-type").map(|v| v.to_str().unwrap().to_owned());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    if op["op"] == "thumb" && status == 200 {
        return json!({"status": status, "headers": headers, "body_sha256": hex(&Sha256::digest(&bytes))});
    }
    let body: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("{status} {content_type:?} {}", String::from_utf8_lossy(&bytes)));
    if status == 200 {
        let mut body = body;
        if let Some(obj) = body.as_object_mut() {
            assert!(obj.remove("computed_at").is_some() || op["op"] != "fusion");
        }
        json!({"status": status, "body": body})
    } else {
        assert_eq!(content_type.as_deref(), Some("application/problem+json"));
        json!({"status": status, "detail": body["detail"]})
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn state(db: &heimdall_store::Database, sql: &Value, after: i64) -> Value {
    let mut conn = db.acquire().await.unwrap();
    let mut out = serde_json::Map::new();
    for (name, query) in sql.as_object().unwrap() {
        let query = query.as_str().unwrap().replace("{after}", &after.to_string());
        let text: String =
            sqlx::query_scalar(sqlx::AssertSqlSafe(query)).fetch_one(&mut *conn).await.unwrap();
        out.insert(name.clone(), serde_json::from_str(&text).unwrap());
    }
    Value::Object(out)
}

#[tokio::test]
async fn routes_match_python_on_every_scenario() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let (db, owner) = (test_db.runtime(), test_db.owner());
    let fixture = fixture("scenarios.json");
    let only = std::env::var("FUSION_PARITY_ONLY").ok();
    let mut failures = Vec::new();
    let mut ran = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        ran += 1;
        let after: i64 = {
            let mut c = owner.acquire().await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!("TRUNCATE {TABLES} RESTART IDENTITY CASCADE")))
                .execute(&mut *c)
                .await
                .unwrap();
            for sql in scenario["setup"].as_array().unwrap() {
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str().unwrap().to_owned()))
                    .execute(&mut *c)
                    .await
                    .unwrap();
            }
            sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM core.audit_log")
                .fetch_one(&mut *c)
                .await
                .unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let store = FilesystemBlobStore::new(dir.path()).unwrap();
        for (sha, data) in scenario["blobs"].as_object().unwrap() {
            let path = store.path(sha).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                base64::engine::general_purpose::STANDARD.decode(data.as_str().unwrap()).unwrap(),
            )
            .unwrap();
        }
        let kinds: HashMap<String, String> = serde_json::from_value(scenario["kinds"].clone()).unwrap();
        let app: Router = router(FusionState {
            db: db.clone(),
            store,
            weights: FusionSettings::default(),
            kinds: Arc::new(move |name: &str| kinds.get(name).cloned()),
        });
        for (i, op) in scenario["ops"].as_array().unwrap().iter().enumerate() {
            let want = &op["answer"];
            let mut got = if op["op"] == "tombstone" {
                let mut c = db.acquire().await.unwrap();
                sqlx::query("UPDATE evidence.item SET deleted_at = now() WHERE sha256 = $1")
                    .bind(op["sha256"].as_str().unwrap())
                    .execute(&mut *c)
                    .await
                    .unwrap();
                json!({"status": 0})
            } else {
                send(&app, op).await
            };
            if want.get("state").is_some() {
                got["state"] = state(&db, &fixture["state_sql"], after).await;
            }
            if &got != want {
                failures.push(format!("{name} op {i} {}:\n  rust:   {got}\n  python: {want}", op["op"]));
                break;
            }
        }
    }
    test_db.drop().await;
    assert!(ran > 0);
    assert!(failures.is_empty(), "{} scenarios differ:\n{}", failures.len(), failures.join("\n\n"));
}
