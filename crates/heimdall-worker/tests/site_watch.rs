//! A watched place from the new scene to the alert (GEO-031, CORE-008), on the test Postgres: the monitor
//! finds a pass, the operator's rule starts `site_watch`, and only a change reaches the operator. The three
//! tools are stand-ins that answer with the real tools' own types and take only what the real ones take.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, Registry, RunContext, RunSummary,
};
use heimdall_adapters::ai_scene_change::{SceneChange, picture::Side, reply::Hidden, reply::Verdict};
use heimdall_adapters::geo_cdse::{SentinelScene, scene::Collection};
use heimdall_core::Settings;
use heimdall_core::config::AlertSeverity;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::models::now;
use heimdall_jobs::queue::claim_next;
use heimdall_jobs::runner::execute_run;
use heimdall_jobs::{Deps, Enqueuer, PgEnqueuer};
use heimdall_monitors::alerts::{Alert, Filter, list};
use heimdall_monitors::rules::store::{Limits, NewRule, RulePatch};
use heimdall_monitors::rules::{self, Action};
use heimdall_monitors::store::{self, NewMonitor};
use heimdall_store::testing::TestDatabase;
use heimdall_worker::queues::CronTask;
use heimdall_worker::worker::run_cron_task;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use time::{Duration, OffsetDateTime};

const CASE: &str = "01JF0000000000000000000CA1";
const PLACE: [f64; 4] = [13.0, 52.0, 13.1, 52.1];

/// What the sky and the model say next.
#[derive(Default)]
struct World {
    /// Days ago, cloud.
    passes: Vec<(i64, f64)>,
    verdict: Option<Verdict>,
    /// The share of the new picture under cloud.
    hidden: f64,
    /// The pairs that were compared.
    compared: Vec<(String, String)>,
}

type Shared = Arc<Mutex<World>>;

fn taken(days_ago: i64) -> OffsetDateTime {
    (now() - Duration::days(days_ago)).replace_time(time::macros::time!(10:20:21))
}

/// A Sentinel-2 product name, which the real tools read the time from.
fn scene_id(days_ago: i64) -> String {
    let day = taken(days_ago).date().to_string().replace('-', "");
    format!("S2B_MSIL2A_{day}T102021_N0511_R065_T33UUU_{day}T140000")
}

fn stamp(days_ago: i64) -> String {
    format!("{}T10:20:21.024Z", taken(days_ago).date())
}

fn scene(days_ago: i64, cloud: f64) -> Value {
    serde_json::to_value(SentinelScene {
        id: scene_id(days_ago),
        collection: Collection::Sentinel2,
        platform: Some("sentinel-2b".into()),
        acquired_at: Some(stamp(days_ago)),
        cloud_cover: Some(cloud),
        coverage: Some(1.0),
        bbox: None,
        geometry: Value::Null,
        orbit_state: None,
        relative_orbit: None,
        grid: None,
        instrument_mode: None,
        polarizations: Vec::new(),
        url: format!("https://stac.example/{days_ago}"),
        tile_url: None,
    })
    .unwrap()
}

/// A picture's hash holds the day it shows.
fn picture(days_ago: usize) -> String {
    format!("{days_ago:064}")
}

fn change(world: &World, before: &str, after: &str) -> Value {
    let side = |sha256: &str| {
        let days: i64 = sha256.parse().unwrap();
        Side {
            sha256: sha256.into(),
            scene_id: scene_id(days),
            acquired_at: stamp(days),
            style: "true_color".into(),
            resolution_m: 10.0,
            credit: "Copernicus".into(),
        }
    };
    let hidden = Hidden { picture: "after".into(), why: "cloud".into(), at: [0.0, 0.0, world.hidden, 1.0] };
    serde_json::to_value(SceneChange {
        verdict: world.verdict.unwrap(),
        verdict_note: None,
        summary: "A new quay.".into(),
        changes: Vec::new(),
        not_counted: Vec::new(),
        hidden: vec![hidden],
        hidden_share: world.hidden,
        dropped: Vec::new(),
        before: side(before),
        after: side(after),
        days_apart: 1,
        bbox: PLACE,
        detail_m: 10.0,
        gamma: 1.0,
        provider: None,
        model: None,
        prompt: None,
    })
    .unwrap()
}

struct Raw(Map<String, Value>);

impl AdapterInput for Raw {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        Ok(Self(raw.as_object().unwrap().clone()))
    }
    fn json_schema() -> Value {
        json!({"type": "object"})
    }
    fn dump(&self) -> Option<Value> {
        Some(Value::Object(self.0.clone()))
    }
}

struct Tool {
    meta: AdapterMeta,
    world: Shared,
}

#[async_trait]
impl Adapter for Tool {
    type Input = Raw;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, Raw(input): Raw) -> Result<RunSummary, AdapterError> {
        let real = heimdall_adapters::registry(&[]).unwrap();
        let real = &real.get(&self.meta.name).unwrap().adapter;
        let given = Value::Object(input);
        let read = real.validate_input(&given).unwrap_or_else(|e| panic!("{}: {e:?}", self.meta.name));
        let input = real.dump_input(&read).unwrap();
        let mut found = Vec::new();
        let mut failed = None;
        {
            let mut world = self.world.lock().unwrap();
            match self.meta.name.as_str() {
                "geo_cdse" => {
                    assert_eq!(input["bbox"], json!(PLACE));
                    let day = |days: i64| taken(days).date().to_string();
                    let within = |days: i64| {
                        input["date_from"].as_str().unwrap() <= day(days).as_str()
                            && day(days).as_str() <= input["date_to"].as_str().unwrap()
                    };
                    let most = input["max_cloud"].as_f64().unwrap();
                    let fit = world.passes.iter().filter(|(days, cloud)| within(*days) && *cloud <= most);
                    found.extend(fit.map(|(days, cloud)| ("SentinelScene", scene(*days, *cloud))));
                }
                "geo_satellite_history" => {
                    for id in input["scene_ids"].as_array().unwrap() {
                        let days =
                            (0..90usize).find(|d| *id == scene_id(i64::try_from(*d).unwrap())).unwrap();
                        let at = stamp(i64::try_from(days).unwrap());
                        let drawn = json!({"scene_id": id, "sha256": picture(days), "acquired_at": at});
                        found.push(("SentinelRender", drawn));
                    }
                }
                _ => {
                    let hash = |field: &str| input[field].as_str().unwrap().to_owned();
                    let (before, after) = (hash("before_sha256"), hash("after_sha256"));
                    if world.verdict.is_some() {
                        found.push(("SceneChange", change(&world, &before, &after)));
                    } else {
                        failed = Some(AdapterError::not_configured("the model has no key"));
                    }
                    world.compared.push((before, after));
                }
            }
        }
        for (kind, payload) in found {
            ctx.result_of(kind, payload).await?;
        }
        failed.map_or_else(|| Ok(RunSummary::default()), Err)
    }
}

struct Env {
    db: TestDatabase,
    deps: Deps,
    world: Shared,
    monitor: String,
    _dir: tempfile::TempDir,
}

/// A case with a monitor on the place whose first check has recorded a pass of 30 days ago, and with `rule`
/// a rule on it that is on.
async fn env(rule: bool) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let evidence = dir.path().join("evidence");
    let vars = [("HEIMDALL_EVIDENCE_DIR".to_owned(), evidence.to_string_lossy().into_owned())];
    let settings = Arc::new(Settings::from_vars(vars).unwrap());
    let world = Shared::default();
    let tools = ["geo_cdse", "geo_satellite_history", "ai_scene_change"].map(|name| {
        let toml = format!(
            "name = '{name}'\nversion = '1.0.0'\nkind = 'api'\ntitle = '{name}'\ninputs = []\noutputs = []\n\
             source_key = '{name}'\nqueue = 'default'\nenabled_by_default = true\n\
             [rate_limit]\nrate = 100\nper_seconds = 1\nburst = 100\nconcurrency = 8\n\
             [egress]\ndefault_route = 'direct'\n[retry]\nmax_attempts = 1\non = []\n"
        );
        let meta = AdapterMeta::from_toml(&toml).unwrap();
        heimdall_adapters::erase(Tool { meta, world: world.clone() })
    });
    let registry = Arc::new(Registry::new(tools.into(), &[]).unwrap());
    let runtime = db.runtime();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(runtime.clone()));
    let deps = Deps {
        db: runtime,
        redis,
        store: FilesystemBlobStore::new(evidence).unwrap(),
        registry: registry.clone(),
        settings: settings.clone(),
        enqueuer,
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: heimdall_worker::wiring::recipes(&registry, &settings),
    };
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Harbour')"#)
        .bind(CASE)
        .execute(deps.db.pool())
        .await
        .unwrap();
    world.lock().unwrap().passes = vec![(30, 5.0)];
    let new = NewMonitor {
        case_id: CASE.to_owned(),
        name: "The quay".to_owned(),
        adapter: "geo_cdse".to_owned(),
        input: json!({"bbox": PLACE, "max_cloud": 60}).as_object().unwrap().clone(),
        every_s: 86_400,
        severity: AlertSeverity::Info,
        media: None,
    };
    let mut tx = deps.db.begin().await.unwrap();
    let (monitor, _) = store::create(&mut tx, &registry, new, now()).await.unwrap();
    if rule {
        let rule = NewRule {
            case_id: CASE.to_owned(),
            name: "The quay".to_owned(),
            alert_kind: "changes".to_owned(),
            monitor_id: Some(monitor.clone()),
            changes: vec!["new".to_owned()],
            action: Action::Recipe("site_watch".to_owned()),
            input: json!({"bbox": PLACE, "style": "true_color"}).as_object().unwrap().clone(),
            take: [("taken_at".to_owned(), "values.acquired_at".to_owned())].into(),
            limits: Limits { run_usd: 0.5, day_starts: 10, day_usd: 5.0 },
        };
        let on = RulePatch { active: Some(true), ..RulePatch::default() };
        let id = rules::store::create(&mut tx, |_, _, _| Some(Vec::new()), rule).await.unwrap();
        rules::store::update(&mut tx, |_, _, _| Some(Vec::new()), &id, &on, now()).await.unwrap();
    }
    tx.commit().await.unwrap();
    let env = Env { db, deps, world, monitor, _dir: dir };
    env.work().await;
    let failed: Vec<Option<String>> =
        sqlx::query_scalar("SELECT error_message FROM jobs.adapter_run WHERE status <> 'succeeded'")
            .fetch_all(env.deps.db.pool())
            .await
            .unwrap();
    assert_eq!(failed, [], "the first check");
    env.cron(CronTask::RunMonitors).await;
    Some(env)
}

impl Env {
    async fn work(&self) {
        loop {
            let claim = {
                let mut conn = self.deps.db.acquire().await.unwrap();
                claim_next(&mut conn, &["default".to_owned()], "tests").await.unwrap()
            };
            let Some(claim) = claim else { return };
            execute_run(&self.deps, &claim.run_id).await.unwrap();
        }
    }

    async fn cron(&self, task: CronTask) {
        run_cron_task(&self.deps, None, task).await.unwrap();
    }

    /// A pass over the place, the check that finds it and what the rules do then.
    async fn pass(&self, days_ago: i64, verdict: Option<Verdict>, hidden: f64) {
        {
            let mut world = self.world.lock().unwrap();
            world.passes.insert(0, (days_ago, 10.0));
            (world.verdict, world.hidden) = (verdict, hidden);
        }
        sqlx::query("UPDATE monitors.monitor SET next_run_at = now()")
            .execute(self.deps.db.pool())
            .await
            .unwrap();
        self.cron(CronTask::RunMonitors).await; // starts the check
        self.work().await;
        self.cron(CronTask::RunMonitors).await; // reads it
    }

    async fn look(&self) {
        self.cron(CronTask::RunRules).await;
        self.work().await;
    }

    /// The monitor's alerts, newest first.
    async fn alerts(&self) -> Vec<Alert> {
        let filter = Filter { monitor_id: Some(self.monitor.clone()), ..Filter::default() };
        list(&mut self.deps.db.acquire().await.unwrap(), &filter, 50).await.unwrap()
    }

    /// The days ago of the pair that was compared last.
    fn compared(&self) -> (usize, usize) {
        let world = self.world.lock().unwrap();
        let (before, after) = world.compared.last().unwrap();
        (before.parse().unwrap(), after.parse().unwrap())
    }
}

fn day(days_ago: i64) -> String {
    taken(days_ago).date().to_string()
}

#[tokio::test]
async fn geo031_only_a_change_reaches_the_operator_and_the_rest_is_in_the_monitors_list() {
    let Some(env) = env(true).await else { return };
    assert_eq!(env.alerts().await.len(), 0, "the first check only records");

    // Nothing changed: the new scene is compared with the one of the catalogue.
    env.pass(12, Some(Verdict::NoVisibleChange), 0.0).await;
    let [found] = &env.alerts().await[..] else { panic!("one alert") };
    assert!(found.seen_at.is_some(), "a new picture alone is no news");
    env.look().await;
    assert_eq!(env.compared(), (30, 12));
    let [quiet] = &env.alerts().await[..] else { panic!("still one alert") };
    assert_eq!(quiet.title, format!("The quay: no visible change since {}", day(30)));
    assert!(quiet.seen_at.is_some() && quiet.rule_start_id.is_some());
    assert_eq!((quiet.ts, &quiet.payload["look"]["verdict"]), (found.ts, &json!("no_visible_change")));

    // Clouds: no all-clear, and not what the next one is compared with.
    env.pass(9, Some(Verdict::CantTell), 0.8).await;
    env.look().await;
    assert_eq!(env.compared(), (12, 9));
    env.pass(6, Some(Verdict::Changed), 0.0).await;
    env.look().await;
    assert_eq!(env.compared(), (12, 6));
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 3);
    assert_eq!(alerts[0].title, format!("The quay: something changed since {}", day(12)));
    assert_eq!(alerts[1].title, format!("The quay: can't tell what changed since {}", day(12)));
    let unseen: Vec<bool> = alerts.iter().map(|a| a.seen_at.is_none()).collect();
    assert_eq!(unseen, [true, false, false]);
    let look = &alerts[0].payload["look"];
    assert_eq!((&look["summary"], alerts[0].severity.as_str()), (&json!("A new quay."), "info"));
    let recipe: String = sqlx::query_scalar("SELECT recipe FROM jobs.job WHERE id = $1")
        .bind(look["job_id"].as_str().unwrap())
        .fetch_one(env.deps.db.pool())
        .await
        .unwrap();
    assert_eq!(recipe, "site_watch");
    // What it says now starts nothing again.
    env.look().await;
    assert_eq!(env.world.lock().unwrap().compared.len(), 3);

    // The changed picture was clear, so the next one is compared with it. The model is gone: that is news.
    env.pass(3, None, 0.0).await;
    env.look().await;
    assert_eq!(env.compared(), (6, 3));
    let failed = &env.alerts().await[0];
    assert_eq!(failed.title, "The quay: a new picture couldn't be compared");
    assert_eq!((failed.seen_at, failed.severity.as_str()), (None, "warning"));
    assert_eq!(failed.payload["look"]["summary"], "the model has no key");
    env.db.drop().await;
}

#[tokio::test]
async fn geo031_without_a_clear_picture_nothing_is_compared_and_nobody_is_told() {
    let Some(env) = env(true).await else { return };
    env.world.lock().unwrap().passes = vec![(30, 45.0)];
    env.pass(12, Some(Verdict::Changed), 0.0).await;
    env.look().await;
    assert_eq!(env.world.lock().unwrap().compared.len(), 0);
    let alert = &env.alerts().await[0];
    assert_eq!(alert.title, "The quay: a new picture, and nothing clear to compare it with yet");
    assert!(alert.seen_at.is_some());
    env.db.drop().await;
}

#[tokio::test]
async fn geo031_an_alert_the_rule_can_do_nothing_with_reaches_the_operator() {
    let Some(env) = env(true).await else { return };
    // As a rule made by hand can be: a field that a new picture doesn't have.
    sqlx::query(r#"UPDATE monitors.rule SET take = '{"taken_at": "values.no_such"}'"#)
        .execute(env.deps.db.pool())
        .await
        .unwrap();
    env.pass(12, None, 0.0).await;
    env.look().await;
    let [alert] = &env.alerts().await[..] else { panic!("one alert") };
    assert_eq!((alert.title.as_str(), alert.seen_at), ("The quay: 1 new satellite picture", None));
    env.db.drop().await;
}

#[tokio::test]
async fn core008_a_monitor_on_scenes_without_a_rule_alerts_as_every_monitor_does() {
    let Some(env) = env(false).await else { return };
    env.pass(12, None, 0.0).await;
    env.look().await;
    let [alert] = &env.alerts().await[..] else { panic!("one alert") };
    assert_eq!((alert.title.as_str(), alert.seen_at), ("The quay: 1 new satellite picture", None));
    assert_eq!(alert.payload["changes"][0]["title"], format!("Sentinel-2B on {} at 10:20 UTC", day(12)));
    assert_eq!(alert.payload["changes"][0]["values"]["acquired_at"], stamp(12));
    env.db.drop().await;
}
