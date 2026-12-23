//! The routes and the runner against the Python code's own answers (docs/08 §8 rule 2).
//! `fixtures/scenario.json` (written by `scripts/rust_parity/jobs_fixtures.py`) holds about 145
//! steps the reference took over a database of made-up seed rows with the 13 test adapters of
//! `fixtures/adapters.json`: HTTP requests to the job, capture, adapter, pivot and extraction routes,
//! and `RUN` steps that call the runner (`execute_run`, `recover_orphans`), the case-findings
//! reader, or read a job's rows. A `RUN` step's recorded answer is its result plus every run event
//! and audit row written since the step before, and the runs it made claimable (arq's enqueue
//! calls in the reference). Here the same seed is inserted, the same steps are taken, and every
//! answer must be the recorded one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_adapter_sdk::context::ReadCase;
use heimdall_contract::json::Json;
use heimdall_contract::recording::{Exchange, RequestBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_core::config::Settings;
use heimdall_evidence::blobstore::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::findings::{self, FindingsError};
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::routes::JobsState;
use heimdall_jobs::runner::{self, Deps};
use heimdall_jobs::signals;
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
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

async fn send(app: &Router, exchange: &Exchange, vars: &Vars) -> (String, Answer) {
    let req = &exchange.request;
    let mut uri = fill(&req.path, vars);
    if !req.query.is_empty() {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in &req.query {
            q.append_pair(k, &fill(v, vars));
        }
        uri = format!("{uri}?{}", q.finish());
    }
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

struct State {
    db: TestDatabase,
    sql: Value,
}

impl State {
    /// `SELECT v::text FROM (<sql>) AS t(v)`: numbers as Postgres writes them.
    async fn json_text(&self, name: &str, p: Bind) -> Value {
        let sql = format!("SELECT v::text FROM ({}) AS t(v)", self.sql[name].as_str().unwrap());
        let q = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql));
        let q = match p {
            Bind::Text(t) => q.bind(t),
            Bind::Int(n) => q.bind(n),
        };
        let row = q.fetch_one(self.db.owner().pool()).await.unwrap();
        row.map_or(Value::Null, |t| serde_json::from_str(&t).unwrap())
    }

    async fn mark(&self, name: &str) -> i64 {
        let sql = self.sql[name].as_str().unwrap().to_owned();
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
            .fetch_one(self.db.owner().pool())
            .await
            .unwrap()
    }
}

enum Bind {
    Text(String),
    Int(i64),
}

fn text(args: &Value, key: &str) -> String {
    args[key].as_str().unwrap().to_owned()
}

async fn run_op(deps: &Deps, state: &State, op: &str, args: &Value) -> Value {
    match op {
        "state" if args.as_object().is_some_and(serde_json::Map::is_empty) => Value::Null,
        "state" => {
            let job = text(args, "job");
            let mut row = state.json_text("job", Bind::Text(job.clone())).await;
            // A column the recording is older than (migration 0016); these jobs are no recipes.
            let recipe_state = row.as_object_mut().and_then(|r| r.remove("recipe_state"));
            assert!(recipe_state.is_none_or(|v| v.is_null()));
            // Nor the limit a rule sets (CORE-016).
            let max_cost = row.as_object_mut().and_then(|r| r.remove("max_cost_micros"));
            assert!(max_cost.is_none_or(|v| v.is_null()));
            json!({
                "job": row,
                "runs": state.json_text("runs", Bind::Text(job.clone())).await,
                "results": state.json_text("results", Bind::Text(job)).await,
            })
        }
        "execute_run" => json!(runner::execute_run(deps, &text(args, "run")).await.unwrap()),
        "recover_orphans" => {
            let queues: Vec<String> =
                args["queues"].as_array().unwrap().iter().map(|q| q.as_str().unwrap().to_owned()).collect();
            json!(runner::recover_orphans(deps, &queues, runner::ORPHAN_GRACE_S).await.unwrap())
        }
        "request_resume" => {
            signals::request_resume(&deps.redis, &text(args, "run")).await.unwrap();
            Value::Null
        }
        "set_run_status" => {
            let minutes = args.get("started_minutes_ago").and_then(Value::as_f64);
            sqlx::query(
                "UPDATE jobs.adapter_run SET status = $1,
                 started_at = coalesce(now() - make_interval(mins => $2::float8::int), started_at) WHERE id = $3",
            )
            .bind(text(args, "status"))
            .bind(minutes)
            .bind(text(args, "run"))
            .execute(state.db.owner().pool())
            .await
            .unwrap();
            Value::Null
        }
        "set_durations" => {
            let sql = state.sql["set_durations"].as_str().unwrap().to_owned();
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(state.db.owner().pool()).await.unwrap();
            Value::Null
        }
        "read_case" => {
            let int = |k: &str, d: i64| args.get(k).and_then(Value::as_i64).unwrap_or(d);
            let options = ReadCase {
                max_entities: int("max_entities", 150),
                max_statements: int("max_statements", 40),
                max_notes: int("max_notes", 40),
                note_chars: int("note_chars", 2000),
                pivots: args["pivots"].as_bool().unwrap(),
            };
            let mut conn = deps.db.acquire().await.unwrap();
            match findings::read_case(&mut conn, &deps.registry, &text(args, "case"), options).await {
                Ok(found) => findings::to_json(&found),
                Err(FindingsError::Adapter(e)) => {
                    json!({"error_class": e.error_class(), "message": e.message})
                }
                Err(e) => panic!("read_case: {e}"),
            }
        }
        other => panic!("unknown RUN op {other}"),
    }
}

async fn redis() -> (redis::Client, ConnectionManager) {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url).unwrap();
    let manager = ConnectionManager::new(client.clone())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    (client, manager)
}

/// The recording is older than what a pivot says of its last run (UI-011, `tests/evidence_tools.rs`).
fn without_last_runs(answer: &mut Answer) {
    let Ok(Value::Array(mut pivots)) = serde_json::from_slice(&answer.body) else { return };
    for pivot in &mut pivots {
        if let Some(last) = pivot.as_object_mut().and_then(|p| p.remove("last_run")) {
            assert!(last["run_id"].is_string(), "left out where the tool has never run: {last}");
        }
    }
    answer.body = Value::Array(pivots).to_string().into_bytes();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core003_core004_core005_routes_and_runner_act_as_the_python_code_did() {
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
    *common::DB.lock().unwrap() = Some(test_db.owner().pool().clone());
    let store_dir = tempfile::tempdir().unwrap();
    let mut env: Vec<(String, String)> = doc["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();
    env.push(("HEIMDALL_EVIDENCE_DIR".into(), store_dir.path().display().to_string()));
    let settings = Arc::new(Settings::from_vars(env).unwrap());
    let (client, manager) = redis().await;
    let registry = common::registry();
    let enqueuer = Arc::new(RecordingEnqueuer::new());
    let store = FilesystemBlobStore::new(store_dir.path()).unwrap();
    let agent = Arc::new(NoAgent);
    let deps = Deps {
        db: test_db.runtime(),
        redis: manager.clone(),
        store: store.clone(),
        registry: registry.clone(),
        settings: settings.clone(),
        enqueuer: enqueuer.clone(),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: agent.clone(),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    let state = JobsState {
        db: test_db.runtime(),
        redis: manager,
        pubsub: client,
        enqueuer: enqueuer.clone(),
        registry,
        settings,
        store,
        agent,
    };
    let app: Router = Router::new().nest("/api", heimdall_jobs::router(state));
    let sql = State { db: test_db, sql: doc["state_sql"].clone() };

    let recording = Recording::parse(SCENARIO).unwrap();
    let mut vars = Vars::default();
    let mut failures = Vec::new();
    let mut mark_event = sql.mark("max_event").await;
    let mut mark_audit = sql.mark("max_audit").await;
    for exchange in &recording.exchanges {
        let (uri, answer) = if exchange.request.method == "RUN" {
            let op = exchange.request.path.trim_start_matches('/');
            let args = match &exchange.request.body {
                RequestBody::Json(json) => serde_json::from_str(&fill_json(json, &vars).to_string()).unwrap(),
                _ => Value::Null,
            };
            enqueuer.take();
            let out = run_op(&deps, &sql, op, &args).await;
            let enqueued: Vec<Value> = enqueuer
                .take()
                .into_iter()
                .map(|c| json!({"run_id": c.run_id, "queue": c.queue, "attempt": c.attempt, "defer_s": c.defer_s}))
                .collect();
            let body = json!({
                "out": out,
                "events": sql.json_text("events_after", Bind::Int(mark_event)).await,
                "audit": sql.json_text("audit_after", Bind::Int(mark_audit)).await,
                "enqueued": enqueued,
            });
            mark_event = sql.mark("max_event").await;
            mark_audit = sql.mark("max_audit").await;
            let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
            (op.to_owned(), Answer { status: 200, headers, body: body.to_string().into_bytes() })
        } else {
            let (uri, mut answer) = send(&app, exchange, &vars).await;
            if exchange.request.path.ends_with("/pivots") {
                without_last_runs(&mut answer);
            }
            (uri, answer)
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
