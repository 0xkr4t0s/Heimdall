//! What reads return (Python `ClueView` … `GeointState`). Fields the reference declares as
//! `x | None` without a default must be present, `null` or not.

use crate::agent::AgentState;
use crate::datetime::PyDateTime;
use crate::lax;
use crate::solver::SolverSummary;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A clue as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ClueView {
    pub id: String,
    pub investigation_id: String,
    #[serde(deserialize_with = "lax::nullable")]
    pub frame_sha256: Option<String>,
    #[serde(rename = "type")]
    pub clue_type: String,
    pub value: Map<String, Value>,
    pub summary: String,
    #[serde(deserialize_with = "lax::de_opt_vec_f64")]
    pub bbox: Option<Vec<f64>>,
    pub origin: String,
    pub status: String,
    #[serde(deserialize_with = "lax::de_f64")]
    pub confidence: f64,
    pub constraints: Vec<Map<String, Value>>,
    #[serde(deserialize_with = "lax::nullable")]
    pub skill: Option<String>,
    #[serde(deserialize_with = "lax::nullable")]
    pub run_id: Option<String>,
    #[serde(deserialize_with = "lax::nullable")]
    pub evidence_sha256: Option<String>,
    #[serde(deserialize_with = "lax::nullable")]
    pub ai_meta: Option<Map<String, Value>>,
    pub created_at: PyDateTime,
    #[serde(deserialize_with = "lax::nullable")]
    pub decided_at: Option<PyDateTime>,
}

/// A candidate as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct CandidateView {
    pub id: String,
    pub investigation_id: String,
    pub geom: Map<String, Value>,
    #[serde(deserialize_with = "lax::de_opt_f64")]
    pub radius_m: Option<f64>,
    pub label: String,
    pub reasoning: String,
    #[serde(deserialize_with = "lax::de_opt_i64")]
    pub rank: Option<i64>,
    #[serde(deserialize_with = "lax::de_opt_f64")]
    pub score: Option<f64>,
    pub score_parts: Map<String, Value>,
    #[serde(deserialize_with = "lax::de_f64")]
    pub confidence: f64,
    pub status: String,
    #[serde(deserialize_with = "lax::nullable")]
    pub eliminated_by: Option<String>,
    pub supports: Vec<String>,
    pub contradicts: Vec<String>,
    pub origin: String,
    #[serde(deserialize_with = "lax::nullable")]
    pub run_id: Option<String>,
    #[serde(deserialize_with = "lax::nullable")]
    pub ai_meta: Option<Map<String, Value>>,
    #[serde(deserialize_with = "lax::nullable")]
    pub entity_id: Option<String>,
    pub created_at: PyDateTime,
    #[serde(deserialize_with = "lax::nullable")]
    pub decided_at: Option<PyDateTime>,
}

/// A trail step. `seq` is gapless per investigation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct StepView {
    #[serde(deserialize_with = "lax::de_i64")]
    pub id: i64,
    pub investigation_id: String,
    #[serde(deserialize_with = "lax::de_i64")]
    pub seq: i64,
    pub kind: String,
    pub payload: Map<String, Value>,
    #[serde(deserialize_with = "lax::nullable")]
    pub run_id: Option<String>,
    #[serde(deserialize_with = "lax::nullable")]
    pub job_id: Option<String>,
    pub ts: PyDateTime,
}

/// An investigation as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct InvestigationView {
    pub id: String,
    pub case_id: String,
    /// Empty when the subject is a goal.
    pub subject_sha256: String,
    pub subject_kind: String,
    /// What a case investigation should find out, in the operator's words (AI-009).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub title: String,
    pub status: String,
    pub mode: String,
    pub budget: Map<String, Value>,
    pub used: Map<String, Value>,
    pub skills: Vec<String>,
    #[serde(default)]
    pub agent: AgentState,
    pub created_at: PyDateTime,
    pub updated_at: PyDateTime,
}

/// What the run context's `read_geoint` returns: one investigation with its clues and candidates
/// (all of them, oldest first) and its newest steps, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct GeointState {
    pub investigation: InvestigationView,
    pub clues: Vec<ClueView>,
    pub candidates: Vec<CandidateView>,
    pub steps: Vec<StepView>,
    #[serde(deserialize_with = "lax::de_i64")]
    pub steps_total: i64,
    /// The newest solver pass (13 §4.1); `None` before the first.
    #[serde(default)]
    pub solver: Option<SolverSummary>,
}

crate::lax::object_only!(ClueView, CandidateView, StepView, InvestigationView, GeointState);
