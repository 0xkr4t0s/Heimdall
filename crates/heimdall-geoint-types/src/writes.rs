//! What clients and adapters write (13 §3, §4; Python `ClueIn`, `CandidateIn`, `CandidateScore`,
//! `Usage`, `Budget`).

use crate::constraint::Constraint;
use crate::geojson::Geometry;
use crate::lax;
use crate::vocab::ClueType;
use regex::Regex;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[0-9a-f]{64}\z").expect("a valid pattern"));
// The reference checks this with Python's `re.match`, where `$` also matches before a final
// newline and `\d` is any Unicode digit.
static SKILL_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9]+(?:-[a-z0-9]+)*@\d+\.\d+\.\d+\n?\z").expect("a valid pattern"));

/// Whether `text` is 64 lowercase hex digits.
pub fn is_sha256(text: &str) -> bool {
    SHA256.is_match(text)
}

/// Whether `text` is a skill reference, `<skill-id>@<semver>` (`road-markings@1.0.0`).
pub fn is_skill_ref(text: &str) -> bool {
    SKILL_REF.is_match(text)
}

pub(crate) fn de_opt_sha256<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Option::<String>::deserialize(d)? {
        Some(s) if !is_sha256(&s) => Err(D::Error::custom("a SHA-256 is 64 lowercase hex digits")),
        v => Ok(v),
    }
}

fn de_skill<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Option::<String>::deserialize(d)? {
        Some(s) if !is_skill_ref(&s) => {
            Err(D::Error::custom("skill is <skill-id>@<semver>, e.g. road-markings@1.0.0"))
        }
        v => Ok(v),
    }
}

pub(crate) fn de_unit<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = lax::de_f64(d)?;
    if (0.0..=1.0).contains(&v) { Ok(v) } else { Err(D::Error::custom("Input should be between 0 and 1")) }
}

const fn half() -> f64 {
    0.5
}

fn de_bbox<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[f64; 4]>, D::Error> {
    let Some(items) = Option::<Vec<Value>>::deserialize(d)? else {
        return Ok(None);
    };
    let [x0, y0, x1, y1] = items.as_slice() else {
        return Err(D::Error::custom("bbox has 4 numbers"));
    };
    let mut b = [0.0; 4];
    for (slot, v) in b.iter_mut().zip([x0, y0, x1, y1]) {
        *slot = lax::float(v).map_err(D::Error::custom)?;
        if !(0.0..=1.0).contains(slot) {
            return Err(D::Error::custom("bbox numbers are 0 to 1"));
        }
    }
    if b[0] < b[2] && b[1] < b[3] {
        Ok(Some(b))
    } else {
        Err(D::Error::custom("bbox is [x0, y0, x1, y1] normalised, with x0 < x1 and y0 < y1"))
    }
}

/// A clue to add (13 §3). Operator clues come in through the API, AI clues through the run context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct ClueIn {
    /// What the clue is about.
    #[serde(rename = "type")]
    pub clue_type: ClueType,
    /// Structured reading, e.g. `{"text": "Ulica Długa"}` or `{"style": "yellow centre line"}`.
    #[serde(default)]
    pub value: Map<String, Value>,
    /// One line a person reads in the trail (at most 500 characters).
    #[serde(default, deserialize_with = "lax::de_str_max::<_, 500>")]
    pub summary: String,
    /// Where in the picture, `[x0, y0, x1, y1]` normalised.
    #[serde(default, deserialize_with = "de_bbox")]
    pub bbox: Option<[f64; 4]>,
    /// The video frame the clue was read from.
    #[serde(default, deserialize_with = "de_opt_sha256")]
    pub frame_sha256: Option<String>,
    /// 0 to 1 (default 0.5).
    #[serde(default = "half", deserialize_with = "de_unit")]
    pub confidence: f64,
    /// What the clue implies about the place (at most 20).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 20>")]
    pub constraints: Vec<Constraint>,
    /// The skill that read it, `<skill-id>@<semver>`.
    #[serde(default, deserialize_with = "de_skill")]
    pub skill: Option<String>,
    /// A crop or other evidence the clue was read from.
    #[serde(default, deserialize_with = "de_opt_sha256")]
    pub evidence_sha256: Option<String>,
}

impl ClueIn {
    /// A clue of this type with every other field at its default.
    pub fn new(clue_type: ClueType) -> Self {
        Self {
            clue_type,
            value: Map::new(),
            summary: String::new(),
            bbox: None,
            frame_sha256: None,
            confidence: 0.5,
            constraints: Vec::new(),
            skill: None,
            evidence_sha256: None,
        }
    }
}

fn de_radius<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match lax::de_opt_f64(d)? {
        Some(v) if !(v > 0.0 && v <= 5_000_000.0) => Err(D::Error::custom("radius_m is > 0 and <= 5000000")),
        v => Ok(v),
    }
}

/// A proposed location (13 §3): a point with an uncertainty radius, or an area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct CandidateIn {
    /// The place.
    pub geom: Geometry,
    /// Uncertainty around a point, in metres (0 < r ≤ 5 000 000).
    #[serde(default, deserialize_with = "de_radius")]
    pub radius_m: Option<f64>,
    /// At most 300 characters.
    #[serde(default, deserialize_with = "lax::de_str_max::<_, 300>")]
    pub label: String,
    /// 0 to 1 (default 0.5).
    #[serde(default = "half", deserialize_with = "de_unit")]
    pub confidence: f64,
    /// Clue ids of this investigation that support it (at most 100).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 100>")]
    pub supports: Vec<String>,
    /// Clue ids of this investigation that contradict it (at most 100).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 100>")]
    pub contradicts: Vec<String>,
    /// At most 4000 characters.
    #[serde(default, deserialize_with = "lax::de_str_max::<_, 4000>")]
    pub reasoning: String,
}

/// The solver's verdict on one candidate (MG.6): rank and score breakdown, or elimination.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct CandidateScore {
    /// The candidate.
    pub id: String,
    /// Rank, best first.
    #[serde(default, deserialize_with = "lax::de_opt_i64")]
    pub rank: Option<i64>,
    /// Score.
    #[serde(default, deserialize_with = "lax::de_opt_f64")]
    pub score: Option<f64>,
    /// What the score is made of.
    #[serde(default, deserialize_with = "lax::de_map_f64")]
    pub score_parts: BTreeMap<String, f64>,
    /// Set to eliminate the candidate: the constraint that ruled it out, as the solver writes it,
    /// `<clue id>#<position in the clue's constraints>:<kind>` (at most 300 characters).
    #[serde(default, deserialize_with = "lax::de_opt_str_max::<_, 300>")]
    pub eliminated_by: Option<String>,
}

/// Budget used so far; adapters add to it, never subtract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// Rounds started.
    #[serde(default, deserialize_with = "lax::de_i64_in::<_, 0, { i64::MAX }>")]
    pub rounds: i64,
    /// Tool calls made.
    #[serde(default, deserialize_with = "lax::de_i64_in::<_, 0, { i64::MAX }>")]
    pub tool_calls: i64,
    /// AI input tokens.
    #[serde(default, deserialize_with = "lax::de_i64_in::<_, 0, { i64::MAX }>")]
    pub input_tokens: i64,
    /// AI output tokens.
    #[serde(default, deserialize_with = "lax::de_i64_in::<_, 0, { i64::MAX }>")]
    pub output_tokens: i64,
}

/// Per-investigation limits (13 §4); defaults come from `HEIMDALL_GEOINT__*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// 1 to 100.
    #[serde(deserialize_with = "lax::de_i64_in::<_, 1, 100>")]
    pub max_rounds: i64,
    /// 0 to 500.
    #[serde(deserialize_with = "lax::de_i64_in::<_, 0, 500>")]
    pub max_tool_calls: i64,
    /// 1000 to 20 000 000.
    #[serde(deserialize_with = "lax::de_i64_in::<_, 1000, 20_000_000>")]
    pub max_input_tokens: i64,
}

crate::lax::object_only!(ClueIn, CandidateIn, CandidateScore, Usage, Budget);
