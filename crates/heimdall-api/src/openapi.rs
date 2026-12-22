//! The OpenAPI document (`GET /api/openapi.json`) and FastAPI's Swagger pages (`/api/docs`,
//! `/docs/oauth2-redirect`).
//!
//! The document is merged from each mounted crate's part (`openapi()` of `heimdall-auth`,
//! `heimdall-ai`, `heimdall-cases`, `heimdall-evidence`, `heimdall-geoint`, `heimdall-agent` and
//! `heimdall-browser`) and the part this crate
//! holds (`data/openapi.json`: the health route, and the routes of `heimdall-graph`, `heimdall-jobs`,
//! `heimdall-fusion` and `heimdall-maps`, which export none of their own yet), cut from the frozen
//! `frontend/src/api/openapi.json` by `scripts/rust_parity/api_fixtures.py`. The routes no crate on
//! `main` serves yet ([`NOT_MOUNTED`]) are left out; the test `tests/openapi.rs` holds the merged
//! document to the frozen one minus those.
//!
//! Routes the Python API never had come from [`added`]: features added after the port. They
//! are not in the frozen document, and the frontend's client is generated from both.

use std::sync::LazyLock;

use axum::Router;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Map, Value, json};

use crate::health::VERSION;
use crate::paths::{DOCS_PATH, OAUTH2_REDIRECT_PATH, OPENAPI_PATH};

/// The document's title (`FastAPI(title=...)`).
pub const TITLE: &str = "Heimdall API";

/// The frozen document's paths that no crate on `main` serves yet, with the card that brings each.
pub static NOT_MOUNTED: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let value: Value = serde_json::from_str(include_str!("../data/not_mounted.json")).unwrap_or(Value::Null);
    value
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect())
        .unwrap_or_default()
});

/// The parts the document is merged from, by who holds them.
pub fn parts() -> Vec<(&'static str, Value)> {
    vec![
        ("heimdall-auth", heimdall_auth::openapi()),
        ("heimdall-cases", heimdall_cases::routes::openapi()),
        ("heimdall-evidence", heimdall_evidence::routes::openapi()),
        ("heimdall-ai", heimdall_ai::routes::openapi()),
        ("heimdall-geoint", heimdall_geoint::routes::openapi()),
        ("heimdall-agent", heimdall_agent::routes::openapi()),
        ("heimdall-browser", heimdall_browser::routes::openapi()),
        ("heimdall-api", serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)),
    ]
}

/// The parts whose routes are new in Rust. `heimdall-geoint`'s is confirming with a verification
/// bundle (GEO-012), `heimdall-agent`'s an investigation's session (AI-012) and `heimdall-graph`'s its
/// entity streams (GRAPH-008); the rest of their routes are the frozen document's. A document added here
/// is listed in `frontend/openapi-ts.config.ts` too.
pub fn added() -> Vec<(&'static str, Value)> {
    vec![
        ("heimdall-geoint", heimdall_geoint::routes::openapi_added()),
        ("heimdall-agent", heimdall_agent::routes::openapi_added()),
        ("heimdall-graph", heimdall_graph::routes::openapi()),
        ("heimdall-timeline", heimdall_timeline::routes::openapi()),
        ("heimdall-api", crate::chronolocation::openapi()),
    ]
}

/// Two parts that describe one path or schema differently.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} {name} is described differently by {first} and {second}")]
pub struct Conflict {
    pub kind: &'static str,
    pub name: String,
    pub first: String,
    pub second: String,
}

/// Merges the parts: paths (methods of one path from several parts are joined) and component
/// schemas; a schema or operation two parts both describe must be described alike.
pub fn merge(parts: &[(&'static str, Value)]) -> Result<Value, Conflict> {
    let mut paths: Map<String, Value> = Map::new();
    let mut path_owner: Map<String, Value> = Map::new();
    let mut schemas: Map<String, Value> = Map::new();
    let mut schema_owner: Map<String, Value> = Map::new();
    for (owner, part) in parts {
        if let Some(part_paths) = part.get("paths").and_then(Value::as_object) {
            for (path, item) in part_paths {
                let Some(item) = item.as_object() else { continue };
                let entry = paths.entry(path.clone()).or_insert_with(|| json!({}));
                let Some(entry) = entry.as_object_mut() else { continue };
                for (method, op) in item {
                    let key = format!("{method} {path}");
                    if let Some(existing) = entry.get(method)
                        && existing != op
                    {
                        let first = path_owner.get(&key).and_then(Value::as_str).unwrap_or("?").to_owned();
                        return Err(Conflict {
                            kind: "operation",
                            name: key,
                            first,
                            second: (*owner).to_owned(),
                        });
                    }
                    entry.insert(method.clone(), op.clone());
                    path_owner.insert(key, Value::String((*owner).to_owned()));
                }
            }
        }
        let part_schemas = part.pointer("/components/schemas").and_then(Value::as_object);
        for (name, schema) in part_schemas.into_iter().flatten() {
            if let Some(existing) = schemas.get(name)
                && existing != schema
            {
                let first = schema_owner.get(name).and_then(Value::as_str).unwrap_or("?").to_owned();
                return Err(Conflict {
                    kind: "schema",
                    name: name.clone(),
                    first,
                    second: (*owner).to_owned(),
                });
            }
            schemas.insert(name.clone(), schema.clone());
            schema_owner.insert(name.clone(), Value::String((*owner).to_owned()));
        }
    }
    Ok(json!({
        "openapi": "3.1.0",
        "info": {"title": TITLE, "version": VERSION},
        "paths": paths,
        "components": {"schemas": schemas},
    }))
}

/// The document the API serves, merged once.
pub static DOCUMENT: LazyLock<Result<Value, Conflict>> =
    LazyLock::new(|| merge(&[parts(), added()].concat()));

/// The document as the bytes FastAPI's `JSONResponse` writes: compact, non-ASCII as is.
static DOCUMENT_BYTES: LazyLock<Vec<u8>> = LazyLock::new(|| match &*DOCUMENT {
    Ok(doc) => serde_json::to_vec(doc).unwrap_or_default(),
    Err(_) => Vec::new(),
});

/// The three public routes FastAPI adds on its own. They take GET and HEAD.
pub fn router() -> Router {
    Router::new()
        .route(OPENAPI_PATH, get(openapi_json))
        .route(DOCS_PATH, get(swagger_ui))
        .route(OAUTH2_REDIRECT_PATH, get(oauth2_redirect))
}

async fn openapi_json() -> Response {
    if let Err(conflict) = &*DOCUMENT {
        tracing::error!(error = %conflict, "api.openapi_conflict");
        return heimdall_evidence::file_response::internal_error();
    }
    with_type(DOCUMENT_BYTES.clone(), "application/json")
}

async fn swagger_ui() -> Response {
    with_type(include_str!("../data/swagger_ui.html").as_bytes().to_vec(), "text/html; charset=utf-8")
}

async fn oauth2_redirect() -> Response {
    with_type(
        include_str!("../data/swagger_oauth2_redirect.html").as_bytes().to_vec(),
        "text/html; charset=utf-8",
    )
}

fn with_type(body: Vec<u8>, content_type: &'static str) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}
