//! The routes and the run context's calls against the Python reference's own answers (docs/08 §8
//! rule 2). `fixtures/scenario.json` (written by `scripts/rust_parity/geoint_fixtures.py`) holds
//! about 200 exchanges the reference answered over a database of made-up seed rows: investigations
//! opened on every kind of subject, every validation failure the models give, clues of every
//! constraint kind, decisions with edits, candidates as points, areas and multipolygons, the solver
//! passes they trigger, tool results with solver input, an `ai` run's calls (`CALL`), confirming
//! into the graph, closing and reopening, and the agent hand-overs (`ADVANCE`). Here the same seed
//! is inserted, the same exchanges are played on [`heimdall_geoint::router`] and the service, and
//! every answer must be the recorded one; then the rows they left (investigations, clues,
//! candidates, steps, graph entities, statements, edges, audit) must be the rows Python left.
#![allow(clippy::unwrap_used)]

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_contract::json::Json;
use heimdall_contract::recording::{Exchange, RequestBody};
use heimdall_contract::vars::Vars;
use heimdall_contract::{Answer, Recording, compare};
use heimdall_geoint::service::{self, GeointError, Writer};
use heimdall_geoint::{AgentHook, GeointRoutes, router};
use heimdall_geoint_types::{CandidateIn, CandidateScore, ClueIn, Usage};
use heimdall_graph::routes::output::to_json;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use regex::Regex;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const SCENARIO: &str = include_str!("fixtures/scenario.json");

/// Stands in for the agent runtime: records which investigations were advanced.
#[derive(Default)]
struct StubAgent {
    calls: Mutex<Vec<String>>,
}

impl AgentHook for StubAgent {
    fn advance<'a>(
        &'a self,
        investigation_id: &'a str,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), GeointError>> + Send + 'a>> {
        self.calls.lock().unwrap().push(investigation_id.to_owned());
        Box::pin(async { Ok(()) })
    }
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

async fn send(app: &Router, exchange: &Exchange, vars: &Vars) -> Answer {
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
    let mut builder = Request::builder().method(req.method.as_str()).uri(uri);
    for (name, value) in &req.headers {
        if name == "content-type" {
            builder = builder.header(name, value);
        }
    }
    let res =
        app.clone().oneshot(builder.body(body.map_or_else(Body::empty, Body::from)).unwrap()).await.unwrap();
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
    Answer { status, headers, body }
}

fn json_answer(status: u16, body: Vec<u8>) -> Answer {
    Answer { status, headers: vec![("content-type".to_owned(), "application/json".to_owned())], body }
}

fn writer() -> Writer {
    Writer {
        actor: "adapter:test_geolocate".to_owned(),
        run_id: Some("01JF000000000000000000RUN1".to_owned()),
        job_id: Some("01JF000000000000000000JOB1".to_owned()),
        ai_meta: Some(
            json!({"provider": "fake", "model": "vision-test", "prompt": "geolocate_round.v1"})
                .as_object()
                .unwrap()
                .clone(),
        ),
    }
}

/// One run-context call, in its own transaction, as the run's writer.
async fn call(db: &Database, name: &str, args: &Value) -> Answer {
    let w = writer();
    let inv = args["investigation_id"].as_str().unwrap();
    let case_id = args["case_id"].as_str().unwrap();
    let mut tx = db.begin().await.unwrap();
    let out: Result<Vec<u8>, GeointError> = async {
        let bytes = match name {
            "read_state" => {
                let max_steps = args.get("max_steps").and_then(Value::as_i64).unwrap_or(200);
                to_json(&service::read_state(&mut tx, inv, Some(case_id), max_steps).await?)
            }
            "record_run" => {
                let used: Option<Usage> =
                    args.get("used").map(|u| serde_json::from_value(u.clone()).unwrap());
                let skills: Option<Vec<String>> =
                    args.get("skills").map(|s| serde_json::from_value(s.clone()).unwrap());
                let status = args.get("status").and_then(Value::as_str);
                let row =
                    service::record_run(&mut tx, inv, &w, case_id, status, skills.as_deref(), used.as_ref())
                        .await?;
                to_json(&row.view()?)
            }
            "run_step" => {
                let payload: Map<String, Value> = args["payload"].as_object().unwrap().clone();
                let kind = args["kind"].as_str().unwrap();
                to_json(&service::run_step(&mut tx, inv, &w, case_id, kind, payload).await?)
            }
            "add_clues" => {
                let clues: Vec<ClueIn> = serde_json::from_value(args["clues"].clone()).unwrap();
                to_json(&service::add_clues(&mut tx, inv, &clues, &w, Some(case_id)).await?)
            }
            "add_candidates" => {
                let cands: Vec<CandidateIn> = serde_json::from_value(args["candidates"].clone()).unwrap();
                let origin = args["origin"].as_str();
                to_json(&service::add_candidates(&mut tx, inv, &cands, &w, Some(case_id), origin).await?)
            }
            "score_candidates" => {
                let scores: Vec<CandidateScore> = serde_json::from_value(args["scores"].clone()).unwrap();
                to_json(&service::score_candidates(&mut tx, inv, &scores, &w, case_id).await?)
            }
            other => panic!("unknown call {other}"),
        };
        Ok(bytes.unwrap())
    }
    .await;
    match out {
        Ok(body) => {
            tx.commit().await.unwrap();
            json_answer(200, body)
        }
        Err(GeointError::Refused { status, detail }) => {
            json_answer(status, json!({ "detail": detail }).to_string().into_bytes())
        }
        Err(other) => panic!("{name}: {other}"),
    }
}

/// Waits for the next second (and a little), as the generator does before each confirm, so both
/// sides agree on which confirms share a `confirmedAt` second.
async fn next_second() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let wait = Duration::from_secs(1) - Duration::from_nanos(u64::from(now.subsec_nanos()))
        + Duration::from_millis(10);
    tokio::time::sleep(wait).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geo010_geo012_routes_and_calls_answer_as_the_python_code_did() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let doc: Value = serde_json::from_str(SCENARIO).unwrap();
    let owner = test_db.owner();
    {
        let mut conn = owner.acquire().await.unwrap();
        for stmt in doc["seed"].as_array().unwrap() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.as_str().unwrap().to_owned()))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
    }
    let recording = Recording::parse(SCENARIO).unwrap();
    let runtime = test_db.runtime();
    let agent = Arc::new(StubAgent::default());
    let evidence = tempfile::tempdir().unwrap();
    let state = GeointRoutes {
        db: runtime.clone(),
        store: heimdall_evidence::FilesystemBlobStore::new(evidence.path()).unwrap(),
        default_budget: GeointRoutes::budget_of(&heimdall_core::config::GeointSettings::default()),
        agent: agent.clone(),
    };
    let app = Router::new().nest("/api", router::<GeointRoutes>()).with_state(state);
    let mut vars = Vars::default();
    let mut failures: Vec<String> = Vec::new();
    let mut advanced_before = 0;
    let exchanges = &recording.exchanges;
    for (i, exchange) in exchanges.iter().enumerate() {
        let req = &exchange.request;
        if exchange.name.starts_with("candidate/confirm") && req.method != "ADVANCE" {
            next_second().await;
        }
        let answer = match (req.method.as_str(), req.path.as_str()) {
            ("SQL", "/sql") => {
                let RequestBody::Text(text) = &req.body else { panic!("SQL text") };
                sqlx::raw_sql(sqlx::AssertSqlSafe(fill(text, &vars))).execute(owner.pool()).await.unwrap();
                Answer { status: 200, headers: Vec::new(), body: Vec::new() }
            }
            ("SQL", "/state") => {
                let RequestBody::Text(text) = &req.body else { panic!("SQL text") };
                let q = format!("SELECT ({})::text", fill(text, &vars));
                let text: String =
                    sqlx::query_scalar(sqlx::AssertSqlSafe(q)).fetch_one(owner.pool()).await.unwrap();
                json_answer(200, text.into_bytes())
            }
            ("CALL", path) => {
                let RequestBody::Json(json) = &req.body else { panic!("CALL JSON") };
                let args: Value = serde_json::from_str(&fill_json(json, &vars).to_string()).unwrap();
                call(&runtime, path.trim_start_matches('/'), &args).await
            }
            ("ADVANCE", _) => {
                let calls = agent.calls.lock().unwrap()[advanced_before..].to_vec();
                json_answer(200, serde_json::to_vec(&calls).unwrap())
            }
            _ => send(&app, exchange, &vars).await,
        };
        let differences = compare(&exchange.response, &answer, &mut vars);
        if !differences.is_empty() {
            let text: Vec<String> = differences.iter().map(ToString::to_string).collect();
            failures.push(format!(
                "{} ({} {}):\n  {}",
                exchange.name,
                req.method,
                req.path,
                text.join("\n  ")
            ));
        }
        if req.method != "ADVANCE" {
            let now_calls = agent.calls.lock().unwrap().len();
            let followed = exchanges.get(i + 1).is_some_and(|next| next.request.method == "ADVANCE");
            if now_calls > advanced_before && !followed {
                failures
                    .push(format!("{}: the agent was asked to advance; Python did not ask", exchange.name));
            }
            if !followed {
                advanced_before = now_calls;
            }
        } else {
            advanced_before = agent.calls.lock().unwrap().len();
        }
    }
    test_db.drop().await;
    assert!(exchanges.len() > 150);
    assert!(failures.is_empty(), "{} differences:\n{}", failures.len(), failures.join("\n"));
}
