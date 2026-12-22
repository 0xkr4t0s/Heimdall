//! Geolocation investigations, clues, candidates and the trail (13 §3, §7; GEO-010), ported from
//! `heimdall/geoint/service.py`.
//!
//! The API calls these as the operator; `ai` adapters reach them through the run context (card
//! R18) as a [`Writer`] for their run. Every change is audited in its transaction, and every change
//! that matters to the investigation adds a step to its trail. Confirming a candidate is the only
//! path into the graph: an operator-origin `HdGeolocation` (13 §7, GEO-012).
//!
//! The solver (13 §4.1, `heimdall-solver`) runs again inside the transaction of every change it
//! depends on: a clue added or decided, a candidate added or rejected, a tool result that carries
//! solver input. It rewrites the candidates' rank, score and elimination, and adds a `solver` step
//! when the outcome changed ([`resolve`]).
//!
//! The reference reads rows through SQLAlchemy's session, which hands back the object a request
//! already holds instead of the stored row. So the solver sees the clues and candidates a call
//! has just written or edited as the call holds them (floats as sent, geometry not yet rounded to
//! 7 decimals), and everything else as stored (`REAL` read as the double nearest the single). A
//! call passes what it holds as [`Live`]; what each call answers with follows the reference the
//! same way (`add_clues` answers with what it holds, the others with the stored rows).

use std::sync::{LazyLock, Mutex, PoisonError};

use heimdall_adapter_sdk::pystr;
use heimdall_ftm::Props;
use heimdall_geoint_types::{
    AgentState, Budget, CandidateIn, CandidateScore, CandidateView, Challenge, ClueIn, ClueView, GeointState,
    InvestigationView, PyDateTime, SolverFacts, SolverSummary, StepView, Usage,
};
use heimdall_graph::GraphError;
use heimdall_graph::service::{Source, WriteOptions, root_of, write_entity};
use heimdall_store::audit::{self, AuditError, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;
use ulid::{Generator, Ulid};

use crate::input;

/// The operator's audit actor.
pub const OPERATOR: &str = "operator";

/// Why a call failed: a refusal with the reference's status and text, or a failure underneath.
#[derive(Debug, thiserror::Error)]
pub enum GeointError {
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Graph(GraphError),
    #[error(transparent)]
    Audit(#[from] AuditError),
    /// What the reference raises past its API (a failed check or bad stored data), which its API
    /// answers with a plain 500.
    #[error("{0}")]
    Internal(String),
}

impl GeointError {
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }
}

impl From<GraphError> for GeointError {
    fn from(err: GraphError) -> Self {
        match err {
            GraphError::Refused { status, detail } => Self::Refused { status, detail },
            other => Self::Graph(other),
        }
    }
}

pub type Result<T, E = GeointError> = std::result::Result<T, E>;

/// Who is writing: the operator, or an adapter run (with the model's provenance for `ai`).
#[derive(Debug, Clone, PartialEq)]
pub struct Writer {
    /// `operator` or `adapter:<name>`.
    pub actor: String,
    pub run_id: Option<String>,
    pub job_id: Option<String>,
    pub ai_meta: Option<Map<String, Value>>,
}

impl Writer {
    pub fn operator() -> Self {
        Self { actor: OPERATOR.to_owned(), run_id: None, job_id: None, ai_meta: None }
    }

    pub fn is_operator(&self) -> bool {
        self.actor == OPERATOR
    }
}

/// A new ULID. Unlike the reference's, ids made in the same millisecond sort in the order made,
/// so rows written by one call (which share `created_at`) list in the order written.
pub fn new_id() -> String {
    static GENERATOR: LazyLock<Mutex<Generator>> = LazyLock::new(|| Mutex::new(Generator::new()));
    let mut generator = GENERATOR.lock().unwrap_or_else(PoisonError::into_inner);
    generator.generate().unwrap_or_else(|_| Ulid::generate()).to_string()
}

/// Now, to the microsecond (what Postgres keeps, and what Python's `utcnow()` holds).
pub(crate) fn now() -> OffsetDateTime {
    let at = OffsetDateTime::now_utc();
    at.replace_nanosecond(at.nanosecond() / 1000 * 1000).unwrap_or(at)
}

fn pytime(at: OffsetDateTime) -> PyDateTime {
    PyDateTime::from_offset(at)
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn opt_object(value: Option<Value>) -> Option<Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn float_value(x: f64) -> Value {
    serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
}

fn opt_float_value(x: Option<f64>) -> Value {
    x.map_or(Value::Null, float_value)
}

// ---------- rows ----------

/// An investigation row, as a call holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Investigation {
    pub id: String,
    pub case_id: String,
    /// Empty when the subject is a goal (`subject_kind`), which has no evidence of its own.
    pub subject_sha256: String,
    pub subject_kind: String,
    /// What a case investigation should find out (AI-009); `None` for one that locates a picture.
    pub goal: Option<String>,
    pub title: String,
    pub status: String,
    pub mode: String,
    pub budget: Map<String, Value>,
    pub used: Map<String, Value>,
    pub skills: Vec<String>,
    /// The agent runtime's state; written only by the agent (card R20).
    pub agent: Value,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl Investigation {
    /// `investigation_view`. Stored agent state that doesn't read as `AgentState` fails, as it
    /// does in the reference.
    pub fn view(&self) -> Result<InvestigationView> {
        let agent = match &self.agent {
            Value::Object(map) if !map.is_empty() => serde_json::from_value::<AgentState>(self.agent.clone())
                .map_err(|e| GeointError::Internal(format!("investigation.agent: {e}")))?,
            _ => AgentState::default(),
        };
        Ok(InvestigationView {
            id: self.id.clone(),
            case_id: self.case_id.clone(),
            subject_sha256: self.subject_sha256.clone(),
            subject_kind: self.subject_kind.clone(),
            goal: self.goal.clone(),
            title: self.title.clone(),
            status: self.status.clone(),
            mode: self.mode.clone(),
            budget: self.budget.clone(),
            used: self.used.clone(),
            skills: self.skills.clone(),
            agent,
            created_at: pytime(self.created_at),
            updated_at: pytime(self.updated_at),
        })
    }
}

struct InvRecord {
    id: String,
    case_id: String,
    subject_sha256: String,
    subject_kind: String,
    goal: Option<String>,
    title: String,
    status: String,
    mode: String,
    budget: Value,
    used: Value,
    skills: Vec<String>,
    agent: Value,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl From<InvRecord> for Investigation {
    fn from(r: InvRecord) -> Self {
        Self {
            id: r.id,
            case_id: r.case_id,
            subject_sha256: r.subject_sha256,
            subject_kind: r.subject_kind,
            goal: r.goal,
            title: r.title,
            status: r.status,
            mode: r.mode,
            budget: object(r.budget),
            used: object(r.used),
            skills: r.skills,
            agent: r.agent,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

struct ClueRecord {
    id: String,
    investigation_id: String,
    frame_sha256: Option<String>,
    clue_type: String,
    value: Value,
    summary: String,
    bbox: Option<Vec<f32>>,
    origin: String,
    status: String,
    confidence: f32,
    constraints: Value,
    skill: Option<String>,
    run_id: Option<String>,
    evidence_sha256: Option<String>,
    ai_meta: Option<Value>,
    created_at: OffsetDateTime,
    decided_at: Option<OffsetDateTime>,
}

impl From<ClueRecord> for ClueView {
    fn from(r: ClueRecord) -> Self {
        let constraints = match r.constraints {
            Value::Array(items) => items.into_iter().map(object).collect(),
            _ => Vec::new(),
        };
        Self {
            id: r.id,
            investigation_id: r.investigation_id,
            frame_sha256: r.frame_sha256,
            clue_type: r.clue_type,
            value: object(r.value),
            summary: r.summary,
            bbox: r.bbox.map(|b| b.into_iter().map(f64::from).collect()),
            origin: r.origin,
            status: r.status,
            confidence: f64::from(r.confidence),
            constraints,
            skill: r.skill,
            run_id: r.run_id,
            evidence_sha256: r.evidence_sha256,
            ai_meta: opt_object(r.ai_meta),
            created_at: pytime(r.created_at),
            decided_at: r.decided_at.map(pytime),
        }
    }
}

struct CandRecord {
    id: String,
    investigation_id: String,
    geom: String,
    radius_m: Option<f32>,
    label: String,
    reasoning: String,
    rank: Option<i32>,
    score: Option<f32>,
    score_parts: Value,
    confidence: f32,
    status: String,
    eliminated_by: Option<String>,
    supports: Vec<String>,
    contradicts: Vec<String>,
    origin: String,
    run_id: Option<String>,
    ai_meta: Option<Value>,
    entity_id: Option<String>,
    created_at: OffsetDateTime,
    decided_at: Option<OffsetDateTime>,
}

impl TryFrom<CandRecord> for CandidateView {
    type Error = GeointError;

    fn try_from(r: CandRecord) -> Result<Self> {
        let geom =
            serde_json::from_str::<Value>(&r.geom).map_err(|e| GeointError::Internal(e.to_string()))?;
        Ok(Self {
            id: r.id,
            investigation_id: r.investigation_id,
            geom: object(geom),
            radius_m: r.radius_m.map(f64::from),
            label: r.label,
            reasoning: r.reasoning,
            rank: r.rank.map(i64::from),
            score: r.score.map(f64::from),
            score_parts: object(r.score_parts),
            confidence: f64::from(r.confidence),
            status: r.status,
            eliminated_by: r.eliminated_by,
            supports: r.supports,
            contradicts: r.contradicts,
            origin: r.origin,
            run_id: r.run_id,
            ai_meta: opt_object(r.ai_meta),
            entity_id: r.entity_id,
            created_at: pytime(r.created_at),
            decided_at: r.decided_at.map(pytime),
        })
    }
}

struct StepRecord {
    id: i64,
    investigation_id: String,
    seq: i32,
    kind: String,
    payload: Value,
    run_id: Option<String>,
    job_id: Option<String>,
    ts: OffsetDateTime,
}

impl From<StepRecord> for StepView {
    fn from(r: StepRecord) -> Self {
        Self {
            id: r.id,
            investigation_id: r.investigation_id,
            seq: i64::from(r.seq),
            kind: r.kind,
            payload: object(r.payload),
            run_id: r.run_id,
            job_id: r.job_id,
            ts: pytime(r.ts),
        }
    }
}

/// What a call holds that the solver must see as held, not as stored.
#[derive(Debug, Default)]
pub struct Live<'a> {
    pub clues: &'a [ClueView],
    pub candidates: &'a [CandidateView],
}

// ---------- reads of rows ----------

async fn fetch_investigation(conn: &mut PgConnection, id: &str, lock: bool) -> Result<Option<Investigation>> {
    let row = if lock {
        sqlx::query_as!(
            InvRecord,
            r#"SELECT id, case_id, coalesce(subject_sha256, '') AS "subject_sha256!", subject_kind, goal, title,
                      status, mode, budget, used, skills, agent, created_at, updated_at
               FROM geoint.investigation WHERE id = $1 FOR UPDATE"#,
            id
        )
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as!(
            InvRecord,
            r#"SELECT id, case_id, coalesce(subject_sha256, '') AS "subject_sha256!", subject_kind, goal, title,
                      status, mode, budget, used, skills, agent, created_at, updated_at
               FROM geoint.investigation WHERE id = $1"#,
            id
        )
        .fetch_optional(&mut *conn)
        .await?
    };
    Ok(row.map(Investigation::from))
}

async fn fetch_clue(conn: &mut PgConnection, id: &str) -> Result<Option<ClueView>> {
    Ok(sqlx::query_as!(
        ClueRecord,
        r#"SELECT id, investigation_id, frame_sha256, type AS clue_type, value, summary, bbox, origin, status,
                  confidence, constraints, skill, run_id, evidence_sha256, ai_meta, created_at, decided_at
           FROM geoint.clue WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(ClueView::from))
}

pub(crate) async fn clues_of(conn: &mut PgConnection, investigation_id: &str) -> Result<Vec<ClueView>> {
    Ok(sqlx::query_as!(
        ClueRecord,
        r#"SELECT id, investigation_id, frame_sha256, type AS clue_type, value, summary, bbox, origin, status,
                  confidence, constraints, skill, run_id, evidence_sha256, ai_meta, created_at, decided_at
           FROM geoint.clue WHERE investigation_id = $1 ORDER BY created_at, id"#,
        investigation_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(ClueView::from)
    .collect())
}

async fn fetch_candidate(conn: &mut PgConnection, id: &str) -> Result<Option<CandidateView>> {
    sqlx::query_as!(
        CandRecord,
        r#"SELECT id, investigation_id, ST_AsGeoJSON(geom, 7) AS "geom!", radius_m, label, reasoning, rank,
                  score, score_parts, confidence, status, eliminated_by, supports, contradicts, origin, run_id,
                  ai_meta, entity_id, created_at, decided_at
           FROM geoint.candidate WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(CandidateView::try_from)
    .transpose()
}

/// The candidate, or 404.
pub(crate) async fn candidate(conn: &mut PgConnection, id: &str) -> Result<CandidateView> {
    fetch_candidate(conn, id).await?.ok_or_else(|| GeointError::new(404, "candidate not found"))
}

async fn candidates_of(conn: &mut PgConnection, investigation_id: &str) -> Result<Vec<CandidateView>> {
    sqlx::query_as!(
        CandRecord,
        r#"SELECT id, investigation_id, ST_AsGeoJSON(geom, 7) AS "geom!", radius_m, label, reasoning, rank,
                  score, score_parts, confidence, status, eliminated_by, supports, contradicts, origin, run_id,
                  ai_meta, entity_id, created_at, decided_at
           FROM geoint.candidate WHERE investigation_id = $1 ORDER BY created_at, id"#,
        investigation_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(CandidateView::try_from)
    .collect()
}

// ---------- writes of rows ----------

async fn save_investigation(conn: &mut PgConnection, inv: &Investigation) -> Result<()> {
    sqlx::query!(
        "UPDATE geoint.investigation
         SET title = $2, status = $3, mode = $4, budget = $5, used = $6, skills = $7, updated_at = $8
         WHERE id = $1",
        inv.id,
        inv.title,
        inv.status,
        inv.mode,
        Value::Object(inv.budget.clone()),
        Value::Object(inv.used.clone()),
        &inv.skills,
        inv.updated_at,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[allow(clippy::cast_possible_truncation)] // REAL columns: Postgres would round the same way
fn real(x: f64) -> f32 {
    x as f32
}

async fn save_clue(conn: &mut PgConnection, c: &ClueView) -> Result<()> {
    let bbox: Option<Vec<f32>> = c.bbox.as_ref().map(|b| b.iter().copied().map(real).collect());
    sqlx::query!(
        "UPDATE geoint.clue
         SET type = $2, value = $3, summary = $4, bbox = $5, confidence = $6, constraints = $7, status = $8,
             decided_at = $9
         WHERE id = $1",
        c.id,
        c.clue_type,
        Value::Object(c.value.clone()),
        c.summary,
        bbox.as_deref(),
        real(c.confidence),
        Value::Array(c.constraints.iter().cloned().map(Value::Object).collect()),
        c.status,
        c.decided_at.map(|t| t.utc()),
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn save_candidate(conn: &mut PgConnection, c: &CandidateView) -> Result<()> {
    let rank = c.rank.map(|r| i32::try_from(r).unwrap_or(i32::MAX));
    sqlx::query!(
        "UPDATE geoint.candidate
         SET label = $2, rank = $3, score = $4, score_parts = $5, status = $6, eliminated_by = $7,
             entity_id = $8, decided_at = $9
         WHERE id = $1",
        c.id,
        c.label,
        rank,
        c.score.map(real),
        Value::Object(c.score_parts.clone()),
        c.status,
        c.eliminated_by,
        c.entity_id,
        c.decided_at.map(|t| t.utc()),
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// ---------- helpers ----------

struct Item {
    sha256: String,
    mime: String,
    original_name: Option<String>,
    adapter: Option<String>,
}

/// The live evidence item `sha256` of the case, or 422 naming `what`.
async fn evidence(conn: &mut PgConnection, case_id: &str, sha256: &str, what: &str) -> Result<Item> {
    let row = sqlx::query!(
        "SELECT sha256, mime, original_name, adapter, deleted_at FROM evidence.item
         WHERE sha256 = $1 AND case_id = $2",
        sha256.to_lowercase(),
        case_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    match row {
        Some(r) if r.deleted_at.is_none() => {
            Ok(Item { sha256: r.sha256, mime: r.mime, original_name: r.original_name, adapter: r.adapter })
        }
        _ => Err(GeointError::new(422, format!("{what} {sha256} is not live evidence of this case"))),
    }
}

async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<bool> {
    Ok(sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?
        .is_some())
}

pub(crate) async fn audit_entry(
    conn: &mut PgConnection,
    w: &Writer,
    action: &str,
    inv: &Investigation,
    subject: (&str, &str),
    details: Vec<(&str, Value)>,
) -> Result<()> {
    let mut map = Map::new();
    map.insert("investigation_id".to_owned(), json!(inv.id));
    if let Some(run_id) = &w.run_id {
        map.insert("run_id".to_owned(), json!(run_id));
    }
    for (k, v) in details {
        map.insert(k.to_owned(), v);
    }
    audit::append(
        conn,
        Entry {
            actor: w.actor.clone(),
            action: action.to_owned(),
            case_id: Some(inv.case_id.clone()),
            subject_type: Some(subject.0.to_owned()),
            subject_id: Some(subject.1.to_owned()),
            details: map,
        },
    )
    .await?;
    Ok(())
}

/// The investigation, row-locked until the transaction ends, so steps get gapless `seq`s and the
/// agent runtime changes its state one transaction at a time.
pub async fn locked(conn: &mut PgConnection, investigation_id: &str) -> Result<Investigation> {
    fetch_investigation(conn, investigation_id, true)
        .await?
        .ok_or_else(|| GeointError::new(404, "investigation not found"))
}

fn writable(inv: &Investigation, w: &Writer) -> Result<()> {
    if inv.status == "closed" {
        return Err(GeointError::new(409, "the investigation is closed; reopen it first"));
    }
    if !w.is_operator() && (inv.status == "confirmed" || inv.status == "closed") {
        return Err(GeointError::new(
            409,
            format!("the investigation is {}; the agent can't change it", inv.status),
        ));
    }
    Ok(())
}

/// Appends to the trail. `inv` must come from [`locked`] in this transaction. A `tool_result` or
/// `runtime` step whose payload has a `solver` key (`SolverFacts`: what a tool or the challenge pass
/// found that the solver needs) makes the solver run again.
pub async fn add_step(
    conn: &mut PgConnection,
    inv: &mut Investigation,
    kind: &str,
    payload: Map<String, Value>,
    run_id: Option<&str>,
    job_id: Option<&str>,
    live: &Live<'_>,
) -> Result<StepView> {
    let solver_input = matches!(kind, "tool_result" | "runtime") && payload.contains_key("solver");
    if solver_input && let Some(msg) = payload.get("solver").and_then(input::solver_facts_error) {
        return Err(GeointError::new(422, format!("{kind} solver input: {msg}")));
    }
    let seq = sqlx::query_scalar!(
        r#"SELECT coalesce(max(seq), 0) AS "seq!" FROM geoint.step WHERE investigation_id = $1"#,
        inv.id
    )
    .fetch_one(&mut *conn)
    .await?
        + 1;
    let row = sqlx::query!(
        "INSERT INTO geoint.step (investigation_id, seq, kind, payload, run_id, job_id)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, ts",
        inv.id,
        seq,
        kind,
        Value::Object(payload.clone()),
        run_id,
        job_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    inv.updated_at = now();
    save_investigation(conn, inv).await?;
    let step = StepView {
        id: row.id,
        investigation_id: inv.id.clone(),
        seq: i64::from(seq),
        kind: kind.to_owned(),
        payload,
        run_id: run_id.map(str::to_owned),
        job_id: job_id.map(str::to_owned),
        ts: pytime(row.ts),
    };
    if solver_input {
        resolve(conn, inv, run_id, job_id, live).await?;
    }
    Ok(step)
}

async fn check_clue_ids(conn: &mut PgConnection, investigation_id: &str, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let found = sqlx::query_scalar!(
        "SELECT id FROM geoint.clue WHERE investigation_id = $1 AND id = ANY($2)",
        investigation_id,
        ids
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut missing: Vec<&String> = ids.iter().filter(|id| !found.contains(id)).collect();
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
    Err(GeointError::new(422, format!("not clues of this investigation: {}", names.join(", "))))
}

// ---------- investigations ----------

/// What the operator opens an investigation with.
#[derive(Debug, Clone, PartialEq)]
pub struct NewInvestigation {
    pub subject_sha256: String,
    pub subject_kind: Option<String>,
    pub title: String,
    pub mode: String,
    pub budget: Option<Budget>,
}

fn budget_map(b: &Budget) -> Map<String, Value> {
    object(json!({
        "max_rounds": b.max_rounds,
        "max_tool_calls": b.max_tool_calls,
        "max_input_tokens": b.max_input_tokens,
    }))
}

fn usage_map(u: &Usage) -> Map<String, Value> {
    object(json!({
        "rounds": u.rounds,
        "tool_calls": u.tool_calls,
        "input_tokens": u.input_tokens,
        "output_tokens": u.output_tokens,
    }))
}

/// Opens an investigation on an image, a keyframe (`frame`) or a video of the case (GEO-010).
pub async fn create_investigation(
    conn: &mut PgConnection,
    case_id: &str,
    new: &NewInvestigation,
    default_budget: &Budget,
) -> Result<Investigation> {
    open_investigation(conn, case_id, new, default_budget, &Writer::operator()).await
}

/// [`create_investigation`] for whoever `writer` is. One the operator didn't open starts its trail with a
/// `runtime` step, `opened`.
pub async fn open_investigation(
    conn: &mut PgConnection,
    case_id: &str,
    new: &NewInvestigation,
    default_budget: &Budget,
    writer: &Writer,
) -> Result<Investigation> {
    if !case_exists(conn, case_id).await? {
        return Err(GeointError::new(404, "case not found"));
    }
    let item = evidence(conn, case_id, &new.subject_sha256, "subject").await?;
    let kind = if item.mime.starts_with("video/") {
        "video"
    } else if item.mime.starts_with("image/") {
        if item.adapter.as_deref() == Some("media_keyframes") { "frame" } else { "image" }
    } else {
        return Err(GeointError::new(
            422,
            format!("only images and videos can be geolocated, not {}", item.mime),
        ));
    };
    if let Some(asked) = new.subject_kind.as_deref()
        && asked != kind
        && !matches!((asked, kind), ("image", "frame") | ("frame", "image"))
    {
        return Err(GeointError::new(422, format!("the subject is {}, not a {asked}", item.mime)));
    }
    let title = match pystr::strip(&new.title) {
        "" => match item.original_name.as_deref() {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => format!("{kind} {}", &item.sha256[..12.min(item.sha256.len())]),
        },
        stripped => stripped.to_owned(),
    };
    let id = new_id();
    let subject_kind = new.subject_kind.clone().unwrap_or_else(|| kind.to_owned());
    let budget = budget_map(new.budget.as_ref().unwrap_or(default_budget));
    let used = usage_map(&Usage::default());
    let row = sqlx::query!(
        "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, title, status, mode, budget,
                                           used, skills, agent)
         VALUES ($1, $2, $3, $4, $5, 'open', $6, $7, $8, '{}', '{}') RETURNING created_at, updated_at",
        id,
        case_id,
        item.sha256,
        subject_kind,
        title,
        new.mode,
        Value::Object(budget.clone()),
        Value::Object(used.clone()),
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut inv = Investigation {
        id,
        case_id: case_id.to_owned(),
        subject_sha256: item.sha256,
        subject_kind,
        goal: None,
        title,
        status: "open".to_owned(),
        mode: new.mode.clone(),
        budget,
        used,
        skills: Vec::new(),
        agent: json!({}),
        created_at: row.created_at,
        updated_at: row.updated_at,
    };
    audit_entry(
        conn,
        writer,
        "geoint.investigation.create",
        &inv,
        ("investigation", &inv.id.clone()),
        vec![("subject_sha256", json!(inv.subject_sha256)), ("subject_kind", json!(inv.subject_kind))],
    )
    .await?;
    let (kind, what, name) =
        if writer.is_operator() { ("operator", "action", "open") } else { ("runtime", "event", "opened") };
    let payload = object(json!({what: name, "mode": inv.mode, "budget": inv.budget}));
    add_step(conn, &mut inv, kind, payload, None, None, &Live::default()).await?;
    refreshed(conn, &inv.id).await
}

/// What the operator opens a case investigation with (AI-009, GEO-026).
#[derive(Debug, Clone, PartialEq)]
pub struct NewCaseInvestigation {
    /// What it should find out. Empty only with a subject: then where and when what it tells of happened.
    pub goal: String,
    /// A post, a page or another text of the case.
    pub subject_sha256: Option<String>,
    pub title: String,
    pub mode: String,
}

/// The goal of an investigation that was opened on a text alone (GEO-026).
pub const PLACE_AND_TIME: &str = "Find out where and when what this text describes happened.";
const TITLE_CHARS: usize = 200;

/// Opens an investigation on a goal, or on a text of the case.
pub async fn create_case_investigation(
    conn: &mut PgConnection,
    case_id: &str,
    new: &NewCaseInvestigation,
    default_budget: &Budget,
) -> Result<Investigation> {
    if !case_exists(conn, case_id).await? {
        return Err(GeointError::new(404, "case not found"));
    }
    let subject = match new.subject_sha256.as_deref() {
        None => None,
        Some(sha256) => {
            let item = evidence(conn, case_id, sha256, "subject").await?;
            let words = sqlx::query_scalar!(
                r#"SELECT coalesce(text_content, '') <> '' AS "words!" FROM evidence.item
                   WHERE sha256 = $1 AND case_id = $2"#,
                item.sha256,
                case_id
            )
            .fetch_one(&mut *conn)
            .await?;
            if !words {
                return Err(GeointError::new(
                    422,
                    format!(
                        "the subject has no text to start from ({}); a picture or a video is geolocated",
                        item.mime
                    ),
                ));
            }
            Some(item)
        }
    };
    let goal = match (pystr::strip(&new.goal), &subject) {
        ("", None) => return Err(GeointError::new(422, "a case investigation needs a goal or a text")),
        ("", Some(_)) => PLACE_AND_TIME.to_owned(),
        (goal, _) => goal.to_owned(),
    };
    let title = match pystr::strip(&new.title) {
        "" => pystr::prefix(goal.lines().next().unwrap_or_default(), TITLE_CHARS).to_owned(),
        title => title.to_owned(),
    };
    let id = new_id();
    let subject_kind = if subject.is_some() { "text" } else { "goal" };
    let sha256 = subject.map(|s| s.sha256);
    sqlx::query!(
        "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, goal, title, status, mode,
                                           budget, used, skills, agent)
         VALUES ($1, $2, $3, $4, $5, $6, 'open', $7, $8, $9, '{}', '{}')",
        id,
        case_id,
        sha256,
        subject_kind,
        goal,
        title,
        new.mode,
        Value::Object(budget_map(default_budget)),
        Value::Object(usage_map(&Usage::default())),
    )
    .execute(&mut *conn)
    .await?;
    let mut inv = refreshed(conn, &id).await?;
    let details = vec![("subject_sha256", json!(sha256)), ("subject_kind", json!(subject_kind))];
    let subject = ("investigation", id.as_str());
    audit_entry(conn, &Writer::operator(), "geoint.investigation.create", &inv, subject, details).await?;
    let payload = object(json!({"action": "open", "mode": inv.mode, "goal": goal}));
    add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    refreshed(conn, &id).await
}

/// The case's investigations of a goal or a text, most recently changed first.
pub async fn list_case_investigations(conn: &mut PgConnection, case_id: &str) -> Result<Vec<Investigation>> {
    if !case_exists(conn, case_id).await? {
        return Err(GeointError::new(404, "case not found"));
    }
    let rows = sqlx::query_as!(
        InvRecord,
        r#"SELECT id, case_id, coalesce(subject_sha256, '') AS "subject_sha256!", subject_kind, goal, title,
                  status, mode, budget, used, skills, agent, created_at, updated_at
           FROM geoint.investigation WHERE case_id = $1 AND goal IS NOT NULL
           ORDER BY updated_at DESC, id DESC"#,
        case_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(Investigation::from).collect())
}

async fn refreshed(conn: &mut PgConnection, id: &str) -> Result<Investigation> {
    fetch_investigation(conn, id, false)
        .await?
        .ok_or_else(|| GeointError::new(404, "investigation not found"))
}

/// The investigation, or 404.
pub async fn get_investigation(conn: &mut PgConnection, investigation_id: &str) -> Result<Investigation> {
    refreshed(conn, investigation_id).await
}

/// The case's investigations of a picture or video, most recently changed first; with `subject_sha256`,
/// only those on it. [`list_case_investigations`] has the others.
pub async fn list_investigations(
    conn: &mut PgConnection,
    case_id: &str,
    subject_sha256: Option<&str>,
) -> Result<Vec<Investigation>> {
    if !case_exists(conn, case_id).await? {
        return Err(GeointError::new(404, "case not found"));
    }
    let subject = subject_sha256.filter(|s| !s.is_empty()).map(str::to_lowercase);
    Ok(sqlx::query_as!(
        InvRecord,
        r#"SELECT id, case_id, coalesce(subject_sha256, '') AS "subject_sha256!", subject_kind, goal, title,
                  status, mode, budget, used, skills, agent, created_at, updated_at
           FROM geoint.investigation
           WHERE case_id = $1 AND goal IS NULL AND ($2::text IS NULL OR subject_sha256 = $2)
           ORDER BY updated_at DESC, id DESC"#,
        case_id,
        subject.as_deref(),
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(Investigation::from)
    .collect())
}

/// What the operator changes (`InvestigationPatch` without the fields left out or sent as null).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InvestigationChanges {
    pub title: Option<String>,
    pub mode: Option<String>,
    pub budget: Option<Budget>,
    pub status: Option<String>,
}

/// The operator renames, switches mode, changes the budget, closes or reopens.
pub async fn update_investigation(
    conn: &mut PgConnection,
    investigation_id: &str,
    changes: &InvestigationChanges,
) -> Result<Investigation> {
    let mut inv = locked(conn, investigation_id).await?;
    let mut applied: Vec<(&str, Value)> = Vec::new();
    if let Some(title) = &changes.title {
        inv.title = pystr::strip(title).to_owned();
        applied.push(("title", json!(inv.title)));
    }
    if let Some(mode) = &changes.mode
        && *mode != inv.mode
    {
        inv.mode.clone_from(mode);
        applied.push(("mode", json!(inv.mode)));
    }
    if let Some(budget) = &changes.budget {
        inv.budget = budget_map(budget);
        applied.push(("budget", Value::Object(inv.budget.clone())));
    }
    if let Some(status) = &changes.status
        && *status != inv.status
    {
        match status.as_str() {
            "closed" => inv.status = "closed".to_owned(),
            "open" => {
                if inv.status != "closed" {
                    return Err(GeointError::new(409, "only a closed investigation can be reopened"));
                }
                let confirmed = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM geoint.candidate
                       WHERE investigation_id = $1 AND status = 'confirmed'"#,
                    inv.id
                )
                .fetch_one(&mut *conn)
                .await?;
                inv.status = if confirmed > 0 { "confirmed" } else { "open" }.to_owned();
            }
            _ => return Err(GeointError::new(422, "the operator can only close or reopen an investigation")),
        }
        applied.push(("status", json!(inv.status)));
    }
    if applied.is_empty() {
        return Ok(inv);
    }
    save_investigation(conn, &inv).await?;
    let id = inv.id.clone();
    audit_entry(
        conn,
        &Writer::operator(),
        "geoint.investigation.update",
        &inv,
        ("investigation", &id),
        applied.clone(),
    )
    .await?;
    let mut payload = object(json!({"action": "update"}));
    for (k, v) in applied {
        payload.insert(k.to_owned(), v);
    }
    add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    refreshed(conn, &id).await
}

/// A sentence from the operator for the next round ("left-hand traffic, ignore Europe").
pub async fn add_feedback(
    conn: &mut PgConnection,
    investigation_id: &str,
    message: &str,
) -> Result<StepView> {
    let mut inv = locked(conn, investigation_id).await?;
    writable(&inv, &Writer::operator())?;
    let payload = object(json!({"action": "feedback", "text": message}));
    let step = add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    let id = inv.id.clone();
    audit_entry(
        conn,
        &Writer::operator(),
        "geoint.feedback",
        &inv,
        ("investigation", &id),
        vec![("step_seq", json!(step.seq))],
    )
    .await?;
    Ok(step)
}

/// An adapter run reports progress: `running`/`waiting`/`open`, the skills it loaded, the budget it
/// used (added to what was used before).
pub async fn record_run(
    conn: &mut PgConnection,
    investigation_id: &str,
    w: &Writer,
    case_id: &str,
    status: Option<&str>,
    skills: Option<&[String]>,
    used: Option<&Usage>,
) -> Result<Investigation> {
    let mut inv = locked(conn, investigation_id).await?;
    if inv.case_id != case_id {
        return Err(GeointError::new(404, "investigation not found"));
    }
    writable(&inv, w)?;
    let mut changed = false;
    if let Some(status) = status {
        if !matches!(status, "open" | "running" | "waiting") {
            return Err(GeointError::new(422, "a run may set the status to open, running or waiting"));
        }
        inv.status = status.to_owned();
        changed = true;
    }
    if let Some(skills) = skills {
        let mut merged: Vec<String> = Vec::new();
        for s in inv.skills.iter().chain(skills) {
            if !merged.contains(s) {
                merged.push(s.clone());
            }
        }
        if merged != inv.skills {
            inv.skills = merged;
            changed = true;
        }
    }
    if let Some(used) = used {
        let before = serde_json::from_value::<Usage>(Value::Object(inv.used.clone()))
            .map_err(|e| GeointError::Internal(format!("investigation.used: {e}")))?;
        let total = Usage {
            rounds: before.rounds + used.rounds,
            tool_calls: before.tool_calls + used.tool_calls,
            input_tokens: before.input_tokens + used.input_tokens,
            output_tokens: before.output_tokens + used.output_tokens,
        };
        inv.used = usage_map(&total);
        changed = true;
    }
    if changed {
        inv.updated_at = now();
        save_investigation(conn, &inv).await?;
    }
    Ok(inv)
}

/// A trail entry written by an adapter run (a round's reasoning, a tool call or result, a solver
/// pass).
pub async fn run_step(
    conn: &mut PgConnection,
    investigation_id: &str,
    w: &Writer,
    case_id: &str,
    kind: &str,
    payload: Map<String, Value>,
) -> Result<StepView> {
    if kind == "operator" {
        return Err(GeointError::new(422, "only the operator writes operator steps"));
    }
    let mut inv = locked(conn, investigation_id).await?;
    if inv.case_id != case_id {
        return Err(GeointError::new(404, "investigation not found"));
    }
    writable(&inv, w)?;
    add_step(conn, &mut inv, kind, payload, w.run_id.as_deref(), w.job_id.as_deref(), &Live::default()).await
}

// ---------- clues ----------

fn constraint_values(clue: &ClueIn) -> Result<Vec<Map<String, Value>>> {
    clue.constraints
        .iter()
        .map(|k| serde_json::to_value(k).map(object).map_err(|e| GeointError::Internal(e.to_string())))
        .collect()
}

/// Operator clues are accepted as they are added; AI clues are proposals (AI-001). Answers with
/// the clues as the call holds them (not read back).
pub async fn add_clues(
    conn: &mut PgConnection,
    investigation_id: &str,
    clues: &[ClueIn],
    w: &Writer,
    case_id: Option<&str>,
) -> Result<Vec<ClueView>> {
    let mut inv = locked(conn, investigation_id).await?;
    if let Some(case_id) = case_id
        && inv.case_id != case_id
    {
        return Err(GeointError::new(404, "investigation not found"));
    }
    writable(&inv, w)?;
    let at = now();
    let mut out: Vec<ClueView> = Vec::with_capacity(clues.len());
    for c in clues {
        if let Some(frame) = c.frame_sha256.as_deref().filter(|s| !s.is_empty()) {
            evidence(conn, &inv.case_id, frame, "frame").await?;
        }
        if let Some(sha) = c.evidence_sha256.as_deref().filter(|s| !s.is_empty()) {
            evidence(conn, &inv.case_id, sha, "evidence").await?;
        }
        let constraints = constraint_values(c)?;
        let view = ClueView {
            id: new_id(),
            investigation_id: inv.id.clone(),
            frame_sha256: c.frame_sha256.clone(),
            clue_type: c.clue_type.as_str().to_owned(),
            value: c.value.clone(),
            summary: c.summary.clone(),
            bbox: c.bbox.map(|b| b.to_vec()),
            origin: if w.is_operator() { "operator" } else { "ai" }.to_owned(),
            status: if w.is_operator() { "accepted" } else { "proposed" }.to_owned(),
            confidence: c.confidence,
            constraints,
            skill: c.skill.clone(),
            run_id: w.run_id.clone(),
            evidence_sha256: c.evidence_sha256.clone(),
            ai_meta: w.ai_meta.clone(),
            created_at: pytime(at),
            decided_at: w.is_operator().then(|| pytime(at)),
        };
        out.push(view);
    }
    for view in &mut out {
        let bbox: Option<Vec<f32>> = view.bbox.as_ref().map(|b| b.iter().copied().map(real).collect());
        let created = sqlx::query_scalar!(
            "INSERT INTO geoint.clue (id, investigation_id, frame_sha256, type, value, summary, bbox, origin, status,
                                      confidence, constraints, skill, run_id, evidence_sha256, ai_meta, decided_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) RETURNING created_at",
            view.id,
            view.investigation_id,
            view.frame_sha256,
            view.clue_type,
            Value::Object(view.value.clone()),
            view.summary,
            bbox.as_deref(),
            view.origin,
            view.status,
            real(view.confidence),
            Value::Array(view.constraints.iter().cloned().map(Value::Object).collect()),
            view.skill,
            view.run_id,
            view.evidence_sha256,
            // `None` is stored as JSON null, as the reference's JSON column stores it.
            view.ai_meta.clone().map_or(Value::Null, Value::Object),
            view.decided_at.map(|t| t.utc()),
        )
        .fetch_one(&mut *conn)
        .await?;
        view.created_at = pytime(created);
    }
    let ids: Vec<String> = out.iter().map(|c| c.id.clone()).collect();
    let id = inv.id.clone();
    audit_entry(conn, w, "geoint.clue.create", &inv, ("investigation", &id), vec![("clue_ids", json!(ids))])
        .await?;
    if w.is_operator() {
        let payload = object(json!({"action": "clue.add", "clue_ids": ids}));
        add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    }
    resolve(conn, &mut inv, w.run_id.as_deref(), w.job_id.as_deref(), &Live { clues: &out, candidates: &[] })
        .await?;
    Ok(out)
}

/// The operator's corrections to a clue (`ClueDecision` without `status`, the fields left out or
/// sent as null dropped), as sent.
pub type ClueEdits = Vec<(String, Value)>;

/// The operator accepts or rejects a clue, optionally correcting it (an edited AI clue keeps its
/// origin and provenance; the edit is in the trail).
pub async fn decide_clue(
    conn: &mut PgConnection,
    clue_id: &str,
    status: &str,
    edits: &ClueEdits,
) -> Result<ClueView> {
    let Some(mut clue) = fetch_clue(conn, clue_id).await? else {
        return Err(GeointError::new(404, "clue not found"));
    };
    let mut inv = locked(conn, &clue.investigation_id).await?;
    writable(&inv, &Writer::operator())?;
    if !matches!(status, "accepted" | "rejected") {
        return Err(GeointError::new(422, "status must be accepted or rejected"));
    }
    let mut applied: Vec<(String, Value)> = Vec::new();
    if !edits.is_empty() {
        let mut merged = object(json!({
            "type": clue.clue_type,
            "value": clue.value,
            "summary": clue.summary,
            "bbox": clue.bbox,
            "confidence": clue.confidence,
            "constraints": clue.constraints,
            "skill": clue.skill,
        }));
        for (k, v) in edits {
            merged.insert(k.clone(), v.clone());
        }
        // The reference checks the merge as a `ClueIn` and lets a failure raise (a 500).
        if !input::clue_merge_passes(&merged) {
            return Err(GeointError::Internal("the edited clue is not a valid ClueIn".to_owned()));
        }
        let typed = serde_json::from_value::<ClueIn>(Value::Object(merged))
            .map_err(|e| GeointError::Internal(format!("the edited clue: {e}")))?;
        for (field, _) in edits {
            let new = match field.as_str() {
                "type" => {
                    clue.clue_type = typed.clue_type.as_str().to_owned();
                    json!(clue.clue_type)
                }
                "value" => {
                    clue.value = typed.value.clone();
                    Value::Object(clue.value.clone())
                }
                "summary" => {
                    clue.summary.clone_from(&typed.summary);
                    json!(clue.summary)
                }
                "bbox" => {
                    clue.bbox = typed.bbox.map(|b| b.to_vec());
                    clue.bbox
                        .as_ref()
                        .map_or(Value::Null, |b| Value::Array(b.iter().map(|x| float_value(*x)).collect()))
                }
                "confidence" => {
                    clue.confidence = typed.confidence;
                    float_value(clue.confidence)
                }
                "constraints" => {
                    clue.constraints = constraint_values(&typed)?;
                    Value::Array(clue.constraints.iter().cloned().map(Value::Object).collect())
                }
                _ => continue,
            };
            applied.push((field.clone(), new));
        }
    }
    clue.status = status.to_owned();
    clue.decided_at = Some(pytime(now()));
    save_clue(conn, &clue).await?;
    let verb = &status[..status.len() - 2];
    let mut edited: Vec<&str> = applied.iter().map(|(k, _)| k.as_str()).collect();
    edited.sort_unstable();
    audit_entry(
        conn,
        &Writer::operator(),
        &format!("geoint.clue.{verb}"),
        &inv,
        ("clue", &clue.id),
        vec![("edited", json!(edited))],
    )
    .await?;
    let mut payload = object(json!({"action": format!("clue.{verb}"), "clue_id": clue.id}));
    if !applied.is_empty() {
        payload.insert("edits".to_owned(), Value::Object(applied.into_iter().collect()));
    }
    add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    resolve(conn, &mut inv, None, None, &Live { clues: std::slice::from_ref(&clue), candidates: &[] })
        .await?;
    fetch_clue(conn, clue_id).await?.ok_or_else(|| GeointError::new(404, "clue not found"))
}

// ---------- candidates ----------

fn geometry_map(c: &CandidateIn) -> Result<Map<String, Value>> {
    serde_json::to_value(&c.geom).map(object).map_err(|e| GeointError::Internal(e.to_string()))
}

fn dedup(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for s in items {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// Proposed locations. Answers with the stored rows after the solver's pass.
pub async fn add_candidates(
    conn: &mut PgConnection,
    investigation_id: &str,
    candidates: &[CandidateIn],
    w: &Writer,
    case_id: Option<&str>,
    origin: Option<&str>,
) -> Result<Vec<CandidateView>> {
    let mut inv = locked(conn, investigation_id).await?;
    if let Some(case_id) = case_id
        && inv.case_id != case_id
    {
        return Err(GeointError::new(404, "investigation not found"));
    }
    writable(&inv, w)?;
    let mut out: Vec<CandidateView> = Vec::with_capacity(candidates.len());
    for c in candidates {
        let ids: Vec<String> = c.supports.iter().chain(&c.contradicts).cloned().collect();
        check_clue_ids(conn, &inv.id, &ids).await?;
        let geom = geometry_map(c)?;
        let mut view = CandidateView {
            id: new_id(),
            investigation_id: inv.id.clone(),
            geom,
            radius_m: c.radius_m,
            label: c.label.clone(),
            reasoning: c.reasoning.clone(),
            rank: None,
            score: None,
            score_parts: Map::new(),
            confidence: c.confidence,
            status: "proposed".to_owned(),
            eliminated_by: None,
            supports: dedup(&c.supports),
            contradicts: dedup(&c.contradicts),
            origin: origin
                .map_or_else(|| if w.is_operator() { "operator" } else { "ai" }.to_owned(), str::to_owned),
            run_id: w.run_id.clone(),
            ai_meta: w.ai_meta.clone(),
            entity_id: None,
            created_at: pytime(now()),
            decided_at: None,
        };
        let geom_text = Value::Object(view.geom.clone()).to_string();
        let created = sqlx::query_scalar!(
            "INSERT INTO geoint.candidate (id, investigation_id, geom, radius_m, label, reasoning, score_parts,
                                           confidence, status, supports, contradicts, origin, run_id, ai_meta)
             VALUES ($1, $2, ST_SetSRID(ST_GeomFromGeoJSON($3), 4326), $4, $5, $6, '{}', $7, 'proposed', $8, $9,
                     $10, $11, $12)
             RETURNING created_at",
            view.id,
            view.investigation_id,
            geom_text,
            view.radius_m.map(real),
            view.label,
            view.reasoning,
            real(view.confidence),
            &view.supports,
            &view.contradicts,
            view.origin,
            view.run_id,
            view.ai_meta.clone().map_or(Value::Null, Value::Object),
        )
        .fetch_one(&mut *conn)
        .await?;
        view.created_at = pytime(created);
        out.push(view);
    }
    let ids: Vec<String> = out.iter().map(|c| c.id.clone()).collect();
    let id = inv.id.clone();
    audit_entry(
        conn,
        w,
        "geoint.candidate.create",
        &inv,
        ("investigation", &id),
        vec![("candidate_ids", json!(ids))],
    )
    .await?;
    if w.is_operator() {
        let payload = object(json!({"action": "candidate.add", "candidate_ids": ids}));
        add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    }
    resolve(conn, &mut inv, w.run_id.as_deref(), w.job_id.as_deref(), &Live { clues: &[], candidates: &out })
        .await?;
    let mut stored = Vec::with_capacity(out.len());
    for c in &out {
        stored.push(
            fetch_candidate(conn, &c.id)
                .await?
                .ok_or_else(|| GeointError::new(404, "candidate not found"))?,
        );
    }
    Ok(stored)
}

/// Scores written by an adapter run: rank and score breakdown per candidate, or elimination with
/// the reason. Confirmed and rejected candidates are the operator's and stay as they are; a
/// candidate eliminated before and no longer ruled out comes back as `proposed`. The solver owns
/// these fields ([`resolve`]): its next pass overwrites what is written here. Answers with the
/// candidates oldest first (the reference's order was the table's).
pub async fn score_candidates(
    conn: &mut PgConnection,
    investigation_id: &str,
    scores: &[CandidateScore],
    w: &Writer,
    case_id: &str,
) -> Result<Vec<CandidateView>> {
    let inv = locked(conn, investigation_id).await?;
    if inv.case_id != case_id {
        return Err(GeointError::new(404, "investigation not found"));
    }
    writable(&inv, w)?;
    let mut by_id: Vec<(&str, &CandidateScore)> = Vec::new();
    for sc in scores {
        match by_id.iter_mut().find(|(id, _)| *id == sc.id) {
            Some(slot) => slot.1 = sc,
            None => by_id.push((&sc.id, sc)),
        }
    }
    let wanted: Vec<String> = by_id.iter().map(|(id, _)| (*id).to_owned()).collect();
    let mut rows: Vec<CandidateView> =
        candidates_of(conn, &inv.id).await?.into_iter().filter(|c| wanted.contains(&c.id)).collect();
    let mut missing: Vec<&str> =
        wanted.iter().map(String::as_str).filter(|id| !rows.iter().any(|c| c.id == *id)).collect();
    missing.sort_unstable();
    if !missing.is_empty() {
        return Err(GeointError::new(
            422,
            format!("not candidates of this investigation: {}", missing.join(", ")),
        ));
    }
    for cand in &mut rows {
        if cand.status == "confirmed" || cand.status == "rejected" {
            cand.rank = None;
        } else if let Some((_, sc)) = by_id.iter().find(|(id, _)| *id == cand.id) {
            cand.rank = sc.rank;
            cand.score = sc.score;
            cand.score_parts = sc.score_parts.iter().map(|(k, v)| (k.clone(), float_value(*v))).collect();
            cand.eliminated_by.clone_from(&sc.eliminated_by);
            cand.status = if sc.eliminated_by.is_some() { "eliminated" } else { "proposed" }.to_owned();
        }
        save_candidate(conn, cand).await?;
    }
    Ok(rows)
}

/// Latitude, longitude and accuracy of a candidate: the point and its radius, or an area's centroid
/// and the distance from it to the area's farthest point (metres, on the spheroid).
pub(crate) async fn point_and_radius(
    conn: &mut PgConnection,
    cand: &CandidateView,
) -> Result<(f64, f64, Option<f64>)> {
    let row = sqlx::query!(
        r#"SELECT ST_Y(c) AS "lat!", ST_X(c) AS "lon!",
                  CASE WHEN GeometryType(g) = 'POINT' THEN NULL
                       ELSE ST_Distance(c::geography, ST_EndPoint(ST_LongestLine(c, g))::geography) END AS spread
           FROM (SELECT geom AS g, ST_Centroid(geom) AS c FROM geoint.candidate WHERE id = $1) x"#,
        cand.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let radius = match row.spread {
        None => cand.radius_m,
        Some(spread) => Some(spread.max(cand.radius_m.unwrap_or(0.0))),
    };
    Ok((row.lat, row.lon, radius))
}

/// `f"{x:.{places}f}"` without trailing zeros or point.
fn num(x: f64, places: usize) -> String {
    let text = format!("{x:.places$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// What a confirmed place is the place of: the subject, or for a goal the page that names the place, the
/// evidence of the first clue that speaks for it.
async fn located(conn: &mut PgConnection, inv: &Investigation, cand: &CandidateView) -> Result<Item> {
    if inv.subject_kind != "goal" {
        return evidence(conn, &inv.case_id, &inv.subject_sha256, "subject").await;
    }
    let named = sqlx::query_scalar!(
        r#"SELECT c.evidence_sha256 AS "sha256!" FROM geoint.clue c
           JOIN evidence.item i ON i.case_id = $1 AND i.sha256 = c.evidence_sha256 AND i.deleted_at IS NULL
           WHERE c.investigation_id = $2 AND c.id = ANY($3) AND c.status <> 'rejected'
           ORDER BY array_position($3, c.id::text) LIMIT 1"#,
        inv.case_id,
        inv.id,
        &cand.supports
    )
    .fetch_optional(&mut *conn)
    .await?;
    match named {
        Some(sha256) => evidence(conn, &inv.case_id, &sha256, "evidence").await,
        None => Err(GeointError::new(
            422,
            "no evidence of the case names this place, so nothing is located there",
        )),
    }
}

/// The graph entity of the located item (its `contentHash` is the item's SHA-256), created as the
/// operator's `Image`, `Video` or `Document` if the case has none yet.
async fn media_entity(conn: &mut PgConnection, inv: &Investigation, item: &Item) -> Result<String> {
    let found = sqlx::query_scalar!(
        "SELECT entity_id FROM graph.statement
         WHERE case_id = $1 AND prop = 'contentHash' AND value = $2 AND retracted_at IS NULL
         ORDER BY id LIMIT 1",
        inv.case_id,
        item.sha256
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(entity_id) = found {
        return Ok(root_of(conn, &entity_id).await?);
    }
    let schema = match &item.mime {
        mime if mime.starts_with("video/") => "Video",
        mime if inv.goal.is_none() || mime.starts_with("image/") => "Image",
        _ => "Document",
    };
    let mut props = Props::new();
    props.set("contentHash", [item.sha256.clone()]);
    props.set("mimeType", [item.mime.clone()]);
    if let Some(name) = item.original_name.as_deref().filter(|n| !n.is_empty()) {
        props.set("fileName", [name.to_owned()]);
    }
    let source = Source { evidence_sha256: Some(item.sha256.clone()), ..Source::operator() };
    let written = write_entity(conn, &inv.case_id, schema, &props, &source, WriteOptions::default()).await?;
    Ok(written.entity.id)
}

/// What the operator confirms a candidate with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Confirmation {
    pub evidence_sha256: Option<String>,
    pub accuracy_m: Option<f64>,
    pub label: Option<String>,
    /// Why, in the operator's words; kept in the trail when there is one.
    pub note: String,
    /// The parts of the verification bundle `evidence_sha256` is the manifest of, as
    /// `{role, sha256, mime}` ([`crate::bundle`]); kept in the trail when there are any.
    pub bundle: Vec<Value>,
    /// What the operator marked, as `{clue_id, verdict}` ([`crate::check`]); kept likewise.
    pub marks: Vec<Value>,
}

/// The candidate and its investigation, if the operator can confirm the candidate now. `lock` holds
/// the investigation as [`locked`] does, so the answer stays true until the transaction ends.
pub(crate) async fn confirmable(
    conn: &mut PgConnection,
    candidate_id: &str,
    lock: bool,
) -> Result<(Investigation, CandidateView)> {
    let missing = || GeointError::new(404, "candidate not found");
    let cand = fetch_candidate(conn, candidate_id).await?.ok_or_else(missing)?;
    let inv = if lock {
        locked(conn, &cand.investigation_id).await?
    } else {
        get_investigation(conn, &cand.investigation_id).await?
    };
    writable(&inv, &Writer::operator())?;
    // Read again under the lock: another request may have decided it meanwhile.
    let cand = fetch_candidate(conn, candidate_id).await?.ok_or_else(missing)?;
    if cand.status == "confirmed" {
        return Err(GeointError::new(409, "the candidate is already confirmed"));
    }
    Ok((inv, cand))
}

/// The operator confirms a location: it enters the graph as an operator `HdGeolocation` (subject →
/// the media entity) citing `evidence_sha256` (the verification bundle, [`crate::bundle`]) or the
/// subject itself, and the investigation becomes `confirmed` (13 §7, GEO-012).
pub async fn confirm_candidate(
    conn: &mut PgConnection,
    candidate_id: &str,
    how: &Confirmation,
) -> Result<CandidateView> {
    let (mut inv, mut cand) = confirmable(conn, candidate_id, true).await?;
    let subject = located(conn, &inv, &cand).await?;
    let cited = match how.evidence_sha256.as_deref().filter(|s| !s.is_empty()) {
        Some(sha) => Some(evidence(conn, &inv.case_id, sha, "evidence").await?.sha256),
        None => None,
    };
    let (lat, lon, radius) = point_and_radius(conn, &cand).await?;
    let accuracy = how.accuracy_m.or(radius);
    let media_id = media_entity(conn, &inv, &subject).await?;
    let at = now();
    let chosen = match how.label.as_deref() {
        Some(label) if !label.is_empty() => label,
        _ => cand.label.as_str(),
    };
    let name = match pystr::strip(chosen) {
        "" => format!("{lat:.5}, {lon:.5}"),
        stripped => stripped.to_owned(),
    };
    let ai_clues = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM geoint.clue WHERE investigation_id = $1 AND origin = 'ai'"#,
        inv.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let ai_involved = cand.origin != "operator" || ai_clues > 0;
    let (latitude, longitude) = (num(lat, 7), num(lon, 7));
    let mut props = Props::new();
    props.set("name", [name]);
    props.set("subject", [media_id]);
    props.set("latitude", [latitude.clone()]);
    props.set("longitude", [longitude.clone()]);
    props.set("method", [if ai_involved { "agent-assisted" } else { "manual" }]);
    props.set("investigation", [inv.id.clone()]);
    props.set("confirmedAt", [isoformat_seconds(at)]);
    if let Some(accuracy) = accuracy {
        props.set("accuracyM", [num(accuracy, 1)]);
    }
    let evidence_sha256 = cited.unwrap_or_else(|| subject.sha256.clone());
    let source = Source { evidence_sha256: Some(evidence_sha256.clone()), ..Source::operator() };
    let written =
        write_entity(conn, &inv.case_id, "HdGeolocation", &props, &source, WriteOptions::default()).await?;
    let entity_id = written.entity.id;
    cand.status = "confirmed".to_owned();
    cand.decided_at = Some(pytime(at));
    cand.entity_id = Some(entity_id.clone());
    cand.eliminated_by = None;
    if let Some(label) = &how.label {
        cand.label = pystr::strip(label).to_owned();
    }
    inv.status = "confirmed".to_owned();
    save_candidate(conn, &cand).await?;
    save_investigation(conn, &inv).await?;
    audit_entry(
        conn,
        &Writer::operator(),
        "geoint.candidate.confirm",
        &inv,
        ("candidate", &cand.id),
        vec![
            ("entity_id", json!(entity_id)),
            ("latitude", json!(latitude)),
            ("longitude", json!(longitude)),
            ("evidence_sha256", json!(evidence_sha256)),
        ],
    )
    .await?;
    let mut payload = object(json!({
        "action": "candidate.confirm",
        "candidate_id": cand.id,
        "entity_id": entity_id,
        "latitude": float_value(lat),
        "longitude": float_value(lon),
        "accuracy_m": opt_float_value(accuracy),
        "evidence_sha256": evidence_sha256,
    }));
    if !how.note.is_empty() {
        payload.insert("note".to_owned(), json!(how.note));
    }
    if !how.bundle.is_empty() {
        payload.insert("bundle".to_owned(), json!(how.bundle));
    }
    if !how.marks.is_empty() {
        payload.insert("marks".to_owned(), json!(how.marks));
    }
    add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    fetch_candidate(conn, candidate_id).await?.ok_or_else(|| GeointError::new(404, "candidate not found"))
}

/// `datetime.isoformat(timespec="seconds")` of an aware UTC time.
fn isoformat_seconds(at: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// The operator rules a candidate out.
pub async fn reject_candidate(
    conn: &mut PgConnection,
    candidate_id: &str,
    reason: &str,
) -> Result<CandidateView> {
    let Some(mut cand) = fetch_candidate(conn, candidate_id).await? else {
        return Err(GeointError::new(404, "candidate not found"));
    };
    let mut inv = locked(conn, &cand.investigation_id).await?;
    writable(&inv, &Writer::operator())?;
    if cand.status == "confirmed" {
        return Err(GeointError::new(
            409,
            "a confirmed location is in the graph; retract its statements there",
        ));
    }
    cand.status = "rejected".to_owned();
    cand.decided_at = Some(pytime(now()));
    save_candidate(conn, &cand).await?;
    audit_entry(
        conn,
        &Writer::operator(),
        "geoint.candidate.reject",
        &inv,
        ("candidate", &cand.id),
        vec![("reason", json!(reason))],
    )
    .await?;
    let mut payload = object(json!({"action": "candidate.reject", "candidate_id": cand.id}));
    if !reason.is_empty() {
        payload.insert("reason".to_owned(), json!(reason));
    }
    add_step(conn, &mut inv, "operator", payload, None, None, &Live::default()).await?;
    resolve(conn, &mut inv, None, None, &Live { clues: &[], candidates: std::slice::from_ref(&cand) })
        .await?;
    fetch_candidate(conn, candidate_id).await?.ok_or_else(|| GeointError::new(404, "candidate not found"))
}

// ---------- solver (13 §4.1, GEO-012) ----------

/// Solver input from the trail: the `solver` key of every `tool_result` and `runtime` step, oldest
/// first (the newest 50 feature searches, and each candidate's newest challenge, 50 at most).
async fn solver_facts(conn: &mut PgConnection, investigation_id: &str) -> Result<Option<SolverFacts>> {
    let payloads = sqlx::query_scalar!(
        r#"SELECT payload -> 'solver' AS "solver!" FROM geoint.step
           WHERE investigation_id = $1 AND kind IN ('tool_result', 'runtime') AND jsonb_exists(payload, 'solver')
           ORDER BY seq"#,
        investigation_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut hits = Vec::new();
    let mut challenges: Vec<Challenge> = Vec::new();
    for payload in payloads {
        let facts = serde_json::from_value::<SolverFacts>(payload)
            .map_err(|e| GeointError::Internal(format!("stored solver input: {e}")))?;
        hits.extend(facts.near_feature);
        for challenge in facts.challenges {
            challenges.retain(|c| c.candidate_id != challenge.candidate_id);
            challenges.push(challenge);
        }
    }
    if hits.is_empty() && challenges.is_empty() {
        return Ok(None);
    }
    let near_feature = hits.split_off(hits.len().saturating_sub(50));
    let challenges = challenges.split_off(challenges.len().saturating_sub(50));
    Ok(Some(SolverFacts { near_feature, challenges }))
}

fn substitute<T: Clone>(rows: Vec<T>, live: &[T], id: impl Fn(&T) -> &str) -> Vec<T> {
    rows.into_iter().map(|row| live.iter().find(|l| id(l) == id(&row)).cloned().unwrap_or(row)).collect()
}

async fn solve(
    conn: &mut PgConnection,
    investigation_id: &str,
    live: &Live<'_>,
) -> Result<(heimdall_solver::Solution, Vec<CandidateView>)> {
    let clues = substitute(clues_of(conn, investigation_id).await?, live.clues, |c| &c.id);
    let cands = substitute(candidates_of(conn, investigation_id).await?, live.candidates, |c| &c.id);
    let facts = solver_facts(conn, investigation_id).await?;
    let for_solver = cands.clone();
    // Geometry work off the async threads; the layers load on the first call of the process.
    let solution = tokio::task::spawn_blocking(move || {
        heimdall_solver::solve(
            &clues,
            &for_solver,
            facts.as_ref(),
            None,
            &heimdall_solver::Options::default(),
        )
    })
    .await
    .map_err(|e| GeointError::Internal(e.to_string()))?
    .map_err(|e| GeointError::Internal(e.to_string()))?;
    Ok((solution, cands))
}

/// Runs the solver over the investigation as it stands in this transaction and writes the outcome:
/// each candidate's rank, score, score parts and elimination (confirmed and rejected candidates are
/// the operator's: they keep their score and leave the ranking), and a `solver` step when the
/// outcome differs from the last one. `inv` must come from [`locked`].
pub async fn resolve(
    conn: &mut PgConnection,
    inv: &mut Investigation,
    run_id: Option<&str>,
    job_id: Option<&str>,
    live: &Live<'_>,
) -> Result<SolverSummary> {
    let (solution, mut cands) = solve(conn, &inv.id, live).await?;
    let mut eliminated: Vec<String> = Vec::new();
    let mut restored: Vec<String> = Vec::new();
    for cand in &mut cands {
        if cand.status == "confirmed" || cand.status == "rejected" {
            cand.rank = None;
            save_candidate(conn, cand).await?;
            continue;
        }
        let Some(sc) = solution.scores.iter().find(|sc| sc.id == cand.id) else {
            return Err(GeointError::Internal(format!("the solver has no score for {}", cand.id)));
        };
        cand.rank = sc.rank;
        cand.score = sc.score;
        cand.score_parts = sc.score_parts.iter().map(|(k, v)| (k.clone(), float_value(*v))).collect();
        cand.eliminated_by.clone_from(&sc.eliminated_by);
        let status = if sc.eliminated_by.is_some() { "eliminated" } else { "proposed" };
        if status != cand.status {
            if status == "eliminated" { &mut eliminated } else { &mut restored }.push(cand.id.clone());
            cand.status = status.to_owned();
        }
        save_candidate(conn, cand).await?;
    }
    let mut summary = solution.summary;
    summary.newly_eliminated = eliminated;
    summary.restored = restored;
    let last = sqlx::query_scalar!(
        "SELECT payload ->> 'digest' FROM geoint.step
         WHERE investigation_id = $1 AND kind = 'solver' ORDER BY seq DESC LIMIT 1",
        inv.id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    let nothing_yet = last.is_none() && summary.constraints.is_empty() && summary.candidates == 0;
    if last.as_deref() != Some(summary.digest.as_str()) && !nothing_yet {
        let payload =
            object(serde_json::to_value(&summary).map_err(|e| GeointError::Internal(e.to_string()))?);
        Box::pin(add_step(conn, inv, "solver", payload, run_id, job_id, &Live::default())).await?;
    }
    Ok(summary)
}

/// The solver's current pass and the candidate space as a GeoJSON MultiPolygon (`None` while
/// nothing narrows it). Read-only: it computes from the stored clues and candidates.
pub async fn candidate_space(
    conn: &mut PgConnection,
    investigation_id: &str,
) -> Result<(SolverSummary, Option<Value>)> {
    let inv = get_investigation(conn, investigation_id).await?;
    let (solution, _) = solve(conn, &inv.id, &Live::default()).await?;
    let geometry =
        tokio::task::spawn_blocking(move || solution.space_geojson().map(|g| (solution.summary, g)))
            .await
            .map_err(|e| GeointError::Internal(e.to_string()))?
            .map_err(|e| GeointError::Internal(e.to_string()))?;
    Ok(geometry)
}

// ---------- reads ----------

/// The trail, oldest first, from the step after `after_seq`.
pub async fn list_steps(
    conn: &mut PgConnection,
    investigation_id: &str,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<StepView>> {
    Ok(sqlx::query_as!(
        StepRecord,
        "SELECT id, investigation_id, seq, kind, payload, run_id, job_id, ts FROM geoint.step
         WHERE investigation_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        investigation_id,
        i32::try_from(after_seq).unwrap_or(i32::MAX),
        limit
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(StepView::from)
    .collect())
}

/// The investigation with all its clues and candidates and its newest `max_steps` steps.
pub async fn read_state(
    conn: &mut PgConnection,
    investigation_id: &str,
    case_id: Option<&str>,
    max_steps: i64,
) -> Result<GeointState> {
    let inv = get_investigation(conn, investigation_id).await?;
    if let Some(case_id) = case_id
        && inv.case_id != case_id
    {
        return Err(GeointError::new(404, "investigation not found"));
    }
    let clues = clues_of(conn, &inv.id).await?;
    let candidates = candidates_of(conn, &inv.id).await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM geoint.step WHERE investigation_id = $1"#,
        inv.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut steps: Vec<StepView> = sqlx::query_as!(
        StepRecord,
        "SELECT id, investigation_id, seq, kind, payload, run_id, job_id, ts FROM geoint.step
         WHERE investigation_id = $1 ORDER BY seq DESC LIMIT $2",
        inv.id,
        max_steps
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(StepView::from)
    .collect();
    steps.reverse();
    let solved = sqlx::query_scalar!(
        "SELECT payload FROM geoint.step WHERE investigation_id = $1 AND kind = 'solver' ORDER BY seq DESC LIMIT 1",
        inv.id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let solver = match solved {
        Some(Value::Object(map)) if !map.is_empty() => Some(
            serde_json::from_value::<SolverSummary>(Value::Object(map))
                .map_err(|e| GeointError::Internal(format!("stored solver step: {e}")))?,
        ),
        _ => None,
    };
    Ok(GeointState { investigation: inv.view()?, clues, candidates, steps, steps_total: total, solver })
}
