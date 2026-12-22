//! What the tests share: a server over a database of its own, with three cases that differ only in
//! their AI policy, and a client that speaks one generation of the protocol or the other.
#![allow(clippy::unwrap_used, dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request};
use heimdall_core::Settings;
use heimdall_core::canonical::sha256_hex;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_ftm::Props;
use heimdall_graph::service::{Source, WriteOptions, write_entity};
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::queue::claim_next;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_jobs::{Enqueuer, JobsState, PgEnqueuer};
use heimdall_mcp::McpState;
use heimdall_mcp::protocol::MODERN;
use heimdall_recipes::Recipes;
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use tower::ServiceExt;

/// Hosted models may see it.
pub const OPEN: &str = "01JF0000000000000000000CA1";
/// Its content stays on this machine.
pub const LOCAL: &str = "01JF0000000000000000000CA2";
/// No AI at all.
pub const NONE: &str = "01JF0000000000000000000CA3";

pub const PAGE: &str = "<html><title>Harbour</title><body>The crane was painted red in May.</body></html>";

/// What one case holds.
pub struct Held {
    pub case: &'static str,
    pub person: String,
    pub page: String,
    pub image: String,
    pub job: String,
}

pub struct Env {
    pub db: TestDatabase,
    pub deps: Deps,
    pub state: McpState,
    pub cases: Vec<Held>,
    _dir: tempfile::TempDir,
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A grey 8 x 8 PNG whose file says where it was taken.
pub fn picture(shade: u8) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
        let body = [kind.as_slice(), data].concat();
        out.extend(&body);
        let crc = !body.iter().fold(!0u32, |crc, byte| {
            (0..8)
                .fold(crc ^ u32::from(*byte), |c, _| if c & 1 == 1 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 })
        });
        out.extend(crc.to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[0, 0, 0, 8, 0, 0, 0, 8, 8, 0, 0, 0, 0]);
    chunk(&mut out, b"tEXt", b"Comment\0taken at 51.5N 0.1W");
    let rows: Vec<u8> = (0..8).flat_map(|_| [[0].as_slice(), &[shade; 8]].concat()).collect();
    let (a, b) = rows.iter().fold((1u32, 0u32), |(a, b), v| {
        let a = (a + u32::from(*v)) % 65521;
        (a, (b + a) % 65521)
    });
    let mut data = vec![0x78, 0x01, 0x01, 72, 0, 183, 255];
    data.extend(&rows);
    data.extend(((b << 16) | a).to_be_bytes());
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// None without a database (`HEIMDALL_TEST_REQUIRE_SERVICES` makes that a failure).
pub async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let dir = tempfile::tempdir().unwrap();
    let evidence = dir.path().join("evidence").to_string_lossy().into_owned();
    let settings =
        Arc::new(Settings::from_vars([("HEIMDALL_EVIDENCE_DIR".to_owned(), evidence.clone())]).unwrap());
    let store = FilesystemBlobStore::new(evidence).unwrap();
    let registry = Arc::new(heimdall_adapters::registry(&[]).unwrap());
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.runtime()));
    let recipes = Arc::new(Recipes::new(registry.clone(), &settings.geoint));
    let deps = Deps {
        db: db.runtime(),
        redis: redis.clone(),
        store: store.clone(),
        registry: registry.clone(),
        settings: settings.clone(),
        enqueuer: enqueuer.clone(),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: recipes.clone(),
    };
    let state = McpState::new(&JobsState {
        db: db.runtime(),
        redis,
        pubsub: redis::Client::open("redis://127.0.0.1:1/0").unwrap(), // no event stream here
        enqueuer,
        registry,
        settings,
        store,
        agent: Arc::new(NoAgent),
    });
    let mut env = Env { db, deps, state, cases: Vec::new(), _dir: dir };
    for (i, (case, policy)) in
        [(OPEN, "hosted"), (LOCAL, "local_only"), (NONE, "disabled")].iter().enumerate()
    {
        let held = env.fill(case, policy, u8::try_from(i).unwrap() * 50 + 10).await;
        env.cases.push(held);
    }
    Some(env)
}

impl Env {
    async fn fill(&self, case: &'static str, policy: &str, shade: u8) -> Held {
        let mut tx = self.db.owner().begin().await.unwrap();
        sqlx::query(r#"INSERT INTO core."case" (id, title, description, llm_policy) VALUES ($1, $2, 'About the crane', $3)"#)
            .bind(case)
            .bind(format!("Crane {policy}"))
            .bind(policy)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO core.note (id, case_id, body_md) VALUES ($1, $2, 'Ask about the crane')")
            .bind(heimdall_core::new_id())
            .bind(case)
            .execute(&mut *tx)
            .await
            .unwrap();
        let from = Provenance {
            source_url: Some("https://harbour.example/".to_owned()),
            ..Provenance::new("capture", "operator")
        };
        let page =
            capture_bytes(&mut tx, &self.state.store, case, PAGE.as_bytes().to_vec(), &from).await.unwrap();
        let image = capture_bytes(
            &mut tx,
            &self.state.store,
            case,
            picture(shade),
            &Provenance::new("upload", "operator"),
        )
        .await
        .unwrap();
        let person: Props = [("name", ["Crane Driver"])].into_iter().collect();
        let source = Source::operator();
        let person = write_entity(&mut tx, case, "Person", &person, &source, WriteOptions::default())
            .await
            .unwrap()
            .entity
            .id;
        let account: Props =
            [("username", ["crane_driver"]), ("owner", [person.as_str()])].into_iter().collect();
        write_entity(&mut tx, case, "UserAccount", &account, &source, WriteOptions::default()).await.unwrap();
        tx.commit().await.unwrap();
        let request = heimdall_jobs::service::JobRequest {
            case_id: case.to_owned(),
            adapters: vec!["demo_echo".to_owned()],
            input: json!({"message": "crane", "steps": 1, "delay_s": 0}).as_object().unwrap().clone(),
            ..Default::default()
        };
        let d = &self.deps;
        let job =
            heimdall_jobs::service::create_job(&d.db, &d.redis, d.enqueuer.as_ref(), &d.registry, &request)
                .await
                .unwrap()
                .id;
        self.work().await;
        Held { case, person, page: page.sha256.to_string(), image: image.sha256.to_string(), job }
    }

    /// Runs everything there is to run, as a worker does.
    pub async fn work(&self) {
        let queues = ["default", "media", "ai", "browser"].map(str::to_owned);
        loop {
            let claim = {
                let mut conn = self.deps.db.acquire().await.unwrap();
                claim_next(&mut conn, &queues, "tests").await.unwrap()
            };
            let Some(claim) = claim else { return };
            execute_run(&self.deps, &claim.run_id).await.unwrap();
        }
    }

    pub fn app(&self) -> Router {
        heimdall_mcp::endpoint(self.state.clone())
            .merge(Router::new().nest("/api", heimdall_mcp::router(self.state.clone())))
    }

    pub async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Answer {
        let mut request =
            Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self.app().oneshot(request.body(body).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// Turns the server on and makes a token.
    pub async fn token(&self, name: &str, runs: bool) -> String {
        assert_eq!(
            self.send("PUT", "/api/mcp/access", &[], Some(json!({"enabled": true}))).await.status,
            200
        );
        let made = self.send("POST", "/api/mcp/tokens", &[], Some(json!({"name": name, "runs": runs}))).await;
        assert_eq!(made.status, 201, "{}", made.body);
        made.body["token"].as_str().unwrap().to_owned()
    }

    /// One request of a 2026-07-28 client.
    pub async fn ask(&self, token: &str, method: &str, params: Value) -> Answer {
        let auth = format!("Bearer {token}");
        let mut params = params;
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let name = params["name"].as_str().unwrap_or_default().to_owned();
        let mut headers =
            vec![("authorization", auth.as_str()), ("mcp-protocol-version", MODERN), ("mcp-method", method)];
        if method == "tools/call" {
            headers.push(("mcp-name", &name));
        }
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        self.send("POST", "/api/mcp", &headers, Some(body)).await
    }

    /// A tool's result, whether it is an error or not.
    pub async fn call(&self, token: &str, tool: &str, args: Value) -> (bool, Vec<Value>) {
        let answer = self.ask(token, "tools/call", json!({"name": tool, "arguments": args})).await;
        assert_eq!(answer.status, 200, "{tool}: {}", answer.body);
        let result = &answer.body["result"];
        let content = result["content"].as_array().unwrap_or_else(|| panic!("{tool}: {}", answer.body));
        (result["isError"].as_bool().unwrap(), content.clone())
    }

    /// The JSON a tool answers with.
    pub async fn ok(&self, token: &str, tool: &str, args: Value) -> Value {
        let (failed, content) = self.call(token, tool, args).await;
        assert!(!failed, "{tool}: {content:?}");
        serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap()
    }

    /// Why a tool refuses.
    pub async fn refused(&self, token: &str, tool: &str, args: Value) -> String {
        let (failed, content) = self.call(token, tool, args).await;
        assert!(failed, "{tool}: {content:?}");
        content[0]["text"].as_str().unwrap().to_owned()
    }

    pub async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(self.db.superuser().pool()).await.unwrap();
    }

    pub async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.db.owner().pool()).await.unwrap()
    }

    /// `(actor, case, subject, details)` of the audit entries of an action, oldest first.
    pub async fn audited(&self, action: &str) -> Vec<(String, Option<String>, Option<String>, Value)> {
        sqlx::query_as(
            "SELECT actor, case_id, subject_id, details FROM core.audit_log WHERE action = $1 ORDER BY id",
        )
        .bind(action)
        .fetch_all(self.db.owner().pool())
        .await
        .unwrap()
    }
}

pub fn hash(text: &str) -> String {
    sha256_hex(text.as_bytes())
}
