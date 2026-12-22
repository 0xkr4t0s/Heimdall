//! The AI settings routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges
//! of the API recording (`heimdall-contract`, card R7) that call these routes are replayed, in
//! order, on [`heimdall_ai::routes::router`] with the settings the recording ran on, and every
//! answer must be the recorded one: status, contract headers and body, ids and times held to the
//! values and forms they first had.
//!
//! Of the other routes only case creation matters here (the case usage route reads a case): it is
//! played by inserting the case.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::middleware::from_fn;
use base64::Engine;
use heimdall_ai::routes::{AiState, router};
use heimdall_contract::recording::{RequestBody, Response as Recorded};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare, json::Json};
use heimdall_core::config::Settings;
use heimdall_http::security::security_headers;
use heimdall_http::{Problem, SessionStore, Sessions, SignedIn};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use regex::Regex;
use tower::ServiceExt;

/// The AI exchanges this crate answers; extraction, summaries and suggestions start or read jobs
/// (R18), proposals are heimdall-graph's, and the case policy is the cases crate's (R15).
fn ours(name: &str) -> bool {
    name.starts_with("ai/")
        && !name.starts_with("ai/proposal")
        && !name.starts_with("ai/summary")
        && !name.starts_with("ai/suggestions")
        && !name.starts_with("ai/extract")
        && !name.starts_with("ai/case-policy")
}

#[derive(Clone)]
struct Op;

impl SignedIn for Op {
    fn csrf_token(&self) -> &str {
        "csrf"
    }
}

struct Anyone;

#[async_trait]
impl SessionStore<Op> for Anyone {
    async fn resolve(&self, _token: &str) -> Result<Option<Op>, Problem> {
        Ok(Some(Op))
    }
}

/// The settings `scripts/rust_parity/contract_api.py` gives the recorded application, with the model
/// that was the default when the API was recorded.
fn recording_settings() -> Settings {
    let key = base64::engine::general_purpose::STANDARD.encode((7u8..39).collect::<Vec<u8>>());
    Settings::from_vars([("HEIMDALL_SECRETS_KEY", key), ("HEIMDALL_AI__MODEL", "claude-opus-5-5".to_owned())])
        .unwrap()
}

fn fill(template: &str, vars: &Vars) -> String {
    let re = Regex::new(r"\{\{([a-z]+:\d+)\}\}").unwrap();
    re.replace_all(template, |c: &regex::Captures<'_>| {
        vars.get(&c[1]).unwrap_or_else(|| panic!("no value yet for {}", &c[0])).to_owned()
    })
    .into_owned()
}

/// The JSON to send: variables filled in, `"{{int:n}}"` as a number (as the contract replay does).
fn fill_json(json: &Json, vars: &Vars) -> Json {
    match json {
        Json::String(t) => match t.strip_prefix("{{int:").and_then(|r| r.strip_suffix("}}")) {
            Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => Json::Number(fill(t, vars)),
            _ => Json::String(fill(t, vars)),
        },
        Json::Array(items) => Json::Array(items.iter().map(|v| fill_json(v, vars)).collect()),
        Json::Object(pairs) => {
            Json::Object(pairs.iter().map(|(k, v)| (fill(k, vars), fill_json(v, vars))).collect())
        }
        other => other.clone(),
    }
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
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", "heimdall_session=good")
        .header("x-csrf-token", "csrf");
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

/// Plays `POST /api/cases`: the case row, and an answer that shows its id.
async fn create_case(db: &Database, body: &Json, expected: &Recorded, vars: &mut Vars) {
    let Some(title) = body.get("title").and_then(Json::as_str).map(str::to_owned) else { return };
    if expected.status != 201 {
        return;
    }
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

#[tokio::test]
async fn ai_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let state = AiState {
        db: test_db.runtime(),
        settings: Arc::new(recording_settings()),
        sessions: Sessions::new(Anyone),
        desk: Arc::new(heimdall_ai::plans::NoDesk),
        helper: Arc::new(heimdall_ai::plans::NoHelper),
    };
    let app: Router = router(state).layer(from_fn(security_headers));
    let recording = Recording::bundled().unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = Vec::new();
    for exchange in &recording.exchanges {
        let req = &exchange.request;
        if req.method == "POST" && req.path == "/api/cases" {
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            create_case(&test_db.owner(), body, &exchange.response, &mut vars).await;
            continue;
        }
        if !ours(&exchange.name) {
            continue;
        }
        played.push(exchange.name.clone());
        let mut uri = fill(&req.path, &vars);
        if !req.query.is_empty() {
            uri = format!("{uri}?{}", query_string(&req.query, &vars));
        }
        let body = match &req.body {
            RequestBody::None => None,
            RequestBody::Json(json) => Some(fill_json(json, &vars).to_string()),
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
    assert_eq!(played.len(), 17, "{played:?}");
    assert!(
        failures.is_empty(),
        "{} of {} exchanges differ:\n{}",
        failures.len(),
        played.len(),
        failures.join("\n")
    );
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: serde_json::Value =
        serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = heimdall_ai::routes::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 13);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
}
