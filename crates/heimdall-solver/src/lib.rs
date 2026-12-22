//! The constraint solver (13 §4.1, GEO-012): code, not the model, decides where the picture can be.
//! Port of `heimdall.geoint.solver` (card R12, ADR-0043).
//!
//! [`solve`] takes an investigation's clues and candidates and returns
//!
//! - the **candidate space**: what is left of the world once every enforced constraint is applied,
//! - for each candidate, **eliminated** (naming the one constraint that rules it out) or **ranked**
//!   with a score and its parts,
//! - **conflicts**: pairs of constraints that leave nowhere when combined.
//!
//! It is a pure function: no database, no network, no clock. The same input gives the same output.
//!
//! # How constraints count
//! A constraint of an accepted clue is *enforced*. One of a proposed clue is enforced when the
//! clue's confidence reaches [`Options::enforce_min_confidence`], and *soft* below that: a soft
//! constraint never eliminates, it lowers the score of candidates that break it. Rejected clues are
//! ignored. Enforced constraints are applied in order of weight (accepted first, then by
//! confidence). One that would leave nothing is a conflict: a proposed one is *set aside*, an
//! accepted one empties the space. `near_feature` waits for feature hits and `sun` for a time
//! window; until then they are *unresolved*.
//!
//! # Two levels of geometry
//! Candidates are tested against the full-resolution layers, each constraint on its own, with a
//! tolerance per kind (borders and biome edges are not exact). The space is drawn from the coarse
//! layers, and an empty result is checked against the full ones before it is called a conflict.
//!
//! Longitudes are -180..180. Shapes that cross the antimeridian are split there; circles that hold
//! a pole become caps.
//!
//! # Geometry engine
//! The reference uses shapely, which wraps GEOS. This crate calls the same GEOS operations through
//! the `geos` crate, in the same order and on the same layers, so shapes, areas and boxes come out
//! as Python computes them (`tests/parity.rs`).

mod geom;
mod layers;
mod py;
mod run;

use heimdall_geoint_types::{
    CandidateScore, CandidateView, ClueView, SolverElimination, SolverFacts, SolverRanked, SolverSummary,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

pub use geom::EARTH_RADIUS_M;
pub use geos;
pub use layers::{Layers, Tier, layers};
pub use run::{MAX_COUNTRIES_LISTED, feature_key};

/// Why a pass could not run.
#[derive(Debug, thiserror::Error)]
pub enum SolverError {
    /// A bundled layer is missing or doesn't match its recorded hash.
    #[error("{0}")]
    Data(String),
    /// GEOS refused an operation.
    #[error("geometry: {0}")]
    Geometry(String),
    /// A candidate's or constraint's geometry can't be read.
    #[error("input: {0}")]
    Input(String),
}

impl From<geos::Error> for SolverError {
    fn from(e: geos::Error) -> Self {
        Self::Geometry(e.to_string())
    }
}

/// Weights and tolerances. The defaults are the documented behaviour (13 §4.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// A proposed clue counts for this share of its confidence; an accepted clue counts 1.
    pub proposed_weight: f64,
    /// A proposed clue at or above this confidence has its constraints enforced.
    pub enforce_min_confidence: f64,
    pub w_support: f64,
    pub w_contradict: f64,
    pub w_soft: f64,
    pub w_confidence: f64,
    /// The learned prior's slot; 0 while GEO-018 is deferred.
    pub w_prior: f64,
    /// The most a challenge pass takes off a score (GEO-024).
    pub max_challenge: f64,
    pub country_tolerance_m: f64,
    pub biome_tolerance_m: f64,
    /// How far from a `viewpoint`'s point a candidate may be.
    pub viewpoint_radius_m: f64,
    /// The drawn space is generalised until it has at most this many vertices.
    pub max_space_vertices: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            proposed_weight: 0.5,
            enforce_min_confidence: 0.7,
            w_support: 1.0,
            w_contradict: 1.0,
            w_soft: 1.0,
            w_confidence: 1.0,
            w_prior: 0.0,
            max_challenge: 1.0,
            country_tolerance_m: 5_000.0,
            biome_tolerance_m: 25_000.0,
            viewpoint_radius_m: 1_000.0,
            max_space_vertices: 20_000,
        }
    }
}

/// What [`solve`] returns. `summary` is what the trail keeps; `scores` is what goes on the candidates.
pub struct Solution {
    pub summary: SolverSummary,
    /// One per candidate, ordered by candidate ID.
    pub scores: Vec<CandidateScore>,
    /// The space as polygons at drawing resolution; `None` for the whole world.
    pub space: Option<Vec<Arc<geos::Geometry>>>,
    /// ISO codes at each candidate (within the country tolerance).
    pub countries: BTreeMap<String, Vec<String>>,
}

impl Solution {
    /// The space as a GeoJSON MultiPolygon; `None` for the whole world.
    pub fn space_geojson(&self) -> Result<Option<Value>, SolverError> {
        self.space.as_ref().map(|s| geom::multipolygon_geojson(s)).transpose()
    }
}

/// A GeoJSON Polygon or MultiPolygon as a valid shape in -180..180. A polygon whose longitudes
/// span more than 180 degrees is read as crossing the antimeridian (the short way round).
pub fn area_geometry(geojson: &Map<String, Value>) -> Result<geos::Geometry, SolverError> {
    geom::area_geometry(geojson)
}

/// Everything within `radius_m` of a point, as polygons in lon/lat. The outline is drawn just
/// outside the true circle, so nothing within the radius is left out.
pub fn geodesic_circle(lon: f64, lat: f64, radius_m: f64) -> Result<geos::Geometry, SolverError> {
    geom::geodesic_circle(lon, lat, radius_m)
}

/// West, south, east, north of the shapes, the short way round: west > east means the box crosses
/// the antimeridian (as `heimdall_imaging::tilemath`'s box).
pub fn lon_lat_bbox(parts: &[Arc<geos::Geometry>]) -> Result<Option<[f64; 4]>, SolverError> {
    geom::lon_lat_bbox(parts)
}

/// Any geometry as a GeoJSON value.
pub fn to_geojson(g: &geos::Geometry) -> Result<Value, SolverError> {
    geom::to_geojson(g)
}

// ---------- the kept passes ----------

const RUNS_KEPT: usize = 16;
static RUNS: Mutex<VecDeque<(String, Arc<run::Run>)>> = Mutex::new(VecDeque::new());

/// The clue-only part of a pass. It is the costly part and changes less often than the candidates
/// do, so the newest few are kept.
fn kept_run(
    clues: &[ClueView],
    facts: Option<&SolverFacts>,
    options: &Options,
) -> Result<Arc<run::Run>, SolverError> {
    let mut sorted: Vec<&ClueView> = clues.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let key = py::json_dumps_ascii(&json!({
        "clues": sorted
            .iter()
            .map(|c| json!({"id": c.id, "status": c.status, "confidence": c.confidence, "constraints": c.constraints}))
            .collect::<Vec<_>>(),
        // Challenges are about candidates, not about this part.
        "facts": facts.map(|f| serde_json::to_value(&f.near_feature).unwrap_or(Value::Null)),
        "options": format!("{options:?}"),
    }));
    {
        let mut runs = RUNS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = runs.iter().position(|(k, _)| *k == key) {
            let entry = runs.remove(at).ok_or_else(|| SolverError::Data("kept pass vanished".into()))?;
            let found = Arc::clone(&entry.1);
            runs.push_back(entry);
            return Ok(found);
        }
    }
    let built = Arc::new(run::Run::new(clues, facts, options, layers()?)?);
    let mut runs = RUNS.lock().unwrap_or_else(PoisonError::into_inner);
    runs.push_back((key, Arc::clone(&built)));
    while runs.len() > RUNS_KEPT {
        runs.pop_front();
    }
    Ok(built)
}

/// Forget kept passes (tests).
pub fn clear_cache() {
    RUNS.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

fn digest(payload: &Value) -> String {
    heimdall_core::canonical::sha256_hex(py::json_dumps_ascii(payload))
}

fn text(total: i64, gone: &[SolverElimination], conflicts: usize) -> String {
    let mut line = if total == 0 {
        "no candidates yet".to_owned()
    } else if gone.is_empty() {
        format!("ranked {total} candidate{}; none eliminated", if total != 1 { "s" } else { "" })
    } else {
        let mut reasons: Vec<((String, String), usize)> = Vec::new();
        for g in gone {
            let key = (g.kind.clone(), g.clue_id.clone());
            match reasons.iter_mut().find(|(k, _)| *k == key) {
                Some((_, n)) => *n += 1,
                None => reasons.push((key, 1)),
            }
        }
        reasons.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let why = reasons
            .iter()
            .take(3)
            .map(|((kind, clue), n)| format!("{n} by {kind} from clue {clue}"))
            .collect::<Vec<_>>()
            .join("; ");
        let more = if reasons.len() > 3 {
            format!("; and {} more reasons", reasons.len() - 3)
        } else {
            String::new()
        };
        format!("eliminated {} of {total} candidates: {why}{more}", gone.len())
    };
    if conflicts > 0 {
        line +=
            &format!("; {conflicts} conflict{} between constraints", if conflicts != 1 { "s" } else { "" });
    }
    line
}

/// The ISO codes of the countries within `within_m` metres of a point, at the resolution candidates
/// are tested at. Empty at sea. A place two countries claim has both codes.
pub fn countries_at(lat: f64, lon: f64, within_m: f64) -> Result<BTreeSet<String>, SolverError> {
    let layers = layers()?;
    let around = geom::geodesic_circle(lon, lat, within_m.max(1.0))?;
    let units = layers.fine.unit_tree.intersecting(&layers.fine.units, &around)?;
    Ok(units.into_iter().flat_map(|unit| layers.codes[unit].iter().cloned()).collect())
}

/// Combine the clues' constraints, eliminate and rank the candidates (13 §4.1, GEO-012).
///
/// `facts` is what the solver can't work out itself: feature hits for `near_feature`, and what a
/// challenge pass found against a candidate (GEO-024), which lowers that candidate's score.
/// `prior` maps candidate IDs to a learned prior in 0..1; its weight is 0 for now (GEO-018).
pub fn solve(
    clues: &[ClueView],
    candidates: &[CandidateView],
    facts: Option<&SolverFacts>,
    prior: Option<&HashMap<String, f64>>,
    options: &Options,
) -> Result<Solution, SolverError> {
    let run = kept_run(clues, facts, options)?;
    let empty = HashMap::new();
    let (scores, gone, countries, in_play) = run.judge(
        candidates,
        prior.unwrap_or(&empty),
        facts.map(|f| f.challenges.as_slice()).unwrap_or_default(),
    )?;
    let mut ranked: Vec<&CandidateScore> = scores.iter().filter(|sc| sc.rank.is_some()).collect();
    ranked.sort_by_key(|sc| sc.rank.unwrap_or(0));
    let to_value = |v: Result<Value, serde_json::Error>| v.map_err(|e| SolverError::Data(e.to_string()));
    let body = json!({
        "constraints": to_value(serde_json::to_value(&run.constraints))?,
        "conflicts": to_value(serde_json::to_value(&run.conflicts))?,
        "space": to_value(serde_json::to_value(&run.space_info))?,
        "time": to_value(serde_json::to_value(&run.time))?,
        "scores": to_value(serde_json::to_value(&scores))?,
    });
    let summary = SolverSummary {
        digest: digest(&body),
        text: text(in_play, &gone, run.conflicts.len()),
        constraints: run.constraints.clone(),
        conflicts: run.conflicts.clone(),
        space: run.space_info.clone(),
        time: run.time.clone(),
        candidates: in_play,
        ranked: ranked
            .iter()
            .take(50)
            .map(|sc| SolverRanked {
                id: sc.id.clone(),
                rank: sc.rank.unwrap_or(0),
                score: sc.score.unwrap_or(0.0),
            })
            .collect(),
        eliminated: gone.iter().take(500).cloned().collect(),
        newly_eliminated: Vec::new(),
        restored: Vec::new(),
    };
    Ok(Solution { summary, scores, space: run.drawn.clone(), countries })
}
