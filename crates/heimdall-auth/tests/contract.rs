//! The auth routes against the Python API's own answers (docs/08 §8 rule 2): the exchanges of the
//! API recording (`heimdall-contract`, card R7) that call `/api/auth/*` are replayed, in order, on
//! [`heimdall_auth::router`] inside the security headers, as `heimdall-api` mounts it, and every
//! answer must be the recorded one: status, contract headers (the cookies included) and body.
//!
//! The recording's operator is created first, as the replay target needs. The recording signs in
//! twice; the second sign-in uses the next TOTP step, as the contract replay does.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_auth::service::{self, PgSessions};
use heimdall_auth::{AuthState, router, totp};
use heimdall_contract::recording::RequestBody;
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare, json::Json};
use heimdall_http::Sessions;
use heimdall_http::security::security_headers;
use heimdall_store::testing::TestDatabase;
use regex::Regex;
use tower::ServiceExt;

fn fill(template: &str, vars: &Vars, codes: &mut impl Iterator<Item = String>) -> String {
    let re = Regex::new(r"\{\{([a-z]+:\d+|totp)\}\}").unwrap();
    re.replace_all(template, |c: &regex::Captures<'_>| {
        if &c[1] == "totp" {
            return codes.next().unwrap();
        }
        vars.get(&c[1]).unwrap_or_else(|| panic!("no value yet for {}", &c[0])).to_owned()
    })
    .into_owned()
}

fn fill_json(json: &Json, vars: &Vars, codes: &mut impl Iterator<Item = String>) -> Json {
    match json {
        Json::String(t) => Json::String(fill(t, vars, codes)),
        Json::Array(items) => Json::Array(items.iter().map(|v| fill_json(v, vars, codes)).collect()),
        Json::Object(pairs) => {
            Json::Object(pairs.iter().map(|(k, v)| (k.clone(), fill_json(v, vars, codes))).collect())
        }
        other => other.clone(),
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: Option<String>,
    peer: SocketAddr,
) -> Answer {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(name, value);
    }
    let mut req = req.body(body.map_or_else(Body::empty, Body::from)).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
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

#[tokio::test]
async fn nfr002_auth_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let recording = Recording::bundled().unwrap();
    let mut tx = db.begin().await.unwrap();
    let new = service::create_operator(&mut tx, &recording.operator.username, &recording.operator.password)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = redis::Client::open(url).unwrap().get_multiplexed_async_connection().await.unwrap();
    let sessions = Sessions::new(PgSessions::new(db.clone(), 12));
    let state = AuthState {
        db: db.clone(),
        redis,
        settings: heimdall_core::config::AuthSettings::default(),
        sessions,
    };
    let app: Router = router(state).layer(from_fn(security_headers));
    // A client address of this run's own: the failed sign-in counter in Redis is kept per client.
    let n = rand::random::<u32>() & 0x00FF_FFFF;
    let peer = SocketAddr::from(([127, (n >> 16) as u8, (n >> 8) as u8, n as u8 | 1], 50000));

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let step = now / 30;
    let mut codes = [step, step + 1].into_iter().map(|s| totp::code_at(&new.totp_secret, s).unwrap());

    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut played = 0;
    for exchange in &recording.exchanges {
        let req = &exchange.request;
        if !req.path.starts_with("/api/auth/") {
            continue;
        }
        played += 1;
        let headers: Vec<(String, String)> =
            req.headers.iter().map(|(k, v)| (k.clone(), fill(v, &vars, &mut codes))).collect();
        let body = match &req.body {
            RequestBody::None => None,
            RequestBody::Json(json) => Some(fill_json(json, &vars, &mut codes).to_string()),
            RequestBody::Text(text) => Some(text.clone()),
            RequestBody::Bytes(_) => panic!("{}: a byte body", exchange.name),
        };
        let answer = send(&app, &req.method, &req.path, &headers, body, peer).await;
        let differences = compare(&exchange.response, &answer, &mut vars);
        if !differences.is_empty() {
            let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
            failures.push(format!(
                "{} ({} {}):\n  {}",
                exchange.name,
                req.method,
                req.path,
                text.join("\n  ")
            ));
        }
    }
    test_db.drop().await;
    assert_eq!(played, 13);
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}
