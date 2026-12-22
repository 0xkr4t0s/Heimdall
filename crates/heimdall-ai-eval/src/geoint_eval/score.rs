//! Measuring the answers: distance, country, effort and cost per photo, the figures over all of
//! them, and the gate against the stored baseline (08 §6).

use std::collections::BTreeMap;
use std::path::Path;

use heimdall_geoint_types::CandidateView;
use heimdall_solver::{EARTH_RADIUS_M, countries_at};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::corpus::Item;
use super::judge::Judgement;
use crate::score::{MAX_DROP, MIN_SUPPORT, fixed};

/// The distance bands, in km.
pub const BANDS_KM: [u32; 5] = [1, 25, 200, 750, 2500];
/// A photo counts as solved within this distance.
pub const SOLVED_KM: u32 = 25;
/// An answer just off a simplified coastline is in the nearest country this close by.
const COAST_M: f64 = 5_000.0;

/// The agent's first choice for a photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    pub confidence: f64,
    /// Codes of the country there; more than one where countries overlap, none at sea.
    pub countries: Vec<String>,
    pub distance_km: f64,
}

/// How one photo went.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Photo {
    pub id: String,
    pub tags: Vec<String>,
    pub country: String,
    pub accuracy_m: f64,
    /// Set when the loop broke off: the photo counts as missed and the gate fails.
    pub error: Option<String>,
    /// Why the agent stopped: `done`, `budget.rounds`, ...
    pub stopped: Option<String>,
    pub answer: Option<Answer>,
    pub candidates: usize,
    pub rounds: i64,
    pub tool_calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// None when a hosted call has no price.
    pub cost_usd: Option<f64>,
    /// Tool runs that had no recording and failed for it, as `tool input`.
    pub not_recorded: Vec<String>,
    pub reasoning: Option<Judgement>,
}

impl Photo {
    /// Whether the answer is within `km`; a band finer than the known position never counts.
    pub fn within(&self, km: u32) -> bool {
        let km = f64::from(km);
        self.accuracy_m <= km * 1000.0 && self.answer.as_ref().is_some_and(|a| a.distance_km <= km)
    }

    /// Whether the photo's position is known well enough to be in the band at all.
    pub fn measurable(&self, km: u32) -> bool {
        self.accuracy_m <= f64::from(km) * 1000.0
    }

    pub fn right_country(&self) -> bool {
        self.answer.as_ref().is_some_and(|a| a.countries.contains(&self.country))
    }
}

/// What was run; a baseline only compares with a run on the same corpus, budget and tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    /// [`super::fingerprint`] of the corpus.
    pub corpus: String,
    pub max_rounds: i64,
    pub max_tool_calls: i64,
    pub max_input_tokens: i64,
    pub outside_tools: bool,
    /// Parts switched off: `leads`, `challenge`, `matching`.
    pub off: Vec<String>,
}

/// The figures of a run, and what a baseline stores.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub ran_at: String,
    pub provider: String,
    pub model: String,
    /// The prompts the rounds used, as `name.vN`.
    pub prompts: Vec<String>,
    /// The skill pack on offer, as `id@version`.
    pub skills: Vec<String>,
    pub setup: Setup,
    pub photos: usize,
    pub errors: usize,
    /// What the gate compares, all better when higher: shares and scores from 0 to 1.
    pub metrics: BTreeMap<String, f64>,
    /// How many photos are behind each metric.
    pub support: BTreeMap<String, i64>,
    pub mean_rounds: f64,
    pub mean_tool_calls: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// None when a hosted call has no price.
    pub cost_usd: Option<f64>,
    /// The whole cost over the photos solved ([`SOLVED_KM`]); None with none solved.
    pub cost_per_solved_usd: Option<f64>,
    pub not_recorded: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub summary: Summary,
    pub photos: Vec<Photo>,
}

/// Great-circle distance in km.
pub fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = (lat2 - lat1, (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin() / 1000.0
}

/// A candidate's position as (lat, lon): its point, or the middle of an area's bounding box.
fn position(geom: &Map<String, Value>) -> Option<(f64, f64)> {
    fn walk(value: &Value, out: &mut Vec<(f64, f64)>) {
        let Value::Array(items) = value else { return };
        if let [Value::Number(lon), Value::Number(lat), ..] = items.as_slice() {
            out.extend(lat.as_f64().zip(lon.as_f64()));
        } else {
            items.iter().for_each(|item| walk(item, out));
        }
    }
    let mut points = Vec::new();
    walk(geom.get("coordinates")?, &mut points);
    let first = *points.first()?;
    let (low, high) = points.iter().fold((first, first), |(low, high), p| {
        ((low.0.min(p.0), low.1.min(p.1)), (high.0.max(p.0), high.1.max(p.1)))
    });
    Some((f64::midpoint(low.0, high.0), f64::midpoint(low.1, high.1)))
}

/// The agent's first choice: the best-ranked candidate the solver hasn't ruled out; before any
/// ranking, the one it is surest of.
pub fn first_choice(candidates: &[CandidateView]) -> Option<&CandidateView> {
    let mut left: Vec<&CandidateView> =
        candidates.iter().filter(|c| !matches!(c.status.as_str(), "eliminated" | "rejected")).collect();
    left.sort_by(|a, b| {
        let rank = |c: &CandidateView| c.rank.unwrap_or(i64::MAX);
        rank(a).cmp(&rank(b)).then(b.confidence.total_cmp(&a.confidence))
    });
    left.first().copied()
}

/// The answer among `candidates`, measured against the photo's position.
pub fn answer(
    item: &Item,
    candidates: &[CandidateView],
) -> Result<Option<Answer>, heimdall_solver::SolverError> {
    let Some(choice) = first_choice(candidates) else { return Ok(None) };
    let Some((lat, lon)) = position(&choice.geom) else { return Ok(None) };
    let mut countries = countries_at(lat, lon, 0.0)?;
    if countries.is_empty() {
        countries = countries_at(lat, lon, COAST_M)?;
    }
    Ok(Some(Answer {
        label: choice.label.clone(),
        lat,
        lon,
        confidence: choice.confidence,
        countries: countries.into_iter().collect(),
        distance_km: distance_km((item.lat, item.lon), (lat, lon)),
    }))
}

pub fn band_metric(km: u32) -> String {
    format!("within_{km}km")
}

/// The figures over `photos`; the caller fills in what was run.
pub fn summarize(photos: &[Photo]) -> Summary {
    let mut metrics = BTreeMap::new();
    let mut support = BTreeMap::new();
    let mut share = |name: String, hits: &[bool]| {
        if !hits.is_empty() {
            let hit = hits.iter().filter(|h| **h).count();
            metrics.insert(name.clone(), hit as f64 / hits.len() as f64);
            support.insert(name, hits.len() as i64);
        }
    };
    let band = |photos: &[&Photo], km: u32| -> Vec<bool> {
        photos.iter().filter(|p| p.measurable(km)).map(|p| p.within(km)).collect()
    };
    let all: Vec<&Photo> = photos.iter().collect();
    for km in BANDS_KM {
        share(band_metric(km), &band(&all, km));
    }
    let country = |photos: &[&Photo]| -> Vec<bool> { photos.iter().map(|p| p.right_country()).collect() };
    share("country".to_owned(), &country(&all));
    let mut tags: BTreeMap<&str, Vec<&Photo>> = BTreeMap::new();
    for photo in photos {
        for tag in &photo.tags {
            tags.entry(tag).or_default().push(photo);
        }
    }
    for (tag, tagged) in &tags {
        share(format!("{tag}: {}", band_metric(SOLVED_KM)), &band(tagged, SOLVED_KM));
        share(format!("{tag}: country"), &country(tagged));
    }
    let judged: Vec<f64> = photos.iter().filter_map(|p| p.reasoning.as_ref()).map(|j| j.score).collect();
    if !judged.is_empty() {
        metrics.insert("reasoning".to_owned(), judged.iter().sum::<f64>() / judged.len() as f64);
        support.insert("reasoning".to_owned(), judged.len() as i64);
    }
    let mean =
        |value: fn(&Photo) -> i64| photos.iter().map(value).sum::<i64>() as f64 / photos.len().max(1) as f64;
    let cost_usd: Option<f64> = photos.iter().map(|p| p.cost_usd).sum();
    let solved = photos.iter().filter(|p| p.within(SOLVED_KM)).count();
    Summary {
        photos: photos.len(),
        errors: photos.iter().filter(|p| p.error.is_some()).count(),
        metrics,
        support,
        mean_rounds: mean(|p| p.rounds),
        mean_tool_calls: mean(|p| p.tool_calls),
        input_tokens: photos.iter().map(|p| p.input_tokens).sum(),
        output_tokens: photos.iter().map(|p| p.output_tokens).sum(),
        cost_usd,
        cost_per_solved_usd: cost_usd.filter(|_| solved > 0).map(|cost| cost / solved as f64),
        not_recorded: photos.iter().map(|p| p.not_recorded.len()).sum(),
        ..Summary::default()
    }
}

/// Why `now` isn't comparable with `before`, if it isn't.
pub fn incomparable(now: &Setup, before: &Setup) -> Option<&'static str> {
    if now.corpus != before.corpus {
        return Some("another corpus");
    }
    let budget = |s: &Setup| (s.max_rounds, s.max_tool_calls, s.max_input_tokens);
    if budget(now) != budget(before) {
        return Some("another budget");
    }
    (now.outside_tools != before.outside_tools).then_some("another outside-tools setting")
}

/// Why the run fails the gate: a photo whose loop broke off, or a figure more than 0.05 below the
/// baseline's. A tag's figures are compared only with at least 5 photos behind them in both runs.
pub fn gate(now: &Summary, baseline: Option<&Summary>) -> Vec<String> {
    let mut failures = Vec::new();
    if now.errors > 0 {
        failures.push(format!("{} of {} photos could not be scored", now.errors, now.photos));
    }
    let Some(baseline) = baseline else { return failures };
    for (name, before) in &baseline.metrics {
        let support = |s: &Summary| s.support.get(name).copied().unwrap_or(0);
        if name.contains(": ") && support(baseline).min(support(now)) < MIN_SUPPORT {
            continue;
        }
        match now.metrics.get(name) {
            // The judge is optional: a run without it isn't worse for it.
            None if name == "reasoning" => {}
            None => {
                failures.push(format!("{name}: in the baseline ({}) but not measured now", fixed(*before, 3)))
            }
            Some(value) if before - value > MAX_DROP + 1e-9 => failures.push(format!(
                "{name} dropped {} from the baseline ({} -> {})",
                fixed(before - value, 3),
                fixed(*before, 3),
                fixed(*value, 3)
            )),
            Some(_) => {}
        }
    }
    failures
}

/// The baseline in `path`; none when there is no such file.
pub fn read_baseline(path: &Path) -> Result<Option<Summary>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write_baseline(path: &Path, summary: &Summary) -> Result<(), String> {
    let text = serde_json::to_string_pretty(summary).map_err(|e| e.to_string())? + "\n";
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn photo(distance_km: Option<f64>, accuracy_m: f64, tag: &str) -> Photo {
        Photo {
            country: "PL".to_owned(),
            accuracy_m,
            tags: vec![tag.to_owned()],
            cost_usd: Some(0.5),
            answer: distance_km.map(|distance_km| Answer {
                label: String::new(),
                lat: 0.0,
                lon: 0.0,
                confidence: 0.5,
                countries: vec!["PL".to_owned()],
                distance_km,
            }),
            ..Photo::default()
        }
    }

    fn candidate(label: &str, status: &str, rank: Option<i64>, confidence: f64) -> CandidateView {
        serde_json::from_value(json!({
            "id": label, "investigation_id": "i", "geom": {"type": "Point", "coordinates": [19.94, 50.06]},
            "radius_m": 100.0, "label": label, "reasoning": "", "rank": rank, "score": null,
            "score_parts": {}, "confidence": confidence, "status": status, "eliminated_by": null,
            "supports": [], "contradicts": [], "origin": "ai", "run_id": null, "ai_meta": null,
            "entity_id": null, "created_at": "2026-01-01T00:00:00Z", "decided_at": null,
        }))
        .unwrap()
    }

    #[test]
    fn geo021_distances_are_great_circles() {
        // Warsaw to Kraków, and across the antimeridian.
        assert!((distance_km((52.2297, 21.0122), (50.0647, 19.9450)) - 252.0).abs() < 1.0);
        assert!((distance_km((0.0, 179.5), (0.0, -179.5)) - 111.195).abs() < 0.01);
        assert!(distance_km((10.0, 10.0), (10.0, 10.0)).abs() < 1e-9);
    }

    #[test]
    fn geo021_the_answer_is_the_best_ranked_candidate_left() {
        let list = [
            candidate("out", "eliminated", None, 0.9),
            candidate("second", "proposed", Some(2), 0.8),
            candidate("first", "proposed", Some(1), 0.4),
        ];
        assert_eq!(first_choice(&list).unwrap().label, "first");
        let unranked = [candidate("a", "proposed", None, 0.2), candidate("b", "proposed", None, 0.6)];
        assert_eq!(first_choice(&unranked).unwrap().label, "b");
        assert!(first_choice(&list[..1]).is_none());
        let area = json!({"type": "Polygon", "coordinates": [[[10, 50], [12, 50], [12, 52], [10, 50]]]});
        assert_eq!(position(area.as_object().unwrap()), Some((51.0, 11.0)));
    }

    #[test]
    fn geo021_a_photo_counts_in_a_band_only_when_its_position_is_known_that_well() {
        let photos = [
            photo(Some(0.4), 100.0, "a"),
            photo(Some(0.4), 5_000.0, "a"),
            photo(Some(300.0), 100.0, "b"),
            photo(None, 100.0, "b"),
        ];
        let s = summarize(&photos);
        let of = |name: &str| (s.metrics[name], s.support[name]);
        assert_eq!(of("within_1km"), (1.0 / 3.0, 3)); // the second is known to 5 km only
        assert_eq!(of("within_25km"), (0.5, 4));
        assert_eq!(of("within_750km"), (0.75, 4));
        assert_eq!(of("country"), (0.75, 4));
        assert_eq!(of("a: within_25km"), (1.0, 2));
        assert_eq!(of("b: country"), (0.5, 2));
        assert_eq!((s.cost_usd, s.cost_per_solved_usd), (Some(2.0), Some(1.0)));
        assert!(!s.metrics.contains_key("reasoning"));
        let unpriced = Photo { cost_usd: None, ..photos[0].clone() };
        assert_eq!(summarize(&[unpriced, photos[1].clone()]).cost_usd, None);
    }

    #[test]
    fn geo021_the_gate_allows_a_small_drop_and_ignores_thin_tags() {
        let with = |within: f64, tag: f64, n: i64| Summary {
            photos: 20,
            metrics: [("within_25km".to_owned(), within), ("a: country".to_owned(), tag)].into(),
            support: [("within_25km".to_owned(), 20), ("a: country".to_owned(), n)].into(),
            ..Summary::default()
        };
        let base = with(0.5, 0.9, 5);
        assert_eq!(gate(&with(0.45, 0.9, 5), Some(&base)), Vec::<String>::new());
        assert_eq!(
            gate(&with(0.40, 0.5, 4), Some(&base)),
            ["within_25km dropped 0.100 from the baseline (0.500 -> 0.400)"]
        );
        assert_eq!(gate(&with(0.5, 0.5, 5), Some(&base)).len(), 1);
        assert_eq!(gate(&with(0.0, 0.0, 5), None), Vec::<String>::new());
        let mut judged = base.clone();
        judged.metrics.insert("reasoning".to_owned(), 0.8);
        assert_eq!(gate(&base, Some(&judged)), Vec::<String>::new());
        let broken = Summary { errors: 1, ..base.clone() };
        assert_eq!(gate(&broken, Some(&base)), ["1 of 20 photos could not be scored"]);
    }

    #[test]
    fn geo021_only_runs_with_the_same_setup_compare() {
        let base = Setup { corpus: "c".to_owned(), max_rounds: 8, ..Setup::default() };
        assert_eq!(incomparable(&Setup { off: vec!["leads".to_owned()], ..base.clone() }, &base), None);
        let differs = |now: Setup| incomparable(&now, &base).unwrap();
        assert_eq!(differs(Setup { corpus: "d".to_owned(), ..base.clone() }), "another corpus");
        assert_eq!(differs(Setup { max_rounds: 4, ..base.clone() }), "another budget");
        assert_eq!(differs(Setup { outside_tools: true, ..base.clone() }), "another outside-tools setting");
    }

    #[test]
    fn geo021_a_baseline_reads_back_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline.json");
        assert_eq!(read_baseline(&path), Ok(None));
        let summary = Summary {
            model: "m".to_owned(),
            cost_usd: Some(0.1),
            ..summarize(&[photo(Some(1.0), 9.0, "a")])
        };
        write_baseline(&path, &summary).unwrap();
        assert_eq!(read_baseline(&path), Ok(Some(summary)));
        std::fs::write(&path, "{}").unwrap();
        assert!(read_baseline(&path).is_err());
    }
}
