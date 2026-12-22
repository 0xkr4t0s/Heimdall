//! The geolocation routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges
//! of the API recording (`heimdall-contract`, card R7) that call the routes this crate serves are
//! replayed, in order, on [`heimdall_geoint::router`] inside the security headers, as `heimdall-api`
//! serves it, and every answer must be the recorded one.
//!
//! Of the other exchanges only these matter here: case creation and the image upload (played by
//! inserting the rows), and the agent's outside-tool approval and its withdrawal (card R20's routes,
//! played by writing the agent state they leave). The agent's other routes answered 404 or 409 and
//! changed nothing.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

static SKIPPED: Mutex<bool> = Mutex::new(false);

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_contract::json::Json;
use heimdall_contract::recording::{RequestBody, Response as Recorded, ResponseBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_geoint::{GeointRoutes, NoAgent, router, service};
use heimdall_graph::routes::output::to_json;
use heimdall_http::security::security_headers;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use regex::Regex;
use tower::ServiceExt;

/// The agent routes, which card R20 serves.
const AGENT_ROUTES: [&str; 7] =
    ["/run", "/next", "/pause", "/resume", "/cancel", "/outside-tools/", "/tools"];

fn fill(template: &str, vars: &Vars) -> String {
    let re = Regex::new(r"\{\{([a-z]+:\d+)\}\}").unwrap();
    re.replace_all(template, |c: &regex::Captures<'_>| {
        vars.get(&c[1]).unwrap_or_else(|| panic!("no value yet for {}", &c[0])).to_owned()
    })
    .into_owned()
}

fn fill_json(json: &Json, vars: &Vars) -> Json {
    match json {
        Json::String(t) => Json::String(fill(t, vars)),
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

fn recorded_json(response: &Recorded) -> &Json {
    match &response.body {
        ResponseBody::Json(json) => json,
        _ => panic!("a JSON answer"),
    }
}

/// Plays `POST /api/cases`: the case row, and an answer that shows its id.
async fn create_case(db: &Database, body: &Json, expected: &Recorded, vars: &mut Vars) {
    let title = body.get("title").and_then(Json::as_str).unwrap().to_owned();
    let id = heimdall_core::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
        .bind(&id)
        .bind(&title)
        .execute(db.pool())
        .await
        .unwrap();
    let answer =
        Answer { status: 201, headers: Vec::new(), body: format!(r#"{{"id":"{id}"}}"#).into_bytes() };
    // Only the id is wanted from this answer; the rest of the case is another card's.
    let _ = compare(expected, &answer, vars);
}

/// Plays the image upload the investigations are opened on: the evidence row as recorded.
async fn upload(db: &Database, expected: &Recorded, vars: &Vars) {
    let item = recorded_json(expected);
    let text = |k: &str| item.get(k).and_then(Json::as_str).map(|s| fill(s, vars));
    sqlx::query(
        "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin)
         VALUES ($1, $2, $3, $4, $5, now(), $6)",
    )
    .bind(text("sha256"))
    .bind(text("case_id"))
    .bind(i64::try_from(item.get("size").and_then(Json::as_u64).unwrap()).unwrap())
    .bind(text("mime"))
    .bind(text("original_name"))
    .bind(text("origin"))
    .execute(db.pool())
    .await
    .unwrap();
}

/// Plays the outside-tool approval or its withdrawal: the agent state and `updated_at` they leave,
/// and an answer that shows the investigation.
async fn outside_tools(
    db: &Database,
    id: &str,
    allow: bool,
    expected: &Recorded,
    vars: &mut Vars,
) -> Vec<String> {
    let agent = if allow {
        r#"jsonb_build_object('outside_tools', 'allowed', 'outside_tools_allowed_at',
                              to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'))"#
    } else {
        r#"'{"outside_tools": "ask"}'::jsonb"#
    };
    let sql = format!(
        "UPDATE geoint.investigation SET agent = {agent}, updated_at = clock_timestamp() WHERE id = $1"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).execute(db.pool()).await.unwrap();
    // The trail entry each leaves (what the approval named, as recorded). Before the approval, the
    // agent's refused calls had used up two step ids that their rolled-back transactions never kept.
    let payload = if allow {
        if !*SKIPPED.lock().unwrap() {
            *SKIPPED.lock().unwrap() = true;
            sqlx::query(
                "SELECT nextval(pg_get_serial_sequence('geoint.step', 'id')) FROM generate_series(1, 2)",
            )
            .execute(db.pool())
            .await
            .unwrap();
        }
        serde_json::json!({"action": "outside_tools.allow", "held": [],
                           "tools": ["revimg_google_lens", "revimg_yandex", "web_search"]})
    } else {
        serde_json::json!({"action": "outside_tools.withdraw", "jobs": []})
    };
    sqlx::query(
        "INSERT INTO geoint.step (investigation_id, seq, kind, payload)
         SELECT $1, coalesce(max(seq), 0) + 1, 'operator', $2 FROM geoint.step WHERE investigation_id = $1",
    )
    .bind(id)
    .bind(payload)
    .execute(db.pool())
    .await
    .unwrap();
    let mut conn = db.acquire().await.unwrap();
    let view = service::get_investigation(&mut conn, id).await.unwrap().view().unwrap();
    let answer = Answer {
        status: 200,
        // The headers are the security layer's, which this test doesn't play for these routes.
        headers: expected.headers.clone(),
        body: to_json(&view).unwrap(),
    };
    compare(expected, &answer, vars).iter().map(ToString::to_string).collect()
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
    let res =
        app.clone().oneshot(req.body(body.map_or_else(Body::empty, Body::from)).unwrap()).await.unwrap();
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
    Answer { status, headers, body }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geoint_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let evidence = tempfile::tempdir().unwrap();
    let state = GeointRoutes {
        db: test_db.runtime(),
        store: heimdall_evidence::FilesystemBlobStore::new(evidence.path()).unwrap(),
        default_budget: GeointRoutes::budget_of(&heimdall_core::config::GeointSettings::default()),
        agent: Arc::new(NoAgent),
    };
    let app: Router = Router::new()
        .nest("/api", router::<GeointRoutes>())
        .with_state(state)
        .layer(from_fn(security_headers));
    let recording = Recording::bundled().unwrap();
    let owner = test_db.owner();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = 0;
    for exchange in &recording.exchanges {
        let req = &exchange.request;
        if exchange.name == "cases/create" {
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            create_case(&owner, body, &exchange.response, &mut vars).await;
            continue;
        }
        if exchange.name == "evidence/upload-image" {
            upload(&owner, &exchange.response, &vars).await;
            continue;
        }
        if !exchange.name.starts_with("geoint/") || !req.path.contains("/geoint/") {
            continue;
        }
        let uri = fill(&req.path, &vars);
        if AGENT_ROUTES.iter().any(|r| req.path.contains(r)) {
            if exchange.response.status == 200 && req.path.contains("/outside-tools/") {
                let id = uri.split('/').nth(4).unwrap().to_owned();
                let allow = req.path.ends_with("/allow");
                for d in outside_tools(&owner, &id, allow, &exchange.response, &mut vars).await {
                    failures.push(format!("{} (played): {d}", exchange.name));
                }
            }
            continue;
        }
        played += 1;
        let mut uri = uri;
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
    assert!(played >= 50, "only {played} geoint exchanges played");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: serde_json::Value =
        serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = heimdall_geoint::routes::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 10);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
}
