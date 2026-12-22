//! A seeded case on the test Postgres, the crate's routes over it, and the check of an answer against
//! the crate's part of the OpenAPI document.
#![allow(clippy::unwrap_used, dead_code)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_store::Database;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

pub struct Seed {
    pub pool: PgPool,
    pub results: u32,
}

impl Seed {
    pub async fn case(&self, id: &str) {
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Harbour fire')"#)
            .bind(id)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// `derived_from` names the original, `run` the run that saved it.
    pub async fn item(
        &self,
        sha: &str,
        mime: &str,
        at: &str,
        origin: &str,
        run: Option<&str>,
        parent: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin,
                                        adapter, run_id, derived_from_sha256)
             VALUES ($1, 'c1', 1, $2, $1 || '.bin', $3::text::timestamptz, $4,
                     (SELECT adapter FROM jobs.adapter_run WHERE id = $5), $5, $6)",
        )
        .bind(sha)
        .bind(mime)
        .bind(at)
        .bind(origin)
        .bind(run)
        .bind(parent)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    pub async fn delete(&self, sha: &str) {
        sqlx::query(
            "UPDATE evidence.item SET deleted_at = now(), tombstone_reason = 'test' WHERE sha256 = $1",
        )
        .bind(sha)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// A run `id` of `adapter`, in a job of its own (`j-<id>`).
    pub async fn run(&self, id: &str, adapter: &str, investigation: Option<&str>, input: Value) {
        sqlx::query(
            "INSERT INTO jobs.job (id, case_id, input, investigation_id) VALUES ('j-' || $1, 'c1', '{}', $2)",
        )
        .bind(id)
        .bind(investigation)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue)
             VALUES ($1, 'j-' || $1, $2, '1', 'h', $3, 'succeeded', 'http')",
        )
        .bind(id)
        .bind(adapter)
        .bind(input)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Results get ids in the order they are stored, as the real ones do.
    pub async fn result(&mut self, run: &str, kind: &str, payload: Value) -> String {
        self.results += 1;
        let id = format!("r{:03}", self.results);
        sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
            .bind(&id)
            .bind(run)
            .bind(kind)
            .bind(payload)
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    pub async fn investigation(&self, id: &str, subject: &str, kind: &str) {
        sqlx::query(
            "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, budget)
             VALUES ($1, 'c1', $2, $3, '{}')",
        )
        .bind(id)
        .bind(subject)
        .bind(kind)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    pub async fn clue(&self, id: &str, investigation: &str, status: &str, constraints: Value) {
        sqlx::query(
            "INSERT INTO geoint.clue (id, investigation_id, type, summary, origin, status, constraints)
             VALUES ($1, $2, 'event_banner', 'A dated banner', 'operator', $3, $4)",
        )
        .bind(id)
        .bind(investigation)
        .bind(status)
        .bind(constraints)
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

pub async fn get(db: Database, uri: &str) -> (u16, Value) {
    send(db, "GET", uri, None).await
}

pub async fn send(db: Database, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let app: Router = Router::new().nest("/api", heimdall_timeline::router()).with_state(State(db));
    let request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = app.oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

/// Holds `answer` to the document's schema `name`.
pub fn conforms(name: &str, answer: &Value) {
    let schema = json!({"$ref": format!("#/components/schemas/{name}")});
    check(&heimdall_timeline::routes::openapi(), &schema, answer, "answer");
}

/// Checks `value` against a schema of the document: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return check(document, wanted.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value} isn't one of {values:?}");
    }
    match schema["type"].as_str().unwrap_or_else(|| panic!("{at}: a schema without a type")) {
        "null" => assert!(value.is_null(), "{at}"),
        "integer" => assert!(value.is_i64(), "{at}: {value}"),
        "number" => assert!(value.is_number(), "{at}: {value}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => {
            for (n, v) in value.as_array().unwrap().iter().enumerate() {
                check(document, &schema["items"], v, &format!("{at}[{n}]"));
            }
        }
        "object" => {
            let fields = value.as_object().unwrap();
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, v) in fields {
                let field = schema["properties"]
                    .get(name)
                    .unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}
