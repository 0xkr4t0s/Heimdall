//! Replays `tests/fixtures/exchanges.json` against the Rust twin of the mirror app that
//! `scripts/rust_parity/http_fixtures.py` built from the Python API's own handlers, dependency and
//! middleware: the same requests must get the same status, headers and body.

#![allow(clippy::unwrap_used)]

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures::stream;
use heimdall_http::body::lax;
use heimdall_http::fallback::{fallback, refuse_head};
use heimdall_http::params::{IntRule, StrRule};
use heimdall_http::problem::{FieldError, no_content};
use heimdall_http::security::security_headers;
use heimdall_http::{
    Operator, PathParams, Problem, QueryParams, RawBody, SessionStore, Sessions, SignedIn, Validator,
    require_operator, sse,
};
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt;

const GOOD_TOKEN: &str = "tok-good-0123456789";
const CSRF: &str = "csrf-abcdef0123456789";

#[derive(Debug, Clone)]
struct Op {
    username: String,
    csrf: String,
}

impl SignedIn for Op {
    fn csrf_token(&self) -> &str {
        &self.csrf
    }
}

struct Store;

#[async_trait]
impl SessionStore<Op> for Store {
    async fn resolve(&self, token: &str) -> Result<Option<Op>, Problem> {
        Ok((token == GOOD_TOKEN).then(|| Op { username: "operator".into(), csrf: CSRF.into() }))
    }
}

#[derive(Clone)]
struct AppState {
    sessions: Sessions<Op>,
}

impl FromRef<AppState> for Sessions<Op> {
    fn from_ref(state: &AppState) -> Self {
        state.sessions.clone()
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    (status, axum::Json(value.clone())).into_response()
}

async fn problem_route(path: PathParams, query: QueryParams) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let status = v.int(path.param("status"), IntRule::required());
    let errors = v.bool(query.param("errors"), Some(false));
    v.finish()?;
    let extra = if errors { vec![FieldError::new(["egress_route"], "not configured")] } else { Vec::new() };
    Err(Problem::new(u16::try_from(status).unwrap(), "déjà vu — “quoted” ✓").with_errors(extra))
}

async fn page(query: QueryParams) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
    let cursor = v.opt_string(query.param("cursor"), StrRule::any());
    v.finish()?;
    Ok(json_response(StatusCode::OK, &json!({"limit": limit, "cursor": cursor})))
}

async fn search(query: QueryParams) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let q = v.string(query.param("q"), StrRule::required().min_length(1).max_length(10));
    let kind = v.opt_choices(query.params("kind"), &["entity", "note", "evidence"]);
    let exact = v.bool(query.param("exact"), Some(false));
    let limit = v.int(query.param("limit"), IntRule::with_default(20).ge(1).le(100));
    v.finish()?;
    Ok(json_response(StatusCode::OK, &json!({"q": q, "kind": kind, "exact": exact, "limit": limit})))
}

async fn tile(path: PathParams) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let z = v.int(path.param("z"), IntRule::required());
    let x = v.int(path.param("x"), IntRule::required());
    let y = v.int(path.param("y"), IntRule::required());
    v.finish()?;
    Ok(json_response(StatusCode::OK, &json!({"z": z, "x": x, "y": y})))
}

#[derive(Debug, Deserialize, Serialize)]
struct ItemIn {
    title: String,
    #[serde(default, deserialize_with = "lax::int")]
    count: i64,
}

async fn create_item(raw: RawBody) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let item = v.body::<ItemIn>(&raw);
    if let Some(item) = &item {
        v.check(&["body", "title"], StrRule::required().min_length(1).max_length(20).check(&item.title));
    }
    v.finish()?;
    Ok(json_response(StatusCode::CREATED, &serde_json::to_value(item.unwrap()).unwrap()))
}

async fn events(query: QueryParams, headers: HeaderMap) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let start = sse::resume_after(&mut v, &query, &headers);
    v.finish()?;
    let first = sse::event(start + 1, "run_event", &json!({"id": start + 1, "text": "é"}));
    Ok(sse::response(stream::iter([first, sse::KEEP_ALIVE.to_owned()])))
}

fn app() -> Router {
    let state = AppState { sessions: Sessions::new(Store) };
    let private = Router::new()
        .route(
            "/api/private",
            get(|| async { axum::Json(json!({"ok": true})) })
                .post(
                    |Operator(op): Operator<Op>| async move { axum::Json(json!({"username": op.username})) },
                )
                .delete(|| async { no_content() }),
        )
        .route_layer(from_fn_with_state(state.sessions.clone(), require_operator::<Op>));
    Router::new()
        .route("/api/open", get(|| async { axum::Json(json!({"ok": true})) }))
        .merge(private)
        .route("/api/problem/{status}", get(problem_route))
        .route("/api/page", get(page))
        .route("/api/search", get(search))
        .route("/api/tiles/{z}/{x}/{y}", get(tile))
        .route("/api/items", post(create_item))
        .route("/api/events", get(events))
        .fallback(fallback)
        .method_not_allowed_fallback(fallback)
        .layer(from_fn(refuse_head))
        .layer(from_fn(security_headers))
        .with_state(state)
}

const KEPT_HEADERS: [&str; 7] = [
    "content-type",
    "content-security-policy",
    "x-content-type-options",
    "referrer-policy",
    "x-frame-options",
    "cache-control",
    "x-accel-buffering",
];

/// The position in a "JSON decode error" location: Python's JSON parser sometimes points at
/// another character of the same mistake than serde_json does (listed in the PR).
fn mask_decode_position(body: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(body) else { return body.to_owned() };
    if let Some(errors) = value.get_mut("errors").and_then(Value::as_array_mut) {
        for e in errors {
            if e["msg"] == "JSON decode error" {
                e["loc"][1] = json!("<pos>");
            }
        }
    }
    value.to_string()
}

#[tokio::test]
async fn exchanges_match_the_python_mirror_app() {
    let path = format!("{}/tests/fixtures/exchanges.json", env!("CARGO_MANIFEST_DIR"));
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(cases.len(), 87);
    let app = app();
    for case in cases {
        let req = &case["request"];
        let method = Method::from_bytes(req["method"].as_str().unwrap().as_bytes()).unwrap();
        let mut builder = Request::builder().method(method.clone()).uri(req["path"].as_str().unwrap());
        for (name, value) in req.get("headers").and_then(Value::as_object).into_iter().flatten() {
            builder = builder.header(name.as_str(), value.as_str().unwrap());
        }
        let body = req.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
        let response = app.clone().oneshot(builder.body(Body::from(body)).unwrap()).await.unwrap();

        let what = format!("{} {}", req["method"], req["path"]);
        assert_eq!(u64::from(response.status().as_u16()), case["status"].as_u64().unwrap(), "{what}");
        let headers: serde_json::Map<String, Value> = KEPT_HEADERS
            .iter()
            .filter_map(|h| response.headers().get(*h).map(|v| ((*h).to_owned(), json!(v.to_str().unwrap()))))
            .collect();
        assert_eq!(Value::Object(headers), case["headers"], "{what}");

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        // A server sends no body with a HEAD response.
        let text =
            if method == Method::HEAD { String::new() } else { String::from_utf8(bytes.to_vec()).unwrap() };
        assert_eq!(
            mask_decode_position(&text),
            mask_decode_position(case["body"].as_str().unwrap()),
            "{what}"
        );
    }
}

async fn send(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app().oneshot(builder.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// The Python API tests these behaviours end to end (`tests/integration/test_api.py`); here they hold
// for any router built from this crate.

#[tokio::test]
async fn t08_every_non_public_route_needs_sign_in() {
    for method in [Method::GET, Method::POST, Method::DELETE] {
        let (status, headers, body) = send(method.clone(), "/api/private", &[], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}");
        assert_eq!(headers["content-type"], "application/problem+json");
        assert_eq!(body["detail"], "sign in to continue");
    }
}

#[tokio::test]
async fn s06_csrf_header_required_for_changes() {
    let cookie = format!("heimdall_session={GOOD_TOKEN}");
    let (status, _, body) = send(Method::POST, "/api/private", &[("cookie", &cookie)], "").await;
    assert_eq!(
        (status, body["detail"].as_str()),
        (StatusCode::FORBIDDEN, Some("missing or wrong X-CSRF-Token header"))
    );
    let (status, _, _) =
        send(Method::POST, "/api/private", &[("cookie", &cookie), ("x-csrf-token", CSRF)], "").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(Method::GET, "/api/private", &[("cookie", &cookie)], "").await;
    assert_eq!(status, StatusCode::OK, "reads need no CSRF header");
}

#[tokio::test]
async fn s07_validation_errors_are_problem_details() {
    let json = [("content-type", "application/json")];
    let (status, headers, body) = send(Method::POST, "/api/items", &json, r#"{"title": ""}"#).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(headers["content-type"], "application/problem+json");
    assert_eq!(body["title"], "Invalid input");
    assert_eq!(body["errors"][0]["loc"], json!(["body", "title"]));
}

#[tokio::test]
async fn nfr002_security_headers_on_every_response() {
    for uri in ["/api/open", "/api/private", "/api/nothing", "/elsewhere"] {
        let (_, headers, _) = send(Method::GET, uri, &[], "").await;
        assert!(headers["content-security-policy"].to_str().unwrap().contains("default-src 'self'"), "{uri}");
        assert_eq!(headers["x-frame-options"], "DENY", "{uri}");
    }
}
