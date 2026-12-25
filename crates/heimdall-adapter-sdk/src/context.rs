//! The run context (04 §3): everything an adapter may touch while it runs. Port of `RunContext`
//! and the session protocols in `adapters/base.py`.
//!
//! These are traits: the job runner (`heimdall-jobs`) implements them over the database, Redis,
//! the evidence store and the browser worker; [`crate::testing::FakeContext`] implements them in
//! memory for adapter tests. An adapter holds a `&dyn RunContext` and never reaches past it: no
//! database, no HTTP client of its own, no process of its own (02 §5.1).
//!
//! Where the reference raises `NotConfigured` for a session an adapter's kind doesn't get (a
//! browser for an `api` adapter, the LLM for anything but `ai`), the accessor returns that error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use heimdall_core::AdapterError;
use heimdall_core::evidence::{EvidenceFile, EvidenceRef};
use heimdall_core::sound::Hearing;
use heimdall_egress::ResolvedRoute;
use heimdall_ftm::Props;
use heimdall_geoint_types::{
    CandidateIn, CandidateScore, ClueIn, GeointState, StepKind, ToolBox, ToolRequest, Usage,
};
use heimdall_imaging::ImageLimits;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::browser_kit::BrowserPage;
use crate::cancel::Cancelled;
use crate::http::Http;
use crate::session::{SessionAgent, SessionEnd};

// ---------- logging and rate ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Info => "info",
            LogLevel::Warning => "warning",
            LogLevel::Error => "error",
        }
    }
}

/// `ctx.log`: a logger already bound to the run (`job_id`, `run_id`, `adapter`). Events are
/// dotted names (`browser.challenge`); fields are JSON values. Secrets never go in either (NFR-008).
pub trait BoundLog: Send + Sync {
    fn log(&self, level: LogLevel, event: &str, fields: &[(&str, Value)]);

    fn info(&self, event: &str, fields: &[(&str, Value)]) {
        self.log(LogLevel::Info, event, fields);
    }

    fn warning(&self, event: &str, fields: &[(&str, Value)]) {
        self.log(LogLevel::Warning, event, fields);
    }

    fn error(&self, event: &str, fields: &[(&str, Value)]) {
        self.log(LogLevel::Error, event, fields);
    }
}

/// `ctx.rate`: the source's token bucket (NFR-005). `ctx.http` takes a token per request itself;
/// adapters take one by hand before anything else that reaches the source (a tool's run, a page
/// the browser loads).
#[async_trait]
pub trait RateGate: Send + Sync {
    /// Waits for a token. A wait that would pass the limiter's deadline is `Timeout`.
    async fn acquire(&self) -> Result<(), AdapterError>;
}

// ---------- results of a run ----------

/// What `healthcheck` reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

impl Health {
    pub fn ok() -> Self {
        Self { ok: true, detail: None }
    }
}

/// What `run` returns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub results: i64,
    #[serde(default)]
    pub evidence: i64,
    #[serde(default)]
    pub tool_version: Option<String>,
}

// ---------- evidence and entities ----------

/// What `ctx.capture` stores: bytes, or a file (usually in `scratch_dir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureData {
    Bytes(Vec<u8>),
    Path(PathBuf),
}

impl From<Vec<u8>> for CaptureData {
    fn from(data: Vec<u8>) -> Self {
        CaptureData::Bytes(data)
    }
}

impl From<&[u8]> for CaptureData {
    fn from(data: &[u8]) -> Self {
        CaptureData::Bytes(data.to_vec())
    }
}

impl From<PathBuf> for CaptureData {
    fn from(path: PathBuf) -> Self {
        CaptureData::Path(path)
    }
}

impl From<&Path> for CaptureData {
    fn from(path: &Path) -> Self {
        CaptureData::Path(path.to_path_buf())
    }
}

/// The keyword arguments of `ctx.capture`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CaptureOptions {
    pub mime: Option<String>,
    pub source_url: Option<String>,
    pub derived_from: Option<String>,
    pub transform: Option<Map<String, Value>>,
    pub origin: Option<String>,
    pub original_name: Option<String>,
}

/// Where in an evidence item's text (its `text_content`) a stated value comes from (AI-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub quote: String,
    pub start: u64,
    pub end: u64,
}

/// The keyword arguments of `ctx.emit_entity` (03 §5).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EmitOptions {
    /// The evidence item the statements come from.
    pub evidence: Option<EvidenceRef>,
    /// Defaults per adapter kind (03 §6).
    pub confidence: Option<f64>,
    /// `ai` adapters: the `LlmReply::provenance`. Their statements are proposals (AI-001).
    pub ai: Option<BTreeMap<String, String>>,
    /// `citations[prop][value as given]`.
    pub citations: Option<BTreeMap<String, BTreeMap<String, Citation>>>,
    /// The reference's `on_invalid`: when true, a value the schema can't hold is skipped and its
    /// message returned in [`Emitted::skipped`] instead of failing the emit with `ParseError`.
    pub skip_invalid: bool,
    /// The source's own id of the record this entity comes from (`officer:Ab12…`). An entity without
    /// a strong identifier then gets the same ID each time the adapter reads that record in the case
    /// ([`heimdall_ftm::record_id`]), so a repeated run adds statements and not another entity. A
    /// strong identifier among the props wins; a malformed one is left as a plain value.
    pub record: Option<String>,
}

/// What `ctx.emit_entity` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emitted {
    /// The entity's ID (03 §3).
    pub id: String,
    /// With `skip_invalid`: the message of each value that was left out, in order.
    pub skipped: Vec<String>,
}

// ---------- the case, for `ai` adapters ----------

/// One live statement of a case entity (accepted AI values included, proposals never).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingStatement {
    pub id: i64,
    pub prop: String,
    pub prop_type: String,
    pub value: String,
    /// Entity-typed values: the caption of the entity named.
    #[serde(default)]
    pub target_caption: Option<String>,
    /// `adapter`, `operator` or `ai` (accepted by the operator).
    pub origin: String,
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub evidence_sha256: Option<String>,
    /// Accepted AI statements: the passage they cite (AI-002).
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingEntity {
    pub id: String,
    pub entity_schema: String,
    pub caption: String,
    pub statements: Vec<FindingStatement>,
    pub statements_total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingNote {
    pub id: String,
    pub entity_id: Option<String>,
    pub text: String,
    pub truncated: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// An adapter run the operator could start from an entity (GRAPH-007) that hasn't run yet in this
/// case: `input` is the job input, as `POST /cases/{id}/jobs` takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotOption {
    pub adapter: String,
    pub title: String,
    pub kind: String,
    pub value: String,
    pub input: Map<String, Value>,
    pub entity_id: String,
    pub noisy: bool,
}

/// What `ctx.read_case` returns: the case's current findings, newest change first (AI-003,
/// AI-004).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseFindings {
    pub case_id: String,
    pub title: String,
    pub brief: String,
    pub entities: Vec<FindingEntity>,
    pub entities_total: i64,
    pub notes: Vec<FindingNote>,
    pub notes_total: i64,
    pub pivots: Vec<PivotOption>,
}

/// The keyword arguments of `ctx.read_case`, with the reference's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReadCase {
    pub max_entities: i64,
    pub max_statements: i64,
    pub max_notes: i64,
    pub note_chars: i64,
    pub pivots: bool,
}

impl Default for ReadCase {
    fn default() -> Self {
        Self { max_entities: 150, max_statements: 40, max_notes: 40, note_chars: 2000, pivots: false }
    }
}

// ---------- imagery ----------

/// One imagery tile from the tile service (13 §8): what `ctx.map_tile` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapTile {
    pub source: String,
    pub z: i64,
    pub x: i64,
    pub y: i64,
    pub data: Vec<u8>,
    /// `image/png`, `image/jpeg` or `image/webp`.
    pub mime: String,
    /// The source's: `image`, `terrarium` or `mapbox` (elevation, 13 §6.3).
    pub encoding: String,
    /// The source URL it came from.
    pub url: String,
    /// When the tile service fetched it (it may come from its cache).
    pub fetched_at: OffsetDateTime,
}

// ---------- the LLM, for `ai` adapters (ADR-0024) ----------

/// A picture for a structured call (AI-008): raw bytes of an evidence item or a crop, and the label
/// the prompt uses for it. The runner re-encodes it from pixels, so no metadata reaches the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmImage {
    pub label: String,
    pub data: Vec<u8>,
}

/// A recording for a structured call (AI-018): the bytes of a 16 kHz mono WAV file, as `media_watch` saves
/// one, and the label the prompt uses for it. The runner sends its samples and nothing else of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmSound {
    pub label: String,
    pub data: Vec<u8>,
}

/// A structured call: render prompt file `prompt` (`<prompt>.v<N>.md`, the latest version unless
/// `version` is given) with `values`, show it `images` first, and constrain the answer to `schema`.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmRequest {
    pub prompt: String,
    /// The JSON Schema of the output, as pydantic's `model_json_schema()` writes it.
    pub schema: Value,
    /// The schema's name, for messages.
    pub schema_name: String,
    pub images: Vec<LlmImage>,
    /// Only for a model that hears ([`LlmSession::hearing`]).
    pub sounds: Vec<LlmSound>,
    pub version: Option<i64>,
    pub values: BTreeMap<String, String>,
    /// Ask for a summary of the model's reasoning too ([`LlmReply::thinking`]).
    pub thinking: bool,
}

/// What a structured call returns: the output and its provenance (AI-002).
#[derive(Debug, Clone, PartialEq)]
pub struct LlmReply<T> {
    pub data: T,
    /// Summaries of the model's reasoning, in order: only where the request asked for them and the
    /// model gives any.
    pub thinking: Vec<String>,
    /// `{"provider", "model", "prompt"}`: pass it to `emit_entity` as `ai`.
    pub provenance: BTreeMap<String, String>,
    /// What the provider counted for this call (AI-011), None when it gave no number.
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

/// An output type of a structured call: the Rust side of a pydantic model passed as `schema`.
pub trait StructuredOutput: DeserializeOwned + Send {
    /// The model's name (`ExtractionOut`), as messages name it.
    const NAME: &'static str;
    /// Its JSON Schema, as `model_json_schema()` writes it.
    fn json_schema() -> Value;
}

/// `ctx.llm`: the case's LLM under its `llm_policy` (ADR-0010). The runner picks the provider; an
/// adapter never builds a client or imports `heimdall-ai`.
#[async_trait]
pub trait LlmSession: Send + Sync {
    /// Roughly how many characters of prompt the case's model takes, or None when that is far beyond
    /// any case file (the hosted model). Fails when the policy allows no model.
    async fn input_chars(&self) -> Result<Option<i64>, AdapterError>;
    /// True when prompts leave the operator's hardware.
    async fn hosted(&self) -> Result<bool, AdapterError>;
    /// True when the case's model takes images (AI-008).
    async fn vision(&self) -> Result<bool, AdapterError>;
    /// The size the runner fits each picture to before the model sees it. An adapter that reads
    /// positions in a picture prepares its own copy with the same limits to know their scale.
    async fn image_limits(&self) -> Result<ImageLimits, AdapterError>;
    /// How much sound the case's model takes in a call (AI-018), or None when it can't hear. An adapter that
    /// works on sound asks this first, and has the words written down locally for a model that can't.
    async fn hearing(&self) -> Result<Option<Hearing>, AdapterError> {
        Ok(None)
    }
    /// True when the case's model holds a conversation with tools, which [`RunContext::session`] needs
    /// (AI-012). A local model doesn't.
    async fn converses(&self) -> Result<bool, AdapterError> {
        Ok(false)
    }
    /// The call, its output as the JSON the provider checked against `request.schema`. Each call
    /// takes a rate-limit token and is written to the spend ledger first (AI-011); a model without
    /// vision asked to look at images is `NotConfigured`.
    async fn structured_value(&self, request: LlmRequest) -> Result<LlmReply<Value>, AdapterError>;
}

/// `await ctx.llm.structured(prompt, Schema, images, version=..., **values)`: the call, read into
/// `T`. Output that doesn't fit `T` is `ParseError("<prompt>: output does not match <T>")`, as the
/// reference's providers report it.
pub async fn structured<T: StructuredOutput>(
    llm: &dyn LlmSession,
    prompt: &str,
    images: Vec<LlmImage>,
    version: Option<i64>,
    values: BTreeMap<String, String>,
) -> Result<LlmReply<T>, AdapterError> {
    read_reply(llm, request::<T>(prompt, images, version, values)).await
}

/// [`structured`], with a summary of the model's reasoning beside the answer where the model gives
/// one. For answers whose way there is worth keeping; it costs the same.
pub async fn structured_with_thinking<T: StructuredOutput>(
    llm: &dyn LlmSession,
    prompt: &str,
    images: Vec<LlmImage>,
    version: Option<i64>,
    values: BTreeMap<String, String>,
) -> Result<LlmReply<T>, AdapterError> {
    structured_with_sound(llm, prompt, (images, Vec::new()), version, values).await
}

/// [`structured_with_thinking`] with recordings after the pictures, for a model that hears.
pub async fn structured_with_sound<T: StructuredOutput>(
    llm: &dyn LlmSession,
    prompt: &str,
    (images, sounds): (Vec<LlmImage>, Vec<LlmSound>),
    version: Option<i64>,
    values: BTreeMap<String, String>,
) -> Result<LlmReply<T>, AdapterError> {
    let request = request::<T>(prompt, images, version, values);
    read_reply(llm, LlmRequest { thinking: true, sounds, ..request }).await
}

fn request<T: StructuredOutput>(
    prompt: &str,
    images: Vec<LlmImage>,
    version: Option<i64>,
    values: BTreeMap<String, String>,
) -> LlmRequest {
    LlmRequest {
        prompt: prompt.to_owned(),
        schema: T::json_schema(),
        schema_name: T::NAME.to_owned(),
        images,
        sounds: Vec::new(),
        version,
        values,
        thinking: false,
    }
}

async fn read_reply<T: StructuredOutput>(
    llm: &dyn LlmSession,
    request: LlmRequest,
) -> Result<LlmReply<T>, AdapterError> {
    let prompt = request.prompt.clone();
    let reply = llm.structured_value(request).await?;
    let shown = reply.provenance.get("prompt").cloned().unwrap_or(prompt);
    let data = serde_json::from_value::<T>(reply.data)
        .map_err(|_| AdapterError::parse_error(format!("{shown}: output does not match {}", T::NAME)))?;
    Ok(LlmReply {
        data,
        thinking: reply.thinking,
        provenance: reply.provenance,
        input_tokens: reply.input_tokens,
        output_tokens: reply.output_tokens,
    })
}

// ---------- the geolocation workbench, for `ai` adapters (13 §4) ----------

/// The status an adapter may report with [`GeointSession::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GeointStatus {
    Open,
    Running,
    Waiting,
}

/// What `ai` adapters write to a geolocation investigation of their case (GEO-010). Clues and
/// candidates are proposals (AI-001) with the model's provenance (AI-002). A closed or confirmed
/// investigation refuses writes (`ParseError`). Each call streams a `geoint` event.
#[async_trait]
pub trait GeointSession: Send + Sync {
    /// Proposes clues; returns their IDs, in order.
    async fn add_clues(
        &self,
        investigation_id: &str,
        clues: Vec<ClueIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError>;
    /// Proposes candidate locations; `supports`/`contradicts` name clues of the investigation.
    async fn add_candidates(
        &self,
        investigation_id: &str,
        candidates: Vec<CandidateIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError>;
    /// The solver's ranks, score breakdowns and eliminations (MG.6).
    async fn score_candidates(
        &self,
        investigation_id: &str,
        scores: Vec<CandidateScore>,
    ) -> Result<(), AdapterError>;
    /// Appends to the trail (not `operator`); returns the step's `seq`.
    async fn add_step(
        &self,
        investigation_id: &str,
        kind: StepKind,
        payload: Map<String, Value>,
    ) -> Result<i64, AdapterError>;
    /// Reports progress: status, skills loaded (added to the list), budget used (added). In a round
    /// the agent runtime started, only a round that calls no model reports tokens.
    async fn update(
        &self,
        investigation_id: &str,
        status: Option<GeointStatus>,
        skills: Option<Vec<String>>,
        used: Option<Usage>,
    ) -> Result<(), AdapterError>;
    /// The tools on offer now (13 §6) and what is left of the budget.
    async fn tools(&self, investigation_id: &str) -> Result<ToolBox, AdapterError>;
    /// Ends this round (13 §4): the tool calls it asks for, or `done` with why. Only the round the
    /// runtime started may call it (`ParseError` otherwise); calling it again replaces what was said.
    async fn finish_round(
        &self,
        investigation_id: &str,
        tool_calls: Vec<ToolRequest>,
        done: Option<String>,
    ) -> Result<(), AdapterError>;
}

/// One geolocation skill of the operator's pack, as the catalogue lists it (13 §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInfo {
    pub id: String,
    pub version: String,
    /// `<id>@<version>`: what a clue records as its skill.
    #[serde(rename = "ref")]
    pub reference: String,
    pub description: String,
    pub clue_types: Vec<String>,
    pub scene_tags: Vec<String>,
    pub regions: Vec<String>,
    pub tools: Vec<String>,
    pub references: Vec<String>,
}

/// Why a skill was picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillReason {
    Requested,
    Always,
    Scene,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillChoice {
    pub skill: SkillInfo,
    pub reason: SkillReason,
    /// A Street View technique, and the subject isn't a Street View capture.
    pub downweighted: bool,
}

/// `ctx.skills` (13 §5): the worker's skill registry, read-only. With no pack mounted the
/// catalogue is empty. An unknown skill or reference is `ParseError`.
#[async_trait]
pub trait SkillSession: Send + Sync {
    /// Every loaded skill, by id.
    async fn catalogue(&self) -> Result<Vec<SkillInfo>, AdapterError>;
    /// The block a triage prompt gets: one line per skill, `- id@version: description`.
    async fn catalogue_text(&self) -> Result<String, AdapterError>;
    /// The skills triage asked for (unknown ids ignored), the always-offered ones and those whose
    /// scene tags match; region-specific skills drop out once `countries` leaves their regions.
    async fn select(
        &self,
        scene_tags: &[String],
        requested: &[String],
        countries: Option<&[String]>,
    ) -> Result<Vec<SkillChoice>, AdapterError>;
    /// A picked skill's instructions, for a round prompt.
    async fn render(&self, skill_id: &str) -> Result<String, AdapterError>;
    /// One reference file the skill declares (`references/x.json` or `x.json`).
    async fn reference(&self, skill_id: &str, name: &str) -> Result<String, AdapterError>;
}

// ---------- the browser, for browser adapters (04 §5) ----------

/// `ctx.browser`: a page in a Chromium on the run's leased profile, launched with the run's egress
/// route. The runner owns its lifecycle; adapters never close it.
pub trait BrowserSession: Send + Sync {
    fn page(&self) -> &dyn BrowserPage;
    /// `<source_key>/<n>`, for logs.
    fn profile(&self) -> &str;
    /// e.g. `chromium 140.0.7339.16` (NFR-012), for capture manifests.
    fn browser_version(&self) -> Option<&str>;
}

// ---------- the context ----------

/// The run context. `job_id`, `run_id` and `case_id` name the run; the rest is what the adapter
/// may use.
#[async_trait]
pub trait RunContext: Send + Sync {
    fn run_id(&self) -> &str;
    fn case_id(&self) -> &str;
    fn job_id(&self) -> &str;
    fn log(&self) -> &dyn BoundLog;
    fn rate(&self) -> &dyn RateGate;
    fn cancelled(&self) -> &Cancelled;
    /// The adapter's effective config: `[config]` defaults, then `HEIMDALL_ADAPTER__<NAME>__<KEY>`.
    fn config(&self) -> &Map<String, Value>;

    /// The run's HTTP client: the run's route, a token per request.
    fn http(&self) -> Result<&Http, AdapterError>;
    /// Browser adapters only.
    fn browser(&self) -> Result<&dyn BrowserSession, AdapterError>;
    /// `ai` adapters only.
    fn llm(&self) -> Result<&dyn LlmSession, AdapterError>;
    /// `ai` adapters only.
    fn geoint(&self) -> Result<&dyn GeointSession, AdapterError>;
    /// `ai` adapters only.
    fn skills(&self) -> Result<&dyn SkillSession, AdapterError>;
    /// The run's egress route. Tool adapters build their tool's environment from it
    /// ([`crate::tool_env`]).
    fn egress(&self) -> &ResolvedRoute;
    /// A private working directory on the evidence filesystem, removed when the run ends.
    fn scratch_dir(&self) -> Result<PathBuf, AdapterError>;
    /// A directory of the adapter's own that outlives its runs, on the evidence filesystem, for
    /// public data that is slow to fetch again. It isn't evidence and isn't backed up: anything in it
    /// may be gone the next time, and the adapter keeps its size in bounds itself.
    fn cache_dir(&self) -> Result<PathBuf, AdapterError> {
        Err(AdapterError::not_configured("this context keeps no cache"))
    }
    /// The same, shared by adapters that need the same data: `name` stands for it, and is no adapter's
    /// name.
    fn shared_cache_dir(&self, name: &str) -> Result<PathBuf, AdapterError> {
        let _ = name;
        Err(AdapterError::not_configured("this context keeps no cache"))
    }

    /// Carries on the investigation's session until it has to wait or is done (AI-012, ADR-0049), and
    /// ends the round with it: the caller doesn't call [`GeointSession::finish_round`]. Only in the round
    /// the agent runtime started, on a model that [`converses`](LlmSession::converses).
    async fn session(
        &self,
        investigation_id: &str,
        agent: &dyn SessionAgent,
    ) -> Result<SessionEnd, AdapterError> {
        let _ = (investigation_id, agent);
        Err(AdapterError::not_configured("this context runs no sessions"))
    }

    async fn progress(&self, pct: f64, msg: &str) -> Result<(), AdapterError>;
    /// One normalised result, as the JSON of the adapter's result type.
    async fn result_value(&self, result: Value) -> Result<(), AdapterError>;
    /// A result with its kind: the reference stores the result model's class name (`RevImgHit`)
    /// beside the payload, and the UI and fusion read results by it. [`emit_result`] passes the
    /// Rust type's name. A context that keeps no kinds stores it as [`Self::result_value`] does.
    async fn result_of(&self, kind: &str, result: Value) -> Result<(), AdapterError> {
        let _ = kind;
        self.result_value(result).await
    }
    /// What this adapter already told of these things in this case: for each of `keys`, the newest result
    /// of `kind` whose payload's `key` field is that text, whichever run gave it, this one included. An
    /// adapter that follows a source uses it to capture each thing once (CORE-015).
    async fn earlier_results(&self, kind: &str, keys: &[String]) -> Result<Vec<Value>, AdapterError> {
        let _ = (kind, keys);
        Err(AdapterError::not_configured("this context keeps no earlier results"))
    }
    /// Stores evidence, hashed before it is kept (EVD-001).
    async fn capture(&self, data: CaptureData, options: CaptureOptions) -> Result<EvidenceRef, AdapterError>;
    /// An XYZ tile of a configured imagery source (None: the first configured picture source),
    /// through the worker's tile service. None where the source has no tile; `NotConfigured` for a
    /// source that isn't configured.
    async fn map_tile(
        &self,
        source: Option<&str>,
        z: i64,
        x: i64,
        y: i64,
    ) -> Result<Option<MapTile>, AdapterError>;
    /// An existing, non-deleted evidence item of this run's case, or None.
    async fn read_evidence(&self, sha256: &str) -> Result<Option<EvidenceFile>, AdapterError>;
    /// `ai` adapters only (AI-003/004): the case's live graph and notes.
    async fn read_case(&self, options: ReadCase) -> Result<CaseFindings, AdapterError>;
    /// `ai` adapters only (GEO-010): an investigation of this run's case, with its newest
    /// `max_steps` trail steps. `ParseError` for an investigation of another case or none.
    async fn read_geoint(&self, investigation_id: &str, max_steps: i64) -> Result<GeointState, AdapterError>;
    /// Records a third-party archive copy (EVD-004) of an item this run captured. Only that
    /// metadata changes; the blob never does.
    async fn record_archive(
        &self,
        sha256: &str,
        service: &str,
        entry: Map<String, Value>,
    ) -> Result<(), AdapterError>;
    /// Writes an entity's statements with this run as provenance (03 §5) and returns its ID. A value
    /// the schema can't hold is `ParseError` unless `options.skip_invalid`.
    async fn emit_entity(
        &self,
        schema: &str,
        props: &Props,
        options: EmitOptions,
    ) -> Result<Emitted, AdapterError>;
    /// Hands the run to the operator (UI-003) and waits up to `timeout_s` for them to resume it.
    async fn needs_human(&self, reason: &str, timeout_s: i64) -> Result<(), AdapterError>;
}

/// `await ctx.result(r)` for a typed result: its kind is the type's name, as the reference's is the
/// model's class name, so a result type keeps the reference model's name.
pub async fn emit_result<R: Serialize + Sync>(ctx: &dyn RunContext, result: &R) -> Result<(), AdapterError> {
    let value = serde_json::to_value(result)
        .map_err(|e| AdapterError::parse_error(format!("result could not be written: {e}")))?;
    ctx.result_of(result_kind::<R>(), value).await
}

/// The last path segment of a type's name, without generics: `heimdall_x::TextLine` → `TextLine`.
pub fn result_kind<R: ?Sized>() -> &'static str {
    let name = std::any::type_name::<R>();
    let name = name.split('<').next().unwrap_or(name);
    name.rsplit("::").next().unwrap_or(name)
}
