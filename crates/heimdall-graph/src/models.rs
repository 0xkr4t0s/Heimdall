//! Rows of `graph.entity`, `graph.statement`, `graph.edge`, `graph.merge_suggestion` and
//! `graph.merge_log` (03 §4; the tables are in `migrations/0012_baseline.sql`).
//!
//! An entity is the aggregate of its statements. A merged entity keeps its statements and points
//! at the entity it was merged into (`merged_into`); the root of that chain shows them all
//! (GRAPH-003/004). Edges are derived from the entity-typed statements and rebuilt per entity in
//! the same transaction as the write (ADR-0020).

use serde_json::Value;
use time::OffsetDateTime;

pub const ORIGINS: [&str; 3] = ["adapter", "operator", "ai"];

#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub id: String,
    pub case_id: String,
    /// The schema the entity shows: its own (`base_schema`), made more specific by what was
    /// merged into it. Undo recomputes it.
    pub schema: String,
    pub base_schema: String,
    pub caption: String,
    /// The 03 §3 fingerprint of its live strong identifier (GRAPH-006).
    pub fingerprint: Option<String>,
    pub merged_into: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub id: i64,
    /// One live statement per (entity, prop, value, origin, adapter, evidence[, run for AI]).
    pub key: String,
    pub entity_id: String,
    pub case_id: String,
    pub prop: String,
    /// The FtM property type: `email`, `entity`, `date`...
    pub prop_type: String,
    pub value: String,
    pub value_norm: Option<String>,
    pub lang: Option<String>,
    pub origin: String,
    pub adapter: Option<String>,
    pub run_id: Option<String>,
    pub evidence_sha256: Option<String>,
    /// Stored as `real`, so the value is an `f32` read back as Python reads it.
    pub confidence: f32,
    pub observed_at: OffsetDateTime,
    pub first_seen: OffsetDateTime,
    pub last_seen: OffsetDateTime,
    /// `proposed`, `accepted` or `rejected` for AI output (AI-001); `None` for everything else.
    pub ai_status: Option<String>,
    /// AI output (AI-002): provider, model, prompt version and the cited passage.
    pub ai_meta: Option<Value>,
    pub retracted_at: Option<OffsetDateTime>,
}

impl Statement {
    /// Counts for captions and edges: not retracted, and not AI output still waiting or turned
    /// down (AI-001).
    pub fn is_live(&self) -> bool {
        self.retracted_at.is_none() && matches!(self.ai_status.as_deref(), None | Some("accepted"))
    }
}

/// One edge of the case graph. `entity_id` is the entity whose statements produced it: the
/// interval entity for an edge schema (`Ownership`: owner → asset, `rel_entity_id` set), or the
/// source entity for any other entity-typed property (`UserAccount.owner`, `prop` set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub id: i64,
    pub case_id: String,
    pub entity_id: String,
    pub source_id: String,
    pub target_id: String,
    pub rel_entity_id: Option<String>,
    pub schema: String,
    pub prop: Option<String>,
    pub directed: bool,
}

/// A pair of entities that may be one thing (GRAPH-003). `rejected` also records pairs the
/// operator split or un-merged. Stored in id order, one row per pair.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeSuggestion {
    pub id: String,
    pub case_id: String,
    pub entity_a: String,
    pub entity_b: String,
    pub reason: String,
    pub score: f32,
    pub status: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// One merge of `merged_id` into `kept_id` (GRAPH-004). Undo sets `undone_at`; the row stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeLog {
    pub id: String,
    pub case_id: String,
    pub kept_id: String,
    pub merged_id: String,
    /// `operator`, or `system` for a strong-identifier auto-merge.
    pub actor: String,
    pub reason: String,
    pub suggestion_id: Option<String>,
    pub ts: OffsetDateTime,
    pub undone_at: Option<OffsetDateTime>,
}
