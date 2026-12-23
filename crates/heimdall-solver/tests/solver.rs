//! The constraint solver (13 §4.1, GEO-012): the Python tests of `tests/unit/test_geoint_solver.py`
//! redone (card R12). Golden cases for every constraint kind alone and combined, the antimeridian
//! and the poles, conflicts, weights, the score breakdown, determinism and speed. Offline, on the
//! bundled layers.
#![allow(clippy::unwrap_used)]

use heimdall_geoint_types::vocab::{CONSTRAINT_KINDS, ISO_ALPHA2};
use heimdall_geoint_types::{CandidateView, ClueView, SolverFacts};
use heimdall_solver::geos::{Geom, Geometry};
use heimdall_solver::{
    Layers, Options, Solution, SolverError, clear_cache, geodesic_circle, layers, lon_lat_bbox, solve,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

const NOW: &str = "2026-12-18T00:00:00Z";

/// lon, lat
const PLACES: [(&str, f64, f64); 21] = [
    ("warsaw", 21.01, 52.23),
    ("berlin", 13.40, 52.52),
    ("london", -0.13, 51.51),
    ("paris", 2.35, 48.86),
    ("hongkong", 114.17, 22.30),
    ("shenzhen", 114.06, 22.62),
    ("atlantic", -30.0, 30.0),
    ("sahara", 5.0, 25.0),
    ("manaus", -60.02, -3.12),
    ("suva", 178.44, -18.14),
    ("taveuni", -179.95, -16.85),
    ("uelen", -169.80, 66.16),
    ("southpole", 0.0, -90.0),
    ("northpole", 0.0, 90.0),
    ("longyearbyen", 15.65, 78.22),
    ("tromso", 18.96, 69.65),
    ("capetown", 18.42, -33.92),
    ("simferopol", 34.10, 44.95),
    ("cayenne", -52.33, 4.93),
    ("monaco", 7.42, 43.735),
    ("tokyo", 139.69, 35.69),
];

fn clue_with(n: u32, constraints: &[Value], status: &str, confidence: f64) -> ClueView {
    serde_json::from_value(json!({
        "id": format!("C{n:02}"),
        "investigation_id": "I",
        "frame_sha256": null,
        "type": "other",
        "value": {},
        "summary": "",
        "bbox": null,
        "origin": if status == "accepted" { "operator" } else { "ai" },
        "status": status,
        "confidence": confidence,
        "constraints": constraints,
        "skill": null,
        "run_id": null,
        "evidence_sha256": null,
        "ai_meta": null,
        "created_at": NOW,
        "decided_at": null,
    }))
    .unwrap()
}

fn clue(n: u32, constraints: &[Value]) -> ClueView {
    clue_with(n, constraints, "accepted", 0.9)
}

fn c(kind: &str, value: Value) -> Value {
    json!({"kind": kind, "value": value})
}

fn cand_full(name: &str, geom: Value, radius: Option<f64>, extra: Value) -> CandidateView {
    let mut base = json!({
        "id": name,
        "investigation_id": "I",
        "geom": geom,
        "radius_m": radius,
        "label": name,
        "reasoning": "",
        "rank": null,
        "score": null,
        "score_parts": {},
        "confidence": 0.5,
        "status": "proposed",
        "eliminated_by": null,
        "supports": [],
        "contradicts": [],
        "origin": "ai",
        "run_id": null,
        "ai_meta": null,
        "entity_id": null,
        "created_at": NOW,
        "decided_at": null,
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    serde_json::from_value(base).unwrap()
}

fn point(lon: f64, lat: f64) -> Value {
    json!({"type": "Point", "coordinates": [lon, lat]})
}

fn cand_at(name: &str, lon: f64, lat: f64) -> CandidateView {
    cand_full(name, point(lon, lat), None, json!({}))
}

fn cand_r(name: &str, lon: f64, lat: f64, radius: f64) -> CandidateView {
    cand_full(name, point(lon, lat), Some(radius), json!({}))
}

fn cand_x(name: &str, lon: f64, lat: f64, extra: Value) -> CandidateView {
    cand_full(name, point(lon, lat), None, extra)
}

fn cand_area(name: &str, geom: Value) -> CandidateView {
    cand_full(name, geom, None, json!({}))
}

fn place(name: &str) -> CandidateView {
    let (_, lon, lat) = PLACES.iter().find(|p| p.0 == name).unwrap();
    cand_at(name, *lon, *lat)
}

fn places(names: &[&str]) -> Vec<CandidateView> {
    if names.is_empty() {
        PLACES.iter().map(|p| place(p.0)).collect()
    } else {
        names.iter().map(|n| place(n)).collect()
    }
}

fn all() -> Vec<CandidateView> {
    places(&[])
}

fn run(clues: &[ClueView], cands: &[CandidateView]) -> Solution {
    solve(clues, cands, None, None, &Options::default()).unwrap()
}

fn run_with(clues: &[ClueView], cands: &[CandidateView], facts: Value) -> Solution {
    let facts: SolverFacts = serde_json::from_value(facts).unwrap();
    solve(clues, cands, Some(&facts), None, &Options::default()).unwrap()
}

fn run_opt(clues: &[ClueView], cands: &[CandidateView], options: Options) -> Solution {
    solve(clues, cands, None, None, &options).unwrap()
}

fn kept(sol: &Solution) -> BTreeSet<String> {
    sol.scores.iter().filter(|s| s.eliminated_by.is_none()).map(|s| s.id.clone()).collect()
}

fn gone(sol: &Solution) -> BTreeMap<String, String> {
    sol.scores.iter().filter_map(|s| s.eliminated_by.clone().map(|e| (s.id.clone(), e))).collect()
}

fn roles(sol: &Solution) -> BTreeMap<String, String> {
    sol.summary.constraints.iter().map(|c| (c.reference.clone(), c.role.as_str().to_owned())).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn map(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

fn boxed(west: f64, south: f64, east: f64, north: f64) -> Value {
    json!({"type": "Polygon", "coordinates": [[[west, south], [east, south], [east, north], [west, north], [west, south]]]})
}

fn approx(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs()
}

fn bbox(sol: &Solution) -> Vec<f64> {
    sol.summary.space.bbox.clone().unwrap()
}

fn drawn(sol: &Solution) -> Geometry {
    let parts: Vec<Geometry> =
        sol.space.as_ref().unwrap().iter().map(|g| Geom::clone(g.as_ref()).unwrap()).collect();
    Geometry::create_multipolygon(parts).unwrap()
}

fn pt(lon: f64, lat: f64) -> Geometry {
    Geometry::new_from_wkt(&format!("POINT ({lon} {lat})")).unwrap()
}

fn sol_time(sol: &Solution) -> (Option<String>, Option<String>) {
    let t = sol.summary.time.as_ref().unwrap();
    let iso = |d: &Option<heimdall_geoint_types::PyDateTime>| {
        d.map(|d| {
            let u = d.utc();
            // datetime.isoformat() of an aware UTC time
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
                u.year(),
                u.month() as u8,
                u.day(),
                u.hour(),
                u.minute(),
                u.second()
            )
        })
    };
    (iso(&t.earliest), iso(&t.latest))
}

fn pair(a: &str, b: &str) -> (Option<String>, Option<String>) {
    (Some(a.to_owned()), Some(b.to_owned()))
}

// ---------- the bundled layers ----------

#[test]
fn geo012_layers_match_their_recorded_hashes_and_cover_every_iso_code() {
    let lay = layers().unwrap();
    let all_codes: BTreeSet<String> = lay.codes.iter().flatten().cloned().collect();
    assert_eq!(all_codes, ISO_ALPHA2.iter().map(|s| (*s).to_owned()).collect());
    let iso: BTreeSet<String> = ISO_ALPHA2.iter().map(|s| (*s).to_owned()).collect();
    assert!(lay.left.is_subset(&iso) && lay.left.len() < iso.len());
    assert!(["GB", "JP", "AU", "IN", "ZA"].iter().all(|c| lay.left.contains(*c)));
    assert!(!["US", "FR", "CN", "RU", "BR"].iter().any(|c| lay.left.contains(*c)));
    let biomes = |t: &heimdall_solver::Tier| t.biome_of.iter().copied().collect::<BTreeSet<_>>();
    assert_eq!(biomes(&lay.fine), (1..=14).collect());
    assert_eq!(biomes(&lay.coarse), (1..=14).collect());
    for source in lay.manifest["sources"].as_object().unwrap().values() {
        assert!(["Public domain", "CC BY 4.0"].contains(&source["licence"].as_str().unwrap()));
        assert_eq!(source["sha256"].as_str().unwrap().len(), 64);
    }
    let total: u64 = ["countries", "countries_coarse", "biomes", "biomes_coarse"]
        .iter()
        .map(|n| lay.manifest[n]["bytes"].as_u64().unwrap())
        .sum();
    assert!(total < 30_000_000); // the bundle stays well under the 30 MB the plan allows
}

#[test]
fn geo012_a_changed_layer_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = format!("{}/data", env!("CARGO_MANIFEST_DIR"));
    for f in std::fs::read_dir(&data).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), dir.path().join(f.file_name())).unwrap();
    }
    assert!(Layers::load_dir(dir.path()).is_ok());
    std::fs::write(dir.path().join("biomes_coarse.wkb.gz"), b"not the layer").unwrap();
    match Layers::load_dir(dir.path()) {
        Err(SolverError::Data(why)) => assert!(why.contains("biomes_coarse"), "{why}"),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("a changed layer was read"),
    }
}

#[test]
fn geo012_every_kind_of_13_5_4_is_handled() {
    let examples: Vec<(&str, Value)> = vec![
        ("country_in", json!(["PL"])),
        ("country_not_in", json!(["PL"])),
        ("within", boxed(20.0, 52.0, 22.0, 53.0)),
        ("not_within", boxed(20.0, 52.0, 22.0, 53.0)),
        ("lat_band", json!([50, 55])),
        ("biome", json!([4])),
        ("near_feature", json!({"tags": {"amenity": "place_of_worship"}})),
        (
            "sun",
            json!({"azimuth_deg": 180, "time_from": "2024-06-20T10:00:00Z", "time_to": "2024-06-20T14:00:00Z"}),
        ),
        ("driving_side", json!("right")),
        ("time_range", json!({"earliest": "2024-06-01T00:00:00Z"})),
        ("viewpoint", json!({"point": [21.01, 52.23], "heading_deg": 90})),
    ];
    let kinds: BTreeSet<&str> = examples.iter().map(|e| e.0).collect();
    assert_eq!(kinds, CONSTRAINT_KINDS.iter().copied().collect());
    for (n, (kind, value)) in examples.into_iter().enumerate() {
        let sol = run(&[clue(n as u32, &[c(kind, value)])], &places(&["warsaw"]));
        let [con] = sol.summary.constraints.as_slice() else { panic!("{kind}") };
        assert_eq!(con.kind, kind);
        let want = if kind == "near_feature" { "unresolved" } else { "enforced" };
        assert_eq!(con.role.as_str(), want, "{kind}");
    }
}

// ---------- each kind alone ----------

#[test]
fn geo012_no_constraints_ranks_everything_and_leaves_the_world_open() {
    let sol = run(&[], &places(&["warsaw", "berlin"]));
    assert!(sol.space.is_none() && sol.space_geojson().unwrap().is_none());
    assert!(!sol.summary.space.constrained && !sol.summary.space.empty);
    assert_eq!(kept(&sol), set(&["warsaw", "berlin"]));
    assert_eq!(sol.summary.text, "ranked 2 candidates; none eliminated");
    let want: BTreeMap<String, Vec<String>> =
        [("berlin".to_owned(), vec!["DE".to_owned()]), ("warsaw".to_owned(), vec!["PL".to_owned()])].into();
    assert_eq!(sol.countries, want);
}

#[test]
fn geo012_country_in() {
    let sol = run(&[clue(1, &[c("country_in", json!(["PL", "CZ"]))])], &all());
    assert_eq!(kept(&sol), set(&["warsaw"]));
    assert_eq!(gone(&sol)["berlin"], "C01#0:country_in");
    assert_eq!(gone(&sol)["atlantic"], "C01#0:country_in"); // the open sea is in no country
    assert_eq!(sol.summary.space.countries, Some(vec!["CZ".to_owned(), "PL".to_owned()]));
    assert!(approx(sol.summary.space.area_km2.unwrap(), 312_000.0 + 78_900.0, 0.03));
    for (got, want) in bbox(&sol).iter().zip([12.09, 48.55, 24.15, 54.84]) {
        assert!((got - want).abs() <= 0.1);
    }
}

#[test]
fn geo012_country_not_in() {
    let sol = run(&[clue(1, &[c("country_not_in", json!(["PL", "DE"]))])], &all());
    assert_eq!(gone(&sol), map(&[("warsaw", "C01#0:country_not_in"), ("berlin", "C01#0:country_not_in")]));
    assert!(kept(&sol).contains("atlantic") && kept(&sol).contains("northpole")); // excluding countries leaves the seas
    assert_eq!(sol.summary.space.country_count, Some(ISO_ALPHA2.len() as i64 - 2));
    assert_eq!(sol.summary.space.countries, None);
}

#[test]
fn geo012_driving_side() {
    let left = run(&[clue(1, &[c("driving_side", json!("left"))])], &all());
    assert_eq!(kept(&left), set(&["london", "hongkong", "suva", "taveuni", "capetown", "tokyo"]));
    assert_eq!(gone(&left)["shenzhen"], "C01#0:driving_side");
    let right = run(&[clue(1, &[c("driving_side", json!("right"))])], &all());
    assert_eq!(gone(&right).keys().cloned().collect::<BTreeSet<_>>(), kept(&left));
    assert!(kept(&right).contains("atlantic"));
}

#[test]
fn geo012_within_and_not_within() {
    let mazovia = boxed(19.5, 51.5, 22.5, 53.0);
    let inside = run(&[clue(1, &[c("within", mazovia.clone())])], &all());
    assert_eq!(kept(&inside), set(&["warsaw"]));
    assert_eq!(gone(&inside)["berlin"], "C01#0:within");
    assert_eq!(bbox(&inside), vec![19.5, 51.5, 22.5, 53.0]);
    assert_eq!(inside.summary.space.countries, Some(vec!["PL".to_owned()]));
    let outside = run(&[clue(1, &[c("not_within", mazovia.clone())])], &all());
    assert_eq!(gone(&outside), map(&[("warsaw", "C01#0:not_within")]));
    // A candidate whose radius reaches into the area stays for `within`, and one whose radius
    // reaches out of it stays for `not_within`.
    let near = [cand_r("edge", 19.4, 52.0, 20_000.0), cand_r("far", 19.0, 52.0, 20_000.0)];
    assert_eq!(kept(&run(&[clue(1, &[c("within", mazovia.clone())])], &near)), set(&["edge"]));
    let wide = [cand_r("wide", 21.0, 52.2, 150_000.0), cand_r("tight", 21.0, 52.2, 1_000.0)];
    assert_eq!(kept(&run(&[clue(1, &[c("not_within", mazovia)])], &wide)), set(&["wide"]));
}

#[test]
fn geo012_lat_band() {
    let sol = run(&[clue(1, &[c("lat_band", json!([45, 55]))])], &all());
    assert_eq!(kept(&sol), set(&["warsaw", "berlin", "london", "paris"]));
    assert_eq!(gone(&sol)["simferopol"], "C01#0:lat_band"); // 44.95 N
    for (got, want) in bbox(&sol).iter().zip([-180.0, 45.0, 180.0, 55.0]) {
        assert!((got - want).abs() <= 1e-4);
    }
    let edge = run(&[clue(1, &[c("lat_band", json!([45, 55]))])], &[cand_r("s", 34.1, 44.95, 10_000.0)]);
    assert!(!kept(&edge).is_empty());
}

#[test]
fn geo012_biome() {
    let desert = run(&[clue(1, &[c("biome", json!([13]))])], &all());
    assert_eq!(kept(&desert), set(&["sahara"]));
    assert_eq!(gone(&desert)["manaus"], "C01#0:biome");
    let rainforest = run(&[clue(1, &[c("biome", json!([1]))])], &all());
    assert!(set(&["manaus", "cayenne", "suva", "hongkong"]).is_subset(&kept(&rainforest)));
    assert!(set(&["sahara", "warsaw", "tromso", "atlantic"]).is_disjoint(&kept(&rainforest)));
    let both = run(&[clue(1, &[c("biome", json!([1, 13]))])], &all());
    assert_eq!(kept(&both), kept(&desert).union(&kept(&rainforest)).cloned().collect());
}

fn church() -> Value {
    json!({"tags": {"amenity": "place_of_worship"}, "distance_m": 200.0})
}

#[test]
fn geo012_near_feature_waits_for_hits_then_uses_them() {
    let cands = vec![
        cand_at("by-the-church", 21.0130, 52.2300), // about 60 m from the hit
        cand_at("across-town", 21.05, 52.25),
        place("berlin"), // outside the searched area: nothing is known there
    ];
    let cl = clue(1, &[c("near_feature", church())]);
    let waiting = run(std::slice::from_ref(&cl), &cands);
    assert_eq!(roles(&waiting), map(&[("C01#0", "unresolved")]));
    assert_eq!(kept(&waiting).len(), 3);
    assert!(!waiting.summary.space.constrained);

    let hits =
        json!({"value": church(), "searched": boxed(20.8, 52.1, 21.3, 52.4), "points": [[21.0122, 52.2297]]});
    let found = run_with(std::slice::from_ref(&cl), &cands, json!({"near_feature": [hits]}));
    assert_eq!(roles(&found), map(&[("C01#0", "enforced")]));
    assert_eq!(gone(&found), map(&[("across-town", "C01#0:near_feature")]));
    // The space: 200 m around the hit, plus everything outside the searched area.
    let space = drawn(&found);
    assert!(space.contains(&pt(21.0125, 52.2298)).unwrap() && space.contains(&pt(13.4, 52.5)).unwrap());
    assert!(!space.contains(&pt(21.05, 52.25)).unwrap());

    // Two searches of the same feature add up; a search cut short rules nothing out.
    let second = json!({"value": church(), "searched": boxed(21.3, 52.1, 21.8, 52.4), "points": []});
    let mut more = cands.clone();
    more.push(cand_at("east", 21.5, 52.2));
    let both = run_with(std::slice::from_ref(&cl), &more, json!({"near_feature": [hits, second]}));
    assert_eq!(gone(&both).keys().cloned().collect::<BTreeSet<_>>(), set(&["across-town", "east"]));
    let mut cut_hits = hits.clone();
    cut_hits["truncated"] = json!(true);
    let cut = run_with(std::slice::from_ref(&cl), &cands, json!({"near_feature": [cut_hits]}));
    assert_eq!(roles(&cut), map(&[("C01#0", "unresolved")]));
    assert!(gone(&cut).is_empty());
    // Hits for another feature don't answer this one.
    let mut other = hits.clone();
    other["value"] = json!({"tags": {"railway": "station"}});
    let sol = run_with(std::slice::from_ref(&cl), &cands, json!({"near_feature": [other]}));
    assert_eq!(roles(&sol), map(&[("C01#0", "unresolved")]));
}

#[test]
fn geo012_viewpoint() {
    let v = c("viewpoint", json!({"point": [21.01, 52.23], "heading_deg": 90, "fov_deg": 60}));
    let mut cands = places(&["warsaw", "berlin"]);
    cands.push(cand_at("praga", 21.04, 52.25));
    let sol = run(&[clue(1, &[v])], &cands);
    assert_eq!(kept(&sol), set(&["warsaw"])); // praga is 3 km away, beyond the 1 km a viewpoint allows
    assert_eq!(gone(&sol)["praga"], "C01#0:viewpoint");
    assert!(approx(sol.summary.space.area_km2.unwrap(), std::f64::consts::PI, 0.05)); // a 1 km circle
}

#[test]
fn geo012_sun_needs_a_time_window() {
    // 2024-06-21 23:00 UTC: the midnight sun stands due north over Tromso (azimuth 3, elevation 3).
    let (az, el) =
        heimdall_imaging::solar::sun_position(69.65, 18.96, time::macros::datetime!(2024-06-21 23:00 UTC));
    assert!((az - 3.2).abs() <= 0.2 && (el - 3.1).abs() <= 0.2);
    let sun = json!({"azimuth_deg": 3.0, "tolerance_deg": 5.0});
    let no_window = run(&[clue(1, &[c("sun", sun.clone())])], &all());
    assert_eq!(roles(&no_window), map(&[("C01#0", "unresolved")]));
    assert!(gone(&no_window).is_empty());

    let mut windowed = sun.clone();
    windowed["time_from"] = json!("2024-06-21T22:45:00Z");
    windowed["time_to"] = json!("2024-06-21T23:15:00Z");
    let north = run(&[clue(1, &[c("sun", windowed.clone())])], &all());
    assert_eq!(kept(&north), set(&["tromso", "longyearbyen"])); // where the sun is up and in the north
    assert_eq!(gone(&north)["capetown"], "C01#0:sun");
    let mut low = windowed.clone();
    low["elevation_deg"] = json!(3.0);
    assert_eq!(kept(&run(&[clue(1, &[c("sun", low)])], &all())), set(&["tromso"])); // at Longyearbyen it stands 12 degrees up

    // The window can come from a time_range clue instead.
    let ranged = run(
        &[
            clue(1, &[c("sun", sun)]),
            clue(
                2,
                &[c(
                    "time_range",
                    json!({"earliest": "2024-06-21T22:45:00Z", "latest": "2024-06-21T23:15:00Z"}),
                )],
            ),
        ],
        &all(),
    );
    assert_eq!(roles(&ranged), map(&[("C01#0", "enforced"), ("C02#0", "enforced")]));
    assert_eq!(kept(&ranged), kept(&north));
    assert_eq!(sol_time(&ranged), pair("2024-06-21T22:45:00+00:00", "2024-06-21T23:15:00+00:00"));
}

#[test]
fn geo012_sun_between_samples_and_over_a_long_window() {
    // A narrow tolerance that no 5-minute sample hits exactly still matches: samples straddle it.
    let (az, el) =
        heimdall_imaging::solar::sun_position(48.86, 2.35, time::macros::datetime!(2024-03-20 12:02:30 UTC));
    let r2 = |x: f64| (x * 100.0).round() / 100.0;
    let sun = json!({"azimuth_deg": r2(az), "elevation_deg": r2(el), "tolerance_deg": 0.05,
                     "time_from": "2024-03-20T00:00:00Z", "time_to": "2024-03-21T00:00:00Z"});
    let sol = run(&[clue(1, &[c("sun", sun)])], &places(&["paris", "warsaw", "tokyo"]));
    assert_eq!(kept(&sol), set(&["paris"]));
    // Over a season the same low noon sun fits Paris in winter but never Cape Town or Manaus.
    let winter = json!({"azimuth_deg": 180.0, "elevation_deg": 18.0, "tolerance_deg": 2.0,
                        "time_from": "2023-11-01T00:00:00Z", "time_to": "2024-02-28T00:00:00Z"});
    let sol = run(&[clue(1, &[c("sun", winter)])], &places(&["paris", "capetown", "manaus"]));
    assert_eq!(kept(&sol), set(&["paris"]));
}

#[test]
fn geo012_time_range_narrows_time_not_place() {
    let a = clue(1, &[c("time_range", json!({"earliest": "2022-03-01T00:00:00Z"}))]);
    let b = clue(
        2,
        &[c("time_range", json!({"earliest": "2021-01-01T00:00:00", "latest": "2022-06-01T00:00:00+02:00"}))],
    );
    let sol = run(&[a.clone(), b.clone()], &all());
    assert_eq!(kept(&sol).len(), PLACES.len());
    assert!(!sol.summary.space.constrained);
    assert_eq!(sol_time(&sol), pair("2022-03-01T00:00:00+00:00", "2022-05-31T22:00:00+00:00"));
    // Ranges that leave no time are a conflict; the proposed one steps aside.
    let late = clue_with(3, &[c("time_range", json!({"earliest": "2023-01-01T00:00:00Z"}))], "proposed", 0.9);
    let sol = run(&[a.clone(), b.clone(), late], &places(&["warsaw"]));
    assert_eq!(roles(&sol)["C03#0"], "set_aside");
    let [conflict] = sol.summary.conflicts.as_slice() else { panic!() };
    assert_eq!((conflict.a.as_str(), conflict.b.as_str()), ("C02#0", "C03#0"));
    assert_eq!(conflict.what, heimdall_geoint_types::ConflictWhat::Time);
    assert_eq!(sol_time(&sol), pair("2022-03-01T00:00:00+00:00", "2022-05-31T22:00:00+00:00"));
    // Two accepted ones leave no time at all, and say so.
    let late_accepted = clue(3, &[c("time_range", json!({"earliest": "2023-01-01T00:00:00Z"}))]);
    let sol = run(&[a, b, late_accepted], &places(&["warsaw"]));
    assert!(sol.summary.time.as_ref().unwrap().empty);
    assert_eq!(kept(&sol), set(&["warsaw"]));
}

#[test]
fn geo012_a_sun_window_that_ends_before_it_starts_is_invalid_not_a_crash() {
    let backwards = c(
        "sun",
        json!({"azimuth_deg": 180, "time_from": "2024-07-02T00:00:00Z", "time_to": "2024-07-01T00:00:00"}),
    );
    let early = clue(1, &[c("time_range", json!({"earliest": "2024-06-01T00:00:00Z"}))]);
    let late = clue(2, &[c("time_range", json!({"latest": "2024-01-01T00:00:00Z"}))]);
    let sol = run(&[early.clone(), late.clone(), clue(3, &[backwards])], &places(&["warsaw"]));
    assert_eq!(roles(&sol)["C03#0"], "invalid");
    assert!(sol.summary.time.as_ref().unwrap().empty);
    // With no time left, a sun constraint that has its own window still tests candidates.
    let noon = c(
        "sun",
        json!({"azimuth_deg": 180, "time_from": "2024-07-01T00:00:00Z", "time_to": "2024-07-02T00:00:00Z"}),
    );
    let sol = run(&[early, late, clue(3, &[noon])], &places(&["warsaw"]));
    assert_eq!(roles(&sol)["C03#0"], "enforced");
    assert_eq!(kept(&sol), set(&["warsaw"]));
}

// ---------- the antimeridian and the poles ----------

fn fiji() -> Value {
    json!({"type": "Polygon", "coordinates": [[[177, -20], [-178, -20], [-178, -15], [177, -15], [177, -20]]]})
}

#[test]
fn geo012_within_across_the_antimeridian() {
    let sol = run(&[clue(1, &[c("within", fiji())])], &all());
    assert_eq!(kept(&sol), set(&["suva", "taveuni"])); // one on each side of the line
    assert_eq!(bbox(&sol), vec![177.0, -20.0, -178.0, -15.0]); // west > east: it crosses the line
    assert!(approx(sol.summary.space.area_km2.unwrap(), 294_700.0, 0.01)); // 5 degrees wide, not 355
    let geo = sol.space_geojson().unwrap().unwrap();
    let polys = geo["coordinates"].as_array().unwrap();
    assert_eq!(polys.len(), 2);
    for poly in polys {
        for ring in poly.as_array().unwrap() {
            for p in ring.as_array().unwrap() {
                let x = p[0].as_f64().unwrap();
                assert!((-180.0..=180.0).contains(&x));
            }
        }
    }
    let out = run(&[clue(1, &[c("not_within", fiji())])], &all());
    assert_eq!(gone(&out).keys().cloned().collect::<BTreeSet<_>>(), set(&["suva", "taveuni"]));
}

#[test]
fn geo012_candidates_and_features_across_the_antimeridian() {
    // A candidate's radius reaches over the line.
    let east_side = boxed(-180.0, -17.5, -179.0, -16.0);
    let near = [cand_r("west-of-line", 179.9, -16.8, 30_000.0), cand_r("too-far", 179.0, -16.8, 30_000.0)];
    assert_eq!(kept(&run(&[clue(1, &[c("within", east_side)])], &near)), set(&["west-of-line"]));
    // A feature hit 4 km away on the other side of the line still counts.
    let value = json!({"tags": {"man_made": "lighthouse"}, "distance_m": 5_000.0});
    let facts = json!({"near_feature": [{
        "value": value,
        "searched": {"type": "Polygon", "coordinates": [[[178, 65], [-178, 65], [-178, 67], [178, 67], [178, 65]]]},
        "points": [[-179.95, 66.0]],
    }]});
    let cands = [cand_at("just-west", 179.95, 66.0), cand_at("inland", 178.5, 66.0)];
    let sol = run_with(&[clue(1, &[c("near_feature", value)])], &cands, facts);
    assert_eq!(gone(&sol), map(&[("inland", "C01#0:near_feature")]));
    // Countries that straddle the line.
    assert_eq!(kept(&run(&[clue(1, &[c("country_in", json!(["FJ"]))])], &all())), set(&["suva", "taveuni"]));
    assert!(kept(&run(&[clue(1, &[c("country_in", json!(["RU"]))])], &all())).contains("uelen"));
    // An area candidate drawn across the line.
    let area = cand_area(
        "area",
        json!({"type": "Polygon", "coordinates": [[[179, -18], [-179, -18], [-179, -16], [179, -16], [179, -18]]]}),
    );
    assert_eq!(
        kept(&run(&[clue(1, &[c("country_in", json!(["FJ"]))])], std::slice::from_ref(&area))),
        set(&["area"])
    );
    assert!(kept(&run(&[clue(1, &[c("lat_band", json!([0, 10]))])], &[area])).is_empty());
}

fn rect(w: f64, s: f64, e: f64, n: f64) -> Arc<Geometry> {
    Arc::new(
        Geometry::new_from_wkt(&format!("POLYGON (({e} {s}, {e} {n}, {w} {n}, {w} {s}, {e} {s}))")).unwrap(),
    )
}

#[test]
fn geo012_bbox_takes_the_short_way_round() {
    let usa_and_japan = [rect(-125.0, 25.0, -66.0, 49.0), rect(129.0, 31.0, 146.0, 45.0)];
    assert_eq!(lon_lat_bbox(&usa_and_japan).unwrap(), Some([129.0, 25.0, -66.0, 49.0]));
    let near = [rect(10.0, 0.0, 20.0, 5.0), rect(30.0, 1.0, 40.0, 6.0)];
    assert_eq!(lon_lat_bbox(&near).unwrap(), Some([10.0, 0.0, 40.0, 6.0]));
    assert_eq!(lon_lat_bbox(&[]).unwrap(), None);
}

fn bounds(g: &Geometry) -> [f64; 4] {
    [g.get_x_min().unwrap(), g.get_y_min().unwrap(), g.get_x_max().unwrap(), g.get_y_max().unwrap()]
}

#[test]
fn geo012_circles_at_the_antimeridian_and_the_poles() {
    let km = 1000.0;
    let over_line = geodesic_circle(179.9, 0.0, 50.0 * km).unwrap();
    assert_eq!(over_line.get_type().unwrap(), "MultiPolygon");
    assert_eq!(over_line.get_num_geometries().unwrap(), 2);
    let b = bounds(&over_line);
    assert_eq!((b[0], b[2]), (-180.0, 180.0));
    assert!(over_line.contains(&pt(-179.8, 0.0)).unwrap() && over_line.contains(&pt(179.7, 0.0)).unwrap());
    let cap = geodesic_circle(40.0, 89.5, 100.0 * km).unwrap(); // holds the pole
    assert!(cap.is_valid().unwrap());
    for (got, want) in bounds(&cap).iter().zip([-180.0, 88.6, 180.0, 90.0]) {
        assert!((got - want).abs() <= 0.05);
    }
    assert!(cap.contains(&pt(-140.0, 89.9)).unwrap() && !cap.contains(&pt(40.0, 88.0)).unwrap());
    let south = geodesic_circle(0.0, -90.0, 500.0 * km).unwrap();
    assert!(south.is_valid().unwrap());
    for (got, want) in bounds(&south).iter().zip([-180.0, -90.0, 180.0, -85.5]) {
        assert!((got - want).abs() <= 0.05);
    }
    // The outline is drawn just outside the true circle.
    let small = geodesic_circle(21.0, 52.0, 10.0 * km).unwrap();
    assert!(small.contains(&pt(21.0, 52.0 + 9.99 / 111.195)).unwrap());
    assert!(!small.contains(&pt(21.0, 52.0 + 10.1 / 111.195)).unwrap());
}

#[test]
fn geo012_polar_cases() {
    let arctic = run(&[clue(1, &[c("lat_band", json!([75, 90]))])], &all());
    assert_eq!(kept(&arctic), set(&["longyearbyen", "northpole"]));
    for (got, want) in bbox(&arctic).iter().zip([-180.0, 75.0, 180.0, 90.0]) {
        assert!((got - want).abs() <= 1e-4);
    }
    let antarctic = run(&[clue(1, &[c("country_in", json!(["AQ"]))])], &all());
    assert_eq!(kept(&antarctic), set(&["southpole"]));
    assert_eq!(bbox(&antarctic)[1], -90.0);
    // Svalbard has its own code and counts as Norway too.
    for code in ["SJ", "NO"] {
        assert!(kept(&run(&[clue(1, &[c("country_in", json!([code]))])], &all())).contains("longyearbyen"));
    }
    // A candidate near the pole with a radius over it meets a band on the far side of the pole.
    let cands = [cand_r("near-pole", 0.0, 89.8, 60_000.0), cand_r("further", 0.0, 88.0, 60_000.0)];
    assert_eq!(
        kept(&run(&[clue(1, &[c("within", boxed(170.0, 89.0, 180.0, 90.0))])], &cands)),
        set(&["near-pole"])
    );
    // The south pole sits inside a cap drawn around it, and outside one drawn elsewhere.
    let v = c("viewpoint", json!({"point": [120.0, -89.999], "heading_deg": 0}));
    assert_eq!(kept(&run(&[clue(1, &[v])], &places(&["southpole", "capetown"]))), set(&["southpole"]));
}

// ---------- units with more than one code ----------

#[test]
fn geo012_places_that_count_for_more_than_one_country() {
    let only = |kind: &str, codes: &[&str]| {
        kept(&run(&[clue(1, &[c(kind, json!(codes))])], &places(&["simferopol", "cayenne", "monaco"])))
    };
    assert!(
        only("country_in", &["UA"]).contains("simferopol")
            && only("country_in", &["RU"]).contains("simferopol")
    );
    assert!(only("country_not_in", &["RU"]).contains("simferopol")); // still counts for UA
    assert!(!only("country_not_in", &["RU", "UA"]).contains("simferopol"));
    assert!(
        only("country_in", &["GF"]).contains("cayenne") && only("country_in", &["FR"]).contains("cayenne")
    );
    // The drawn space agrees: excluding RU leaves Crimea in, excluding both takes it out.
    let spot = pt(34.1, 44.95);
    let crimea = boxed(32.0, 44.0, 37.0, 46.5);
    let without_ru =
        run(&[clue(1, &[c("country_not_in", json!(["RU"]))]), clue(2, &[c("within", crimea.clone())])], &[]);
    assert!(drawn(&without_ru).contains(&spot).unwrap());
    assert_eq!(without_ru.summary.space.countries, Some(vec!["UA".to_owned()]));
    let without_both =
        run(&[clue(1, &[c("country_not_in", json!(["RU", "UA"]))]), clue(2, &[c("within", crimea)])], &[]);
    assert!(!drawn(&without_both).contains(&spot).unwrap());
}

#[test]
fn geo012_country_tolerance_keeps_candidates_on_the_border() {
    // Slubice (PL) faces Frankfurt (Oder) across the river: 14.56 E is Germany, a few hundred metres off.
    let frankfurt = [cand_at("frankfurt-oder", 14.545, 52.345)];
    let poland = [clue(1, &[c("country_in", json!(["PL"]))])];
    assert_eq!(kept(&run(&poland, &frankfurt)), set(&["frankfurt-oder"]));
    let strict = Options { country_tolerance_m: 0.0, ..Options::default() };
    assert!(kept(&run_opt(&poland, &frankfurt, strict)).is_empty());
    assert!(kept(&run(&poland, &places(&["berlin"]))).is_empty());
}

// ---------- conflicts ----------

fn conflicts(sol: &Solution) -> Vec<Value> {
    sol.summary.conflicts.iter().map(|c| serde_json::to_value(c).unwrap()).collect()
}

#[test]
fn geo012_accepted_constraints_that_leave_nowhere() {
    let a = clue(1, &[c("country_in", json!(["PL"]))]);
    let b = clue(2, &[c("country_in", json!(["DE"]))]);
    let sol = run(&[a, b], &places(&["warsaw", "berlin", "paris"]));
    assert!(sol.summary.space.empty && sol.summary.space.constrained);
    assert_eq!(conflicts(&sol), vec![json!({"a": "C01#0", "b": "C02#0", "what": "space", "pairwise": true})]);
    assert_eq!(roles(&sol), map(&[("C01#0", "enforced"), ("C02#0", "enforced")]));
    // Each candidate still names the one constraint it breaks.
    assert_eq!(
        gone(&sol),
        map(&[("warsaw", "C02#0:country_in"), ("berlin", "C01#0:country_in"), ("paris", "C01#0:country_in")])
    );
    assert!(sol.space.as_ref().unwrap().is_empty());
    assert_eq!(sol.space_geojson().unwrap(), Some(json!({"type": "MultiPolygon", "coordinates": []})));
    assert!(sol.summary.text.contains("1 conflict between constraints"));
}

#[test]
fn geo012_a_proposed_constraint_steps_aside_for_an_accepted_one() {
    let accepted = clue(2, &[c("country_in", json!(["PL"]))]);
    let proposed = clue_with(1, &[c("country_in", json!(["DE"]))], "proposed", 0.95);
    let sol = run(&[proposed.clone(), accepted], &places(&["warsaw", "berlin"]));
    assert_eq!(roles(&sol), map(&[("C02#0", "enforced"), ("C01#0", "set_aside")]));
    assert_eq!(kept(&sol), set(&["warsaw"]));
    assert_eq!(gone(&sol), map(&[("berlin", "C02#0:country_in")]));
    assert!(!sol.summary.space.empty);
    assert_eq!(sol.summary.space.countries, Some(vec!["PL".to_owned()]));
    let [conflict] = sol.summary.conflicts.as_slice() else { panic!() };
    assert_eq!((conflict.a.as_str(), conflict.b.as_str(), conflict.pairwise), ("C02#0", "C01#0", true));
    // Between two proposed ones, the more confident stands.
    let weaker = clue_with(3, &[c("country_in", json!(["PL"]))], "proposed", 0.8);
    let sol = run(&[proposed, weaker], &places(&["warsaw", "berlin"]));
    assert_eq!(roles(&sol), map(&[("C01#0", "enforced"), ("C03#0", "set_aside")]));
    assert_eq!(kept(&sol), set(&["berlin"]));
}

#[test]
fn geo012_a_conflict_that_takes_three() {
    let a = clue(1, &[c("country_in", json!(["FR", "DE"]))]);
    let b = clue(2, &[c("country_in", json!(["DE", "PL"]))]);
    let cc = clue(3, &[c("country_in", json!(["PL", "FR"]))]);
    let sol = run(&[a, b, cc], &places(&["warsaw", "berlin", "paris"]));
    assert_eq!(
        conflicts(&sol),
        vec![json!({"a": "C02#0", "b": "C03#0", "what": "space", "pairwise": false})]
    );
    assert!(sol.summary.space.empty);
}

#[test]
fn geo012_conflicts_between_different_kinds() {
    let poland = clue(1, &[c("country_in", json!(["PL"]))]);
    let sahara = clue_with(2, &[c("within", boxed(0.0, 20.0, 10.0, 30.0))], "proposed", 0.9);
    let tropics = clue_with(3, &[c("lat_band", json!([-10, 10]))], "proposed", 0.8);
    let left = clue_with(4, &[c("driving_side", json!("left"))], "proposed", 0.75);
    let sol = run(&[poland, sahara, tropics, left], &places(&["warsaw", "sahara"]));
    assert_eq!(
        roles(&sol),
        map(&[("C01#0", "enforced"), ("C02#0", "set_aside"), ("C03#0", "set_aside"), ("C04#0", "set_aside")])
    );
    let pairs: BTreeSet<(String, String)> =
        sol.summary.conflicts.iter().map(|c| (c.a.clone(), c.b.clone())).collect();
    let want: BTreeSet<(String, String)> = [("C01#0", "C02#0"), ("C01#0", "C03#0"), ("C01#0", "C04#0")]
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
    assert_eq!(pairs, want);
    assert_eq!(kept(&sol), set(&["warsaw"]));
}

#[test]
fn geo012_a_sliver_the_coarse_layers_lose_is_not_a_conflict() {
    // Monaco is 2 km2; the coarse outline misses most of it, the full one does not.
    let harbour = boxed(7.415, 43.73, 7.425, 43.74);
    let sol = run(
        &[clue(1, &[c("country_in", json!(["MC"]))]), clue(2, &[c("within", harbour)])],
        &places(&["monaco", "paris"]),
    );
    assert!(sol.summary.conflicts.is_empty() && !sol.summary.space.empty);
    assert_eq!(sol.summary.space.countries, Some(vec!["MC".to_owned()]));
    assert_eq!(kept(&sol), set(&["monaco"]));
    let area = sol.summary.space.area_km2.unwrap();
    assert!(0.0 < area && area < 2.0);
}

// ---------- weights, scores, ranking ----------

fn parts(sol: &Solution) -> BTreeMap<String, BTreeMap<String, f64>> {
    sol.scores.iter().map(|s| (s.id.clone(), s.score_parts.clone())).collect()
}

fn parts_of(support: f64, contradict: f64, soft: f64, confidence: f64, prior: f64) -> BTreeMap<String, f64> {
    [
        ("support", support),
        ("contradict", contradict),
        ("soft_constraints", soft),
        ("confidence", confidence),
        ("prior", prior),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), *v))
    .collect()
}

#[test]
fn geo012_proposed_constraints_weigh_less_than_accepted_ones() {
    let poland = c("country_in", json!(["PL"]));
    let cands = places(&["warsaw", "berlin"]);
    // Accepted: enforced whatever its confidence.
    assert_eq!(
        gone(&run(&[clue_with(1, std::slice::from_ref(&poland), "accepted", 0.1)], &cands)),
        map(&[("berlin", "C01#0:country_in")])
    );
    // Proposed and confident: enforced, and it comes back if the clue is rejected.
    let sure = run(&[clue_with(1, std::slice::from_ref(&poland), "proposed", 0.7)], &cands);
    assert_eq!(roles(&sure), map(&[("C01#0", "enforced")]));
    assert_eq!(gone(&sure), map(&[("berlin", "C01#0:country_in")]));
    assert!(gone(&run(&[clue_with(1, std::slice::from_ref(&poland), "rejected", 0.7)], &cands)).is_empty());
    assert!(
        run(&[clue_with(1, std::slice::from_ref(&poland), "rejected", 0.9)], &cands)
            .summary
            .constraints
            .is_empty()
    );
    // Proposed and unsure: soft. Nothing is eliminated; the candidate that breaks it scores lower.
    let unsure = run(&[clue_with(1, std::slice::from_ref(&poland), "proposed", 0.6)], &cands);
    assert_eq!(roles(&unsure), map(&[("C01#0", "soft")]));
    assert!(gone(&unsure).is_empty());
    let p = parts(&unsure);
    assert_eq!(p["berlin"]["soft_constraints"], -0.3);
    assert_eq!(p["warsaw"]["soft_constraints"], 0.0);
    let ranked: Vec<&str> = unsure.summary.ranked.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ranked, ["warsaw", "berlin"]);
    assert!(!unsure.summary.space.constrained); // a soft constraint doesn't shape the space
    // The threshold is an option.
    let lower = run_opt(
        &[clue_with(1, &[poland], "proposed", 0.6)],
        &cands,
        Options { enforce_min_confidence: 0.5, ..Options::default() },
    );
    assert_eq!(gone(&lower), map(&[("berlin", "C01#0:country_in")]));
}

#[test]
fn geo024_a_challenge_lowers_the_score_and_never_rules_out() {
    let clues = [clue(1, &[]), clue_with(2, &[], "rejected", 0.9), clue(3, &[])];
    let cands = [
        cand_x("warsaw", 21.01, 52.23, json!({"supports": ["C01"], "contradicts": ["C03"]})),
        cand_x("berlin", 13.40, 52.52, json!({})),
    ];
    let judge = |against: Value| {
        let challenge = |c: Value| json!({"candidate_id": "warsaw", "contradictions": c});
        let first = challenge(json!([{"weight": 1.0}]));
        run_with(&clues, &cands, json!({"challenges": [first, challenge(against)]}))
    };
    let part = |sol: &Solution| parts(sol)["warsaw"].get("challenge").copied();
    // The newest challenge counts. What rests on a rejected clue is void, and a clue that already
    // speaks against the candidate isn't counted twice.
    let sol = judge(json!([
        {"weight": 0.3}, {"clue_ids": ["C01"], "weight": 0.1}, {"clue_ids": ["C03", "C01"], "weight": 0.2},
        {"clue_ids": ["C02"], "weight": 0.8}, {"clue_ids": ["C03"], "weight": 0.8},
        {"clue_ids": ["gone"], "weight": 0.8},
    ]));
    assert_eq!(part(&sol), Some(-0.6));
    let scores: BTreeMap<&str, f64> = sol.scores.iter().map(|s| (s.id.as_str(), s.score.unwrap())).collect();
    assert_eq!(scores, [("warsaw", -0.1), ("berlin", 0.5)].into());
    assert!(gone(&sol).is_empty());
    assert!(!parts(&sol)["berlin"].contains_key("challenge"));
    // Capped, and gone when the newest challenge found nothing.
    assert_eq!(part(&judge(json!([{"weight": 0.8}, {"weight": 0.8}]))), Some(-1.0));
    assert_eq!(part(&judge(json!([]))), None);
}

#[test]
fn geo024_one_nobody_questioned_does_not_win_because_the_leader_was() {
    let cands = [
        cand_x("leader", 21.01, 52.23, json!({"supports": ["C01"]})),
        cand_x("second", 13.40, 52.52, json!({"supports": ["C02"]})),
        cand_x("third", 2.35, 48.85, json!({})),
    ];
    let clues = [clue(1, &[]), clue_with(2, &[], "proposed", 0.8)]; // 1.5, 0.9 and 0.5 before any challenge
    let ranked = |challenged: &[(&str, f64)]| -> Vec<String> {
        let of =
            |(id, weight): &(&str, f64)| json!({"candidate_id": id, "contradictions": [{"weight": weight}]});
        let facts = json!({"challenges": challenged.iter().map(of).collect::<Vec<_>>()});
        run_with(&clues, &cands, facts).summary.ranked.iter().map(|r| r.id.clone()).collect()
    };
    assert_eq!(ranked(&[("leader", 0.3)]), ["leader", "second", "third"]);
    assert_eq!(ranked(&[("leader", 0.8)]), ["leader", "second", "third"], "0.7 against an unchecked 0.9");
    // Once the runner-up was questioned too, the scores decide.
    assert_eq!(ranked(&[("leader", 0.8), ("second", 0.1)]), ["second", "leader", "third"]);
    assert_eq!(ranked(&[("leader", 1.0), ("second", 0.8)]), ["leader", "third", "second"]);
    // A questioned one that never led holds nothing back.
    assert_eq!(ranked(&[("second", 0.1)]), ["leader", "second", "third"]);
    assert_eq!(ranked(&[("third", 0.1)]), ["leader", "second", "third"]);
}

#[test]
fn geo012_score_parts_add_up_and_follow_13_4_1() {
    let clues = [
        clue(1, &[]),                                                     // accepted: counts 1
        clue_with(2, &[], "proposed", 0.8),                               // counts 0.5 x 0.8
        clue_with(3, &[], "rejected", 0.9),                               // counts nothing
        clue_with(4, &[c("country_in", json!(["DE"]))], "proposed", 0.4), // soft
    ];
    let cands = [
        cand_x(
            "warsaw",
            21.01,
            52.23,
            json!({"confidence": 0.6, "supports": ["C01", "C02", "C03", "C01"], "contradicts": ["C04"]}),
        ),
        cand_x(
            "berlin",
            13.40,
            52.52,
            json!({"confidence": 0.9, "supports": ["C02"], "contradicts": ["C01", "nope"]}),
        ),
        cand_x("paris", 2.35, 48.86, json!({"confidence": 0.2})),
    ];
    let prior: HashMap<String, f64> = [("paris".to_owned(), 1.0)].into();
    let sol = solve(&clues, &cands, None, Some(&prior), &Options::default()).unwrap();
    let p = parts(&sol);
    assert_eq!(p["warsaw"], parts_of(1.4, -0.2, 0.0, 0.6, 0.0));
    assert_eq!(p["berlin"], parts_of(0.4, -1.0, 0.0, 0.9, 0.0));
    assert_eq!(p["paris"], parts_of(0.0, 0.0, -0.2, 0.2, 0.0));
    for sc in &sol.scores {
        assert!((sc.score.unwrap() - sc.score_parts.values().sum::<f64>()).abs() <= 1e-9);
        assert_eq!(sc.score_parts.len(), 5);
    }
    let ranked: Vec<(&str, i64, f64)> =
        sol.summary.ranked.iter().map(|r| (r.id.as_str(), r.rank, r.score)).collect();
    assert_eq!(ranked, [("warsaw", 1, 1.8), ("berlin", 2, 0.3), ("paris", 3, 0.0)]);
    // The prior has a slot with weight 0 until GEO-018; with a weight it moves the ranking.
    let with_prior =
        solve(&clues, &cands, None, Some(&prior), &Options { w_prior: 2.0, ..Options::default() }).unwrap();
    assert_eq!(parts(&with_prior)["paris"]["prior"], 2.0);
    let ranked: Vec<&str> = with_prior.summary.ranked.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ranked, ["paris", "warsaw", "berlin"]);
}

#[test]
fn geo012_ties_and_decided_candidates() {
    let cands = [
        cand_at("b", 21.0, 52.0),
        cand_at("a", 21.0, 52.0),
        cand_x("c", 21.0, 52.0, json!({"confidence": 0.5, "supports": []})),
        cand_x("rejected", 21.0, 52.0, json!({"status": "rejected", "confidence": 1.0})),
        cand_x("confirmed", 21.0, 52.0, json!({"status": "confirmed", "confidence": 1.0})),
        cand_x("was-out", 13.4, 52.5, json!({"status": "eliminated", "eliminated_by": "C09#0:country_in"})),
    ];
    let sol = run(&[], &cands);
    // Equal scores rank by ID; the operator's decisions aren't ranked; a candidate nothing rules out
    // any more is back in play.
    let ranked: Vec<&str> = sol.summary.ranked.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ranked, ["a", "b", "c", "was-out"]);
    let ranks: BTreeMap<&str, Option<i64>> = sol.scores.iter().map(|s| (s.id.as_str(), s.rank)).collect();
    assert_eq!((ranks["rejected"], ranks["confirmed"], ranks["was-out"]), (None, None, Some(4)));
}

#[test]
fn geo012_every_elimination_names_one_constraint_and_one_clue() {
    let clues = [
        clue(1, &[c("driving_side", json!("right")), c("lat_band", json!([40, 60]))]),
        clue_with(2, &[c("biome", json!([4, 5]))], "proposed", 0.9),
        clue_with(3, &[c("country_not_in", json!(["DE"]))], "proposed", 0.75),
    ];
    let sol = run(&clues, &all());
    assert_eq!(kept(&sol), set(&["warsaw", "paris", "simferopol"]));
    let pattern = regex::Regex::new(r"^(C\d\d)#(\d+):([a-z_]+)$").unwrap();
    for sc in &sol.scores {
        let Some(by) = &sc.eliminated_by else { continue };
        let m = pattern.captures(by).unwrap();
        let clue = clues.iter().find(|cl| cl.id == m[1]).unwrap();
        assert!(CONSTRAINT_KINDS.contains(&&m[3]));
        assert_eq!(clue.constraints[m[2].parse::<usize>().unwrap()]["kind"], m[3]);
    }
    let listed: BTreeMap<&str, (&str, &str, &str)> = sol
        .summary
        .eliminated
        .iter()
        .map(|e| (e.id.as_str(), (e.by.as_str(), e.clue_id.as_str(), e.kind.as_str())))
        .collect();
    assert_eq!(listed["london"], ("C01#0", "C01", "driving_side"));
    assert_eq!(listed["manaus"], ("C01#1", "C01", "lat_band")); // the first enforced constraint it breaks
    assert_eq!(listed["berlin"], ("C03#0", "C03", "country_not_in"));
    assert!(sol.summary.text.starts_with(&format!(
        "eliminated {} of {} candidates: ",
        listed.len(),
        PLACES.len()
    )));
}

#[test]
fn geo012_an_unreadable_constraint_is_reported_and_skipped() {
    let broken = clue(
        1,
        &[
            c("country_in", json!(["Poland"])),
            json!({"kind": "teleport", "value": 1}),
            c("lat_band", json!([40, 60])),
        ],
    );
    let sol = run(&[broken], &places(&["warsaw", "manaus"]));
    assert_eq!(roles(&sol), map(&[("C01#0", "invalid"), ("C01#1", "invalid"), ("C01#2", "enforced")]));
    assert_eq!(gone(&sol), map(&[("manaus", "C01#2:lat_band")]));
}

#[test]
fn geo012_area_candidates() {
    let mazovia = cand_area("mazovia", boxed(19.5, 51.5, 22.5, 53.0));
    let straddles = cand_area("oder", boxed(14.0, 52.0, 15.0, 52.6)); // both sides of the German-Polish border
    let multi = cand_area(
        "two-islands",
        json!({"type": "MultiPolygon", "coordinates": [
            boxed(-0.5, 51.3, 0.2, 51.7)["coordinates"], boxed(2.2, 48.8, 2.5, 48.9)["coordinates"]]}),
    );
    let cands = [mazovia, straddles, multi];
    let one = |kind: &str, value: Value| kept(&run(&[clue(1, &[c(kind, value)])], &cands));
    assert_eq!(one("country_in", json!(["PL"])), set(&["mazovia", "oder"]));
    assert_eq!(one("country_not_in", json!(["PL"])), set(&["oder", "two-islands"]));
    assert_eq!(one("driving_side", json!("left")), set(&["two-islands"]));
    assert_eq!(one("lat_band", json!([52.9, 60])), set(&["mazovia"]));
    assert_eq!(one("not_within", boxed(19.0, 51.0, 23.0, 54.0)), set(&["oder", "two-islands"]));
    let sol = run(&[], &cands);
    let want: BTreeMap<String, Vec<String>> =
        [("mazovia", vec!["PL"]), ("oder", vec!["DE", "PL"]), ("two-islands", vec!["FR", "GB"])]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.into_iter().map(str::to_owned).collect()))
            .collect();
    assert_eq!(sol.countries, want);
}

// ---------- determinism, speed, output size ----------

/// A seeded stream (Python's `random.Random` isn't needed: any fixed set of candidates will do).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn many(n: usize, seed: u64) -> Vec<CandidateView> {
    let mut rng = Lcg(seed);
    (0..n)
        .map(|i| {
            let lon = rng.next() * 360.0 - 180.0;
            let lat = rng.next() * 135.0 - 60.0;
            let radius = [None, Some(500.0), Some(25_000.0)][(rng.next() * 3.0) as usize % 3];
            let confidence = (rng.next() * 100.0).round() / 100.0;
            cand_full(&format!("K{i:03}"), point(lon, lat), radius, json!({"confidence": confidence}))
        })
        .collect()
}

fn heavy() -> Vec<ClueView> {
    vec![
        clue(1, &[c("driving_side", json!("right"))]),
        clue(2, &[c("country_not_in", json!(["US", "CA", "MX"]))]),
        clue(3, &[c("biome", json!([4, 5, 8]))]),
        clue(4, &[c("lat_band", json!([35, 60]))]),
        clue_with(
            5,
            &[c("country_in", json!(["PL", "CZ", "SK", "UA", "BY", "LT", "DE", "RU"]))],
            "proposed",
            0.8,
        ),
        clue_with(6, &[c("country_in", json!(["FR"]))], "proposed", 0.75),
        clue_with(7, &[c("country_in", json!(["PL"]))], "proposed", 0.4),
        clue_with(
            8,
            &[c(
                "sun",
                json!({"azimuth_deg": 200, "tolerance_deg": 30, "time_from": "2024-05-01T08:00:00Z", "time_to": "2024-05-01T16:00:00Z"}),
            )],
            "proposed",
            0.5,
        ),
    ]
}

#[test]
fn geo012_the_same_input_always_gives_the_same_ranking() {
    let cands = many(60, 7);
    let first = run(&heavy(), &cands);
    let mut rng = Lcg(1);
    for _ in 0..3 {
        clear_cache();
        let mut clues = heavy();
        let mut shuffled = cands.clone();
        // Fisher-Yates with the seeded stream.
        for i in (1..clues.len()).rev() {
            clues.swap(i, (rng.next() * (i + 1) as f64) as usize);
        }
        for i in (1..shuffled.len()).rev() {
            shuffled.swap(i, (rng.next() * (i + 1) as f64) as usize);
        }
        let again = run(&clues, &shuffled);
        assert_eq!(again.summary.digest, first.summary.digest);
        assert_eq!(again.summary, first.summary);
        assert_eq!(again.scores, first.scores);
        assert_eq!(again.space_geojson().unwrap(), first.space_geojson().unwrap());
    }
    // A changed input changes the digest.
    assert_ne!(run(&heavy(), &cands[..cands.len() - 1]).summary.digest, first.summary.digest);
    let h = heavy();
    assert_ne!(run(&h[..h.len() - 1], &cands).summary.digest, first.summary.digest);
}

#[test]
fn geo012_200_candidates_in_under_a_second() {
    layers().unwrap(); // read once per process
    clear_cache();
    let cands = many(200, 7);
    let started = Instant::now();
    let sol = run(&heavy(), &cands);
    let took = started.elapsed().as_secs_f64();
    assert!(sol.summary.candidates == 200 && !sol.summary.eliminated.is_empty());
    // A debug build runs the Rust part unoptimised; the budget is the reference's second there too.
    assert!(took < 1.0, "{took:.2} s");
}

#[test]
fn geo012_the_drawn_space_stays_small_enough_to_send() {
    let right = [clue(1, &[c("driving_side", json!("right"))])];
    let sol = run(&right, &[]);
    let vertices: usize = sol.space.as_ref().unwrap().iter().map(|g| g.get_num_coordinates().unwrap()).sum();
    assert!(vertices <= Options::default().max_space_vertices);
    let geo = sol.space_geojson().unwrap().unwrap();
    assert_eq!(geo["type"], "MultiPolygon");
    assert!(serde_json::to_string(&geo).unwrap().len() < 1_000_000);
    assert!(approx(sol.summary.space.area_km2.unwrap(), 510e6 - 23.5e6, 0.02)); // the world minus the left-driving countries
    let tiny = run_opt(&right, &[], Options { max_space_vertices: 2_000, ..Options::default() });
    let vertices: usize = tiny.space.as_ref().unwrap().iter().map(|g| g.get_num_coordinates().unwrap()).sum();
    assert!(vertices <= 2_000);
}

#[test]
fn geo012_passes_run_in_parallel() {
    // The layers and kept passes are shared between threads, as the API and worker will use them.
    let handles: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                let sol = run(&[clue(1, &[c("country_in", json!(["PL"]))])], &many(20, i));
                sol.summary.digest
            })
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap().len(), 64);
    }
}

// ---------- combined ----------

/// A whole investigation, pinned: roles, conflicts, the space, each elimination and the ranking with
/// its score parts. The file is the Python solver's golden file; a change to the solver that moves any of it updates the file on purpose.
#[test]
fn geo012_golden_combined_case() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let text = std::fs::read_to_string(format!("{dir}/tests/fixtures/geoint_solver_golden.json")).unwrap();
    let golden: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(golden["version"], 1);
    let d = Options::default();
    let pinned = json!({
        "proposed_weight": d.proposed_weight, "enforce_min_confidence": d.enforce_min_confidence,
        "w_support": d.w_support, "w_contradict": d.w_contradict, "w_soft": d.w_soft,
        "w_confidence": d.w_confidence, "w_prior": d.w_prior, "country_tolerance_m": d.country_tolerance_m,
        "biome_tolerance_m": d.biome_tolerance_m, "viewpoint_radius_m": d.viewpoint_radius_m,
    });
    assert_eq!(golden["options"], pinned, "the golden case pins the defaults");
    let base_clue = serde_json::to_value(clue(0, &[])).unwrap();
    let clues: Vec<ClueView> = golden["clues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cl| {
            let mut v = base_clue.clone();
            for (k, x) in cl.as_object().unwrap() {
                v[k] = x.clone();
            }
            serde_json::from_value(v).unwrap()
        })
        .collect();
    let base_cand = serde_json::to_value(cand_at("x", 0.0, 0.0)).unwrap();
    let cands: Vec<CandidateView> = golden["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cd| {
            let mut v = base_cand.clone();
            for (k, x) in cd.as_object().unwrap() {
                v[k] = x.clone();
            }
            serde_json::from_value(v).unwrap()
        })
        .collect();
    let sol = run_with(&clues, &cands, golden["facts"].clone());
    let want = &golden["expect"];
    let as_map = |v: &Value| -> BTreeMap<String, String> {
        v.as_object().unwrap().iter().map(|(k, x)| (k.clone(), x.as_str().unwrap().to_owned())).collect()
    };
    assert_eq!(roles(&sol), as_map(&want["roles"]));
    assert_eq!(Value::Array(conflicts(&sol)), want["conflicts"]);
    assert_eq!(gone(&sol), as_map(&want["eliminated"]));
    let ranking: Vec<Value> = sol.summary.ranked.iter().map(|r| json!(r.id)).collect();
    assert_eq!(Value::Array(ranking), want["ranking"]);
    let ranked_parts: BTreeMap<String, BTreeMap<String, f64>> = sol
        .scores
        .iter()
        .filter(|s| s.rank.is_some())
        .map(|s| (s.id.clone(), s.score_parts.clone()))
        .collect();
    assert_eq!(serde_json::to_value(ranked_parts).unwrap(), want["score_parts"]);
    let scores: BTreeMap<String, f64> = sol.scores.iter().map(|s| (s.id.clone(), s.score.unwrap())).collect();
    assert_eq!(serde_json::to_value(scores).unwrap(), want["scores"]);
    assert_eq!(serde_json::to_value(&sol.summary.space).unwrap(), want["space"]);
    assert_eq!(sol.summary.text, want["text"].as_str().unwrap());
    let (a, b) = sol_time(&sol);
    assert_eq!(json!([a, b]), want["time"]);
    // Every kind of 13 §5.4 takes part.
    let kinds: BTreeSet<&str> = sol.summary.constraints.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, CONSTRAINT_KINDS.iter().copied().collect());
}
