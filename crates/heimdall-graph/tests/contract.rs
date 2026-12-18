//! The graph routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges of the
//! API recording (`heimdall-contract`, card R7) that call these routes are replayed, in order, on
//! [`heimdall_graph::routes::router`] mounted as `heimdall-api` mounts it, and every answer must be
//! the recorded one: status, contract headers and body, ids and times held to the values and forms
//! they first had.
//!
//! The recording is one sitting with the whole API. Of the other routes only case creation matters
//! here (the graph's cases come from it): it is played by inserting the case. Everything else is
//! left out, and pivots are left for the card that brings the adapter registry (R18).
#![allow(clippy::unwrap_used)]

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_contract::recording::{RequestBody, Response as Recorded};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare, json::Json};
use heimdall_http::security::security_headers;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use regex::Regex;
use tower::ServiceExt;

fn ours(name: &str) -> bool {
    (name.starts_with("graph/") && !name.starts_with("graph/pivots"))
        || (name.starts_with("resolution/") && name != "resolution/case" && name != "resolution/other-case")
        || name.starts_with("ai/proposal")
}

fn creates_case(name: &str) -> bool {
    matches!(name, "cases/create" | "resolution/case" | "resolution/other-case")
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

#[tokio::test]
async fn graph_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let app: Router = Router::new()
        .nest("/api", heimdall_graph::routes::router::<Database>())
        .layer(from_fn(security_headers))
        .with_state(db.clone());
    let recording = Recording::bundled().unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = 0;
    for exchange in &recording.exchanges {
        let req = &exchange.request;
        if creates_case(&exchange.name) {
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            create_case(&test_db.owner(), body, &exchange.response, &mut vars).await;
            continue;
        }
        if !ours(&exchange.name) {
            continue;
        }
        played += 1;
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
    assert!(played > 50, "only {played} exchanges played");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}
