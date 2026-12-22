//! The agent's routes against the Python API's own answers (docs/08 §8 rule 2): every geoint
//! exchange of the API recording (`heimdall-contract`, card R7) is replayed, in order, on the
//! investigation routes (`heimdall_geoint::router`) and the agent's routes, both with this crate's
//! runtime and inside the security headers, as `heimdall-api` serves them, and every answer must be
//! the recorded one.
//!
//! The recording was made with the reference's real adapters, which this crate doesn't have: the
//! tools the recorded tool box offered are registered here as stand-ins with the same names, titles
//! and input schemas (read from that answer). The agent adapter (`ai_geolocate`) was not installed
//! there and isn't here, so starting a round is refused the same way. Case creation and the image
//! upload are played by inserting their rows.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::FromRef;
use axum::http::Request;
use axum::middleware::from_fn;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, InputError, Registry, RunContext,
    RunSummary,
};
use heimdall_agent::{AgentRoutes, AgentRuntime};
use heimdall_contract::json::Json;
use heimdall_contract::recording::{RequestBody, Response as Recorded, ResponseBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_core::config::Settings;
use heimdall_geoint::GeointRoutes;
use heimdall_http::security::security_headers;
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use redis::aio::ConnectionManager;
use regex::Regex;
use serde_json::{Value, json};
use tower::ServiceExt;

static RECORDING: LazyLock<Recording> = LazyLock::new(|| Recording::bundled().unwrap());

fn recorded_json(response: &Recorded) -> &Json {
    match &response.body {
        ResponseBody::Json(json) => json,
        _ => panic!("a JSON answer"),
    }
}

/// The tools the recorded `GET .../tools` offered: `{tool, title, approval, input_schema}`.
static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let exchange = RECORDING.exchanges.iter().find(|e| e.name == "geoint/tools").unwrap();
    let answer: Value = serde_json::from_str(&recorded_json(&exchange.response).to_string()).unwrap();
    answer["tools"].as_array().unwrap().clone()
});

/// A stand-in for the `I`th recorded tool: its name, title and input schema; any object is input.
#[derive(Debug, Clone)]
struct AnyIn<const I: usize>;

impl<const I: usize> AdapterInput for AnyIn<I> {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        if raw.is_object() {
            Ok(Self)
        } else {
            Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")])
        }
    }

    fn json_schema() -> Value {
        TOOLS[I]["input_schema"].clone()
    }
}

struct Stub<const I: usize> {
    meta: AdapterMeta,
}

impl<const I: usize> Stub<I> {
    fn new() -> Self {
        let tool = &TOOLS[I];
        let toml = format!(
            "name = \"{}\"\nversion = \"1.0.0\"\nkind = \"tool\"\ntitle = \"{}\"\ninputs = [\"Text\"]\noutputs = []\n\
             source_key = \"x\"\n\n[rate_limit]\nrate = 1\nper_seconds = 1\nburst = 1\nconcurrency = 1\n\n\
             [timeouts]\nrun_s = 30\n\n[egress]\ndefault_route = \"direct\"\n",
            tool["tool"].as_str().unwrap(),
            tool["title"].as_str().unwrap(),
        );
        Self { meta: AdapterMeta::from_toml(&toml).unwrap() }
    }
}

#[async_trait]
impl<const I: usize> Adapter for Stub<I> {
    type Input = AnyIn<I>;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, _ctx: &dyn RunContext, _input: AnyIn<I>) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }
}

fn stubs() -> Vec<Arc<dyn DynAdapter>> {
    let all: Vec<Arc<dyn DynAdapter>> = vec![
        Arc::new(Stub::<0>::new()),
        Arc::new(Stub::<1>::new()),
        Arc::new(Stub::<2>::new()),
        Arc::new(Stub::<3>::new()),
        Arc::new(Stub::<4>::new()),
        Arc::new(Stub::<5>::new()),
        Arc::new(Stub::<6>::new()),
        Arc::new(Stub::<7>::new()),
        Arc::new(Stub::<8>::new()),
        Arc::new(Stub::<9>::new()),
        Arc::new(Stub::<10>::new()),
        Arc::new(Stub::<11>::new()),
        Arc::new(Stub::<12>::new()),
        Arc::new(Stub::<13>::new()),
    ];
    assert_eq!(TOOLS.len(), all.len(), "the recorded tool box changed: add stand-ins");
    all
}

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

#[derive(Clone)]
struct AppState {
    geoint: GeointRoutes,
    agent: AgentRoutes,
}

impl FromRef<AppState> for GeointRoutes {
    fn from_ref(s: &AppState) -> Self {
        s.geoint.clone()
    }
}

impl FromRef<AppState> for AgentRoutes {
    fn from_ref(s: &AppState) -> Self {
        s.agent.clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geoint_and_agent_routes_answer_as_the_python_api_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let settings = Arc::new(Settings::from_vars(Vec::<(String, String)>::new()).unwrap());
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/8".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap()).await.unwrap();
    let registry = Arc::new(Registry::new(stubs(), &[]).unwrap());
    let enqueuer = Arc::new(RecordingEnqueuer::new());
    let runtime =
        Arc::new(AgentRuntime::new(test_db.runtime(), redis, enqueuer.clone(), registry, settings.clone()));
    let evidence = tempfile::tempdir().unwrap();
    let state = AppState {
        geoint: GeointRoutes {
            db: test_db.runtime(),
            store: heimdall_evidence::FilesystemBlobStore::new(evidence.path()).unwrap(),
            default_budget: GeointRoutes::budget_of(&settings.geoint),
            agent: runtime.clone(),
        },
        agent: AgentRoutes { runtime },
    };
    let app: Router = Router::new()
        .nest("/api", heimdall_geoint::router::<AppState>().merge(heimdall_agent::router::<AppState>()))
        .with_state(state)
        .layer(from_fn(security_headers));
    let owner = test_db.owner();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let (mut played, mut agent_played) = (0, 0);
    for exchange in &RECORDING.exchanges {
        let req = &exchange.request;
        if exchange.name == "cases/create" {
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            create_case(&owner, body, &exchange.response, &mut vars).await;
            continue;
        }
        if (exchange.name == "cases/update" || exchange.name.starts_with("ai/case-policy"))
            && exchange.response.status == 200
        {
            // Case changes the runtime reads: the noisy-actions switch and the AI policy.
            let RequestBody::Json(body) = &req.body else { panic!("case body") };
            let id = fill(&req.path, &vars).rsplit('/').next().unwrap().to_owned();
            if let Some(Json::Bool(noisy)) = body.get("noisy_actions") {
                sqlx::query(r#"UPDATE core."case" SET noisy_actions = $2 WHERE id = $1"#)
                    .bind(&id)
                    .bind(*noisy)
                    .execute(owner.pool())
                    .await
                    .unwrap();
            }
            if let Some(policy) = body.get("llm_policy").and_then(Json::as_str) {
                sqlx::query(r#"UPDATE core."case" SET llm_policy = $2 WHERE id = $1"#)
                    .bind(&id)
                    .bind(policy)
                    .execute(owner.pool())
                    .await
                    .unwrap();
            }
            continue;
        }
        if exchange.name == "evidence/upload-image" {
            upload(&owner, &exchange.response, &vars).await;
            continue;
        }
        if !exchange.name.starts_with("geoint/") || !req.path.contains("/geoint/") {
            continue;
        }
        played += 1;
        if ["/run", "/next", "/pause", "/resume", "/cancel", "/outside-tools/", "/tools"]
            .iter()
            .any(|r| req.path.contains(r))
        {
            agent_played += 1;
        }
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
    assert!(enqueuer.take().is_empty(), "no round or tool call could start");
    assert!(agent_played >= 18, "only {agent_played} agent exchanges played");
    assert!(failures.is_empty(), "{} of {played} exchanges differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: Value = serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = heimdall_agent::routes::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 8);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
    assert_eq!(json!(paths.keys().collect::<Vec<_>>()).as_array().unwrap().len(), 8);
}
