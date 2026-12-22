//! What the recipe tests share: a database with one case, a worker loop, and stand-in adapters.
//!
//! A stand-in has the real adapter's manifest (its name, input field and queue are what the recipes
//! go by) and answers with what a test's function makes of its input.
#![allow(clippy::unwrap_used, dead_code)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, InputError, Registry, RunContext,
    RunSummary,
};
use heimdall_adapters::erase;
use heimdall_core::Settings;
use heimdall_core::canonical::sha256_hex;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::queue::claim_next;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_jobs::{Enqueuer, PgEnqueuer};
use heimdall_recipes::{Recipes, Start};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};

pub const CASE: &str = "01JF0000000000000000000CA1";

// ---------- stand-in adapters ----------

/// What a stand-in does with one input.
#[derive(Default)]
pub struct Does {
    /// Saved as evidence of the case.
    pub saves: Vec<Vec<u8>>,
    /// `(kind, payload)`.
    pub finds: Vec<(&'static str, Value)>,
    pub fails: Option<AdapterError>,
}

impl Does {
    pub fn find(kind: &'static str, payload: Value) -> Self {
        Self { finds: vec![(kind, payload)], ..Self::default() }
    }

    pub fn fail(error: AdapterError) -> Self {
        Self { fails: Some(error), ..Self::default() }
    }
}

type Act = dyn Fn(&Map<String, Value>) -> Does + Send + Sync;

/// Any object; `{"refuse": true}` isn't valid.
pub struct Raw(Map<String, Value>);

impl AdapterInput for Raw {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        match raw {
            Value::Object(map) if map.values().any(|v| v == "refused") => {
                Err(vec![InputError::at("username", "that is no username")])
            }
            Value::Object(map) => Ok(Self(map.clone())),
            _ => Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]),
        }
    }

    fn json_schema() -> Value {
        json!({"type": "object"})
    }

    fn dump(&self) -> Option<Value> {
        Some(Value::Object(self.0.clone()))
    }
}

pub struct StandIn {
    meta: AdapterMeta,
    act: Box<Act>,
    noisy: bool,
}

#[async_trait]
impl Adapter for StandIn {
    type Input = Raw;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    fn noisy(&self, _: &Raw) -> bool {
        self.noisy
    }

    async fn run(&self, ctx: &dyn RunContext, input: Raw) -> Result<RunSummary, AdapterError> {
        let does = (self.act)(&input.0);
        for bytes in does.saves {
            let options = CaptureOptions { origin: Some("download".to_owned()), ..CaptureOptions::default() };
            ctx.capture(CaptureData::Bytes(bytes), options).await?;
        }
        for (kind, payload) in does.finds {
            ctx.result_of(kind, payload).await?;
        }
        does.fails.map_or_else(|| Ok(RunSummary::default()), Err)
    }
}

/// A stand-in for the adapter of this manifest.
pub fn stand_in(
    manifest: &str,
    act: impl Fn(&Map<String, Value>) -> Does + Send + Sync + 'static,
) -> Arc<dyn DynAdapter> {
    erase(StandIn { meta: AdapterMeta::from_toml(manifest).unwrap(), act: Box::new(act), noisy: false })
}

/// [`stand_in`], for an adapter whose runs need the case's noisy-actions toggle.
pub fn noisy_stand_in(manifest: &str) -> Arc<dyn DynAdapter> {
    let meta = AdapterMeta::from_toml(manifest).unwrap();
    erase(StandIn { meta, act: Box::new(|_| Does::default()), noisy: true })
}

/// A manifest for a tool the tests make up.
pub fn manifest(name: &str, pivot: &str) -> String {
    format!(
        "name = \"{name}\"\nversion = \"1.0.0\"\nkind = \"api\"\ntitle = \"The {name}\"\ninputs = []\n\
         outputs = []\nsource_key = \"{name}\"\nenabled_by_default = true\nrequires = []\n\
         [rate_limit]\nrate = 100\nper_seconds = 1\nburst = 100\nconcurrency = 8\n\
         [timeouts]\nrun_s = 30\n[egress]\ndefault_route = \"direct\"\n[retry]\nmax_attempts = 1\non = []\n\
         [pivot]\n{pivot}\n"
    )
}

pub const USERNAME: &str = include_str!("../../../../adapters/heimdall-adapter-inv-username/adapter.toml");
pub const THUMBS: &str = include_str!("../../../../adapters/heimdall-adapter-media-thumbs/adapter.toml");
pub const INGEST: &str = include_str!("../../../../adapters/heimdall-adapter-media-ingest/adapter.toml");
pub const KEYFRAMES: &str =
    include_str!("../../../../adapters/heimdall-adapter-media-keyframes/adapter.toml");
pub const METADATA: &str = include_str!("../../../../adapters/heimdall-adapter-media-metadata/adapter.toml");

/// A one-pixel PNG of its own for each `n`.
pub fn picture(n: u8) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
        let body = [kind.as_slice(), data].concat();
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    // zlib, one stored block: the row's filter byte and the grey pixel.
    let adler = ((2 + u32::from(n)) << 16) | (1 + u32::from(n));
    let mut data = vec![0x78, 0x01, 0x01, 2, 0, 0xfd, 0xff, 0, n];
    data.extend(adler.to_be_bytes());
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |c, _| if c & 1 == 1 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 })
    })
}

pub fn hash(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

// ---------- a worker ----------

pub struct Env {
    pub db: TestDatabase,
    pub deps: Deps,
    pub recipes: Arc<Recipes>,
    _dir: tempfile::TempDir,
}

/// A migrated database with one open case, and a worker's resources on these adapters. None without
/// a database (`HEIMDALL_TEST_REQUIRE_SERVICES` makes that a failure). `proxy` is every route's.
pub async fn env(adapters: Vec<Arc<dyn DynAdapter>>, proxy: Option<&str>) -> Option<Env> {
    on(Registry::new(adapters, &[]).unwrap(), proxy).await
}

pub async fn on(registry: Registry, proxy: Option<&str>) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Recipes')"#)
        .bind(CASE)
        .execute(db.owner().pool())
        .await
        .unwrap();
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let dir = tempfile::tempdir().unwrap();
    let route = proxy.map_or_else(|| json!({}), |p| json!({"proxy": p}));
    let settings = Arc::new(
        Settings::from_vars([
            ("HEIMDALL_EVIDENCE_DIR".to_owned(), dir.path().join("evidence").to_string_lossy().into_owned()),
            ("HEIMDALL_EGRESS__ROUTES".to_owned(), json!({"direct": route, "vpn": route}).to_string()),
        ])
        .unwrap(),
    );
    let registry = Arc::new(registry);
    let recipes = Arc::new(Recipes::new(registry.clone(), &settings.geoint));
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.runtime()));
    let deps = Deps {
        db: db.runtime(),
        redis,
        store: FilesystemBlobStore::new(dir.path().join("evidence")).unwrap(),
        registry,
        settings,
        enqueuer,
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: recipes.clone(),
    };
    Some(Env { db, deps, recipes, _dir: dir })
}

impl Env {
    /// Starts a recipe and returns its job's id.
    pub async fn start(&self, recipe: &str, input: Value) -> heimdall_jobs::Result<String> {
        let start = Start {
            case_id: CASE.to_owned(),
            recipe: recipe.to_owned(),
            input: input.as_object().unwrap().clone(),
            ..Start::default()
        };
        let d = &self.deps;
        self.recipes.start(&d.db, &d.redis, d.enqueuer.as_ref(), &start).await.map(|job| job.id)
    }

    pub async fn answer(&self, job: &str, chosen: &[&str], input: Value) -> heimdall_jobs::Result<()> {
        let answer = heimdall_recipes::Answer {
            chosen: chosen.iter().map(|c| (*c).to_owned()).collect(),
            input: input.as_object().unwrap().clone(),
        };
        let d = &self.deps;
        self.recipes.answer(&d.db, &d.redis, d.enqueuer.as_ref(), job, &answer).await.map(|_| ())
    }

    /// Runs one claimable run, as a worker does. False when there is none.
    pub async fn work_one(&self) -> bool {
        let queues = ["default", "media", "ai", "browser"].map(str::to_owned);
        let claim = {
            let mut conn = self.deps.db.acquire().await.unwrap();
            claim_next(&mut conn, &queues, "tests").await.unwrap()
        };
        let Some(claim) = claim else { return false };
        execute_run(&self.deps, &claim.run_id).await.unwrap();
        true
    }

    /// Runs everything there is to run.
    pub async fn work(&self) {
        while self.work_one().await {}
    }

    pub async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(self.db.owner().pool()).await.unwrap();
    }

    pub async fn column(&self, sql: &'static str, bind: &str) -> Vec<String> {
        sqlx::query_scalar(sql).bind(bind).fetch_all(self.db.owner().pool()).await.unwrap()
    }

    /// The job's status and its recipe's state.
    pub async fn job(&self, id: &str) -> (String, Value) {
        sqlx::query_as("SELECT status, recipe_state FROM jobs.job WHERE id = $1")
            .bind(id)
            .fetch_one(self.db.owner().pool())
            .await
            .unwrap()
    }

    /// `adapter input status` of the job's runs, in the order they were made.
    pub async fn runs(&self, id: &str) -> Vec<(String, Value, String)> {
        sqlx::query_as("SELECT adapter, input, status FROM jobs.adapter_run WHERE job_id = $1 ORDER BY id")
            .bind(id)
            .fetch_all(self.db.owner().pool())
            .await
            .unwrap()
    }
}

/// Each step's status, in order.
pub fn statuses(state: &Value) -> Vec<&str> {
    state["steps"].as_array().unwrap().iter().map(|s| s["status"].as_str().unwrap()).collect()
}

/// A log the closures of stand-ins write to.
pub type Log = Arc<Mutex<Vec<String>>>;
