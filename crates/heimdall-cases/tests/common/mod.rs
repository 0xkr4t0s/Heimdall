//! Replaying recorded exchanges on the crate's router, as `heimdall-api` mounts it.
#![allow(dead_code, clippy::unwrap_used)]

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_contract::json::Json;
use heimdall_contract::recording::{Exchange, RequestBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, compare};
use heimdall_store::Database;
use regex::Regex;
use tower::ServiceExt;

/// The router under `/api`, with the database as its state.
pub fn app(db: &Database) -> Router {
    Router::new().nest("/api", heimdall_cases::router::<Database>()).with_state(db.clone())
}

/// The same inside the security headers, as `heimdall-api` serves it.
pub fn served(db: &Database) -> Router {
    app(db).layer(axum::middleware::from_fn(heimdall_http::security::security_headers))
}

pub fn fill(template: &str, vars: &Vars) -> String {
    let re = Regex::new(r"\{\{([a-z]+:\d+)\}\}").unwrap();
    re.replace_all(template, |c: &regex::Captures<'_>| {
        vars.get(&c[1]).unwrap_or_else(|| panic!("no value yet for {}", &c[0])).to_owned()
    })
    .into_owned()
}

/// The JSON to send: variables filled in, `"{{int:n}}"` as a number (as the contract replay does).
pub fn fill_json(json: &Json, vars: &Vars) -> Json {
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

pub async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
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

/// Plays one exchange and returns its differences, written out.
pub async fn play(app: &Router, exchange: &Exchange, vars: &mut Vars) -> Option<String> {
    let req = &exchange.request;
    let mut uri = fill(&req.path, vars);
    if !req.query.is_empty() {
        uri = format!("{uri}?{}", query_string(&req.query, vars));
    }
    let body = match &req.body {
        RequestBody::None => None,
        RequestBody::Json(json) => Some(fill_json(json, vars).to_string().into_bytes()),
        RequestBody::Text(text) => Some(fill(text, vars).into_bytes()),
        RequestBody::Bytes(bytes) => Some(bytes.clone()),
    };
    let answer = send(app, &req.method, &uri, &req.headers, body).await;
    let differences = compare(&exchange.response, &answer, vars);
    if differences.is_empty() {
        return None;
    }
    let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
    Some(format!("{} ({} {uri}):\n  {}", exchange.name, req.method, text.join("\n  ")))
}
