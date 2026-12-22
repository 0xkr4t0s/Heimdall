//! The routes over a real database, with the real adapters in the registry. Nothing runs them: the tests
//! write what a run found, as a worker would. Every answer is held to the crate's OpenAPI part.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::Registry;
use heimdall_ftm::Props;
use heimdall_graph::service::{Source, WriteOptions, write_entity};
use heimdall_jobs::models::new_id;
use heimdall_jobs::{Enqueuer, PgEnqueuer};
use heimdall_nearby::{NearbyState, router};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use tower::ServiceExt;

pub struct Env {
    pub test: TestDatabase,
    pub db: Database,
    pub redis: ConnectionManager,
    pub registry: Arc<Registry>,
}

/// `None` without the test Postgres. FIRMS has its key; Global Fishing Watch's is missing.
pub async fn env() -> Option<Env> {
    let test = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let keys = [("HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY".to_owned(), "x".to_owned())];
    let registry = heimdall_adapters::registry(&keys).unwrap();
    let env = Env { db: test.runtime(), test, redis, registry: Arc::new(registry) };
    for (id, title) in [("A", "The harbour"), ("B", "The other case")] {
        env.run(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#, &[id, title]).await;
    }
    Some(env)
}

impl Env {
    /// A statement whose arguments are all text.
    pub async fn run(&self, sql: &'static str, args: &[&str]) {
        let mut query = sqlx::query(sql);
        for arg in args {
            query = query.bind((*arg).to_owned());
        }
        query.execute(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    pub async fn call(&self, method: &str, uri: &str, body: Option<&Value>) -> (u16, Value) {
        let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(self.db.clone()));
        let state = NearbyState {
            db: self.db.clone(),
            redis: self.redis.clone(),
            registry: self.registry.clone(),
            enqueuer,
        };
        let app: Router = Router::new().nest("/api", router(state));
        let request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let sent = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let answer = app.oneshot(request.body(sent).unwrap()).await.unwrap();
        let status = answer.status().as_u16();
        let bytes = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        let answer: Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("{status}: {}", String::from_utf8_lossy(&bytes)));

        let document = heimdall_nearby::routes::openapi();
        let path = match uri.split('/').collect::<Vec<_>>().as_slice() {
            ["", "api", "cases", _, "nearby"] => "/api/cases/{case_id}/nearby",
            ["", "api", "nearby", _] => "/api/nearby/{job_id}",
            _ => uri,
        };
        let operation = &document["paths"][path][method.to_lowercase()];
        let documented = &operation["responses"][status.to_string()];
        assert!(documented.is_object(), "{method} {uri} gives {status}, which isn't documented: {answer}");
        if status < 300 {
            if let Some(body) = body {
                let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
                fits(&document, schema, body, "request").unwrap();
            }
            fits(&document, &documented["content"]["application/json"]["schema"], &answer, "answer").unwrap();
        }
        (status, answer)
    }

    /// What is held about a place and a window.
    pub async fn held(&self, question: &Value) -> Value {
        let (status, answer) = self.call("POST", "/api/nearby", Some(question)).await;
        assert_eq!(status, 200, "{answer}");
        answer
    }

    /// An earlier run of `adapter` in a case, and its results, each with evidence of its own.
    pub async fn earlier(&self, case: &str, adapter: &str, kind: &str, payloads: &[Value]) -> String {
        let (job, run) = (new_id(), new_id());
        self.run(
            "INSERT INTO jobs.job (id, case_id, input, status) VALUES ($1, $2, '{}', 'succeeded')",
            &[&job, case],
        )
        .await;
        self.run(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue)
             VALUES ($1, $2, $3, '1', 'h', '{}', 'succeeded', 'http')",
            &[&run, &job, adapter],
        )
        .await;
        for payload in payloads {
            self.result(case, &run, kind, payload).await;
        }
        run
    }

    /// Writes a result, and the evidence it names.
    pub async fn result(&self, case: &str, run: &str, kind: &str, payload: &Value) {
        if let Some(sha) = payload["evidence_sha256"].as_str() {
            self.run(
                "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin)
                 VALUES ($1, $2, 1, 'application/json', now(), 'adapter') ON CONFLICT DO NOTHING",
                &[sha, case],
            )
            .await;
        }
        self.run(
            "INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4::jsonb)",
            &[&new_id(), run, kind, &payload.to_string()],
        )
        .await;
    }

    /// Ends a run of a job, as the worker does.
    pub async fn end(&self, job: &str, adapter: &str, status: &str, word: &str) -> String {
        let (id,): (String,) =
            sqlx::query_as("SELECT id FROM jobs.adapter_run WHERE job_id = $1 AND adapter = $2")
                .bind(job)
                .bind(adapter)
                .fetch_one(self.db.pool())
                .await
                .unwrap();
        let failed = if status == "failed" { word } else { "" };
        self.run(
            "UPDATE jobs.adapter_run SET status = $2, error_message = nullif($3, ''), finished_at = now()
             WHERE id = $1",
            &[&id, status, failed],
        )
        .await;
        let payload = json!({"status": status, "summary": word}).to_string();
        self.run(
            "INSERT INTO jobs.run_event (job_id, run_id, type, payload) VALUES ($1, $2, 'run_status', $3::jsonb)",
            &[job, &id, &payload],
        )
        .await;
        id
    }

    pub async fn entity(&self, case: &str, schema: &str, pairs: &[(&str, &str)]) -> String {
        let mut props = Props::new();
        for (name, value) in pairs {
            props.set(*name, [*value]);
        }
        let mut tx = self.db.begin().await.unwrap();
        let written =
            write_entity(&mut tx, case, schema, &props, &Source::operator(), WriteOptions::default()).await;
        let id = written.unwrap().entity.id;
        tx.commit().await.unwrap();
        id
    }

    /// A photo saved at `saved`; its file says when it was taken, if that is known.
    pub async fn photo(
        &self,
        case: &str,
        sha: &str,
        saved: &str,
        taken: Option<&str>,
        gps: Option<(f64, f64)>,
    ) {
        self.run(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin)
             VALUES ($1, $2, 1, 'image/jpeg', 'quay.jpg', $3::text::timestamptz, 'upload')",
            &[sha, case, saved],
        )
        .await;
        let tag = "ExifIFD:DateTimeOriginal";
        let stamp =
            taken.map(|at| json!({"tag": tag, "role": "created", "raw": "x", "iso": at, "zone": "explicit"}));
        let payload = json!({
            "media_sha256": sha, "evidence": {},
            "timestamps": stamp.iter().collect::<Vec<_>>(),
            "created": stamp.as_ref().map(|_| json!({"tag": tag})),
            "gps": gps.map(|(lat, lon)| json!({"latitude": lat, "longitude": lon, "altitude_m": null, "source": "x"})),
        });
        self.earlier(case, "media_metadata", "MediaMetadata", &[payload]).await;
    }
}

/// `state` and `hits` of each source.
pub fn states(answer: &Value) -> Vec<(String, String, u64)> {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let sources = answer["sources"].as_array().unwrap();
    sources.iter().map(|s| (text(&s["source"]), text(&s["state"]), s["hits"].as_u64().unwrap())).collect()
}

pub fn source<'a>(answer: &'a Value, name: &str) -> &'a Value {
    answer["sources"].as_array().unwrap().iter().find(|s| s["source"] == name).unwrap()
}

pub fn hits<'a>(answer: &'a Value, source: &str) -> Vec<&'a Value> {
    answer["hits"].as_array().unwrap().iter().filter(|h| h["source"] == source).collect()
}

/// Whether `value` is as a schema of the document says: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn fits(document: &Value, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return fits(document, &document["components"]["schemas"][name], value, at);
    }
    if let Some(options) = schema["anyOf"].as_array() {
        let tried: Vec<_> = options.iter().map(|option| fits(document, option, value, at)).collect();
        if tried.iter().any(Result::is_ok) {
            return Ok(());
        }
        return Err(tried.into_iter().filter_map(Result::err).collect::<Vec<_>>().join("; "));
    }
    let wrong = || Err(format!("{at}: {value} isn't {schema}"));
    if schema["enum"].as_array().is_some_and(|values| !values.contains(value)) {
        return wrong();
    }
    let fits = match schema["type"].as_str() {
        Some("null") => value.is_null(),
        Some("integer") => value.is_i64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("array") => {
            let Some(list) = value.as_array() else { return wrong() };
            for (n, v) in list.iter().enumerate() {
                fits(document, &schema["items"], v, &format!("{at}[{n}]"))?;
            }
            true
        }
        Some("object") => {
            let Some(object) = value.as_object() else { return wrong() };
            if let Some(properties) = schema["properties"].as_object() {
                for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if !object.contains_key(name) {
                        return Err(format!("{at}: no {name}"));
                    }
                }
                for (name, v) in object {
                    let Some(property) = properties.get(name) else {
                        return Err(format!("{at}: {name} isn't documented"));
                    };
                    fits(document, property, v, &format!("{at}.{name}"))?;
                }
            }
            true
        }
        _ => return Err(format!("{at}: a schema this check can't read: {schema}")),
    };
    if fits { Ok(()) } else { wrong() }
}
