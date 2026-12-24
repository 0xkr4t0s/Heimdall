//! The API recording (`heimdall-contract`, card R7) replayed against the whole Rust application,
//! served over TCP as `heimdall api` serves it (docs/08 §8, card R21).
//!
//! The server is set up as the recording's target must be: a freshly migrated database, an empty
//! Redis database, default settings with a secrets key, empty evidence and map directories, no
//! Anthropic key, the recording's operator, every adapter the reference had, and a worker: a loop here
//! claims queued runs from Postgres and runs them with `heimdall-jobs`' runner, as the worker
//! does.
//!
//! Every exchange must be answered as recorded (gate G3).
#![allow(clippy::unwrap_used)]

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

/// A worker for the test: claims queued runs and runs them to their end.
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
        // The recording is of a map that doesn't stream.
        ("HEIMDALL_MAP__STREAM", "false".to_owned()),
        // The default model when the API was recorded.
        ("HEIMDALL_AI__MODEL", "claude-opus-5-5".to_owned()),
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
    // What Python recorded: its `GET /api/adapters` has none of the adapters built in Rust alone.
    let registry = heimdall_adapters::reference_registry(&[]).unwrap();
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
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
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

    let mut message = String::new();
    let mut differ = 0;
    for exchange in report.exchanges.iter().filter(|e| e.outcome != Outcome::Same) {
        differ += 1;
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
    assert!(!report.exchanges.is_empty());
    assert!(
        differ == 0,
        "{differ} of {} exchanges differ from the recording:\n{message}",
        report.exchanges.len()
    );
}
