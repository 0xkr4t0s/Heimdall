//! The solver's inputs from tools and its summary (13 §4.1, MG.6; Python `FeatureHits` …
//! `SolverSummary`).

use crate::constraint::NearFeatureValue;
use crate::datetime::{self, PyDateTime};
use crate::geojson::{Area, Position};
use crate::lax;
use crate::vocab::str_enum;
use serde::{Deserialize, Serialize};

/// What a feature search (`geo_overpass`, `geo_overture`) found for one `near_feature` constraint. The solver keeps
/// a candidate that is within the constraint's distance of a hit, or outside `searched`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct FeatureHits {
    /// The constraint's value as searched; hits belong to every constraint with the same value.
    pub value: NearFeatureValue,
    /// The area the search covered. Nothing is known outside it.
    pub searched: Area,
    /// Where the feature (with its co-occurring features) was found, as lon/lat (at most 10 000).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 10_000>")]
    pub points: Vec<Position>,
    /// The search hit its result cap: the hits aren't complete, so they rule nothing out.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub truncated: bool,
}

/// Tool output the solver needs, carried as `solver` in a `tool_result` step's payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct SolverFacts {
    /// Feature searches (at most 50).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 50>")]
    pub near_feature: Vec<FeatureHits>,
    /// What a challenge pass found against candidates (GEO-024, at most 50). Left out when there is
    /// none: the reference never had it.
    #[serde(
        default,
        deserialize_with = "lax::de_vec_max::<_, _, 50>",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub challenges: Vec<Challenge>,
}

/// What speaks against one candidate, as its challenge pass listed it (GEO-024, 13 §4.1). The newest
/// one of a candidate counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    /// The candidate.
    pub candidate_id: String,
    /// At most 50.
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 50>")]
    pub contradictions: Vec<Contradiction>,
}

/// One thing that speaks against a candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct Contradiction {
    /// The clues it rests on. It doesn't count once the operator rejected all of them, or while the
    /// score already holds every one of them against the candidate.
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 100>")]
    pub clue_ids: Vec<String>,
    /// What it takes off the score, 0 to 1.
    #[serde(deserialize_with = "crate::writes::de_unit")]
    pub weight: f64,
}

str_enum! {
    /// How the solver used a constraint.
    ConstraintRole {
        /// Shapes the space and eliminates.
        Enforced = "enforced",
        /// Only lowers scores.
        Soft = "soft",
        /// Lost a conflict.
        SetAside = "set_aside",
        /// Waits for tool output or a time window.
        Unresolved = "unresolved",
        /// Could not be read.
        Invalid = "invalid",
    }
}

/// How the solver used one constraint of one clue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverConstraint {
    /// `<clue id>#<position in the clue's constraints>`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The clue.
    pub clue_id: String,
    /// Position in the clue's constraints.
    #[serde(deserialize_with = "lax::de_i64")]
    pub index: i64,
    /// The constraint's kind.
    pub kind: String,
    /// How the solver used it.
    pub role: ConstraintRole,
    /// Its weight.
    #[serde(deserialize_with = "lax::de_f64")]
    pub weight: f64,
    /// More about it.
    #[serde(default)]
    pub note: String,
}

/// What a conflict is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictWhat {
    /// Nowhere is left.
    Space,
    /// No time is left.
    Time,
}

/// Two constraints that leave nowhere (or no time) when combined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverConflict {
    /// The constraint `b` clashes with.
    pub a: String,
    /// The constraint that could not be combined with what stood before it.
    pub b: String,
    /// Space or time.
    pub what: ConflictWhat,
    /// True when the two exclude each other on their own; false when it takes the constraints
    /// applied before `a` as well.
    #[serde(deserialize_with = "lax::de_bool")]
    pub pairwise: bool,
}

/// The space the constraints leave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverSpace {
    /// False while no enforced constraint narrows the space (it is the whole world).
    #[serde(deserialize_with = "lax::de_bool")]
    pub constrained: bool,
    /// Nothing is left.
    #[serde(deserialize_with = "lax::de_bool")]
    pub empty: bool,
    /// West, south, east, north in degrees; west > east crosses the antimeridian.
    #[serde(default, deserialize_with = "lax::de_opt_vec_f64")]
    pub bbox: Option<Vec<f64>>,
    /// Its area.
    #[serde(default, deserialize_with = "lax::de_opt_f64")]
    pub area_km2: Option<f64>,
    /// How many ISO codes the space still touches; `None` while unconstrained.
    #[serde(default, deserialize_with = "lax::de_opt_i64")]
    pub country_count: Option<i64>,
    /// Those codes, when there are at most 100 of them.
    #[serde(default)]
    pub countries: Option<Vec<String>>,
}

/// The time window the constraints leave.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverTime {
    /// Earliest.
    #[serde(default, deserialize_with = "datetime::de_opt")]
    pub earliest: Option<PyDateTime>,
    /// Latest.
    #[serde(default, deserialize_with = "datetime::de_opt")]
    pub latest: Option<PyDateTime>,
    /// No time is left.
    #[serde(default, deserialize_with = "lax::de_bool")]
    pub empty: bool,
}

/// A candidate the solver ruled out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverElimination {
    /// The candidate.
    pub id: String,
    /// The constraint ref that ruled it out.
    pub by: String,
    /// Its clue.
    pub clue_id: String,
    /// Its kind.
    pub kind: String,
}

/// A ranked candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverRanked {
    /// The candidate.
    pub id: String,
    /// Rank, best first.
    #[serde(deserialize_with = "lax::de_i64")]
    pub rank: i64,
    /// Score.
    #[serde(deserialize_with = "lax::de_f64")]
    pub score: f64,
}

/// One solver pass (13 §4.1): the payload of a `solver` step and `GeointState.solver`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SolverSummary {
    /// SHA-256 of the outcome; equal digests mean nothing changed.
    pub digest: String,
    /// One line for the trail.
    pub text: String,
    /// How each constraint was used.
    pub constraints: Vec<SolverConstraint>,
    /// Conflicting pairs.
    pub conflicts: Vec<SolverConflict>,
    /// The space left.
    pub space: SolverSpace,
    /// The time left.
    #[serde(default)]
    pub time: Option<SolverTime>,
    /// Candidates in play: all but those the operator rejected or confirmed.
    #[serde(deserialize_with = "lax::de_i64")]
    pub candidates: i64,
    /// Best first; at most 50.
    pub ranked: Vec<SolverRanked>,
    /// Every candidate currently ruled out; at most 500.
    pub eliminated: Vec<SolverElimination>,
    /// Candidates this pass ruled out (set when the pass is stored).
    #[serde(default)]
    pub newly_eliminated: Vec<String>,
    /// Candidates this pass brought back.
    #[serde(default)]
    pub restored: Vec<String>,
}

crate::lax::object_only!(
    FeatureHits,
    SolverFacts,
    Challenge,
    Contradiction,
    SolverConstraint,
    SolverConflict,
    SolverSpace,
    SolverTime,
    SolverElimination,
    SolverRanked,
    SolverSummary
);
