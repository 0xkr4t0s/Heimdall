//! INV-003 through the runner: a username search's avatars are fetched by an added run, accounts
//! with matching ones are linked, and merging them is suggested. Two stand-in adapters play
//! `inv_username` and `inv_avatar` (whose own tests are in its crate).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Cursor;
use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, EmitOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, Registry, RunContext, RunSummary,
};
use heimdall_core::config::Settings;
use heimdall_evidence::blobstore::FilesystemBlobStore;
use heimdall_ftm::Props;
use heimdall_graph::resolution::list_suggestions;
use heimdall_jobs::adapter_state::set_adapter_override;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use serde_json::{Value, json};

const CASE: &str = "01JF0000000000000000000CA1";

struct Stand(AdapterMeta);

impl Stand {
    fn new(name: &str) -> Self {
        let extra =
            if name == "inv_avatar" { "[config]\nphash_max_distance = 6\nmax_links = 200\n" } else { "" };
        let toml = format!(
            "name = \"{name}\"\nversion = \"1.0.0\"\nkind = \"api\"\ntitle = \"{name}\"\nsource_key = \"{name}\"\n\
             [rate_limit]\nrate = 100\nper_seconds = 1\nburst = 100\nconcurrency = 2\n\
             [egress]\ndefault_route = \"direct\"\n{extra}"
        );
        Self(AdapterMeta::from_toml(&toml).unwrap())
    }
}

struct Raw(Value);

impl AdapterInput for Raw {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        Ok(Self(raw.clone()))
    }
    fn dump(&self) -> Option<Value> {
        Some(self.0.clone())
    }
    fn json_schema() -> Value {
        json!({"type": "object"})
    }
}

/// `scene-<n>-<size>.png` in an avatar's address: picture `n` at a size.
fn picture(url: &str) -> Vec<u8> {
    let name = url.rsplit('/').next().unwrap().trim_end_matches(".png");
    let mut parts = name.split('-').skip(1).map(|p| p.parse::<u32>().unwrap());
    let (n, size) = (f64::from(parts.next().unwrap()), parts.next().unwrap());
    let image = image::RgbImage::from_fn(size, size, |x, y| {
        let (u, v) = (f64::from(x) / f64::from(size), f64::from(y) / f64::from(size));
        let wave = ((u * (5.0 + 4.0 * n)).sin() * (v * (3.0 + 7.0 * n)).cos() + 1.0) / 2.0;
        image::Rgb([(wave * 255.0) as u8, (wave * 200.0) as u8, (v * 90.0) as u8])
    });
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[async_trait]
impl Adapter for Stand {
    type Input = Raw;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, ctx: &dyn RunContext, input: Raw) -> Result<RunSummary, AdapterError> {
        let list = input.0["accounts"].as_array().unwrap().clone();
        for item in &list {
            if self.0.name == "inv_username" {
                let mut props = Props::new();
                props.set("username", [item["username"].as_str().unwrap().to_owned()]);
                props.set("service", [item["platform"].as_str().unwrap().to_owned()]);
                let id = ctx.emit_entity("UserAccount", &props, EmitOptions::default()).await?.id;
                let mut hit = item.clone();
                hit["entity_id"] = json!(id);
                ctx.result_of("AccountHit", hit).await?;
            } else {
                let url = item["url"].as_str().unwrap();
                let got = ctx.capture(CaptureData::Bytes(picture(url)), CaptureOptions::default()).await?;
                let mut avatar = item.clone();
                avatar["sha256"] = json!(got.sha256.to_string());
                avatar["compared"] = json!(true);
                ctx.result_of("AccountAvatar", avatar).await?;
            }
        }
        Ok(RunSummary { message: "done".into(), ..RunSummary::default() })
    }
}

struct Bench {
    db: TestDatabase,
    deps: Deps,
    _store: tempfile::TempDir,
}

impl Bench {
    async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        sqlx::raw_sql(
            r#"INSERT INTO core."case" (id, title, description, status, noisy_actions, llm_policy, created_at, updated_at)
               VALUES ('01JF0000000000000000000CA1', 'c', '', 'open', false, 'hosted', now(), now())"#,
        )
        .execute(db.owner().pool())
        .await
        .unwrap();
        let url = std::env::var("HEIMDALL_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
        let redis = redis::aio::ConnectionManager::new(redis::Client::open(url).unwrap())
            .await
            .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
        let store = tempfile::tempdir().unwrap();
        let registry = Registry::new(
            vec![Arc::new(Stand::new("inv_username")), Arc::new(Stand::new("inv_avatar"))],
            &[],
        )
        .unwrap();
        let deps = Deps {
            db: db.runtime().clone(),
            redis,
            store: FilesystemBlobStore::new(store.path()).unwrap(),
            registry: Arc::new(registry),
            settings: Arc::new(Settings::from_vars(Vec::<(String, String)>::new()).unwrap()),
            enqueuer: Arc::new(RecordingEnqueuer::new()),
            browsers: None,
            providers: None,
            tiles: None,
            skills: None,
            agent: Arc::new(NoAgent),
            recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
        };
        Some(Self { db, deps, _store: store })
    }

    /// Runs a search that finds these (platform, avatar address) accounts; returns the added runs.
    async fn search(&self, job: &str, accounts: &[(&str, Value)]) -> Vec<String> {
        let accounts: Vec<Value> = accounts
            .iter()
            .map(|(p, url)| json!({"platform": p, "username": "alice", "avatar_url": url}))
            .collect();
        sqlx::query("INSERT INTO jobs.job (id, case_id, input, status, created_at) VALUES ($1, $2, '{}', 'queued', now())")
            .bind(job)
            .bind(CASE)
            .execute(self.db.owner().pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue, attempts)
             VALUES ($1, $1, 'inv_username', '1.0.0', '', $2, 'queued', 'default', 0)",
        )
        .bind(job)
        .bind(json!({"accounts": accounts}))
        .execute(self.db.owner().pool())
        .await
        .unwrap();
        assert_eq!(execute_run(&self.deps, job).await.unwrap(), "succeeded");
        sqlx::query_scalar(
            "SELECT id FROM jobs.adapter_run WHERE job_id = $1 AND adapter = 'inv_avatar' ORDER BY id",
        )
        .bind(job)
        .fetch_all(self.db.owner().pool())
        .await
        .unwrap()
    }

    async fn job_status(&self, job: &str) -> String {
        sqlx::query_scalar("SELECT status FROM jobs.job WHERE id = $1")
            .bind(job)
            .fetch_one(self.db.owner().pool())
            .await
            .unwrap()
    }

    /// The suggested pairs, by platform.
    async fn suggested(&self) -> Vec<(String, String)> {
        let mut conn = self.db.runtime().acquire().await.unwrap();
        let mut out = Vec::new();
        for s in list_suggestions(&mut conn, CASE, 100).await.unwrap() {
            assert_eq!((s.suggestion.reason.as_str(), s.suggestion.score), ("same avatar", 0.6));
            let mut services = Vec::new();
            for id in [&s.a.id, &s.b.id] {
                let props = heimdall_graph::service::own_props(&mut conn, id).await.unwrap();
                services.push(props.get("service")[0].clone());
            }
            services.sort();
            out.push((services[0].clone(), services[1].clone()));
        }
        out.sort();
        out
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.db.owner().pool()).await.unwrap()
    }
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

#[tokio::test]
async fn inv003_accounts_sharing_an_avatar_are_linked_and_suggested_across_searches() {
    let Some(bench) = Bench::new().await else { return };
    let added = bench
        .search(
            "JOB1",
            &[
                ("GitHub", json!("https://gh.example/scene-1-200.png")),
                ("Reddit", json!("https://rd.example/scene-1-90.png")),
                ("Steam", json!("https://st.example/scene-3-120.png")),
                ("Forum", Value::Null),
                ("Blog", json!("not an address")),
            ],
        )
        .await;
    assert_eq!(added.len(), 1);
    assert_eq!(bench.job_status("JOB1").await, "queued", "the job waits for the avatars");
    assert_eq!(execute_run(&bench.deps, &added[0]).await.unwrap(), "succeeded");
    assert_eq!(bench.job_status("JOB1").await, "succeeded");
    assert_eq!(bench.suggested().await, owned(&[("GitHub", "Reddit")]));
    let link = "SELECT count(*) FROM graph.edge WHERE schema = 'HdSameAvatar' AND source_id <> target_id";
    assert_eq!(bench.count(link).await, 1);
    // The link cites both pictures.
    let cited = "SELECT count(DISTINCT evidence_sha256) FROM graph.statement WHERE adapter = 'inv_avatar' AND prop = 'phashDistance'";
    assert_eq!(bench.count(cited).await, 2);
    let said = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM jobs.run_event WHERE run_id = $1 AND type = 'run_status' ORDER BY id DESC LIMIT 1",
    )
    .bind(&added[0])
    .fetch_one(bench.db.owner().pool())
    .await
    .unwrap();
    assert_eq!(said["summary"], "done; 1 pair of accounts shares an avatar");

    // A later search's avatar matches the earlier ones; nothing is linked twice.
    let added = bench
        .search(
            "JOB2",
            &[
                ("GitHub", json!("https://gh.example/scene-1-200.png")),
                ("Flickr", json!("https://fl.example/scene-1-150.png")),
            ],
        )
        .await;
    assert_eq!(execute_run(&bench.deps, &added[0]).await.unwrap(), "succeeded");
    let three = owned(&[("Flickr", "GitHub"), ("Flickr", "Reddit"), ("GitHub", "Reddit")]);
    assert_eq!(bench.suggested().await, three);
    assert_eq!(bench.count(link).await, 3);
    bench.db.drop().await;
}

#[tokio::test]
async fn inv003_a_search_without_avatars_adds_no_run() {
    let Some(bench) = Bench::new().await else { return };
    assert!(bench.search("JOB1", &[("Forum", Value::Null)]).await.is_empty());
    assert_eq!(bench.job_status("JOB1").await, "succeeded");
    let mut conn = bench.db.runtime().acquire().await.unwrap();
    set_adapter_override(&mut conn, "inv_avatar", Some(false), None).await.unwrap();
    drop(conn);
    let off = bench.search("JOB2", &[("GitHub", json!("https://gh.example/scene-1-200.png"))]).await;
    assert!(off.is_empty(), "the adapter is switched off");
    bench.db.drop().await;
}
