//! The runtime against the Python code's own answers (docs/08 §8 rule 2). `fixtures/scenario.json`
//! (written by `scripts/rust_parity/agent_fixtures.py`) holds about 150 steps the reference took
//! over a database of made-up seed rows with the test adapters of `fixtures/adapters.json`: HTTP
//! requests to the agent's routes and the investigation routes, and `RUN` steps that run a round or
//! a tool call through the runner (which advances the investigation when its job ends), call
//! `advance` or `sweep`, add to the AI ledger or change a row. After every HTTP step a `RUN /state`
//! step reads what changed. Here the same seed is inserted, the same steps are taken, and every
//! answer must be the recorded one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_agent::{AgentRoutes, AgentRuntime};
use heimdall_contract::json::Json;
use heimdall_contract::recording::{Exchange, RequestBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_core::config::Settings;
use heimdall_evidence::blobstore::FilesystemBlobStore;
use heimdall_geoint::GeointRoutes;
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::runner::{self, Deps};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use regex::Regex;
use serde_json::{Value, json};
use tower::ServiceExt;

const SCENARIO: &str = include_str!("fixtures/scenario.json");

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

async fn send(app: &Router, exchange: &Exchange, vars: &Vars) -> (String, Answer) {
    let req = &exchange.request;
    let uri = fill(&req.path, vars);
    let body = match &req.body {
        RequestBody::None => None,
        RequestBody::Json(json) => Some(fill_json(json, vars).to_string().into_bytes()),
        RequestBody::Text(text) => Some(fill(text, vars).into_bytes()),
        RequestBody::Bytes(bytes) => Some(bytes.clone()),
    };
    let mut builder = Request::builder().method(req.method.as_str()).uri(&uri);
    for (name, value) in &req.headers {
        builder = builder.header(name, fill(value, vars));
    }
    let request = builder.body(body.map_or_else(Body::empty, Body::from)).unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
    (uri, Answer { status, headers, body })
}

/// The application state both routers read.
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

struct Sql {
    db: TestDatabase,
    sql: Value,
}

impl Sql {
    /// `SELECT v::text FROM (<sql>) AS t(v)`: numbers as Postgres writes them.
    async fn json_text(&self, name: &str, p: &Mark) -> Value {
        let sql = format!("SELECT v::text FROM ({}) AS t(v)", self.sql[name].as_str().unwrap());
        let q = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql));
        let q = match p {
            Mark::Int(n) => q.bind(*n),
            Mark::Text(t) => q.bind(t.clone()),
        };
        let row = q.fetch_one(self.db.owner().pool()).await.unwrap();
        row.map_or(Value::Null, |t| serde_json::from_str(&t).unwrap())
    }

    async fn mark(&self, name: &str) -> Mark {
        let sql = self.sql[name].as_str().unwrap().to_owned();
        if name == "max_job" {
            let q = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql));
            return Mark::Text(q.fetch_one(self.db.owner().pool()).await.unwrap());
        }
        let q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        Mark::Int(q.fetch_one(self.db.owner().pool()).await.unwrap())
    }
}

enum Mark {
    Int(i64),
    Text(String),
}

fn text(args: &Value, key: &str) -> String {
    args[key].as_str().unwrap().to_owned()
}

async fn run_op(deps: &Deps, runtime: &AgentRuntime, sql: &Sql, op: &str, args: &Value) -> Value {
    match op {
        "state" => Value::Null,
        "execute_run" => {
            let plan = args.get("plan").and_then(Value::as_array).cloned().unwrap_or_default();
            *common::PLAN.lock().unwrap() = plan;
            json!(runner::execute_run(deps, &text(args, "run")).await.unwrap())
        }
        "advance" => {
            runtime.advance(&text(args, "investigation")).await.unwrap();
            Value::Null
        }
        "sweep" => json!(runtime.sweep().await.unwrap()),
        "ledger" => {
            let stmt = sql.sql["ledger"].as_str().unwrap().to_owned();
            sqlx::query(sqlx::AssertSqlSafe(stmt))
                .bind(text(args, "run"))
                .bind(args["input"].as_i64().unwrap())
                .bind(args["output"].as_i64().unwrap())
                .execute(sql.db.runtime().pool())
                .await
                .unwrap();
            Value::Null
        }
        "sql" => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(text(args, "stmt")))
                .execute(sql.db.owner().pool())
                .await
                .unwrap();
            Value::Null
        }
        other => panic!("unknown RUN op {other}"),
    }
}

async fn redis() -> ConnectionManager {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/8".to_owned());
    let client = redis::Client::open(url).unwrap();
    let mut manager = ConnectionManager::new(client)
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let _: () = redis::cmd("FLUSHDB").query_async(&mut manager).await.unwrap();
    manager
}

/// The cancel signals set since the last step, which are then cleared.
async fn cancel_keys(redis: &mut ConnectionManager) -> Vec<String> {
    let mut keys: Vec<String> = redis.keys("cancel:job:*").await.unwrap();
    keys.sort();
    if !keys.is_empty() {
        let _: () = redis.del(&keys).await.unwrap();
    }
    keys
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn geo011_geo014_the_runtime_acts_as_the_python_code_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let doc: Value = serde_json::from_str(SCENARIO).unwrap();
    {
        let mut conn = test_db.owner().acquire().await.unwrap();
        for stmt in doc["seed"].as_array().unwrap() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.as_str().unwrap().to_owned()))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
    }
    let store_dir = tempfile::tempdir().unwrap();
    let mut env: Vec<(String, String)> = doc["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();
    env.push(("HEIMDALL_EVIDENCE_DIR".into(), store_dir.path().display().to_string()));
    let settings = Arc::new(Settings::from_vars(env).unwrap());
    let mut manager = redis().await;
    let registry = common::registry();
    let enqueuer = Arc::new(RecordingEnqueuer::new());
    let store = FilesystemBlobStore::new(store_dir.path()).unwrap();
    let runtime = Arc::new(AgentRuntime::new(
        test_db.runtime(),
        manager.clone(),
        enqueuer.clone(),
        registry.clone(),
        settings.clone(),
    ));
    let deps = Deps {
        db: test_db.runtime(),
        redis: manager.clone(),
        store: store.clone(),
        registry,
        settings: settings.clone(),
        enqueuer: enqueuer.clone(),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: runtime.clone(),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    let state = AppState {
        geoint: GeointRoutes {
            db: test_db.runtime(),
            store,
            default_budget: GeointRoutes::budget_of(&settings.geoint),
            agent: runtime.clone(),
        },
        agent: AgentRoutes { runtime: runtime.clone() },
    };
    let app: Router = Router::new()
        .nest("/api", heimdall_geoint::router::<AppState>().merge(heimdall_agent::router::<AppState>()))
        .with_state(state);
    let sql = Sql { db: test_db, sql: doc["state_sql"].clone() };

    let recording = Recording::parse(SCENARIO).unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let names = ["max_step", "max_event", "max_audit", "max_job"];
    let mut marks = Vec::new();
    for name in names {
        marks.push(sql.mark(name).await);
    }
    for exchange in &recording.exchanges {
        let (uri, answer) = if exchange.request.method == "RUN" {
            let op = exchange.request.path.trim_start_matches('/');
            let args = match &exchange.request.body {
                RequestBody::Json(json) => serde_json::from_str(&fill_json(json, &vars).to_string()).unwrap(),
                _ => Value::Null,
            };
            let out = run_op(&deps, &runtime, &sql, op, &args).await;
            let enqueued: Vec<Value> = enqueuer
                .take()
                .into_iter()
                .map(|c| json!({"run_id": c.run_id, "queue": c.queue, "attempt": c.attempt, "defer_s": c.defer_s}))
                .collect();
            let log = std::mem::take(&mut *common::LOG.lock().unwrap());
            let body = json!({
                "out": out,
                "log": log,
                "steps": sql.json_text("steps_after", &marks[0]).await,
                "jobs": sql.json_text("jobs_after", &marks[3]).await,
                "events": sql.json_text("events_after", &marks[1]).await,
                "audit": sql.json_text("audit_after", &marks[2]).await,
                "investigations": sql.json_text("investigations", &Mark::Text("x".into())).await,
                "enqueued": enqueued,
                "cancels": cancel_keys(&mut manager).await,
            });
            for (i, name) in names.iter().enumerate() {
                marks[i] = sql.mark(name).await;
            }
            let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
            (op.to_owned(), Answer { status: 200, headers, body: body.to_string().into_bytes() })
        } else {
            send(&app, exchange, &vars).await
        };
        let differences = compare(&exchange.response, &answer, &mut vars);
        if !differences.is_empty() {
            let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
            failures.push(format!(
                "{} ({} {uri}):\n  {}",
                exchange.name,
                exchange.request.method,
                text.join("\n  ")
            ));
        }
    }
    sql.db.drop().await;
    assert!(recording.exchanges.len() > 100);
    assert!(failures.is_empty(), "{} differences:\n{}", failures.len(), failures.join("\n"));
}
