//! The API recording (`heimdall-contract`, card R7) replayed against the whole Rust application,
//! served over TCP as `heimdall api` serves it (docs/08 §8, card R21).
//!
//! The server is set up as the recording's target must be: a freshly migrated database, an empty
//! Redis database, default settings with a secrets key, empty evidence and map directories, no
//! Anthropic key, the recording's operator, every compiled-in adapter, and a worker: a loop here
//! claims queued runs from Postgres and runs them with `heimdall-jobs`' runner, as card R19's worker
//! will.
//!
//! Every exchange must be answered as recorded, except the ones [`STILL_TO_COME`] names: routes no
//! crate on `main` serves yet and adapters not yet in the catalogue, each with the card that brings
//! it. The test fails if any other exchange differs, and also when a listed one starts to pass, so
//! the list shrinks as those cards land.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use heimdall_api::AppState;
use heimdall_contract::{Outcome, Recording, Replay};
use heimdall_core::config::Settings;
use heimdall_core::secret::Secret;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Enqueuer, PgEnqueuer, queue};
use heimdall_maps::TileService;
use heimdall_store::testing::TestDatabase;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};

/// The recording's exchanges that can't be answered as recorded until another card lands, by name,
/// with why. Exchanges that only differ because an earlier listed one did are listed with it.
const STILL_TO_COME: &[(&str, &str)] = &[
    // demo_echo (A1) stores its input as sent: Python stores the validated input with its defaults
    // (`AdapterInput::dump`, which the adapter doesn't implement yet). The exchanges after it that
    // poll a waiting job run past the run's 30 s timeout while they wait for the recorded answer.
    ("jobs/get-finished", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/get-each-finished", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/get-failed", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/get-waiting", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/get-resumed", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/cancel", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/get-cancelled", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/list", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/list-page-1", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    ("jobs/list-page-2", "A1 follow-up: demo_echo's AdapterInput::dump (input defaults)"),
    // Entity extraction runs ai_extract (A19); the job list after it shows that job.
    ("ai/extract-start", "A19 ai_extract: not in the catalogue"),
    ("ai/extract-job", "A19 ai_extract: not in the catalogue"),
    ("fusion/a-job", "A19 ai_extract: the extraction job is the case's latest"),
    ("fusion/of-a-job-without-engines", "A19 ai_extract: fusion of the extraction job"),
    // The capture input is checked by capture_page (A23).
    ("captures/internal-address", "A23 capture_page: not in the catalogue"),
    // Pivots list the adapters that take an entity; only demo_echo is compiled in.
    ("graph/pivots-image", "adapter cards A2–A27: pivots come from the catalogue"),
    ("graph/pivots-domain", "adapter cards A2–A27: pivots come from the catalogue"),
    // The adapter catalogue holds only demo_echo (each adapter card A2–A27 adds its own).
    ("adapters/list", "adapter cards A2–A27: the catalogue lists only demo_echo"),
    ("adapters/list-after-runs", "adapter cards A2–A27: the catalogue lists only demo_echo"),
    // The browser hand-off and live view (R25).
    ("jobs/handoff-no-browser", "R25 heimdall-browser: POST /api/runs/{id}/handoff"),
    ("liveview/handoff-missing-run", "R25 heimdall-browser: POST /api/runs/{id}/handoff"),
    // The geolocation agent's control routes (R20).
    ("geoint/tools", "R20 heimdall-agent: GET .../tools"),
    ("geoint/tools-missing", "R20 heimdall-agent: GET .../tools"),
    ("geoint/tools-after", "R20 heimdall-agent: GET .../tools"),
    ("geoint/agent-run", "R20 heimdall-agent: POST .../run"),
    ("geoint/agent-run-missing", "R20 heimdall-agent: POST .../run"),
    ("geoint/agent-run-when-closed", "R20 heimdall-agent: POST .../run"),
    ("geoint/agent-next", "R20 heimdall-agent: POST .../next"),
    ("geoint/agent-next-missing", "R20 heimdall-agent: POST .../next"),
    ("geoint/agent-pause", "R20 heimdall-agent: POST .../pause"),
    ("geoint/agent-pause-missing", "R20 heimdall-agent: POST .../pause"),
    ("geoint/agent-resume", "R20 heimdall-agent: POST .../resume"),
    ("geoint/agent-resume-missing", "R20 heimdall-agent: POST .../resume"),
    ("geoint/agent-cancel", "R20 heimdall-agent: POST .../cancel"),
    ("geoint/agent-cancel-missing", "R20 heimdall-agent: POST .../cancel"),
    ("geoint/agent-outside-tools-allow", "R20 heimdall-agent: POST .../outside-tools/allow"),
    ("geoint/agent-outside-tools-allow-missing", "R20 heimdall-agent: POST .../outside-tools/allow"),
    ("geoint/agent-outside-tools-withdraw", "R20 heimdall-agent: POST .../outside-tools/withdraw"),
    ("geoint/agent-outside-tools-withdraw-missing", "R20 heimdall-agent: POST .../outside-tools/withdraw"),
    ("geoint/get-confirmed", "R20 heimdall-agent: the trail holds the outside-tool steps"),
    // The AI summary and suggestion routes (this crate, once A20 and A21 are in).
    ("ai/summary-none", "R21 after A20 ai_summary: GET /api/cases/{id}/ai/summary"),
    ("ai/summary-missing-case", "R21 after A20 ai_summary: GET /api/cases/{id}/ai/summary"),
    ("ai/summary-missing-case-start", "R21 after A20 ai_summary: POST /api/cases/{id}/ai/summary"),
    ("ai/summary-when-disabled", "R21 after A20 ai_summary: POST /api/cases/{id}/ai/summary"),
    ("ai/summary-start", "R21 after A20 ai_summary: POST /api/cases/{id}/ai/summary"),
    ("ai/summary-job", "R21 after A20 ai_summary: the summary job"),
    ("ai/summary-after", "R21 after A20 ai_summary: GET /api/cases/{id}/ai/summary"),
    ("ai/suggestions-none", "R21 after A21 ai_suggest: GET /api/cases/{id}/ai/suggestions"),
    ("ai/suggestions-missing-case", "R21 after A21 ai_suggest: GET /api/cases/{id}/ai/suggestions"),
    ("ai/suggestions-missing-case-start", "R21 after A21 ai_suggest: POST /api/cases/{id}/ai/suggestions"),
    ("ai/suggestions-when-disabled", "R21 after A21 ai_suggest: POST /api/cases/{id}/ai/suggestions"),
    ("ai/suggestions-start", "R21 after A21 ai_suggest: POST /api/cases/{id}/ai/suggestions"),
    ("ai/suggestions-job", "R21 after A21 ai_suggest: the suggestions job"),
    ("ai/suggestions-after", "R21 after A21 ai_suggest: GET /api/cases/{id}/ai/suggestions"),
];

const USERNAME: &str = "operator";
const QUEUES: [&str; 4] = ["default", "media", "ai", "browser"];
/// The Redis database the replay uses, emptied first (other tests share database 0).
const REDIS_DB: u32 = 15;

fn redis_url() -> String {
    let base =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let base = base.rsplit_once('/').map_or(base.as_str(), |(head, _)| head).to_owned();
    format!("{base}/{REDIS_DB}")
}

async fn fresh_redis() -> Option<ConnectionManager> {
    let client = redis::Client::open(redis_url()).ok()?;
    let manager = match tokio::time::timeout(Duration::from_secs(5), ConnectionManager::new(client)).await {
        Ok(Ok(m)) => m,
        _ => {
            assert!(
                std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").is_err(),
                "Redis is required (HEIMDALL_TEST_REQUIRE_SERVICES) but not reachable"
            );
            return None;
        }
    };
    let mut conn = manager.clone();
    redis::cmd("FLUSHDB").query_async::<()>(&mut conn).await.unwrap();
    Some(manager)
}

/// A worker for the test: claims queued runs and runs them to their end, as card R19's will.
fn spawn_worker(deps: Deps) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let queues: Vec<String> = QUEUES.iter().map(|q| (*q).to_owned()).collect();
        loop {
            let claim = match deps.db.acquire().await {
                Ok(mut conn) => queue::claim_next(&mut conn, &queues, "contract-worker").await.ok().flatten(),
                Err(_) => None,
            };
            match claim {
                Some(claim) => {
                    let _ = execute_run(&deps, &claim.run_id).await;
                }
                None => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replays_the_python_api_recording() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let Some(redis) = fresh_redis().await else { return };
    let recording = Recording::bundled().unwrap();
    assert_eq!(recording.operator.username, USERNAME);

    let work = tempfile::tempdir().unwrap();
    let mut settings = Settings::from_vars([
        ("HEIMDALL_EVIDENCE_DIR", work.path().join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_MAP__DIR", work.path().join("map").to_string_lossy().into_owned()),
        ("HEIMDALL_REDIS_URL", redis_url()),
    ])
    .unwrap();
    // The recorder's key (`contract_api.py`: bytes 7..39, base64).
    settings.secrets_key = Some(Secret::new("BwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSY="));
    std::fs::create_dir_all(&settings.evidence_dir).unwrap();

    let db = test_db.runtime();
    let secret = {
        let mut tx = db.begin().await.unwrap();
        let new = heimdall_auth::service::create_operator(&mut tx, USERNAME, &recording.operator.password)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        new.totp_secret
    };

    let client = redis::Client::open(redis_url()).unwrap();
    let store = FilesystemBlobStore::new(&settings.evidence_dir).unwrap();
    let registry = heimdall_adapters::registry(&[]).unwrap();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
    let tile_service = Arc::new(TileService::new(settings.clone(), redis.clone()));
    let lazy =
        ConnectionManager::new_lazy_with_config(client.clone(), ConnectionManagerConfig::new()).unwrap();
    let state = AppState::new(
        settings.clone(),
        db.clone(),
        lazy.clone(),
        client,
        store.clone(),
        registry,
        enqueuer.clone(),
        Arc::new(RedisTileRequester::new(lazy)),
    );
    let worker = spawn_worker(Deps {
        db: db.clone(),
        redis: redis.clone(),
        store,
        registry: state.registry.clone(),
        settings: state.settings.clone(),
        enqueuer,
        browsers: None,
        providers: None,
        tiles: Some(tile_service),
        skills: None,
        agent: Arc::new(NoAgent),
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(heimdall_api::serve(listener, heimdall_api::app(state), async move {
        let _ = stopped.await;
    }));

    let report = Replay::new(recording, &base)
        .unwrap()
        .totp_secret(&secret)
        .unwrap()
        .poll_timeout(Duration::from_secs(10))
        .run()
        .await
        .unwrap();

    let _ = stop.send(());
    let _ = server.await;
    worker.abort();
    db.close().await;
    test_db.drop().await;

    let to_come: BTreeMap<&str, &str> = STILL_TO_COME.iter().copied().collect();
    let mut unexpected = Vec::new();
    let mut now_passing = Vec::new();
    let mut waiting = 0;
    for exchange in &report.exchanges {
        let same = exchange.outcome == Outcome::Same;
        match (to_come.get(exchange.name.as_str()), same) {
            (None, true) => {}
            (None, false) => unexpected.push(exchange),
            (Some(_), true) => now_passing.push(exchange.name.clone()),
            (Some(_), false) => waiting += 1,
        }
    }
    let mut message = String::new();
    for exchange in &unexpected {
        message.push_str(&format!("- {} ({} {})\n", exchange.name, exchange.method, exchange.path));
        match &exchange.outcome {
            Outcome::Differs(differences) => {
                for d in differences {
                    message.push_str(&format!("    {d}\n"));
                }
            }
            other => message.push_str(&format!("    {other:?}\n")),
        }
    }
    assert!(
        unexpected.is_empty(),
        "{} of {} exchanges differ from the recording ({waiting} more wait for other cards):\n{message}",
        unexpected.len(),
        report.exchanges.len()
    );
    assert!(
        now_passing.is_empty(),
        "these exchanges are answered as recorded now; take them off STILL_TO_COME: {now_passing:?}"
    );
    assert_eq!(waiting, to_come.len(), "every listed exchange is in the recording");
}
