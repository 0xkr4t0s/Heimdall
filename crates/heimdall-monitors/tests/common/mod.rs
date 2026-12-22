//! Monitors on a real database, with stand-ins for the watched adapters: they take any `query`, and
//! the tests write what their runs found, as a worker would.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, InputError, Registry, RunContext,
    RunSummary,
};
use heimdall_http::FieldError;
use heimdall_jobs::service::{JobRequest, StagedJob, stage_job};
use heimdall_jobs::{Enqueuer, JobError, PgEnqueuer};
use heimdall_monitors::engine::Tick;
use heimdall_monitors::routes::{MonitorsState, router};
use heimdall_monitors::{Engine, MediaRecipe};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;

pub struct AnyQuery(Value);

impl AdapterInput for AnyQuery {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        match raw.get("query").and_then(Value::as_str) {
            Some(_) => Ok(Self(raw.clone())),
            None => Err(vec![InputError::at("query", "Field required")]),
        }
    }

    fn json_schema() -> Value {
        json!({"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]})
    }

    fn dump(&self) -> Option<Value> {
        Some(self.0.clone())
    }
}

struct Stand(AdapterMeta);

#[async_trait]
impl Adapter for Stand {
    type Input = AnyQuery;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, _: &dyn RunContext, _: AnyQuery) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }

    fn noisy(&self, input: &AnyQuery) -> bool {
        input.0.get("loud").and_then(Value::as_bool).unwrap_or(false)
    }
}

fn stand(name: &str, source: &str, queue: &str, enabled: bool) -> Arc<dyn DynAdapter> {
    let toml = format!(
        "name = '{name}'\nversion = '1.0.0'\nkind = 'api'\ntitle = '{name}'\ninputs = []\noutputs = []\n\
         source_key = '{source}'\nqueue = '{queue}'\nenabled_by_default = {enabled}\n"
    );
    Arc::new(Stand(AdapterMeta::from_toml(&toml).unwrap()))
}

/// Stands in for the `new_video` recipe: a job of one run. It refuses the evidence `refused`.
struct Recipe<'a>(&'a Registry);

#[async_trait]
impl MediaRecipe for Recipe<'_> {
    async fn stage(
        &self,
        conn: &mut PgConnection,
        case_id: &str,
        input: Map<String, Value>,
        geolocate: bool,
    ) -> Result<StagedJob, JobError> {
        let refused = input.get("evidence_sha256") == Some(&json!("refused"));
        let mut request = JobRequest {
            case_id: case_id.to_owned(),
            adapters: vec!["demo_echo".to_owned()],
            input,
            recipe: Some("new_video".to_owned()),
            actor: Some("system".to_owned()),
            ..JobRequest::default()
        };
        request.input.insert("query".to_owned(), json!("x"));
        request.input.insert("geolocate".to_owned(), json!(geolocate));
        let staged = stage_job(conn, self.0, &request).await?;
        // After writing, so that what it wrote has to be undone.
        if refused { Err(JobError::refused(409, "the file is deleted")) } else { Ok(staged) }
    }
}

pub struct Env {
    pub test: TestDatabase,
    pub db: Database,
    pub redis: ConnectionManager,
    pub registry: Arc<Registry>,
    pub enqueuer: Arc<dyn Enqueuer>,
}

/// `None` without the test Postgres.
pub async fn env() -> Option<Env> {
    let test = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let registry = Registry::new(
        vec![
            stand("capture_channel", "channels", "default", true),
            stand("web_search", "web", "browser", true),
            stand("fact_google", "google", "default", true),
            stand("ti_rdap", "rdap", "default", true),
            stand("ti_crtsh", "crtsh", "default", true),
            stand("ti_dns", "dns", "default", true),
            stand("inv_username", "maigret", "default", true),
            stand("demo_echo", "demo", "default", true),
        ],
        &[],
    )
    .unwrap();
    let db = test.runtime();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
    let env = Env { test, db, redis, registry: Arc::new(registry), enqueuer };
    env.sql(r#"INSERT INTO core."case" (id, title) VALUES ('CASE', 'The harbour')"#).await;
    Some(env)
}

/// The one recipe there is: `echo`, which needs a `query` and takes a `depth`.
fn check_recipe(name: &str, input: &Map<String, Value>, taken: &[&str]) -> Option<Vec<FieldError>> {
    if name != "echo" {
        return None;
    }
    let given = |field: &str| input.contains_key(field) || taken.contains(&field);
    let mut errors = Vec::new();
    if !given("query") {
        errors.push(FieldError::new(["query"], "Field required"));
    }
    if given("place") {
        errors.push(FieldError::new(["place"], "echo has no such field"));
    }
    Some(errors)
}

pub fn hit(url: &str) -> Value {
    json!({"canonical_url": url, "url": url, "title": format!("Page {url}"), "rank": 1, "evidence_sha256": "ab"})
}

impl Env {
    pub async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    /// One text value.
    pub async fn text(&self, sql: &'static str) -> String {
        let value: Option<String> =
            sqlx::query_scalar(sql).fetch_one(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        value.unwrap_or_default()
    }

    pub async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
        let state = MonitorsState {
            db: self.db.clone(),
            redis: self.redis.clone(),
            registry: self.registry.clone(),
            enqueuer: self.enqueuer.clone(),
            check_recipe,
        };
        let app: Router = Router::new().nest("/api", router(state));
        let mut request = Request::builder().method(method).uri(uri);
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let answer = app.oneshot(request.body(body).unwrap()).await.unwrap();
        let status = answer.status().as_u16();
        let bytes = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub async fn adapter_off(&self, name: &str) {
        let mut conn = self.db.acquire().await.unwrap();
        heimdall_jobs::adapter_state::set_adapter_override(&mut conn, name, Some(false), None).await.unwrap();
    }

    /// Creates a monitor through the route; its id.
    pub async fn watch(&self, name: &str, adapter: &str) -> String {
        let body = json!({"case_id": "CASE", "name": name, "adapter": adapter, "input": {"query": name},
                          "every_s": 3600});
        let (status, answer) = self.call("POST", "/api/monitors", Some(body)).await;
        assert_eq!(status, 201, "{answer}");
        answer["id"].as_str().unwrap().to_owned()
    }

    pub async fn monitor(&self, id: &str) -> Value {
        let (_, answer) = self.call("GET", "/api/monitors", None).await;
        let items = answer["items"].as_array().unwrap();
        items.iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("no monitor {id}")).clone()
    }

    pub async fn alerts(&self) -> Vec<Value> {
        let (status, answer) = self.call("GET", "/api/alerts", None).await;
        assert_eq!(status, 200, "{answer}");
        answer["items"].as_array().unwrap().clone()
    }

    pub async fn tick(&self, now: OffsetDateTime) -> Tick {
        let engine = Engine {
            db: &self.db,
            redis: &self.redis,
            registry: &self.registry,
            enqueuer: self.enqueuer.as_ref(),
            media: Some(&Recipe(&self.registry)),
        };
        engine.tick(now).await.unwrap()
    }

    /// Ends the check in flight as a worker would.
    pub async fn end(&self, id: &str, status: &str, error: Option<(&str, &str)>, results: &[(&str, Value)]) {
        let job = self.monitor(id).await["job_id"].as_str().expect("a check in flight").to_owned();
        let (class, message) = error.unzip();
        let run: String = sqlx::query_scalar(
            "UPDATE jobs.adapter_run SET status = $2, error_class = $3, error_message = $4, finished_at = now()
             WHERE job_id = $1 RETURNING id",
        )
        .bind(&job)
        .bind(status)
        .bind(class)
        .bind(message)
        .fetch_one(self.db.pool())
        .await
        .unwrap();
        for (kind, payload) in results {
            sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
                .bind(heimdall_jobs::models::new_id())
                .bind(&run)
                .bind(kind)
                .bind(payload)
                .execute(self.db.pool())
                .await
                .unwrap();
        }
        sqlx::query("UPDATE jobs.job SET status = $2, finished_at = now() WHERE id = $1")
            .bind(&job)
            .bind(status)
            .execute(self.db.pool())
            .await
            .unwrap();
    }

    /// Ends the check in flight with these pages.
    pub async fn found(&self, id: &str, urls: &[&str]) {
        let results: Vec<(&str, Value)> = urls.iter().map(|u| ("WebSearchHit", hit(u))).collect();
        self.end(id, "succeeded", None, &results).await;
    }

    pub async fn failed(&self, id: &str, class: &str) {
        self.end(id, "failed", Some((class, "the reason")), &[]).await;
    }
}

pub fn hours(n: i64) -> Duration {
    Duration::hours(n)
}

/// Checks an answer against the crate's OpenAPI part: every required key, and none it doesn't name.
pub fn documented(schema: &str, value: &Value) {
    let document = heimdall_monitors::routes::openapi();
    let schema = &document["components"]["schemas"][schema];
    let properties = schema["properties"].as_object().unwrap();
    let value = value.as_object().unwrap();
    for name in schema["required"].as_array().unwrap() {
        assert!(value.contains_key(name.as_str().unwrap()), "no {name}");
    }
    for name in value.keys() {
        assert!(properties.contains_key(name), "{name} is not documented");
    }
    for (name, property) in properties {
        if let (Some(reference), Some(items)) = (property["items"]["$ref"].as_str(), value.get(name)) {
            for item in items.as_array().unwrap() {
                documented(reference.rsplit('/').next().unwrap(), item);
            }
        }
    }
}
