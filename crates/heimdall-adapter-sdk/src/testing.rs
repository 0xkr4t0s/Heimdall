//! The test kit for adapter contract tests (04 §8, 08 §2): port of `adapters/testing.py`. No
//! database, Redis or network.
//!
//! ```ignore
//! let ctx = FakeContext::new(&ADAPTER).with_scratch(dir.path());
//! let summary = ADAPTER.run(&ctx, input).await?;
//! assert!(!ctx.results().is_empty() && !ctx.captures().is_empty());
//! ```
//!
//! Where the reference fails a test with `AssertionError` (a session the test didn't pass, an
//! entity that names one never emitted, evidence of another case), the fake panics with the same
//! message, which fails the test the same way.
//!
//! The reference's `fixture_browser()` and `live_browser()` launch Chromium through Playwright; they
//! come with the browser runtime (card R25). Until then a test passes its own [`BrowserPage`] with
//! [`FakeContext::with_page`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use futures::future::BoxFuture;
use heimdall_core::AdapterError;
use heimdall_core::canonical::sha256_hex;
use heimdall_core::evidence::{EvidenceFile, EvidenceRef};
use heimdall_core::sound::Hearing;
use heimdall_egress::ResolvedRoute;
use heimdall_ftm::{CleanValue, Props};
use heimdall_geoint_types::{
    CandidateIn, CandidateScore, ClueIn, GeointState, OutsideTools, StepKind, ToolBox, ToolRequest, Usage,
};
use heimdall_imaging::ImageLimits;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::adapter::DynAdapter;
use crate::browser_kit::BrowserPage;
use crate::cancel::Cancelled;
use crate::context::{
    BoundLog, BrowserSession, CaptureData, CaptureOptions, CaseFindings, EmitOptions, Emitted, GeointSession,
    GeointStatus, LlmReply, LlmRequest, LlmSession, LogLevel, MapTile, RateGate, ReadCase, RunContext,
    SkillChoice, SkillInfo, SkillReason, SkillSession,
};
use crate::http::Http;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Archive copies recorded per evidence item: sha256 → service → entry.
pub type Archives = HashMap<String, BTreeMap<String, Map<String, Value>>>;
/// A tile request: source, z, x, y.
pub type TileRequest = (Option<String>, i64, i64, i64);

/// A log line: level, event, fields.
pub type LogLine = (LogLevel, String, Vec<(String, Value)>);

/// `ctx.log` that keeps every line.
#[derive(Debug, Default)]
pub struct FakeLog {
    pub lines: Mutex<Vec<LogLine>>,
}

impl BoundLog for FakeLog {
    fn log(&self, level: LogLevel, event: &str, fields: &[(&str, Value)]) {
        let fields = fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        lock(&self.lines).push((level, event.to_owned(), fields));
    }
}

/// `ctx.rate` that counts the tokens taken.
#[derive(Debug, Default)]
pub struct FakeRate {
    pub tokens: AtomicUsize,
}

#[async_trait]
impl RateGate for FakeRate {
    async fn acquire(&self) -> Result<(), AdapterError> {
        self.tokens.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// An entity as the fake context's graph holds it: cleaned values per property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedEntity {
    pub id: String,
    pub schema: String,
    pub props: BTreeMap<String, Vec<String>>,
}

/// One `emit_entity` call, as given.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitCall {
    pub id: String,
    pub schema: String,
    pub props: Props,
    pub options: EmitOptions,
}

/// One `capture` call.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureCall {
    pub data: CaptureData,
    pub sha256: String,
    pub options: CaptureOptions,
}

// ---------- the LLM ----------

/// `ctx.llm` for `ai` adapter tests: replies are scripted JSON strings, read as the adapter's
/// output type by [`crate::context::structured`] as the real providers check them. Records every
/// call.
#[derive(Debug)]
pub struct FakeLlm {
    pub replies: Mutex<VecDeque<String>>,
    pub model: String,
    pub provider: String,
    pub is_hosted: bool,
    pub max_input_chars: Option<i64>,
    pub has_vision: bool,
    pub image_limits: ImageLimits,
    pub hearing: Option<Hearing>,
    /// The reasoning a reply comes with when the request asks for it.
    pub thinking: Vec<String>,
    pub calls: Mutex<Vec<LlmRequest>>,
}

impl FakeLlm {
    pub fn new(replies: impl IntoIterator<Item = String>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            model: "fake-model".to_owned(),
            provider: "anthropic".to_owned(),
            is_hosted: true,
            max_input_chars: None,
            has_vision: true,
            image_limits: ImageLimits::default(),
            hearing: None,
            thinking: Vec::new(),
            calls: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl LlmSession for FakeLlm {
    async fn input_chars(&self) -> Result<Option<i64>, AdapterError> {
        Ok(self.max_input_chars)
    }

    async fn hosted(&self) -> Result<bool, AdapterError> {
        Ok(self.is_hosted)
    }

    async fn vision(&self) -> Result<bool, AdapterError> {
        Ok(self.has_vision)
    }

    async fn image_limits(&self) -> Result<ImageLimits, AdapterError> {
        Ok(self.image_limits)
    }

    async fn hearing(&self) -> Result<Option<Hearing>, AdapterError> {
        Ok(self.hearing)
    }

    async fn structured_value(&self, request: LlmRequest) -> Result<LlmReply<Value>, AdapterError> {
        if !request.images.is_empty() && !self.has_vision {
            return Err(AdapterError::not_configured("the fake model can't take images"));
        }
        if !request.sounds.is_empty() && self.hearing.is_none() {
            return Err(AdapterError::not_configured("the fake model can't take sound"));
        }
        let prompt = format!("{}.v{}", request.prompt, request.version.unwrap_or(1));
        let thinking = if request.thinking { self.thinking.clone() } else { Vec::new() };
        lock(&self.calls).push(request);
        let reply = lock(&self.replies).pop_front();
        let Some(reply) = reply else {
            panic!("FakeLlm: no scripted reply left");
        };
        let data: Value = serde_json::from_str(&reply)
            .map_err(|_| AdapterError::parse_error(format!("{prompt}: output does not match the schema")))?;
        let provenance = BTreeMap::from([
            ("provider".to_owned(), self.provider.clone()),
            ("model".to_owned(), self.model.clone()),
            ("prompt".to_owned(), prompt),
        ]);
        Ok(LlmReply { data, thinking, provenance, input_tokens: None, output_tokens: None })
    }
}

// ---------- the geolocation workbench ----------

/// One write to an investigation: method, investigation id, arguments as JSON.
pub type GeointCall = (String, String, Value);

/// Records what an adapter writes to geolocation investigations, in order. IDs handed back are
/// `clue-1`, `cand-2`, … `toolbox` is what `tools()` answers (default: round 1, autopilot, no
/// tools, plenty of budget).
#[derive(Debug)]
pub struct FakeGeoint {
    pub calls: Mutex<Vec<GeointCall>>,
    n: AtomicUsize,
    pub toolbox: Mutex<ToolBox>,
}

impl Default for FakeGeoint {
    fn default() -> Self {
        Self::new(None)
    }
}

impl FakeGeoint {
    pub fn new(toolbox: Option<ToolBox>) -> Self {
        let toolbox = toolbox.unwrap_or(ToolBox {
            round: 1,
            mode: "autopilot".to_owned(),
            tools: Vec::new(),
            outside_tools: OutsideTools::Ask,
            rounds_left: 8,
            tool_calls_left: 30,
            input_tokens_left: 400_000,
        });
        Self { calls: Mutex::new(Vec::new()), n: AtomicUsize::new(0), toolbox: Mutex::new(toolbox) }
    }

    fn ids(&self, prefix: &str, n: usize) -> Vec<String> {
        let start = self.n.fetch_add(n, Ordering::SeqCst);
        (0..n).map(|i| format!("{prefix}-{}", start + i + 1)).collect()
    }

    fn record(&self, method: &str, investigation_id: &str, args: Value) {
        lock(&self.calls).push((method.to_owned(), investigation_id.to_owned(), args));
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn needs_ai(ai: &BTreeMap<String, String>) -> Result<(), AdapterError> {
    if ai.is_empty() {
        return Err(AdapterError::parse_error(
            "ai adapters state the model and prompt of their output (AI-002): pass ai=",
        ));
    }
    Ok(())
}

#[async_trait]
impl GeointSession for FakeGeoint {
    async fn add_clues(
        &self,
        investigation_id: &str,
        clues: Vec<ClueIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError> {
        needs_ai(ai)?;
        let n = clues.len();
        self.record("add_clues", investigation_id, json!({"clues": to_json(&clues), "ai": to_json(ai)}));
        Ok(self.ids("clue", n))
    }

    async fn add_candidates(
        &self,
        investigation_id: &str,
        candidates: Vec<CandidateIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError> {
        needs_ai(ai)?;
        let n = candidates.len();
        self.record(
            "add_candidates",
            investigation_id,
            json!({"candidates": to_json(&candidates), "ai": to_json(ai)}),
        );
        Ok(self.ids("cand", n))
    }

    async fn score_candidates(
        &self,
        investigation_id: &str,
        scores: Vec<CandidateScore>,
    ) -> Result<(), AdapterError> {
        self.record("score_candidates", investigation_id, json!({"scores": to_json(&scores)}));
        Ok(())
    }

    async fn add_step(
        &self,
        investigation_id: &str,
        kind: StepKind,
        payload: Map<String, Value>,
    ) -> Result<i64, AdapterError> {
        if kind.as_str() == "operator" {
            return Err(AdapterError::parse_error("geoint step: only the operator writes operator steps"));
        }
        self.record("add_step", investigation_id, json!({"kind": kind.as_str(), "payload": payload}));
        let steps = lock(&self.calls).iter().filter(|c| c.0 == "add_step").count();
        Ok(steps as i64)
    }

    async fn update(
        &self,
        investigation_id: &str,
        status: Option<GeointStatus>,
        skills: Option<Vec<String>>,
        used: Option<Usage>,
    ) -> Result<(), AdapterError> {
        self.record(
            "update",
            investigation_id,
            json!({"status": to_json(&status), "skills": skills, "used": to_json(&used)}),
        );
        Ok(())
    }

    async fn tools(&self, _investigation_id: &str) -> Result<ToolBox, AdapterError> {
        Ok(lock(&self.toolbox).clone())
    }

    async fn finish_round(
        &self,
        investigation_id: &str,
        tool_calls: Vec<ToolRequest>,
        done: Option<String>,
    ) -> Result<(), AdapterError> {
        if done.is_some() && !tool_calls.is_empty() {
            return Err(AdapterError::parse_error(
                "geoint finish_round: a round that is done asks for no more tools",
            ));
        }
        self.record(
            "finish_round",
            investigation_id,
            json!({"tool_calls": to_json(&tool_calls), "done": done}),
        );
        Ok(())
    }
}

// ---------- skills ----------

/// A skill for [`FakeSkills`]: its catalogue entry, its instructions and its reference files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSkill {
    pub info: SkillInfo,
    pub body: String,
    pub references: BTreeMap<String, String>,
}

/// `ctx.skills` for `ai` adapter tests: an in-memory pack that selects the way the registry does
/// (requested first, then always-offered and scene matches, regions dropping out).
#[derive(Debug, Default)]
pub struct FakeSkills {
    skills: BTreeMap<String, FakeSkill>,
}

impl FakeSkills {
    pub fn new(skills: impl IntoIterator<Item = FakeSkill>) -> Self {
        Self { skills: skills.into_iter().map(|s| (s.info.id.clone(), s)).collect() }
    }

    fn get(&self, skill_id: &str) -> Result<&FakeSkill, AdapterError> {
        self.skills.get(skill_id).ok_or_else(|| {
            AdapterError::parse_error(format!("skills: no skill named {}", crate::pystr::repr(skill_id)))
        })
    }
}

#[async_trait]
impl SkillSession for FakeSkills {
    async fn catalogue(&self) -> Result<Vec<SkillInfo>, AdapterError> {
        Ok(self.skills.values().map(|s| s.info.clone()).collect())
    }

    async fn catalogue_text(&self) -> Result<String, AdapterError> {
        let lines: Vec<String> =
            self.skills.values().map(|s| format!("- {}: {}", s.info.reference, s.info.description)).collect();
        Ok(lines.join("\n"))
    }

    async fn select(
        &self,
        scene_tags: &[String],
        requested: &[String],
        countries: Option<&[String]>,
    ) -> Result<Vec<SkillChoice>, AdapterError> {
        let tags: BTreeSet<&str> = scene_tags.iter().map(String::as_str).collect();
        let mut wanted: Vec<&str> = Vec::new();
        for r in requested {
            if self.skills.contains_key(r) && !wanted.contains(&r.as_str()) {
                wanted.push(r);
            }
        }
        let allowed: Option<BTreeSet<String>> =
            countries.map(|cs| cs.iter().map(|c| c.to_uppercase()).collect());
        let mut ordered: Vec<&SkillInfo> =
            wanted.iter().filter_map(|r| self.skills.get(*r)).map(|s| &s.info).collect();
        ordered.extend(self.skills.values().map(|s| &s.info).filter(|i| !wanted.contains(&i.id.as_str())));
        let mut out = Vec::new();
        for info in ordered {
            if let Some(allowed) = &allowed
                && !info.regions.iter().any(|r| r == "*")
                && !info.regions.iter().any(|r| allowed.contains(r))
            {
                continue;
            }
            let always = info.scene_tags.is_empty() || info.scene_tags.iter().any(|t| t == "any");
            let reason = if wanted.contains(&info.id.as_str()) {
                SkillReason::Requested
            } else if always {
                SkillReason::Always
            } else if info.scene_tags.iter().any(|t| tags.contains(t.as_str())) {
                SkillReason::Scene
            } else {
                continue;
            };
            let down =
                info.scene_tags.iter().any(|t| t == "streetview_meta") && !tags.contains("streetview_meta");
            out.push(SkillChoice { skill: info.clone(), reason, downweighted: down });
        }
        Ok(out)
    }

    async fn render(&self, skill_id: &str) -> Result<String, AdapterError> {
        let skill = self.get(skill_id)?;
        Ok(format!("## Skill {}\n\n{}\n", skill.info.reference, crate::pystr::strip(&skill.body)))
    }

    async fn reference(&self, skill_id: &str, name: &str) -> Result<String, AdapterError> {
        let skill = self.get(skill_id)?;
        let wanted =
            if name.starts_with("references/") { name.to_owned() } else { format!("references/{name}") };
        skill.references.get(&wanted).cloned().ok_or_else(|| {
            AdapterError::parse_error(format!(
                "skills: {skill_id} has no reference {}",
                crate::pystr::repr(name)
            ))
        })
    }
}

// ---------- the browser ----------

/// `ctx.browser` over a page the test supplies.
pub struct FakeBrowser {
    pub page: Arc<dyn BrowserPage>,
    pub profile: String,
    pub browser_version: Option<String>,
}

impl BrowserSession for FakeBrowser {
    fn page(&self) -> &dyn BrowserPage {
        self.page.as_ref()
    }

    fn profile(&self) -> &str {
        &self.profile
    }

    fn browser_version(&self) -> Option<&str> {
        self.browser_version.as_deref()
    }
}

// ---------- the context ----------

type Handoff = Box<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;
type Tiles = Box<dyn Fn(Option<&str>, i64, i64, i64) -> Option<MapTile> + Send + Sync>;

/// Records everything an adapter sends through the context.
///
/// `http` is only there when a test passes one (e.g. clients for a local mock server); otherwise any
/// network use fails the test. Captured files are hashed and kept in memory, keyed by SHA-256, so
/// tests can check exact bytes; their type is sniffed from the bytes, as the real store does.
/// `evidence_items` stands in for the case's evidence.
pub struct FakeContext {
    pub run_id: String,
    pub case_id: String,
    pub job_id: String,
    /// The adapter's name, which [`EmitOptions::record`] ids carry.
    pub adapter: String,
    pub config: Map<String, Value>,
    pub cancelled: Cancelled,
    pub log: FakeLog,
    pub rate: Arc<FakeRate>,
    pub results: Mutex<Vec<Value>>,
    pub captures: Mutex<Vec<CaptureCall>>,
    pub blobs: Mutex<HashMap<String, Vec<u8>>>,
    pub progress_calls: Mutex<Vec<(f64, String)>>,
    pub handoffs: Mutex<Vec<String>>,
    pub evidence_items: Mutex<HashMap<String, EvidenceFile>>,
    /// sha256 → service → entry.
    pub archives: Mutex<Archives>,
    /// Entity ID → merged statements.
    pub entities: Mutex<BTreeMap<String, EmittedEntity>>,
    /// Every `emit_entity` call, in order.
    pub emits: Mutex<Vec<EmitCall>>,
    pub case_reads: Mutex<Vec<ReadCase>>,
    pub tile_requests: Mutex<Vec<TileRequest>>,
    /// What `earlier_results` finds besides this run's own results: `(kind, payload)`, oldest first.
    pub earlier: Vec<(String, Value)>,
    pub findings: Option<CaseFindings>,
    pub geoint_state: Option<GeointState>,
    pub fake_geoint: FakeGeoint,
    pub fake_skills: FakeSkills,
    scratch: Option<PathBuf>,
    cache: Option<PathBuf>,
    http: Option<Http>,
    route: ResolvedRoute,
    browser: Option<FakeBrowser>,
    on_handoff: Option<Handoff>,
    llm: Option<FakeLlm>,
    tiles: Option<Tiles>,
}

impl FakeContext {
    /// A context for `adapter`, with its `[config]` defaults.
    pub fn new(adapter: &dyn DynAdapter) -> Self {
        Self {
            run_id: "run".to_owned(),
            case_id: "case".to_owned(),
            job_id: "job".to_owned(),
            adapter: adapter.meta().name.clone(),
            config: adapter.meta().config.clone(),
            cancelled: Cancelled::new(),
            log: FakeLog::default(),
            rate: Arc::new(FakeRate::default()),
            results: Mutex::new(Vec::new()),
            captures: Mutex::new(Vec::new()),
            blobs: Mutex::new(HashMap::new()),
            progress_calls: Mutex::new(Vec::new()),
            handoffs: Mutex::new(Vec::new()),
            evidence_items: Mutex::new(HashMap::new()),
            archives: Mutex::new(HashMap::new()),
            entities: Mutex::new(BTreeMap::new()),
            emits: Mutex::new(Vec::new()),
            case_reads: Mutex::new(Vec::new()),
            tile_requests: Mutex::new(Vec::new()),
            earlier: Vec::new(),
            findings: None,
            geoint_state: None,
            fake_geoint: FakeGeoint::default(),
            fake_skills: FakeSkills::default(),
            scratch: None,
            cache: None,
            http: None,
            route: ResolvedRoute::new("direct", None),
            browser: None,
            on_handoff: None,
            llm: None,
            tiles: None,
        }
    }

    pub fn with_scratch(mut self, dir: impl Into<PathBuf>) -> Self {
        self.scratch = Some(dir.into());
        self
    }

    /// The adapter's `cache_dir`; two contexts on one directory are two runs of a worker.
    pub fn with_cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cache = Some(dir.into());
        self
    }

    pub fn with_config(mut self, config: Map<String, Value>) -> Self {
        self.config = config;
        self
    }

    /// `http=`: a client the test built (through `heimdall-egress`, e.g. for a mock server on
    /// loopback). Requests take tokens from this context's rate counter.
    pub fn with_http(mut self, follow: reqwest::Client, no_follow: reqwest::Client) -> Self {
        self.http = Some(Http::new(follow, no_follow, self.rate.clone()));
        self
    }

    pub fn with_route(mut self, route: ResolvedRoute) -> Self {
        self.route = route;
        self
    }

    /// `browser=`: the page the adapter drives.
    pub fn with_page(mut self, page: Arc<dyn BrowserPage>) -> Self {
        self.browser = Some(FakeBrowser { page, profile: "fixture/0".to_owned(), browser_version: None });
        self
    }

    /// `browser=` with its own profile name and browser version (e.g. a warm-up of another
    /// adapter's profile).
    pub fn with_browser(mut self, browser: FakeBrowser) -> Self {
        self.browser = Some(browser);
        self
    }

    /// `on_handoff=`: stands in for the operator (e.g. it fixes the page).
    pub fn with_handoff(
        mut self,
        f: impl Fn(String) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) -> Self {
        self.on_handoff = Some(Box::new(f));
        self
    }

    pub fn with_llm(mut self, llm: FakeLlm) -> Self {
        self.llm = Some(llm);
        self
    }

    /// Results of earlier runs in this case, for `earlier_results`; the newest last.
    pub fn with_earlier(mut self, results: impl IntoIterator<Item = (String, Value)>) -> Self {
        self.earlier = results.into_iter().collect();
        self
    }

    pub fn with_findings(mut self, findings: CaseFindings) -> Self {
        self.findings = Some(findings);
        self
    }

    pub fn with_tiles(
        mut self,
        f: impl Fn(Option<&str>, i64, i64, i64) -> Option<MapTile> + Send + Sync + 'static,
    ) -> Self {
        self.tiles = Some(Box::new(f));
        self
    }

    pub fn with_geoint_state(mut self, state: GeointState) -> Self {
        self.geoint_state = Some(state);
        self
    }

    pub fn with_toolbox(mut self, toolbox: ToolBox) -> Self {
        self.fake_geoint = FakeGeoint::new(Some(toolbox));
        self
    }

    pub fn with_skills(mut self, skills: FakeSkills) -> Self {
        self.fake_skills = skills;
        self
    }

    /// Rate-limit tokens taken so far.
    pub fn tokens(&self) -> usize {
        self.rate.tokens.load(Ordering::SeqCst)
    }

    pub fn results(&self) -> Vec<Value> {
        lock(&self.results).clone()
    }

    pub fn captures(&self) -> Vec<CaptureCall> {
        lock(&self.captures).clone()
    }

    pub fn blob(&self, sha256: &str) -> Option<Vec<u8>> {
        lock(&self.blobs).get(sha256).cloned()
    }

    pub fn handoffs(&self) -> Vec<String> {
        lock(&self.handoffs).clone()
    }

    pub fn log_lines(&self) -> Vec<LogLine> {
        lock(&self.log.lines).clone()
    }

    pub fn entities(&self) -> BTreeMap<String, EmittedEntity> {
        lock(&self.entities).clone()
    }

    pub fn emits(&self) -> Vec<EmitCall> {
        lock(&self.emits).clone()
    }

    pub fn geoint_calls(&self) -> Vec<GeointCall> {
        lock(&self.fake_geoint.calls).clone()
    }

    pub fn llm_calls(&self) -> Vec<LlmRequest> {
        self.llm.as_ref().map(|l| lock(&l.calls).clone()).unwrap_or_default()
    }

    /// `add_evidence`: makes an existing file look like evidence of this case.
    pub fn add_evidence(&self, path: &Path, mime: &str, origin: &str) -> std::io::Result<EvidenceFile> {
        let raw = std::fs::read(path)?;
        let sha = sha256_hex(&raw);
        let item = EvidenceFile {
            reference: EvidenceRef {
                sha256: sha.parse().map_err(|_| std::io::Error::other("bad digest"))?,
                case_id: self.case_id.clone(),
                size: raw.len() as u64,
                mime: mime.to_owned(),
                phash: None,
            },
            path: path.to_path_buf(),
            origin: origin.to_owned(),
            source_url: None,
            original_name: None,
            transform: None,
        };
        lock(&self.evidence_items).insert(sha, item.clone());
        Ok(item)
    }

    fn is_evidence(&self, sha256: &str) -> bool {
        lock(&self.blobs).contains_key(sha256) || lock(&self.evidence_items).contains_key(sha256)
    }
}

#[async_trait]
impl RunContext for FakeContext {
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

    fn http(&self) -> Result<&Http, AdapterError> {
        match &self.http {
            Some(http) => Ok(http),
            None => panic!("this test does not allow network use"),
        }
    }

    fn browser(&self) -> Result<&dyn BrowserSession, AdapterError> {
        match &self.browser {
            Some(b) => Ok(b),
            None => panic!("pass a page (FakeContext::with_page) to use the browser"),
        }
    }

    fn llm(&self) -> Result<&dyn LlmSession, AdapterError> {
        match &self.llm {
            Some(l) => Ok(l),
            None => panic!("pass FakeContext::with_llm(FakeLlm::new([...])) to use the LLM"),
        }
    }

    fn geoint(&self) -> Result<&dyn GeointSession, AdapterError> {
        Ok(&self.fake_geoint)
    }

    fn skills(&self) -> Result<&dyn SkillSession, AdapterError> {
        Ok(&self.fake_skills)
    }

    fn egress(&self) -> &ResolvedRoute {
        &self.route
    }

    fn scratch_dir(&self) -> Result<PathBuf, AdapterError> {
        let Some(dir) = &self.scratch else {
            panic!("pass a scratch directory (FakeContext::with_scratch) to use it");
        };
        std::fs::create_dir_all(dir)
            .map_err(|e| AdapterError::not_configured(format!("scratch: {}", e.kind())))?;
        Ok(dir.clone())
    }

    fn cache_dir(&self) -> Result<PathBuf, AdapterError> {
        let Some(dir) = &self.cache else {
            panic!("pass a cache directory (FakeContext::with_cache) to use it");
        };
        std::fs::create_dir_all(dir)
            .map_err(|e| AdapterError::not_configured(format!("cache: {}", e.kind())))?;
        Ok(dir.clone())
    }

    /// `name` in the cache directory; `NotConfigured` without one.
    fn shared_cache_dir(&self, name: &str) -> Result<PathBuf, AdapterError> {
        let cache = self.cache.as_ref().ok_or_else(|| AdapterError::not_configured("no cache"))?;
        let dir = cache.join(name);
        std::fs::create_dir_all(&dir)
            .map_err(|e| AdapterError::not_configured(format!("cache: {}", e.kind())))?;
        Ok(dir)
    }

    async fn progress(&self, pct: f64, msg: &str) -> Result<(), AdapterError> {
        lock(&self.progress_calls).push((pct, msg.to_owned()));
        Ok(())
    }

    async fn result_value(&self, result: Value) -> Result<(), AdapterError> {
        lock(&self.results).push(result);
        Ok(())
    }

    /// This run's results have no kind here, so any with the key counts.
    async fn earlier_results(&self, kind: &str, keys: &[String]) -> Result<Vec<Value>, AdapterError> {
        let own = self.results();
        let all = self.earlier.iter().filter(|(k, _)| k == kind).map(|(_, v)| v).chain(&own);
        let mut newest: BTreeMap<&str, &Value> = BTreeMap::new();
        for value in all {
            if let Some(key) =
                value.get("key").and_then(Value::as_str).filter(|k| keys.iter().any(|w| w == k))
            {
                newest.insert(key, value);
            }
        }
        Ok(newest.into_values().cloned().collect())
    }

    async fn capture(&self, data: CaptureData, options: CaptureOptions) -> Result<EvidenceRef, AdapterError> {
        let raw = match &data {
            CaptureData::Bytes(b) => b.clone(),
            CaptureData::Path(p) => tokio::fs::read(p).await.map_err(|e| {
                AdapterError::not_configured(format!("capture {}: {}", p.display(), e.kind()))
            })?,
        };
        let sha = sha256_hex(&raw);
        let mime = sniff(&raw);
        let phash = if mime.starts_with("image/") { heimdall_imaging::phash_or_none(&raw) } else { None };
        let size = raw.len() as u64;
        lock(&self.blobs).insert(sha.clone(), raw);
        lock(&self.captures).push(CaptureCall { data, sha256: sha.clone(), options });
        Ok(EvidenceRef {
            sha256: sha.parse().map_err(|_| AdapterError::parse_error("bad digest"))?,
            case_id: self.case_id.clone(),
            size,
            mime,
            phash,
        })
    }

    async fn map_tile(
        &self,
        source: Option<&str>,
        z: i64,
        x: i64,
        y: i64,
    ) -> Result<Option<MapTile>, AdapterError> {
        let Some(tiles) = &self.tiles else {
            panic!("pass FakeContext::with_tiles(...) to use the tile service");
        };
        lock(&self.tile_requests).push((source.map(str::to_owned), z, x, y));
        Ok(tiles(source, z, x, y))
    }

    async fn read_evidence(&self, sha256: &str) -> Result<Option<EvidenceFile>, AdapterError> {
        Ok(lock(&self.evidence_items).get(sha256).cloned())
    }

    /// `findings` as given (pivots only when asked for); the limits are recorded, not applied.
    async fn read_case(&self, options: ReadCase) -> Result<CaseFindings, AdapterError> {
        let Some(findings) = &self.findings else {
            panic!("pass FakeContext::with_findings(CaseFindings {{ .. }}) to read the case");
        };
        lock(&self.case_reads).push(options);
        let mut out = findings.clone();
        if !options.pivots {
            out.pivots.clear();
        }
        Ok(out)
    }

    async fn read_geoint(
        &self,
        investigation_id: &str,
        _max_steps: i64,
    ) -> Result<GeointState, AdapterError> {
        let Some(state) = &self.geoint_state else {
            panic!("pass FakeContext::with_geoint_state(...) to read an investigation");
        };
        if state.investigation.id != investigation_id {
            return Err(AdapterError::parse_error(format!(
                "read_geoint({investigation_id}): investigation not found"
            )));
        }
        Ok(state.clone())
    }

    async fn record_archive(
        &self,
        sha256: &str,
        service: &str,
        entry: Map<String, Value>,
    ) -> Result<(), AdapterError> {
        if !self.is_evidence(sha256) {
            panic!("record_archive on {sha256}, which is not evidence of this run");
        }
        lock(&self.archives).entry(sha256.to_owned()).or_default().insert(service.to_owned(), entry);
        Ok(())
    }

    /// Cleans the props as the real store does, so a bad value fails the adapter's own test, and
    /// returns the same entity ID. Entity references must name an entity emitted earlier.
    async fn emit_entity(
        &self,
        schema: &str,
        props: &Props,
        options: EmitOptions,
    ) -> Result<Emitted, AdapterError> {
        let mut skipped = Vec::new();
        let values: Vec<CleanValue> = if options.skip_invalid {
            let mut report = |m: String| skipped.push(m);
            heimdall_ftm::clean_props(schema, props, Some(&mut report))
        } else {
            heimdall_ftm::clean_props(schema, props, None)
        }
        .map_err(|e| AdapterError::parse_error(e.to_string()))?;
        let mut stated = props.clone();
        if options.skip_invalid {
            let mut rebuilt: Vec<(String, Vec<String>)> = Vec::new();
            for v in &values {
                match rebuilt.iter_mut().find(|(p, _)| *p == v.prop) {
                    Some(entry) => entry.1.push(v.value.clone()),
                    None => rebuilt.push((v.prop.clone(), vec![v.value.clone()])),
                }
            }
            stated = Props::new();
            for (p, vs) in rebuilt {
                stated.set(p, vs);
            }
            if values.is_empty() {
                return Err(AdapterError::parse_error(format!(
                    "emit_entity({schema}): no property values to state"
                )));
            }
        }
        {
            let entities = lock(&self.entities);
            for v in &values {
                if v.prop_type == heimdall_ftm::PropertyType::Entity && !entities.contains_key(&v.value) {
                    panic!("{schema}.{} names {}, which was not emitted", v.prop, v.value);
                }
            }
        }
        if let Some(evidence) = &options.evidence
            && !self.is_evidence(evidence.sha256.as_str())
        {
            panic!("emit_entity cites {}, which is not evidence of this run", evidence.sha256);
        }
        let by_record = options.record.as_deref().and_then(|record| {
            let keyed = heimdall_ftm::strong_key(schema, &stated);
            (!matches!(keyed, Ok(Some(_))))
                .then(|| heimdall_ftm::record_id(&self.case_id, schema, &self.adapter, record))
        });
        let id = match by_record {
            Some(id) => id,
            None => heimdall_ftm::entity_id(&self.case_id, schema, &stated).map_err(|e| {
                if options.skip_invalid {
                    AdapterError::parse_error(format!("emit_entity({schema}): {e}"))
                } else {
                    AdapterError::parse_error(e.to_string())
                }
            })?,
        };
        {
            let mut entities = lock(&self.entities);
            let entity = entities.entry(id.clone()).or_insert_with(|| EmittedEntity {
                id: id.clone(),
                schema: schema.to_owned(),
                props: BTreeMap::new(),
            });
            for v in &values {
                let list = entity.props.entry(v.prop.clone()).or_default();
                if !list.contains(&v.value) {
                    list.push(v.value.clone());
                }
            }
        }
        lock(&self.emits).push(EmitCall {
            id: id.clone(),
            schema: schema.to_owned(),
            props: stated,
            options,
        });
        Ok(Emitted { id, skipped })
    }

    /// Records the hand-off; `on_handoff` stands in for the operator.
    async fn needs_human(&self, reason: &str, _timeout_s: i64) -> Result<(), AdapterError> {
        lock(&self.handoffs).push(reason.to_owned());
        if let Some(f) = &self.on_handoff {
            f(reason.to_owned()).await;
        }
        Ok(())
    }
}

/// The media type of captured bytes, for the kinds adapters capture. The reference asks libmagic,
/// which knows far more; the real store (`heimdall-evidence`) decides for production.
pub fn sniff(raw: &[u8]) -> String {
    let starts = |magic: &[u8]| raw.starts_with(magic);
    let mime = if raw.is_empty() {
        "application/x-empty"
    } else if starts(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if starts(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        "image/gif"
    } else if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        "image/webp"
    } else if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WAVE" {
        "audio/x-wav"
    } else if starts(b"BM") && raw.len() > 14 {
        "image/bmp"
    } else if starts(b"II*\0") || starts(b"MM\0*") {
        "image/tiff"
    } else if starts(b"%PDF-") {
        "application/pdf"
    } else if starts(b"\x1f\x8b") {
        "application/gzip"
    } else if starts(b"PK\x03\x04") {
        "application/zip"
    } else if raw.len() >= 12 && &raw[4..8] == b"ftyp" {
        "video/mp4"
    } else if starts(b"\x1a\x45\xdf\xa3") {
        "video/webm"
    } else if starts(b"OggS") {
        "audio/ogg"
    } else if starts(b"ID3") {
        "audio/mpeg"
    } else {
        let head = String::from_utf8_lossy(&raw[..raw.len().min(4096)]).to_ascii_lowercase();
        let text = head.trim_start();
        if text.starts_with("<!doctype html")
            || text.starts_with("<html")
            || text.contains("<body")
            || text.contains("<head")
        {
            "text/html"
        } else if text.starts_with("<?xml") || text.starts_with("<svg") {
            if text.contains("<svg") { "image/svg+xml" } else { "text/xml" }
        } else if std::str::from_utf8(raw).is_ok() {
            if (text.starts_with('{') || text.starts_with('['))
                && serde_json::from_slice::<Value>(raw).is_ok()
            {
                "application/json"
            } else {
                "text/plain"
            }
        } else {
            "application/octet-stream"
        }
    };
    mime.to_owned()
}

/// Puts a program at `path` that runs the shell `script`, in place of a real tool.
///
/// `path` is a link to a committed file, which reads the script from `<path>.conf`. An executable
/// written here and started at once can fail with "executable file busy" (ETXTBSY): a test running
/// beside this one forks while the file is still open for writing, and its child keeps it open.
pub fn fake_tool(path: &Path, script: &str) -> std::io::Result<()> {
    let mut conf = path.as_os_str().to_owned();
    conf.push(".conf");
    std::fs::write(PathBuf::from(conf), script)?;
    if path.is_symlink() {
        return Ok(());
    }
    let runner = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-tool.sh");
    std::os::unix::fs::symlink(runner, path)
}

/// A static file server on 127.0.0.1 for fixture pages (allowed by the offline guard). Dropping it
/// stops it.
pub struct FixtureServer {
    pub base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `serve_fixtures(directory)`: serves the directory's files by path (GET only) and returns the
/// server, whose `base_url` is `http://127.0.0.1:<port>`.
pub async fn serve_fixtures(directory: &Path) -> std::io::Result<FixtureServer> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let root = directory.to_path_buf();
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let root = root.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let path = head.split_whitespace().nth(1).unwrap_or("/");
                let path = path.split(['?', '#']).next().unwrap_or("/").trim_start_matches('/');
                let file = (!path.split('/').any(|p| p == "..")).then(|| root.join(path));
                let response = match file.map(std::fs::read) {
                    Some(Ok(body)) => {
                        let mime = if path.ends_with(".html") {
                            "text/html; charset=utf-8".to_owned()
                        } else {
                            sniff(&body)
                        };
                        let mut r = format!("HTTP/1.1 200 OK\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).into_bytes();
                        r.extend(body);
                        r
                    }
                    _ => b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
                };
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok(FixtureServer { base_url, task })
}

// ---------- the web, on loopback ----------

/// A client straight to loopback (no proxy), for a mock the adapter reaches by its `base_url`. In a
/// run the worker hands the adapter clients that `heimdall-egress` built for the route; adapter
/// crates can't depend on egress, so tests take theirs from here. `follow` follows redirects (up to
/// 20, as `ctx.http`'s following client does).
pub fn loopback_client(follow: bool) -> reqwest::Client {
    #[allow(clippy::disallowed_methods)] // the test kit's client, for a server on 127.0.0.1
    let builder = reqwest::Client::builder();
    builder
        .no_proxy()
        .redirect(redirect_policy(follow))
        .build()
        .unwrap_or_else(|e| panic!("test client: {e}"))
}

/// A client that sends every request through `proxy` (`http://127.0.0.1:<port>`, e.g. a
/// [`ScriptedServer`]'s [`url`](ScriptedServer::url)), in absolute form. For adapters that refuse
/// loopback URLs: the test names the real hosts and the server answers for all of them.
pub fn proxy_client(proxy: &str, follow: bool) -> reqwest::Client {
    #[allow(clippy::disallowed_methods)] // the test kit's client, for a proxy on 127.0.0.1
    let builder = reqwest::Client::builder();
    let builder = match reqwest::Proxy::all(proxy) {
        Ok(proxy) => builder.proxy(proxy),
        Err(e) => panic!("proxy URL {proxy:?}: {e}"),
    };
    builder.redirect(redirect_policy(follow)).build().unwrap_or_else(|e| panic!("test client: {e}"))
}

fn redirect_policy(follow: bool) -> reqwest::redirect::Policy {
    if follow { reqwest::redirect::Policy::limited(20) } else { reqwest::redirect::Policy::none() }
}

impl FakeContext {
    /// `ctx.http` straight to loopback ([`loopback_client`]).
    pub fn with_loopback_http(self) -> Self {
        self.with_http(loopback_client(true), loopback_client(false))
    }

    /// `ctx.http` through the proxy at `proxy` ([`proxy_client`]).
    pub fn with_proxy_http(self, proxy: &str) -> Self {
        self.with_http(proxy_client(proxy, true), proxy_client(proxy, false))
    }
}

/// What a [`ScriptedServer`] answers to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    /// Sent after `Content-Length` and `Connection: close`, in this order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Waits this long before answering (for timeouts).
    pub delay: Option<std::time::Duration>,
    /// Closes the connection without an answer (a connection error for the client).
    pub drop: bool,
}

impl Reply {
    /// 200 with `body`.
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::status(200).body(body)
    }

    /// `status` with an empty body.
    pub fn status(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: Vec::new(), delay: None, drop: false }
    }

    /// No answer: the connection is closed.
    pub fn drop_connection() -> Self {
        Self { drop: true, ..Self::status(0) }
    }

    #[must_use]
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn delay(mut self, delay: std::time::Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

/// A request a [`ScriptedServer`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenRequest {
    pub method: String,
    /// The request target as sent: `/path?query` when the client asked the server directly, the
    /// absolute URL (`http://host/path?query`) when it went through it as a proxy.
    pub target: String,
    /// Header names in lower case, in the order sent.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl SeenRequest {
    /// The first value of header `name` (any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str())
    }

    /// The query pairs of the target, decoded.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        let absolute = if self.target.starts_with('/') {
            format!("http://loopback{}", self.target)
        } else {
            self.target.clone()
        };
        url::Url::parse(&absolute)
            .map(|u| u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect())
            .unwrap_or_default()
    }
}

type Handler = dyn Fn(&SeenRequest) -> Reply + Send + Sync;

/// A scripted web server on 127.0.0.1 (all CI tests may reach): each request gets the [`Reply`] its
/// handler picks, and every request is recorded. Reach it directly with [`loopback_client`] (the
/// adapter's `base_url` set to [`url`](Self::url)), or as the proxy of [`proxy_client`] for adapters
/// that refuse loopback URLs. One request per connection (`Connection: close`). Dropping it stops
/// it.
pub struct ScriptedServer {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<SeenRequest>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ScriptedServer {
    /// Answers each request by its target from `routes` (`/path?query` or an absolute URL, as sent),
    /// and 404 with an empty body for any other.
    pub async fn routes(routes: impl IntoIterator<Item = (String, Reply)>) -> std::io::Result<Self> {
        let routes: HashMap<String, Reply> = routes.into_iter().collect();
        Self::start(move |request| routes.get(&request.target).cloned().unwrap_or_else(|| Reply::status(404)))
            .await
    }

    /// Answers each request with what `handler` returns for it.
    pub async fn start(
        handler: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let addr = listener.local_addr()?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler: Arc<Handler> = Arc::new(handler);
        let log = seen.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let handler = handler.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let _ = answer(stream, &*handler, &log).await;
                });
            }
        });
        Ok(Self { addr, seen, task })
    }

    /// `http://127.0.0.1:<port>`: the `base_url` to give the adapter, or the proxy for
    /// [`proxy_client`].
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every request so far, in arrival order.
    pub fn requests(&self) -> Vec<SeenRequest> {
        lock(&self.seen).clone()
    }

    /// The target of every request so far.
    pub fn targets(&self) -> Vec<String> {
        lock(&self.seen).iter().map(|r| r.target.clone()).collect()
    }
}

/// Reads one request (head, then a `Content-Length` body), records it and writes the handler's
/// reply.
async fn answer(
    mut stream: tokio::net::TcpStream,
    handler: &Handler,
    log: &Mutex<Vec<SeenRequest>>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk).await? {
            0 => return Ok(()),
            n => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut start = lines.next().unwrap_or("").split(' ');
    let method = start.next().unwrap_or("").to_owned();
    let target = start.next().unwrap_or("").to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        match stream.read(&mut chunk).await? {
            0 => break,
            n => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(length);
    let request = SeenRequest { method, target, headers, body };
    lock(log).push(request.clone());
    let reply = handler(&request);
    if let Some(delay) = reply.delay {
        tokio::time::sleep(delay).await;
    }
    if reply.drop {
        return Ok(());
    }
    // No body for 1xx, 204 and 304, and no length for 204 and 304 (as HTTP has it).
    let bodiless = matches!(reply.status, 204 | 304) || (100..200).contains(&reply.status);
    let reason =
        reqwest::StatusCode::from_u16(reply.status).ok().and_then(|s| s.canonical_reason()).unwrap_or("X");
    let mut out = format!("HTTP/1.1 {} {reason}\r\n", reply.status);
    if !matches!(reply.status, 204 | 304) {
        out.push_str(&format!("Content-Length: {}\r\n", if bodiless { 0 } else { reply.body.len() }));
    }
    out.push_str("Connection: close\r\n");
    for (k, v) in &reply.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    if !bodiless {
        bytes.extend_from_slice(&reply.body);
    }
    stream.write_all(&bytes).await?;
    stream.shutdown().await
}
