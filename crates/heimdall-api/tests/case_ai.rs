//! Case summaries and next-step suggestions through the API, the job runner and the statement store
//! (08 §3 AI; AI-003, AI-004, AI-002): `tests/integration/test_ai_summary.py` ported. The model is a
//! scripted `FakeProvider`: no network. Needs the test Postgres and Redis.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::registry::Registry;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary,
};
use heimdall_ai::testing::{FakeProvider, fixed_providers};
use heimdall_api::AppState;
use heimdall_core::config::Settings;
use heimdall_core::ids::new_id;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Enqueuer, PgEnqueuer, queue};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const SITE: &str = "https://northwind-shipping.example/";

static LOOKUP_META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    AdapterMeta::from_toml(
        r#"
name = "test_lookup"
version = "1.0.0"
kind = "api"
title = "Site lookup"
source_key = "test"
[pivot]
Url = "url"
[egress]
default_route = "direct"
"#,
    )
    .unwrap()
});

struct LookupInput {
    url: String,
}

impl AdapterInput for LookupInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        match raw["url"].as_str() {
            Some(url) => Ok(Self { url: url.to_owned() }),
            None => Err(vec![InputError::at("url", "Field required")]),
        }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {"url": {"title": "Url", "type": "string"}},
            "required": ["url"], "title": "LookupInput", "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"url": self.url}))
    }
}

/// A pivot target that does nothing: it takes an entity's URL (GRAPH-007).
struct Lookup;

#[async_trait]
impl Adapter for Lookup {
    type Input = LookupInput;

    fn meta(&self) -> &AdapterMeta {
        &LOOKUP_META
    }

    async fn run(&self, _ctx: &dyn RunContext, _input: LookupInput) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary { message: "looked".to_owned(), ..RunSummary::default() })
    }
}

struct Api {
    app: Router,
    model: Arc<FakeProvider>,
    session: String,
    csrf: String,
    worker: tokio::task::JoinHandle<()>,
    _test_db: TestDatabase,
    _dir: tempfile::TempDir,
}

impl Drop for Api {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

async fn api() -> Option<Api> {
    let test_db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url.clone()).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let environ = [
        ("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_MAP__DIR", dir.path().join("map").to_string_lossy().into_owned()),
        ("HEIMDALL_REDIS_URL", url),
        ("HEIMDALL_EGRESS__ROUTES", r#"{"direct":{}, "vpn":{}}"#.to_owned()),
    ];
    let settings = Settings::from_vars(environ).unwrap();
    std::fs::create_dir_all(&settings.evidence_dir).unwrap();
    let db = test_db.runtime();

    // An operator and a signed-in session, as the login route leaves them.
    let mut tx = db.begin().await.unwrap();
    let new = heimdall_auth::service::create_operator(&mut tx, "operator", "correct horse battery staple")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (session, csrf) = (new_id(), new_id());
    sqlx::query("INSERT INTO core.session (token_hash, operator_id, csrf_token, last_seen_at) VALUES ($1, $2, $3, now())")
        .bind(hex::encode(Sha256::digest(session.as_bytes())))
        .bind(&new.operator.id)
        .bind(&csrf)
        .execute(db.pool())
        .await
        .unwrap();

    let registry = Registry::new(
        vec![
            Arc::new(heimdall_adapters::ai_extract::adapter()),
            Arc::new(heimdall_adapters::ai_summary::adapter()),
            Arc::new(heimdall_adapters::ai_suggest::adapter()),
            Arc::new(Lookup),
        ],
        &[],
    )
    .unwrap();
    let store = FilesystemBlobStore::new(&settings.evidence_dir).unwrap();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
    let state = AppState::new(
        settings,
        db.clone(),
        redis.clone(),
        client,
        store.clone(),
        registry,
        enqueuer.clone(),
        Arc::new(RedisTileRequester::new(redis.clone())),
    );
    let mut model = FakeProvider::default();
    model.model = "claude-test".to_owned();
    let model = Arc::new(model);
    let hosted = model.clone();
    let deps = Deps {
        db,
        redis,
        store,
        registry: state.registry.clone(),
        settings: state.settings.clone(),
        enqueuer,
        browsers: None,
        providers: Some(Arc::new(move || {
            let hosted = hosted.clone();
            Box::pin(async move { Ok(fixed_providers(Some(hosted), None)) })
        })),
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    let worker = tokio::spawn(async move {
        let queues = ["default".to_owned(), "ai".to_owned()];
        loop {
            let claim = match deps.db.acquire().await {
                Ok(mut conn) => queue::claim_next(&mut conn, &queues, "test-worker").await.ok().flatten(),
                Err(_) => None,
            };
            match claim {
                Some(claim) => {
                    let _ = execute_run(&deps, &claim.run_id).await;
                }
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    });
    Some(Api { app: heimdall_api::app(state), model, session, csrf, worker, _test_db: test_db, _dir: dir })
}

impl Api {
    async fn send(&self, method: &str, path: &str, content_type: &str, body: Vec<u8>) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "testserver")
            .header("cookie", format!("heimdall_session={}", self.session))
            .header("x-csrf-token", &self.csrf)
            .header("content-type", content_type)
            .body(Body::from(body))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.send("GET", path, "application/json", Vec::new()).await;
        assert_eq!(status, 200, "{path}: {body}");
        body
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send("POST", path, "application/json", body.to_string().into_bytes()).await
    }

    async fn created(&self, path: &str, body: Value) -> Value {
        let (status, body) = self.post(path, body).await;
        assert_eq!(status, 201, "{path}: {body}");
        body
    }

    /// Starts the job `path` makes and waits for it to succeed.
    async fn run_job(&self, path: &str, body: Value) -> String {
        let (status, started) = self.post(path, body).await;
        assert_eq!(status, 202, "{path}: {started}");
        let id = started["job_id"].as_str().or_else(|| started["id"].as_str()).unwrap().to_owned();
        for _ in 0..400 {
            let job = self.get(&format!("/api/jobs/{id}")).await;
            match job["status"].as_str().unwrap() {
                "succeeded" => return id,
                "failed" | "partial" | "cancelled" => panic!("{path}: {job}"),
                _ => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
        panic!("{path}: the job didn't finish");
    }

    async fn case(&self) -> String {
        let made = self.created("/api/cases", json!({"title": "Morning Star ownership"})).await;
        made["id"].as_str().unwrap().to_owned()
    }

    /// A company with a website (the operator's), a note about it, and an extraction whose proposal
    /// is never accepted.
    async fn seed(&self, case_id: &str) -> Value {
        let company = self
            .created(
                &format!("/api/cases/{case_id}/entities"),
                json!({"schema": "Company",
                       "properties": {"name": ["Northwind Shipping Ltd"], "website": [SITE]}}),
            )
            .await;
        self.created(
            &format!("/api/cases/{case_id}/notes"),
            json!({"body_md": "Registry lookup pending for Northwind.", "entity_id": company["id"]}),
        )
        .await;
        let upload = "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"t.txt\"\r\n\
                      Content-Type: text/plain\r\n\r\nBob Hiddenfield was seen at the harbour.\r\n--B--\r\n";
        let (status, evidence) = self
            .send(
                "POST",
                &format!("/api/cases/{case_id}/evidence"),
                "multipart/form-data; boundary=B",
                upload.into(),
            )
            .await;
        assert_eq!(status, 201, "{evidence}");
        let bob = json!({"prop": "name", "value": "Bob Hiddenfield", "quote": "Bob Hiddenfield was seen"});
        self.reply(&json!({"entities": [{"ref": "e1", "type": "Person", "properties": [bob], "links": []}]}));
        self.run_job(
            &format!("/api/cases/{case_id}/ai/extract"),
            json!({"evidence_sha256": evidence["sha256"]}),
        )
        .await;
        company
    }

    fn reply(&self, reply: &Value) {
        self.model.push_replies([reply.to_string()]);
    }
}

fn only(value: &Value) -> &Value {
    let items = value.as_array().unwrap();
    assert_eq!(items.len(), 1, "{value}");
    &items[0]
}

#[tokio::test]
async fn ai003_ai002_summary_cites_live_statements_and_notes() {
    let Some(api) = api().await else { return };
    let case_id = api.case().await;
    let company = api.seed(&case_id).await;
    let path = format!("/api/cases/{case_id}/ai/summary");
    assert_eq!(api.get(&path).await, json!({"latest": null, "pending_job_id": null}));
    api.reply(&json!({
        "sections": [{"title": "Companies", "points": [
            {"text": "Northwind Shipping Ltd runs a website.", "facts": ["F1", "F2"]},
            {"text": "Bob Hiddenfield works there.", "facts": ["F9"]},
        ]}],
        "open_questions": [{"text": "Who directs Northwind?", "facts": ["N1"]}],
    }));
    let job_id = api.run_job(&path, json!({"focus": "the company"})).await;
    let prompts = api.model.prompts();
    let prompt = prompts.last().unwrap();
    assert_eq!(prompt.id, "case_summary.v1");
    for part in ["Northwind Shipping Ltd", SITE, "Registry lookup pending", "the company"] {
        assert!(prompt.user.contains(part), "{part}");
    }
    assert!(!prompt.user.contains("Hiddenfield")); // an open proposal isn't a finding (AI-001)

    let body = api.get(&path).await;
    let latest = &body["latest"];
    assert!(body["pending_job_id"].is_null());
    assert_eq!(latest["job_id"], job_id);
    assert_eq!(latest["model"], "claude-test");
    assert_eq!(latest["prompt"], "case_summary.v1");
    assert_eq!(latest["focus"], "the company");
    // The point citing nothing the case file holds is dropped.
    let point = only(&only(&latest["sections"])["points"]);
    assert_eq!(point["text"], "Northwind Shipping Ltd runs a website.");
    let statements: Vec<&Value> =
        company["statements"].as_array().unwrap().iter().map(|s| &s["id"]).collect();
    let citations = point["citations"].as_array().unwrap();
    assert!(!citations.is_empty());
    for c in citations {
        assert_eq!(c["entity_id"], company["id"]);
        assert!(statements.contains(&&c["statement_id"]), "{c}");
        assert_eq!(c["source"], "operator");
        assert!(c["evidence_sha256"].is_null());
    }
    let cited = &only(&latest["open_questions"])["citations"][0];
    assert!(cited["note_id"].is_string());
    assert_eq!(cited["entity_id"], company["id"]);
    assert!(latest["dropped"].as_array().unwrap().iter().any(|d| d.as_str().unwrap().contains("F9")));
}

#[tokio::test]
async fn ai004_suggestions_offer_unrun_pivots_and_start_in_one_click() {
    let Some(api) = api().await else { return };
    let case_id = api.case().await;
    api.seed(&case_id).await;
    let path = format!("/api/cases/{case_id}/ai/suggestions");
    api.reply(&json!({
        "suggestions": [{"option": "P1", "why": "The site may name directors.", "facts": ["N1"]}],
    }));
    api.run_job(&path, json!({})).await;
    let prompts = api.model.prompts();
    assert_eq!(prompts.last().unwrap().id, "suggest_pivots.v1");
    assert!(prompts.last().unwrap().user.contains(&format!("P1 Site lookup on Url {SITE}")));

    let body = api.get(&path).await;
    let s = only(&body["latest"]["suggestions"]);
    assert_eq!(s["adapter"], "test_lookup");
    assert_eq!(s["input"], json!({"url": SITE}));
    assert_eq!(s["enabled"], true);
    assert!(s["off_reason"].is_null() && s["started_job_id"].is_null() && s["started_status"].is_null());
    assert_eq!(s["caption"], "Northwind Shipping Ltd");
    assert!(s["citations"][0]["note_id"].is_string());

    // One click: the suggestion's input starts the job as it stands, and the suggestion shows it.
    let started = api
        .run_job(
            &format!("/api/cases/{case_id}/jobs"),
            json!({"adapters": [s["adapter"]], "input": s["input"]}),
        )
        .await;
    let body = api.get(&path).await;
    let s = only(&body["latest"]["suggestions"]);
    assert_eq!(s["started_job_id"], started);
    assert_eq!(s["started_status"], "succeeded");

    // The run has happened, so nothing is left on offer: the model isn't asked again.
    let asked = api.model.prompts().len();
    api.run_job(&path, json!({})).await;
    assert_eq!(api.model.prompts().len(), asked);
    let latest = &api.get(&path).await["latest"];
    assert_eq!(latest["suggestions"], json!([]));
    assert_eq!(latest["options"], 0);
}

#[tokio::test]
async fn ai003_ai004_refused_when_ai_is_off_and_for_a_bad_focus() {
    let Some(api) = api().await else { return };
    let case_id = api.case().await;
    let long = "x".repeat(501);
    for (body, message) in [
        (json!([]), "Input should be a valid dictionary or object to extract fields from"),
        (json!({"focus": 3}), "Input should be a valid string"),
        (json!({"focus": long}), "String should have at most 500 characters"),
    ] {
        let (status, problem) = api.post(&format!("/api/cases/{case_id}/ai/summary"), body).await;
        assert_eq!(status, 422);
        assert!(problem.to_string().contains(message), "{problem}");
    }
    let (status, _) = api
        .send(
            "PATCH",
            &format!("/api/cases/{case_id}"),
            "application/json",
            json!({"llm_policy": "disabled"}).to_string().into_bytes(),
        )
        .await;
    assert_eq!(status, 200);
    for name in ["summary", "suggestions"] {
        assert_eq!(api.post(&format!("/api/cases/{case_id}/ai/{name}"), json!({})).await.0, 409);
        assert_eq!(api.post(&format!("/api/cases/nope/ai/{name}"), json!({})).await.0, 404);
        let missing = api.send("GET", &format!("/api/cases/nope/ai/{name}"), "", Vec::new()).await;
        assert_eq!(missing.0, 404);
    }
}
