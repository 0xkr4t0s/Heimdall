//! The fusion routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges of the
//! API recording (`heimdall-contract`, card R7) that call these routes are replayed, in order, on
//! [`heimdall_fusion::router`] mounted as `heimdall-api` mounts it, and every answer must be the
//! recorded one: status, contract headers and body, ids and times held to the values and forms they
//! first had.
//!
//! Of the other routes only two matter here: case creation (played by inserting the case) and the
//! job list that names the job these exchanges read (played by inserting that job with the status
//! it was recorded with).
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_contract::recording::{RequestBody, Response as Recorded};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare, json::Json};
use heimdall_core::config::FusionSettings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_fusion::{FusionState, router};
use heimdall_http::security::security_headers;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use regex::Regex;
use tower::ServiceExt;

fn fill(template: &str, vars: &Vars) -> String {
    let re = Regex::new(r"\{\{([a-z]+:\d+)\}\}").unwrap();
    re.replace_all(template, |c: &regex::Captures<'_>| {
        vars.get(&c[1]).unwrap_or_else(|| panic!("no value yet for {}", &c[0])).to_owned()
    })
    .into_owned()
}

fn query_string(pairs: &[(String, String)], vars: &Vars) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, &fill(v, vars));
    }
    out.finish()
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: Option<String>,
) -> Answer {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        if name == "content-type" {
            req = req.header(name, value);
        }
    }
    let req = req.body(body.map_or_else(Body::empty, Body::from)).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
    Answer { status, headers, body }
}

/// The recorded JSON body of an answer.
fn recorded_json(response: &Recorded) -> &Json {
    match &response.body {
        heimdall_contract::recording::ResponseBody::Json(json) => json,
        _ => panic!("a JSON answer"),
    }
}

/// Plays `POST /api/cases`: the case row, and an answer that shows its id.
async fn create_case(db: &Database, body: &Json, expected: &Recorded, vars: &mut Vars) {
    let title = body.get("title").and_then(Json::as_str).unwrap().to_owned();
    let id = heimdall_core::new_id();
    let mut conn = db.acquire().await.unwrap();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
        .bind(&id)
        .bind(&title)
        .execute(&mut *conn)
        .await
        .unwrap();
    let answer =
        Answer { status: 201, headers: Vec::new(), body: format!(r#"{{"id":"{id}"}}"#).into_bytes() };
    // Only the id is wanted from this answer; the rest of the case is another card's.
    let _ = compare(expected, &answer, vars);
}

/// Plays the job list `fusion/a-job` reads: the job row, with the recorded status, and an answer
/// that shows its id.
async fn create_job(db: &Database, expected: &Recorded, vars: &mut Vars) {
    let Some(Json::Array(items)) = recorded_json(expected).get("items") else { panic!("a job list") };
    let item = &items[0];
    let text = |k: &str| item.get(k).and_then(Json::as_str).unwrap().to_owned();
    let case_id = fill(&text("case_id"), vars);
    let id = heimdall_core::new_id();
    let mut conn = db.acquire().await.unwrap();
    sqlx::query("INSERT INTO jobs.job (id, case_id, recipe, input, status) VALUES ($1, $2, $3, '{}', $4)")
        .bind(&id)
        .bind(&case_id)
        .bind(text("recipe"))
        .bind(text("status"))
        .execute(&mut *conn)
        .await
        .unwrap();
    let answer = Answer {
        status: 200,
        headers: Vec::new(),
        body: format!(r#"{{"items":[{{"id":"{id}","case_id":"{case_id}"}}]}}"#).into_bytes(),
    };
    let _ = compare(expected, &answer, vars);
}

#[tokio::test]
async fn fusion_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let state = FusionState {
        db: test_db.runtime(),
        store: FilesystemBlobStore::new(dir.path()).unwrap(),
        weights: FusionSettings::default(),
        kinds: Arc::new(|_: &str| None),
    };
    let app: Router = Router::new().nest("/api", router(state)).layer(from_fn(security_headers));
    let recording = Recording::bundled().unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = 0;
    for exchange in &recording.exchanges {
        let req = &exchange.request;
        if exchange.name == "cases/create" {
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            create_case(&test_db.owner(), body, &exchange.response, &mut vars).await;
            continue;
        }
        if exchange.name == "fusion/a-job" {
            create_job(&test_db.owner(), &exchange.response, &mut vars).await;
            continue;
        }
        if !exchange.name.starts_with("fusion/") {
            continue;
        }
        played += 1;
        let mut uri = fill(&req.path, &vars);
        if !req.query.is_empty() {
            uri = format!("{uri}?{}", query_string(&req.query, &vars));
        }
        let body = match &req.body {
            RequestBody::None => None,
            RequestBody::Json(json) => Some(json.to_string()),
            RequestBody::Text(text) => Some(fill(text, &vars)),
            RequestBody::Bytes(_) => panic!("{}: a byte body", exchange.name),
        };
        let answer = send(&app, &req.method, &uri, &req.headers, body).await;
        let differences = compare(&exchange.response, &answer, &mut vars);
        if !differences.is_empty() {
            let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
            failures.push(format!("{} ({} {uri}):\n  {}", exchange.name, req.method, text.join("\n  ")));
        }
    }
    test_db.drop().await;
    assert_eq!(played, 7, "the recording has 7 fusion exchanges besides the job list");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}
