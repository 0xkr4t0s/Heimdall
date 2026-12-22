//! Browser runs through the browser worker (M1.4a), the runner's side of
//! `tests/integration/test_browser.py`: profile leases, persistent profiles, the challenge hand-off
//! with resume and the live-view address, recycling on `Blocked`, and the browser's version on the
//! run (UI-003, NFR-003/012). Needs the test Postgres and Redis, and a Chromium
//! (`heimdall_browser::testing`); passes without running where they are missing, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1`.
//!
//! Chromium runs headless here; the browser worker runs it headed in Xvfb.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{Selectors, WaitOptions, capture_page, wait_for_ready};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, Registry, RunContext, RunSummary,
    emit_result, from_serde,
};
use heimdall_browser::BrowserRuntime;
use heimdall_browser::liveview;
use heimdall_browser::testing::{FixtureServer, serve_fixtures, test_executable, try_fixture_browser};
use heimdall_core::Settings;
use heimdall_core::ids::new_id;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::service::{JobRequest, create_job};
use heimdall_jobs::signals;
use heimdall_jobs::{Deps, Enqueuer, PgEnqueuer};
use heimdall_store::testing::TestDatabase;
use heimdall_worker::queues::spec;
use heimdall_worker::wiring::{self, Runtime};
use heimdall_worker::{Worker, WorkerOptions};
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

#[derive(Debug, Deserialize)]
struct PageInput {
    url: String,
}

impl AdapterInput for PageInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        from_serde(raw)
    }

    fn json_schema() -> Value {
        json!({"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]})
    }
}

#[derive(Debug, Serialize)]
struct Hit {
    href: String,
    remembered: Option<String>,
}

/// A minimal reverse-image-style browser adapter (04 §5.3) against the fixture pages.
struct FixtureEngine {
    meta: AdapterMeta,
}

impl FixtureEngine {
    fn new(source_key: &str) -> Self {
        let toml = format!(
            "name = \"fixture_engine\"\nversion = \"1.0.0\"\nkind = \"browser\"\ntitle = \"Fixture engine\"\n\
             source_key = \"{source_key}\"\n[timeouts]\nrun_s = 60\n[egress]\ndefault_route = \"direct\"\n"
        );
        Self { meta: AdapterMeta::from_toml(&toml).unwrap() }
    }
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    Some(&text[from..from + text[from..].find(end)?])
}

#[async_trait]
impl Adapter for FixtureEngine {
    type Input = PageInput;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, input: PageInput) -> Result<RunSummary, AdapterError> {
        let page = ctx.browser()?.page();
        page.goto(&input.url).await?;
        if page.is_visible("#blocked").await? {
            return Err(AdapterError::blocked("access denied page"));
        }
        let sel = Selectors::from_yaml(
            "version: 1\nverified_at: 2026-10-04\nconsent: ['button:has-text(\"Accept all\")']\n\
             challenge: ['form#captcha']\n",
        )?;
        let wait = WaitOptions {
            timeout: Duration::from_secs(10),
            poll: Duration::from_millis(100),
            ..WaitOptions::default()
        };
        wait_for_ready(ctx, &sel, "#results", wait).await?;
        let capture = capture_page(ctx).await?;
        let remembered = between(&capture.html, "<div id=\"remembered\">", "</div>")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut n = 0;
        for chunk in capture.html.split("class=\"result\" href=\"").skip(1) {
            let href = chunk.split('"').next().unwrap_or_default().to_owned();
            emit_result(ctx, &Hit { href, remembered: remembered.clone() }).await?;
            n += 1;
        }
        Ok(RunSummary { results: n, ..RunSummary::default() })
    }
}

/// Stores `#remember=…` in localStorage and shows what the profile already held.
const REMEMBER: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Remember</title></head><body>
<div id="remembered"></div>
<div id="results"><a class="result" href="https://example.org/r">R</a></div>
<script>
  document.getElementById("remembered").textContent = localStorage.getItem("remember") || "";
  if (location.hash.length > 1) localStorage.setItem("remember", decodeURIComponent(location.hash.slice(10)));
</script></body></html>"#;

struct Env {
    _db: TestDatabase,
    deps: Deps,
    client: redis::Client,
    runtime: BrowserRuntime,
    site: FixtureServer,
    root: std::path::PathBuf,
    key: String,
    _dir: tempfile::TempDir,
}

async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    try_fixture_browser(true).await?.close().await;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let vars = [
        ("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence")),
        ("HEIMDALL_MAP_DIR", dir.path().join("map")),
        ("HEIMDALL_BROWSER__PROFILES_DIR", dir.path().join("profiles")),
    ];
    let mut settings =
        Settings::from_vars(vars.iter().map(|(k, v)| ((*k).to_owned(), v.to_string_lossy().into_owned())))
            .unwrap();
    settings.browser.headless = true;
    // Chromium's sandbox needs unprivileged user namespaces, which GitHub's Ubuntu runners restrict
    // through AppArmor. The browser worker image runs it sandboxed (ADR-0012); these tests cover the
    // runtime around it.
    settings.browser.sandbox = false;
    settings.browser.lease_wait_s = 1.0;
    let settings = Arc::new(settings);
    let root = dir.path().join("site");
    std::fs::create_dir(&root).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../heimdall-browser/tests/fixtures");
    for entry in std::fs::read_dir(fixtures).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, root.join(path.file_name().unwrap())).unwrap();
    }
    std::fs::write(root.join("remember.html"), REMEMBER).unwrap();
    let site = serve_fixtures(&root).await.unwrap();
    let key = format!("fixture-{}", new_id().to_lowercase());
    let runtime = BrowserRuntime::new(&settings, redis.clone()).with_executable(test_executable());
    let db_pool = db.runtime();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db_pool.clone()));
    let registry = Registry::new(vec![Arc::new(FixtureEngine::new(&key)) as _], &[]).unwrap();
    let deps = Deps {
        db: db_pool,
        redis,
        store: FilesystemBlobStore::new(dir.path().join("evidence")).unwrap(),
        registry: Arc::new(registry),
        settings,
        enqueuer,
        browsers: Some(Arc::new(Runtime(runtime.clone()))),
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    Some(Env { _db: db, deps, client, runtime, site, root, key, _dir: dir })
}

fn fast() -> WorkerOptions {
    WorkerOptions {
        poll: Duration::from_millis(100),
        shutdown_grace: Duration::from_secs(5),
        health_interval: Duration::from_secs(3600),
        tile_wait: Duration::from_millis(200),
    }
}

/// The browser worker over `env`, until the returned sender is used.
fn start_worker(env: &Env) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let worker =
        Worker::new(spec("browser").unwrap(), env.deps.clone(), None, None, env.client.clone(), fast());
    let (stop, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        worker
            .run(async move {
                let _ = rx.await;
            })
            .await
            .unwrap();
    });
    (stop, handle)
}

async fn make_case(env: &Env) -> String {
    let id = new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Browser test')"#)
        .bind(&id)
        .execute(env.deps.db.pool())
        .await
        .unwrap();
    id
}

async fn run_page(env: &Env, url: &str) -> String {
    let case_id = make_case(env).await;
    let mut input = Map::new();
    input.insert("url".to_owned(), Value::String(url.to_owned()));
    let req = JobRequest {
        case_id,
        adapters: vec!["fixture_engine".to_owned()],
        input,
        each: None,
        recipe: None,
        actor: None,
        investigation_id: None,
    };
    create_job(&env.deps.db, &env.deps.redis, env.deps.enqueuer.as_ref(), &env.deps.registry, &req)
        .await
        .unwrap()
        .id
}

/// (id, status, error_class, error_message, tool_version)
type RunRow = (String, String, Option<String>, Option<String>, Option<String>);

async fn the_run(env: &Env, job_id: &str) -> RunRow {
    sqlx::query_as(
        "SELECT id, status, error_class, error_message, tool_version FROM jobs.adapter_run WHERE job_id = $1",
    )
    .bind(job_id)
    .fetch_one(env.deps.db.pool())
    .await
    .unwrap()
}

async fn wait_status(env: &Env, job_id: &str, wanted: &[&str]) -> RunRow {
    let started = Instant::now();
    loop {
        let run = the_run(env, job_id).await;
        if wanted.contains(&run.1.as_str()) {
            return run;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "run stuck at {run:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn results(env: &Env, run_id: &str) -> Vec<Value> {
    sqlx::query_scalar("SELECT payload FROM jobs.run_result WHERE run_id = $1 ORDER BY id")
        .bind(run_id)
        .fetch_all(env.deps.db.pool())
        .await
        .unwrap()
}

const ENDED: [&str; 3] = ["succeeded", "failed", "cancelled"];

#[tokio::test]
async fn browser_run_uses_a_leased_persistent_profile() {
    let Some(env) = env().await else { return };
    let (stop, handle) = start_worker(&env);
    let first = run_page(&env, &format!("{}/remember.html#remember=from%20run%201", env.site.base)).await;
    let run = wait_status(&env, &first, &ENDED).await;
    assert_eq!(run.1, "succeeded", "{run:?}");
    assert!(run.4.as_deref().unwrap().starts_with("chromium ")); // NFR-012
    let profile = env.runtime.pool.store.get(&env.key, 0).unwrap();
    assert!(profile.path.is_dir());
    assert_eq!(env.runtime.pool.leased_by(&profile).await.unwrap(), None); // released
    assert_eq!(env.runtime.pool.stats(&profile).await.unwrap().runs, 1);

    let second = run_page(&env, &format!("{}/remember.html", env.site.base)).await;
    let run = wait_status(&env, &second, &ENDED).await;
    assert_eq!(run.1, "succeeded", "{run:?}");
    let hits = results(&env, &run.0).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["remembered"], "from run 1"); // same profile, kept state
    let _ = stop.send(());
    handle.await.unwrap();
}

#[tokio::test]
async fn ui003_challenge_pauses_for_the_operator_then_resumes() {
    let Some(env) = env().await else { return };
    let (stop, handle) = start_worker(&env);
    let job_id = run_page(&env, &format!("{}/challenge.html", env.site.base)).await;
    let run = wait_status(&env, &job_id, &["needs_human"]).await;
    let address = liveview::lookup(&env.deps.redis, &run.0).await.unwrap().unwrap(); // the live view finds it
    assert_eq!(address.profile, format!("{}/0", env.key));
    std::fs::write(env.root.join("state.json"), r#"{"solved": true}"#).unwrap(); // the operator solves it...
    signals::request_resume(&env.deps.redis, &run.0).await.unwrap(); // ...and clicks Resume
    let run = wait_status(&env, &job_id, &ENDED).await;
    assert_eq!(run.1, "succeeded", "{run:?}");
    assert_eq!(results(&env, &run.0).await.len(), 1);
    assert_eq!(liveview::lookup(&env.deps.redis, &run.0).await.unwrap(), None); // gone with the browser
    let _ = stop.send(());
    handle.await.unwrap();
}

#[tokio::test]
async fn blocked_recycles_the_profile() {
    let Some(env) = env().await else { return };
    let (stop, handle) = start_worker(&env);
    let job_id = run_page(&env, &format!("{}/blocked.html", env.site.base)).await;
    let run = wait_status(&env, &job_id, &ENDED).await;
    assert_eq!((run.1.as_str(), run.2.as_deref()), ("failed", Some("Blocked")));
    let archive = env.deps.settings.browser.profiles_dir.join(".archive");
    let names: Vec<String> = std::fs::read_dir(archive)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with(&format!("{}-0-", env.key)));
    let profile = env.runtime.pool.store.get(&env.key, 0).unwrap();
    assert!(profile.path.is_dir());
    assert_eq!(env.runtime.pool.stats(&profile).await.unwrap().runs, 0);
    let _ = stop.send(());
    handle.await.unwrap();
}

#[tokio::test]
async fn only_the_browser_queue_gets_the_runtime() {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap()).await.unwrap();
    let settings = Arc::new(Settings::default());
    assert!(wiring::browsers(&settings, &redis, "browser").is_some());
    for queue in ["default", "media", "ai"] {
        assert!(wiring::browsers(&settings, &redis, queue).is_none(), "{queue}");
    }
}
