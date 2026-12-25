//! The worker's [`RunContext`] (04 §3). Port of `jobs/context.py`.
//!
//! Every call that writes is one short transaction, then its run event is published. A failure of
//! the database, Redis or the evidence store underneath a call is what the reference raises past
//! the adapter (its run then ends as `InternalError`): here the call returns an error to the
//! adapter and records the failure in the run's [`Failure`], which the runner reads first.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    AdapterKind, AdapterMeta, BoundLog, BrowserSession, CaptureData, CaptureOptions, CaseFindings,
    EmitOptions, Emitted, GeointSession, Http, LlmSession, MapTile, RateGate, ReadCase, Registry, RunContext,
    SessionAgent, SessionEnd, SkillSession, cancel::Cancelled, context::LogLevel,
};
use heimdall_core::AdapterError;
use heimdall_core::config::TileEncoding;
use heimdall_core::evidence::{EvidenceFile, EvidenceRef};
use heimdall_egress::{
    HttpClientOptions, RateLimit, RateLimiter, ResolvedRoute, build_http_client, build_sdk_http_client,
    ratelimit::LimitError,
};
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::blobstore::link_or_copy_into_temp;
use heimdall_evidence::service::{self as evidence, Provenance};
use heimdall_ftm::Props;
use heimdall_geoint::service::{GeointError, read_state};
use heimdall_geoint_types::GeointState;
use heimdall_graph::GraphError;
use heimdall_graph::service::{Citations, Source, WriteOptions, write_entity};
use heimdall_maps::MapError;
use heimdall_maps::tiles::TileService;
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::agent::SessionRun;
use crate::events::{add_event, publish};
use crate::findings;
use crate::geoint::WorkerGeoint;
use crate::llm::WorkerLlm;
use crate::models::new_id;
use crate::pyval::round1;
use crate::signals;
use crate::skills::WorkerSkills;

/// 03 §6: scraped from a page 0.8, AI-extracted 0.7, structured API or tool output 1.0.
pub fn default_origin(kind: AdapterKind) -> &'static str {
    match kind {
        AdapterKind::Browser => "capture",
        AdapterKind::Tool => "download",
        _ => "api",
    }
}

/// What went wrong underneath a run, beyond what the adapter was told.
#[derive(Debug, Default)]
pub struct Failure {
    internal: Mutex<Option<String>>,
    ai: Mutex<Option<(String, String)>>,
}

impl Failure {
    /// Records a failure underneath (the reference's `f"{type(exc).__name__}: {exc}"`) and returns
    /// the error the adapter gets.
    pub fn internal(&self, kind: &str, err: impl Display) -> AdapterError {
        let message = format!("{kind}: {err}");
        tracing::error!(module = "jobs.context", error = %message, "run.internal_failure");
        let mut slot = self.internal.lock().unwrap_or_else(PoisonError::into_inner);
        slot.get_or_insert(message.clone());
        AdapterError::source_unavailable(message)
    }

    /// The first failure underneath, if any.
    pub fn internal_message(&self) -> Option<String> {
        self.internal.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Keeps the real class of an AI error the adapter saw as `Blocked`.
    pub fn ai_class(&self, class: &str, message: &str) {
        *self.ai.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((class.to_owned(), message.to_owned()));
    }

    /// The stored class name of `err`: the AI class it stood for, or its own.
    pub fn class_of(&self, err: &AdapterError) -> String {
        let ai = self.ai.lock().unwrap_or_else(PoisonError::into_inner);
        match ai.as_ref() {
            Some((class, message))
                if *message == err.message && err.class == heimdall_core::ErrorClass::Blocked =>
            {
                class.clone()
            }
            _ => err.error_class().to_owned(),
        }
    }
}

/// `ctx.log`: tracing, bound to the run.
pub struct RunLog {
    job_id: String,
    run_id: String,
    adapter: String,
}

impl BoundLog for RunLog {
    fn log(&self, level: LogLevel, event: &str, fields: &[(&str, Value)]) {
        let fields =
            Value::Object(fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()).to_string();
        let (job_id, run_id, adapter) = (&self.job_id, &self.run_id, &self.adapter);
        match level {
            LogLevel::Info => tracing::info!(job_id, run_id, adapter, fields, "{event}"),
            LogLevel::Warning => tracing::warn!(job_id, run_id, adapter, fields, "{event}"),
            LogLevel::Error => tracing::error!(job_id, run_id, adapter, fields, "{event}"),
        }
    }
}

/// `ctx.rate`: the source's token bucket in Redis.
pub struct WorkerRate {
    redis: ConnectionManager,
    source_key: String,
    limit: RateLimit,
    failure: Arc<Failure>,
}

impl WorkerRate {
    pub fn new(redis: ConnectionManager, source_key: &str, limit: RateLimit, failure: Arc<Failure>) -> Self {
        Self { redis, source_key: source_key.to_owned(), limit, failure }
    }
}

#[async_trait]
impl RateGate for WorkerRate {
    async fn acquire(&self) -> Result<(), AdapterError> {
        let mut limiter = RateLimiter::new(self.redis.clone(), &self.source_key, self.limit);
        match limiter.acquire().await {
            Ok(()) => Ok(()),
            Err(LimitError::Timeout(e)) => Err(e),
            Err(e) => Err(self.failure.internal("RedisError", e)),
        }
    }
}

/// The imagery tile service (13 §8) behind `ctx.map_tile`; the worker passes its
/// [`heimdall_maps::tiles::TileService`] (R19). A trait so tests can stand in for it.
#[async_trait]
pub trait Tiles: Send + Sync {
    async fn tile(&self, source: Option<&str>, z: i64, x: i64, y: i64) -> Result<Option<MapTile>, MapError>;
}

#[async_trait]
impl<C> Tiles for TileService<C>
where
    C: redis::aio::ConnectionLike + Clone + Send + Sync + 'static,
{
    async fn tile(&self, source: Option<&str>, z: i64, x: i64, y: i64) -> Result<Option<MapTile>, MapError> {
        let name = match source {
            Some(name) => name.to_owned(),
            None => self.default_source()?,
        };
        let Some(tile) = self.get(&name, z, x, y).await? else { return Ok(None) };
        let encoding = match self.source(&name)?.encoding {
            TileEncoding::Image => "image",
            TileEncoding::Terrarium => "terrarium",
            TileEncoding::Mapbox => "mapbox",
        };
        // `datetime.fromtimestamp`: to the microsecond.
        let micros = (tile.fetched_at * 1e6).round() as i128;
        let fetched_at = OffsetDateTime::from_unix_timestamp_nanos(micros * 1000)
            .map_err(|e| MapError::Value(e.to_string()))?;
        Ok(Some(MapTile {
            source: name,
            z,
            x,
            y,
            data: tile.data,
            mime: tile.mime.to_owned(),
            encoding: encoding.to_owned(),
            url: tile.url,
            fetched_at,
        }))
    }
}

/// The Python exception a map error stands for, for the run's `InternalError` message.
fn map_error_kind(err: &MapError) -> &'static str {
    match err {
        MapError::Extract(_) => "ExtractError",
        MapError::Format(_) => "FormatError",
        MapError::Value(_) => "ValueError",
        MapError::Io(_) => "OSError",
        MapError::Adapter(_) | MapError::Other(_) => "MapError",
    }
}

/// Everything a context is made from.
pub struct ContextParts {
    pub db: Database,
    pub redis: ConnectionManager,
    pub store: FilesystemBlobStore,
    pub meta: AdapterMeta,
    pub config: Map<String, Value>,
    pub run_id: String,
    pub job_id: String,
    pub case_id: String,
    pub route: ResolvedRoute,
    pub rate: Arc<dyn RateGate>,
    pub registry: Arc<Registry>,
    pub tiles: Option<Arc<dyn Tiles>>,
    pub llm: Option<WorkerLlm>,
    pub geoint: WorkerGeoint,
    pub skills: WorkerSkills,
    pub failure: Arc<Failure>,
}

pub struct WorkerRunContext {
    db: Database,
    redis: ConnectionManager,
    store: FilesystemBlobStore,
    meta: AdapterMeta,
    config: Map<String, Value>,
    run_id: String,
    job_id: String,
    case_id: String,
    route: ResolvedRoute,
    rate: Arc<dyn RateGate>,
    registry: Arc<Registry>,
    tiles: Option<Arc<dyn Tiles>>,
    llm: Option<WorkerLlm>,
    geoint: WorkerGeoint,
    skills: WorkerSkills,
    http: OnceLock<Http>,
    browser: OnceLock<Arc<dyn BrowserSession>>,
    scratch: Mutex<Option<PathBuf>>,
    log: RunLog,
    cancelled: Cancelled,
    human_wait: Mutex<Duration>,
    started: Instant,
    pub results: AtomicI64,
    pub evidence: AtomicI64,
    pub failure: Arc<Failure>,
}

impl WorkerRunContext {
    pub fn new(parts: ContextParts) -> Self {
        let log = RunLog {
            job_id: parts.job_id.clone(),
            run_id: parts.run_id.clone(),
            adapter: parts.meta.name.clone(),
        };
        Self {
            db: parts.db,
            redis: parts.redis,
            store: parts.store,
            meta: parts.meta,
            config: parts.config,
            run_id: parts.run_id,
            job_id: parts.job_id,
            case_id: parts.case_id,
            route: parts.route,
            rate: parts.rate,
            registry: parts.registry,
            tiles: parts.tiles,
            llm: parts.llm,
            geoint: parts.geoint,
            skills: parts.skills,
            http: OnceLock::new(),
            browser: OnceLock::new(),
            scratch: Mutex::new(None),
            log,
            cancelled: Cancelled::new(),
            human_wait: Mutex::new(Duration::ZERO),
            started: Instant::now(),
            results: AtomicI64::new(0),
            evidence: AtomicI64::new(0),
            failure: parts.failure,
        }
    }

    pub fn attach_browser(&self, session: Arc<dyn BrowserSession>) {
        let _ = self.browser.set(session);
    }

    /// Time spent waiting for a human hand-off, which doesn't count towards the timeout.
    pub fn human_wait(&self) -> Duration {
        *self.human_wait.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn name(&self) -> &str {
        &self.meta.name
    }

    fn is_ai(&self) -> bool {
        self.meta.kind == AdapterKind::Ai
    }

    fn db_error(&self, e: impl Display) -> AdapterError {
        self.failure.internal("DatabaseError", e)
    }

    async fn publish(&self, event: &crate::models::RunEvent) -> Result<(), AdapterError> {
        publish(&self.redis, event, Some(self.name()))
            .await
            .map_err(|e| self.failure.internal("RedisError", e))
    }

    /// Persist-then-publish in its own short transaction (`EventEmitter.emit`).
    async fn emit(&self, event_type: &str, payload: Value) -> Result<(), AdapterError> {
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        let event = add_event(&mut tx, &self.job_id, Some(&self.run_id), event_type, payload)
            .await
            .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        self.publish(&event).await
    }

    async fn set_status(&self, status: &str, extra: Map<String, Value>) -> Result<(), AdapterError> {
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        sqlx::query!("UPDATE jobs.adapter_run SET status = $2 WHERE id = $1", self.run_id, status)
            .execute(&mut *tx)
            .await
            .map_err(|e| self.db_error(e))?;
        let mut payload = Map::new();
        payload.insert("status".into(), json!(status));
        payload.extend(extra);
        let event =
            add_event(&mut tx, &self.job_id, Some(&self.run_id), "run_status", Value::Object(payload))
                .await
                .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        self.publish(&event).await
    }

    /// Releases what the run held: the providers' connections and the scratch directory.
    pub async fn aclose(&self) {
        if let Some(llm) = &self.llm {
            llm.aclose().await;
        }
        let scratch = self.scratch.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(dir) = scratch {
            let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
        }
    }
}

#[async_trait]
impl RunContext for WorkerRunContext {
    fn run_id(&self) -> &str {
        &self.run_id
    }

    fn case_id(&self) -> &str {
        &self.case_id
    }

    fn job_id(&self) -> &str {
        &self.job_id
    }

    fn log(&self) -> &dyn BoundLog {
        &self.log
    }

    fn rate(&self) -> &dyn RateGate {
        self.rate.as_ref()
    }

    fn cancelled(&self) -> &Cancelled {
        &self.cancelled
    }

    fn config(&self) -> &Map<String, Value> {
        &self.config
    }

    /// Built on first use from the run's egress route; every request takes a rate-limit token.
    fn http(&self) -> Result<&Http, AdapterError> {
        if let Some(http) = self.http.get() {
            return Ok(http);
        }
        let follow = build_http_client(&self.route, &HttpClientOptions::default())?;
        // The SDK's client for requests that read a redirect themselves. Egress has no
        // no-redirect variant of the adapters' client yet (the browser-like user agent is missing
        // here); see the crate README.
        let no_follow = build_sdk_http_client(&self.route, HttpClientOptions::default().timeout)?;
        let _ = self.http.set(Http::new(follow, no_follow, self.rate.clone()));
        self.http.get().ok_or_else(|| AdapterError::not_configured("the run's HTTP client could not be kept"))
    }

    fn browser(&self) -> Result<&dyn BrowserSession, AdapterError> {
        self.browser.get().map(|b| b.as_ref() as &dyn BrowserSession).ok_or_else(|| {
            AdapterError::not_configured(
                "only browser adapters get a browser, and only in the browser worker",
            )
        })
    }

    fn llm(&self) -> Result<&dyn LlmSession, AdapterError> {
        self.llm
            .as_ref()
            .map(|l| l as &dyn LlmSession)
            .ok_or_else(|| AdapterError::not_configured("only ai adapters get the case's LLM"))
    }

    fn geoint(&self) -> Result<&dyn GeointSession, AdapterError> {
        if !self.is_ai() {
            return Err(AdapterError::not_configured("only ai adapters write to geolocation investigations"));
        }
        Ok(&self.geoint)
    }

    fn skills(&self) -> Result<&dyn SkillSession, AdapterError> {
        if !self.is_ai() {
            return Err(AdapterError::not_configured("only ai adapters get the geolocation skills"));
        }
        Ok(&self.skills)
    }

    fn egress(&self) -> &ResolvedRoute {
        &self.route
    }

    /// Under the store's tmp dir, so captures from it are hard links, not copies.
    fn scratch_dir(&self) -> Result<PathBuf, AdapterError> {
        let mut slot = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(dir) = slot.as_ref() {
            return Ok(dir.clone());
        }
        let dir = self.store.root().join("tmp").join(format!("run-{}", self.run_id));
        std::fs::create_dir_all(&dir).map_err(|e| self.failure.internal("OSError", e))?;
        *slot = Some(dir.clone());
        Ok(dir)
    }

    fn cache_dir(&self) -> Result<PathBuf, AdapterError> {
        self.shared_cache_dir(&self.meta.name)
    }

    fn shared_cache_dir(&self, name: &str) -> Result<PathBuf, AdapterError> {
        let dir = self.store.root().join("cache").join(name);
        std::fs::create_dir_all(&dir).map_err(|e| self.failure.internal("OSError", e))?;
        Ok(dir)
    }

    async fn session(
        &self,
        investigation_id: &str,
        agent: &dyn SessionAgent,
    ) -> Result<SessionEnd, AdapterError> {
        let llm = self
            .llm
            .as_ref()
            .ok_or_else(|| AdapterError::not_configured("only ai adapters carry on a session"))?;
        let run_s = Duration::try_from_secs_f64(self.meta.timeouts.run_s).unwrap_or_default();
        let run = SessionRun {
            ctx: self,
            llm,
            adapter: &self.meta.name,
            investigation_id,
            agent,
            deadline: self.started + run_s,
            failure: &self.failure,
        };
        self.geoint.agent.session(run).await
    }

    async fn progress(&self, pct: f64, msg: &str) -> Result<(), AdapterError> {
        let pct = round1(pct.clamp(0.0, 100.0));
        self.emit("progress", json!({"pct": pct, "msg": msg})).await
    }

    /// A result without a kind: stored as `Result`.
    async fn result_value(&self, result: Value) -> Result<(), AdapterError> {
        self.result_of("Result", result).await
    }

    async fn result_of(&self, kind: &str, result: Value) -> Result<(), AdapterError> {
        if !result.is_object() {
            return Err(AdapterError::parse_error(format!("a {kind} result must be an object")));
        }
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        sqlx::query!(
            "INSERT INTO jobs.run_result (id, run_id, kind, payload, created_at) VALUES ($1, $2, $3, $4, now())",
            new_id(),
            self.run_id,
            kind,
            result,
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| self.db_error(e))?;
        let event = add_event(&mut tx, &self.job_id, Some(&self.run_id), "result", result)
            .await
            .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        self.publish(&event).await?;
        self.results.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Looked up by the hash of the key (`ix_jobs_run_result_key`), so a long key is no problem.
    async fn earlier_results(&self, kind: &str, keys: &[String]) -> Result<Vec<Value>, AdapterError> {
        let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
        sqlx::query_scalar!(
            "SELECT DISTINCT ON (r.payload ->> 'key') r.payload \
             FROM jobs.run_result r JOIN jobs.adapter_run a ON a.id = r.run_id JOIN jobs.job j ON j.id = a.job_id \
             WHERE r.payload ? 'key' \
               AND md5(r.payload ->> 'key') = ANY(ARRAY(SELECT md5(k) FROM unnest($4::text[]) AS k)) \
               AND j.case_id = $1 AND a.adapter = $2 AND r.kind = $3 \
             ORDER BY r.payload ->> 'key', r.id DESC",
            self.case_id,
            self.meta.name,
            kind,
            keys,
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| self.db_error(e))
    }

    async fn capture(&self, data: CaptureData, options: CaptureOptions) -> Result<EvidenceRef, AdapterError> {
        let origin = options.origin.clone().unwrap_or_else(|| {
            if options.derived_from.is_some() {
                "derived".to_owned()
            } else {
                default_origin(self.meta.kind).to_owned()
            }
        });
        let provenance = Provenance {
            origin,
            actor: format!("adapter:{}", self.meta.name),
            source_url: options.source_url,
            original_name: options.original_name,
            adapter: Some(self.meta.name.clone()),
            adapter_version: Some(self.meta.version.clone()),
            run_id: Some(self.run_id.clone()),
            derived_from_sha256: options.derived_from,
            transform: options.transform,
        };
        // `mime` is a hint from the adapter; the stored type is always sniffed from the bytes (05 §2.3).
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        let reference = match data {
            CaptureData::Path(path) => {
                let store = self.store.clone();
                let tmp = tokio::task::spawn_blocking(move || link_or_copy_into_temp(&store, &path))
                    .await
                    .map_err(|e| self.failure.internal("OSError", e))?
                    .map_err(|e| self.failure.internal("OSError", e))?;
                evidence::capture_file(&mut tx, &self.store, &self.case_id, &tmp, &provenance, None).await
            }
            CaptureData::Bytes(bytes) => {
                evidence::capture_bytes(&mut tx, &self.store, &self.case_id, bytes, &provenance).await
            }
        }
        .map_err(|e| self.failure.internal("EvidenceError", e))?;
        let payload =
            serde_json::to_value(&reference).map_err(|e| self.failure.internal("EvidenceError", e))?;
        let event = add_event(&mut tx, &self.job_id, Some(&self.run_id), "evidence", payload)
            .await
            .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        self.publish(&event).await?;
        self.evidence.fetch_add(1, Ordering::SeqCst);
        Ok(reference)
    }

    async fn map_tile(
        &self,
        source: Option<&str>,
        z: i64,
        x: i64,
        y: i64,
    ) -> Result<Option<MapTile>, AdapterError> {
        match &self.tiles {
            Some(tiles) => tiles.tile(source, z, x, y).await.map_err(|e| match e {
                MapError::Adapter(e) => e,
                other => self.failure.internal(map_error_kind(&other), other),
            }),
            None => Err(AdapterError::not_configured("the imagery tile service runs only in the worker")),
        }
    }

    async fn read_evidence(&self, sha256: &str) -> Result<Option<EvidenceFile>, AdapterError> {
        if sha256.chars().count() != 64 {
            return Ok(None);
        }
        let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
        let item = evidence::get_item(&mut conn, &sha256.to_lowercase(), &self.case_id)
            .await
            .map_err(|e| self.failure.internal("EvidenceError", e))?;
        let Some(item) = item.filter(|i| i.deleted_at.is_none()) else { return Ok(None) };
        let reference = item.reference().map_err(|e| self.failure.internal("EvidenceError", e))?;
        let path = self.store.path(&item.sha256).map_err(|e| self.failure.internal("EvidenceError", e))?;
        Ok(Some(EvidenceFile {
            reference,
            path,
            origin: item.origin,
            source_url: item.source_url,
            original_name: item.original_name,
            transform: item.transform.and_then(|t| t.as_object().cloned()),
        }))
    }

    async fn read_case(&self, options: ReadCase) -> Result<CaseFindings, AdapterError> {
        if !self.is_ai() {
            return Err(AdapterError::not_configured("only ai adapters read a whole case"));
        }
        let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
        match findings::read_case(&mut conn, &self.registry, &self.case_id, options).await {
            Ok(found) => Ok(found),
            Err(findings::FindingsError::Adapter(e)) => Err(e),
            Err(e) => Err(self.db_error(e)),
        }
    }

    async fn read_geoint(&self, investigation_id: &str, max_steps: i64) -> Result<GeointState, AdapterError> {
        if !self.is_ai() {
            return Err(AdapterError::not_configured("only ai adapters read geolocation investigations"));
        }
        let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
        match read_state(&mut conn, investigation_id, Some(&self.case_id), max_steps).await {
            Ok(state) => Ok(state),
            Err(GeointError::Refused { detail, .. }) => {
                Err(AdapterError::parse_error(format!("read_geoint({investigation_id}): {detail}")))
            }
            Err(e) => Err(self.failure.internal("GeointError", e)),
        }
    }

    async fn record_archive(
        &self,
        sha256: &str,
        service: &str,
        entry: Map<String, Value>,
    ) -> Result<(), AdapterError> {
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        evidence::record_archive(
            &mut tx,
            sha256,
            &self.case_id,
            service,
            &entry,
            &format!("adapter:{}", self.name()),
            Some(&self.run_id),
        )
        .await
        .map_err(|e| self.failure.internal("EvidenceError", e))?;
        tx.commit().await.map_err(|e| self.db_error(e))
    }

    /// Writes the entity's statements with this run as provenance (03 §5) and streams an
    /// `entity` event.
    async fn emit_entity(
        &self,
        schema: &str,
        props: &Props,
        options: EmitOptions,
    ) -> Result<Emitted, AdapterError> {
        if let Some(ev) = &options.evidence
            && ev.case_id != self.case_id
        {
            return Err(AdapterError::parse_error(format!("evidence {} belongs to another case", ev.sha256)));
        }
        let is_ai = self.is_ai();
        if is_ai && options.ai.as_ref().is_none_or(BTreeMap::is_empty) {
            return Err(AdapterError::parse_error(
                "ai adapters state the model and prompt of their output (AI-002): pass ai=",
            ));
        }
        let ai_meta: Option<Map<String, Value>> =
            options.ai.as_ref().map(|a| a.iter().map(|(k, v)| (k.clone(), json!(v))).collect());
        let source = Source::for_run(
            &self.meta.name,
            self.meta.kind.as_str(),
            &self.run_id,
            options.evidence.as_ref().map(|e| e.sha256.as_str()),
            options.confidence,
            ai_meta,
        );
        let cited: Option<Citations> = options.citations.as_ref().map(|by_prop| {
            by_prop
                .iter()
                .map(|(prop, by_value)| {
                    let values = by_value
                        .iter()
                        .map(|(value, c)| {
                            let mut m = Map::new();
                            m.insert("quote".into(), json!(c.quote));
                            m.insert("start".into(), json!(c.start));
                            m.insert("end".into(), json!(c.end));
                            (value.clone(), m)
                        })
                        .collect();
                    (prop.clone(), values)
                })
                .collect()
        });
        let skipped = Arc::new(Mutex::new(Vec::new()));
        let mut report = {
            let skipped = skipped.clone();
            move |message: String| skipped.lock().unwrap_or_else(PoisonError::into_inner).push(message)
        };
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        let opts = WriteOptions {
            entity_id: None,
            unkeyed_id: options
                .record
                .as_deref()
                .map(|record| heimdall_ftm::record_id(&self.case_id, schema, &self.meta.name, record)),
            citations: cited.as_ref(),
            on_invalid: if options.skip_invalid { Some(&mut report) } else { None },
            resolve: true,
        };
        let written = match write_entity(&mut tx, &self.case_id, schema, props, &source, opts).await {
            Ok(w) => w,
            Err(GraphError::Refused { detail, .. }) => {
                return Err(AdapterError::parse_error(format!("emit_entity({schema}): {detail}")));
            }
            Err(e) => return Err(self.failure.internal("GraphError", e)),
        };
        let event = add_event(
            &mut tx,
            &self.job_id,
            Some(&self.run_id),
            "entity",
            json!({
                "id": written.entity.id,
                "schema": written.entity.schema,
                "caption": written.entity.caption,
                "created": written.created,
                "statements": written.new_statements,
            }),
        )
        .await
        .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        self.publish(&event).await?;
        let skipped = std::mem::take(&mut *skipped.lock().unwrap_or_else(PoisonError::into_inner));
        Ok(Emitted { id: written.entity.id, skipped })
    }

    /// Pauses until the operator resumes (UI-003). Waiting does not count towards the run timeout.
    async fn needs_human(&self, reason: &str, timeout_s: i64) -> Result<(), AdapterError> {
        let mut extra = Map::new();
        extra.insert("reason".into(), json!(reason));
        extra.insert("timeout_s".into(), json!(timeout_s));
        self.set_status("needs_human", extra).await?;
        self.emit("needs_human", json!({"reason": reason, "timeout_s": timeout_s})).await?;
        let started = Instant::now();
        let limit = Duration::from_secs(u64::try_from(timeout_s).unwrap_or(0));
        let outcome = loop {
            match signals::take_resume(&self.redis, &self.run_id).await {
                Ok(true) => break Ok(true),
                Ok(false) => {}
                Err(e) => break Err(self.failure.internal("RedisError", e)),
            }
            if self.cancelled.is_set() {
                break Ok(false);
            }
            if started.elapsed() > limit {
                break Err(AdapterError::challenge_required(format!(
                    "not solved within {timeout_s}s: {reason}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        *self.human_wait.lock().unwrap_or_else(PoisonError::into_inner) += started.elapsed();
        if !outcome? {
            return Ok(());
        }
        self.set_status("running", Map::new()).await
    }
}
