//! Running the agent on the corpus: the real agent runtime, runner, tools and solver, in a scratch
//! database and folder that are thrown away afterwards, so nothing of a deployment is touched.
//!
//! One loop claims the runs an investigation queues and executes them, as the workers would. A run
//! that reaches outside the machine is answered from its recording. Without one it fails as not
//! recorded, which the agent sees as a source that is down; in record mode it runs for real and is
//! recorded. The scratch database and Redis are the ones of `deploy/docker-compose.test.yml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use heimdall_adapter_sdk::{DynAdapter, Registry};
use heimdall_agent::AgentRuntime;
use heimdall_ai::policy::Providers;
use heimdall_ai::{AiError, ledger};
use heimdall_cases::service::{CaseChanges, create_case, update_case};
use heimdall_core::Settings;
use heimdall_core::canonical::canonical_json;
use heimdall_core::errors::ErrorClass;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_geoint::registry::load_for_settings;
use heimdall_geoint::service::{self as geoint, NewInvestigation};
use heimdall_geoint_types::{Budget, GeointState};
use heimdall_jobs::adapter_state::setting_key;
use heimdall_jobs::queue::claim_next;
use heimdall_jobs::runner::Browsers;
use heimdall_jobs::{Deps, Enqueuer, PgEnqueuer, execute_run};
use heimdall_maps::tiles::TileService;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::corpus::{self, Item};
use super::judge::judge;
use super::record::RunRecord;
use super::recordings::{Recordings, Replay, of_run, recordable, recorded_adapters};
use super::score::{Photo, Report, Setup, Summary, answer, summarize};
use crate::run::{RETRY_ON, RETRY_WAIT_S, now_iso};

const REDIS_URL: &str = "redis://127.0.0.1:56379/0";
const SERVICES: &str = "docker compose -f deploy/docker-compose.test.yml up -d --wait";
/// Tool runs at once while recording, beside one browser. Replayed runs go one by one, so a run
/// of the eval always happens in the same order.
const AT_ONCE: usize = 4;
const WORKER: &str = "geoint-eval";
/// Between looks at a run that waits for its retry.
const POLL: Duration = Duration::from_millis(250);

/// A part of the agent that can be switched off, to measure what it is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// Clue-driven leads (MG.7c).
    Leads,
    /// The devil's-advocate pass before the shortlist (MG.7c).
    Challenge,
    /// Automatic picture matching (MG.12a): the `geo_match` tool.
    Matching,
}

const AGENT: &str = "ai_geolocate";
const MATCHER: &str = "geo_match";

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Leads => "leads",
            Self::Challenge => "challenge",
            Self::Matching => "matching",
        }
    }

    /// Whether this build has the part at all.
    pub fn exists(self, registry: &Registry) -> bool {
        match self {
            Self::Leads | Self::Challenge => {
                registry.get(AGENT).is_some_and(|a| a.adapter.meta().config.contains_key(self.name()))
            }
            Self::Matching => registry.get(MATCHER).is_some(),
        }
    }
}

/// The browsers a recording run may use, made on the eval's own Redis.
pub type BrowserFactory = Box<dyn Fn(&Arc<Settings>, &ConnectionManager) -> Option<Arc<dyn Browsers>>>;

/// What recording needs beside a replay.
#[derive(Default)]
pub struct Record {
    pub browsers: Option<BrowserFactory>,
    /// The adapter overrides saved in Settings (route, on or off), by adapter name: a tool goes out
    /// the way the operator chose for it.
    pub overrides: Vec<(String, Value)>,
}

pub struct BenchParts {
    pub corpus: PathBuf,
    /// The deployment's settings; the evidence and map folders are replaced.
    pub settings: Settings,
    pub environ: Vec<(String, String)>,
    pub providers: Providers,
    /// `hosted` or `local_only`.
    pub policy: String,
    pub budget: Budget,
    /// Offer the tools that send the photo or a search outside (13 §6).
    pub outside_tools: bool,
    pub off: BTreeSet<Part>,
    pub judge: bool,
    /// Run calls that have no recording for real, and record them.
    pub record: Option<Record>,
    /// Where each photo's full record goes ([`RunRecord`]), one file per photo; made if it isn't there.
    pub records: Option<PathBuf>,
}

/// Why the evaluation couldn't run at all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BenchError(pub String);

pub(crate) fn stop(e: impl std::fmt::Display) -> BenchError {
    BenchError(e.to_string())
}

/// A scratch database and the Redis beside it, which hold nothing of a deployment.
pub(crate) async fn scratch() -> Result<(ConnectionManager, TestDatabase), BenchError> {
    let url = std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| REDIS_URL.to_owned());
    let client = redis::Client::open(url).map_err(stop)?;
    let redis = client
        .get_connection_manager()
        .await
        .map_err(|e| BenchError(format!("the scratch Redis can't be reached ({e}): {SERVICES}")))?;
    let db = TestDatabase::migrated()
        .await
        .ok_or_else(|| BenchError(format!("the scratch database can't be reached: {SERVICES}")))?;
    Ok((redis, db))
}

/// The scratch environment the photos are run in.
pub struct Bench {
    parts: BenchParts,
    db: TestDatabase,
    deps: Deps,
    runtime: AgentRuntime,
    /// The adapters themselves, whatever `deps.registry` offers in their place.
    real: Registry,
    environ: Vec<(String, String)>,
    skills: Vec<String>,
    _dir: TempDir,
}

impl Bench {
    pub async fn open(mut parts: BenchParts) -> Result<Self, BenchError> {
        // Everything that can refuse comes before the database.
        parts.providers.for_policy(&parts.policy).map_err(|e| stop(shown(&e)))?;
        if let Some(dir) = &parts.records {
            std::fs::create_dir_all(dir)
                .map_err(|e| BenchError(format!("records: {}: {e}", dir.display())))?;
        }
        let mut environ = parts.environ.clone();
        let built = heimdall_adapters::registry(&environ).map_err(stop)?;
        for part in &parts.off {
            if !part.exists(&built) {
                return Err(BenchError(format!("this version has no {} to switch off", part.name())));
            }
            environ.push((
                format!("HEIMDALL_ADAPTER__AI_GEOLOCATE__{}", part.name().to_uppercase()),
                "false".into(),
            ));
        }
        let on = |name: &str| !(name == MATCHER && parts.off.contains(&Part::Matching));
        let adapters = built.iter().filter(|r| on(r.name())).map(|r| r.adapter.clone()).collect();
        let real = Registry::new(adapters, &environ).map_err(stop)?;
        let offered =
            if parts.record.is_some() { real.clone() } else { replaying(&real, &parts.corpus, &environ)? };

        let extra = parts.settings.geoint.extra_skills_dir.clone();
        let pack = load_for_settings(Path::new(""), extra.as_deref()).map_err(stop)?;
        let skills = pack.catalogue().iter().map(|s| s.reference()).collect();

        let dir = tempfile::tempdir().map_err(stop)?;
        parts.settings.evidence_dir = dir.path().join("evidence");
        parts.settings.map.dir = Some(dir.path().join("map"));
        if parts.record.is_none() {
            parts.settings.egress_routes.entry("direct".to_owned()).or_default(); // nothing goes out
        }
        let settings = Arc::new(parts.settings.clone());

        let (redis, db) = scratch().await?;
        let database = db.runtime();

        let registry = Arc::new(offered);
        let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(database.clone()));
        let runtime = AgentRuntime::new(
            database.clone(),
            redis.clone(),
            enqueuer.clone(),
            registry.clone(),
            settings.clone(),
        );
        let providers = parts.providers.clone();
        let browsers = parts.record.as_ref().and_then(|r| r.browsers.as_ref()?(&settings, &redis));
        let deps = Deps {
            db: database,
            redis: redis.clone(),
            store: FilesystemBlobStore::new(&settings.evidence_dir).map_err(stop)?,
            registry,
            settings: settings.clone(),
            enqueuer,
            browsers,
            providers: Some(Arc::new(move || {
                let providers = providers.clone();
                Box::pin(async move { Ok(providers) })
            })),
            tiles: Some(Arc::new(TileService::new((*settings).clone(), redis))),
            skills: Some(Arc::new(move || Ok(pack.clone()))),
            agent: Arc::new(runtime.clone()),
            recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
        };
        let bench = Self { parts, db, deps, runtime, real, environ, skills, _dir: dir };
        match bench.save_overrides().await {
            Ok(()) => Ok(bench),
            Err(e) => {
                bench.close().await;
                Err(stop(e))
            }
        }
    }

    /// Drops the scratch database; the folder goes with the value.
    pub async fn close(self) {
        self.deps.db.close().await;
        self.db.drop().await;
    }

    async fn save_overrides(&self) -> Result<(), sqlx::Error> {
        let Some(record) = &self.parts.record else { return Ok(()) };
        let mut conn = self.deps.db.acquire().await?;
        for (name, value) in &record.overrides {
            sqlx::query!("INSERT INTO core.setting (key, value) VALUES ($1, $2)", setting_key(name), value)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    /// Runs the agent on one photo. A loop that breaks off is the photo's `error`; an `Err` means
    /// that no further photo would fare better.
    pub async fn photo(&self, item: &Item) -> Result<Photo, BenchError> {
        let mut photo = Photo {
            id: item.id.clone(),
            tags: item.tags.clone(),
            country: item.country.clone(),
            accuracy_m: item.accuracy_m,
            ..Photo::default()
        };
        let (case_id, id) = self.investigate(item).await?;
        let driven = self.drive(item, &id, &mut photo.not_recorded).await;
        let done = match driven {
            Ok(broke_off) => self.measure(item, &case_id, &id, broke_off, &mut photo).await,
            Err(e) => Err(e),
        };
        // Also of a run that failed: that is when it is wanted most.
        let kept = self.keep(&case_id, &id, &photo).await;
        done.and(kept)?;
        Ok(photo)
    }

    async fn keep(&self, case_id: &str, id: &str, photo: &Photo) -> Result<(), BenchError> {
        let Some(dir) = &self.parts.records else { return Ok(()) };
        let mut conn = self.deps.db.acquire().await.map_err(stop)?;
        let state = geoint::read_state(&mut conn, id, None, i64::MAX).await.map_err(stop)?;
        RunRecord::read(&mut conn, case_id, photo, &state).await.map_err(stop)?.write(dir)
    }

    /// Fills in how the run went.
    async fn measure(
        &self,
        item: &Item,
        case_id: &str,
        id: &str,
        broke_off: Option<String>,
        photo: &mut Photo,
    ) -> Result<(), BenchError> {
        if broke_off.is_some() {
            self.runtime.cancel(id).await.map_err(stop)?;
        }
        let mut conn = self.deps.db.acquire().await.map_err(stop)?;
        let state = geoint::read_state(&mut conn, id, None, 10_000).await.map_err(stop)?;
        let spent = ledger::totals(&mut conn, Some(case_id), None, None).await.map_err(stop)?;
        drop(conn);

        let used = |key: &str| state.investigation.used.get(key).and_then(Value::as_i64).unwrap_or(0);
        photo.rounds = used("rounds");
        photo.tool_calls = used("tool_calls");
        photo.input_tokens = spent.input_tokens;
        photo.output_tokens = spent.output_tokens;
        photo.cost_usd = (spent.unpriced_calls == 0).then(|| spent.cost_usd());
        photo.candidates = state.candidates.len();
        let wait = state.investigation.agent.wait.as_ref();
        photo.stopped = wait.map(|w| w.reason.as_str().to_owned());
        photo.error = broke_off;
        if photo.stopped.as_deref() == Some("round_failed") {
            let (class, why) = last_failure(&state);
            if class == ErrorClass::NotConfigured.as_str() {
                return Err(BenchError(format!("{}: {why}", item.id)));
            }
            photo.error = Some(why);
        }
        if photo.error.is_none() {
            photo.answer = answer(item, &state.candidates).map_err(stop)?;
            if self.parts.judge
                && let Some(chain) = &item.reference_chain
            {
                let reference = std::fs::read_to_string(self.parts.corpus.join(chain)).map_err(stop)?;
                match self.judge(&reference, &state).await {
                    Ok(judgement) => photo.reasoning = Some(judgement),
                    Err(e) => photo.error = Some(format!("the judge failed: {}", shown(&e))),
                }
            }
        }
        Ok(())
    }

    async fn judge(&self, reference: &str, state: &GeointState) -> Result<super::judge::Judgement, AiError> {
        let provider = self.parts.providers.for_policy(&self.parts.policy)?;
        match judge(provider.as_ref(), reference, state).await {
            Err(e) if RETRY_ON.iter().any(|class| class.as_str() == e.error_class()) => {
                tokio::time::sleep(Duration::from_secs_f64(RETRY_WAIT_S)).await;
                judge(provider.as_ref(), reference, state).await
            }
            done => done,
        }
    }

    /// A case of its own with the photo in it, and an investigation on autopilot, started. Nothing
    /// in either names the photo: the agent reads both.
    async fn investigate(&self, item: &Item) -> Result<(String, String), BenchError> {
        let data = std::fs::read(self.parts.corpus.join(&item.file))
            .map_err(|e| BenchError(format!("{}: {e}", item.file)))?;
        let mut tx = self.deps.db.begin().await.map_err(stop)?;
        let case = create_case(&mut tx, "Photo", "", &[], &self.parts.policy).await.map_err(stop)?;
        if self.parts.outside_tools {
            let changes = CaseChanges { noisy_actions: Some(true), ..CaseChanges::default() };
            update_case(&mut tx, &case.id, &changes).await.map_err(stop)?;
        }
        let provenance = Provenance::new("upload", "operator");
        let subject =
            capture_bytes(&mut tx, &self.deps.store, &case.id, data, &provenance).await.map_err(stop)?;
        let new = NewInvestigation {
            subject_sha256: subject.sha256.to_string(),
            subject_kind: None,
            title: "Photo".to_owned(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let investigation =
            geoint::create_investigation(&mut tx, &case.id, &new, &self.parts.budget).await.map_err(stop)?;
        tx.commit().await.map_err(stop)?;
        if self.parts.outside_tools {
            self.runtime.allow_outside_tools(&investigation.id).await.map_err(stop)?;
        }
        self.runtime.start(&investigation.id).await.map_err(stop)?;
        Ok((case.id, investigation.id))
    }

    /// Executes what the investigation queues until the agent waits. Returns why it broke off, if
    /// it did.
    async fn drive(
        &self,
        item: &Item,
        id: &str,
        not_recorded: &mut Vec<String>,
    ) -> Result<Option<String>, BenchError> {
        let browser = vec!["browser".to_owned()];
        let others = ["ai", "default", "media"].map(str::to_owned).to_vec();
        let at_once = if self.parts.record.is_some() { AT_ONCE } else { 1 };
        let mut running = FuturesUnordered::new();
        let (mut browsing, mut busy) = (false, 0);
        loop {
            let mut conn = self.deps.db.acquire().await.map_err(stop)?;
            while busy < at_once
                && let Some(claim) = claim_next(&mut conn, &others, WORKER).await.map_err(stop)?
            {
                busy += 1;
                running.push(self.execute(item, claim.run_id, false));
            }
            if !browsing
                && (busy == 0 || at_once > 1)
                && let Some(claim) = claim_next(&mut conn, &browser, WORKER).await.map_err(stop)?
            {
                browsing = true;
                running.push(self.execute(item, claim.run_id, true));
            }
            drop(conn);
            if let Some((in_browser, done)) = running.next().await {
                if in_browser {
                    browsing = false
                } else {
                    busy -= 1
                }
                match done {
                    Ok(missing) => not_recorded.extend(missing),
                    Err(why) => {
                        // Let what is still out finish, so its result is recorded.
                        while running.next().await.is_some() {}
                        return Ok(Some(why));
                    }
                }
                continue;
            }
            self.runtime.advance(id).await.map_err(stop)?;
            let mut conn = self.deps.db.acquire().await.map_err(stop)?;
            let status = sqlx::query_scalar!("SELECT status FROM geoint.investigation WHERE id = $1", id)
                .fetch_one(&mut *conn)
                .await
                .map_err(stop)?;
            if status != "running" {
                return Ok(None);
            }
            let queued = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM jobs.adapter_run WHERE status = 'queued'"#
            )
            .fetch_one(&mut *conn)
            .await
            .map_err(stop)?;
            if queued == 0 {
                return Ok(Some("the investigation is running and has nothing left to run".to_owned()));
            }
            drop(conn);
            tokio::time::sleep(POLL).await; // a run waits for its retry
        }
    }

    /// Executes one run: for real, or from its recording. Returns the call if it had none.
    async fn execute(
        &self,
        item: &Item,
        run_id: String,
        browser: bool,
    ) -> (bool, Result<Option<String>, String>) {
        (browser, self.execute_(item, &run_id).await)
    }

    async fn execute_(&self, item: &Item, run_id: &str) -> Result<Option<String>, String> {
        let run = {
            let mut conn = self.deps.db.acquire().await.map_err(|e| e.to_string())?;
            sqlx::query!("SELECT adapter, input FROM jobs.adapter_run WHERE id = $1", run_id)
                .fetch_one(&mut *conn)
                .await
                .map_err(|e| e.to_string())?
        };
        let real = self.real.get(&run.adapter).filter(|r| recordable(r.adapter.meta()));
        let Some(real) = real else {
            execute_run(&self.deps, run_id).await.map_err(|e| e.to_string())?;
            return Ok(None);
        };
        let recordings = Recordings::of(&self.parts.corpus, &item.id);
        let found = recordings.find(&run.adapter, &run.input).map_err(|e| e.to_string())?;
        let missing = found.is_none();
        if let Some(recording) = found {
            let replay = Replay::new(real, Some((recordings, recording))).without_requirements();
            let mut deps = self.deps.clone();
            deps.registry = Arc::new(self.with(Arc::new(replay)).map_err(|e| e.0)?);
            execute_run(&deps, run_id).await.map_err(|e| e.to_string())?;
        } else {
            let status = execute_run(&self.deps, run_id).await.map_err(|e| e.to_string())?;
            if self.parts.record.is_some() {
                // A run put off for a retry comes back; one that failed for good is not recorded.
                if status == "retry" {
                    return Ok(None);
                }
                if let Some(recording) = of_run(&self.deps.db, run_id).await.map_err(|e| e.to_string())? {
                    recordings.save(&recording, &self.deps.store).map_err(|e| e.to_string())?;
                    return Ok(None);
                }
            }
        }
        Ok(missing.then(|| {
            let call = format!("{} {}", run.adapter, canonical_json(&run.input));
            call.chars().take(300).collect()
        }))
    }

    /// The registry with one adapter replaced.
    fn with(&self, one: Arc<dyn DynAdapter>) -> Result<Registry, BenchError> {
        let name = one.meta().name.clone();
        let rest = self.deps.registry.iter().filter(|r| r.name() != name).map(|r| r.adapter.clone());
        Registry::new(rest.chain([one]).collect(), &self.environ).map_err(stop)
    }

    /// What this bench runs with, for the report.
    fn about(&self, fingerprint: String) -> Result<Summary, BenchError> {
        let provider = self.parts.providers.for_policy(&self.parts.policy).map_err(|e| stop(shown(&e)))?;
        Ok(Summary {
            ran_at: now_iso(),
            provider: provider.name().as_str().to_owned(),
            model: provider.model().to_owned(),
            skills: self.skills.clone(),
            setup: Setup {
                corpus: fingerprint,
                max_rounds: self.parts.budget.max_rounds,
                max_tool_calls: self.parts.budget.max_tool_calls,
                max_input_tokens: self.parts.budget.max_input_tokens,
                outside_tools: self.parts.outside_tools,
                off: self.parts.off.iter().map(|p| p.name().to_owned()).collect(),
            },
            ..Summary::default()
        })
    }

    /// The prompts the rounds so far were asked with.
    async fn prompts(&self) -> Result<Vec<String>, BenchError> {
        let mut conn = self.deps.db.acquire().await.map_err(stop)?;
        sqlx::query_scalar!(
            r#"SELECT DISTINCT payload->'ai'->>'prompt' AS "prompt!" FROM geoint.step
               WHERE payload->'ai'->>'prompt' IS NOT NULL ORDER BY 1"#
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(stop)
    }
}

/// The adapters as a replay offers them: every one that reaches outside answers from recordings. One
/// with recordings in the corpus is on offer even where its key isn't set.
fn replaying(real: &Registry, corpus: &Path, environ: &[(String, String)]) -> Result<Registry, BenchError> {
    let recorded = recorded_adapters(corpus);
    let stand_in = |reg: &heimdall_adapter_sdk::RegisteredAdapter| -> Arc<dyn DynAdapter> {
        if !recordable(reg.adapter.meta()) {
            return reg.adapter.clone();
        }
        let replay = Replay::new(reg, None);
        Arc::new(if recorded.contains(reg.name()) { replay.without_requirements() } else { replay })
    };
    Registry::new(real.iter().map(stand_in).collect(), environ).map_err(stop)
}

pub(crate) fn shown(e: &AiError) -> String {
    format!("{}: {}", e.error_class(), e.message)
}

/// The class and message of the round that failed last.
pub(crate) fn last_failure(state: &GeointState) -> (String, String) {
    let failed = json!("round_failed");
    let step = state.steps.iter().rev().find(|s| s.payload.get("event") == Some(&failed));
    let text = |key: &str| {
        step.and_then(|s| s.payload.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned()
    };
    let round = step.and_then(|s| s.payload.get("round")).and_then(Value::as_i64).unwrap_or_default();
    (text("error_class"), format!("round {round} failed: {} {}", text("error_class"), text("error")))
}

/// Runs the agent on every photo and measures the answers. `progress` hears of each as it is done.
pub async fn evaluate(
    parts: BenchParts,
    items: &[Item],
    progress: &mut dyn FnMut(&Photo),
) -> Result<Report, BenchError> {
    let fingerprint = corpus::fingerprint(&parts.corpus, items).map_err(stop)?;
    let bench = Bench::open(parts).await?;
    let report = async {
        let about = bench.about(fingerprint)?;
        let mut photos = Vec::with_capacity(items.len());
        for item in items {
            let photo = bench.photo(item).await?;
            progress(&photo);
            photos.push(photo);
        }
        let Summary { ran_at, provider, model, skills, setup, .. } = about;
        let prompts = bench.prompts().await?;
        let summary = Summary { ran_at, provider, model, prompts, skills, setup, ..summarize(&photos) };
        Ok(Report { summary, photos })
    }
    .await;
    bench.close().await;
    report
}
