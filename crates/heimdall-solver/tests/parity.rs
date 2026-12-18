//! Parity with the Python reference: every case `scripts/rust_parity/solver_fixtures.py` ran through
//! `heimdall.geoint.solver.solve` gives the same summary (digest included), scores, countries and
//! drawn space here, and the geometry helpers return the same coordinates.
#![allow(clippy::unwrap_used)]

use heimdall_geoint_types::{CandidateView, ClueView, SolverFacts};
use heimdall_solver::{Options, area_geometry, geodesic_circle, lon_lat_bbox, solve, to_geojson};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn options(given: &Value) -> Options {
    let mut o = Options::default();
    for (k, v) in given.as_object().unwrap() {
        let x = v.as_f64().unwrap();
        match k.as_str() {
            "proposed_weight" => o.proposed_weight = x,
            "enforce_min_confidence" => o.enforce_min_confidence = x,
            "w_support" => o.w_support = x,
            "w_contradict" => o.w_contradict = x,
            "w_soft" => o.w_soft = x,
            "w_confidence" => o.w_confidence = x,
            "w_prior" => o.w_prior = x,
            "country_tolerance_m" => o.country_tolerance_m = x,
            "biome_tolerance_m" => o.biome_tolerance_m = x,
            "viewpoint_radius_m" => o.viewpoint_radius_m = x,
            "max_space_vertices" => o.max_space_vertices = x as usize,
            other => panic!("unknown option {other}"),
        }
    }
    o
}

fn canonical(v: &Value) -> String {
    heimdall_core::canonical::canonical_json(v)
}

#[test]
fn defaults_match_python() {
    let d = &fixture("solve_cases.json")["defaults"];
    let o = Options::default();
    assert_eq!(options(d), o);
    assert_eq!(d.as_object().unwrap().len(), 11);
}

#[test]
fn every_python_pass_comes_out_the_same() {
    let doc = fixture("solve_cases.json");
    let mut failures = Vec::new();
    let mut near = 0;
    for case in doc["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let clues: Vec<ClueView> = serde_json::from_value(input["clues"].clone()).unwrap();
        let cands: Vec<CandidateView> = serde_json::from_value(input["candidates"].clone()).unwrap();
        let facts: Option<SolverFacts> =
            (!input["facts"].is_null()).then(|| serde_json::from_value(input["facts"].clone()).unwrap());
        let prior: Option<HashMap<String, f64>> =
            (!input["prior"].is_null()).then(|| serde_json::from_value(input["prior"].clone()).unwrap());
        heimdall_solver::clear_cache();
        let sol = solve(&clues, &cands, facts.as_ref(), prior.as_ref(), &options(&input["options"])).unwrap();
        let want = &case["expect"];
        let got_summary = serde_json::to_value(&sol.summary).unwrap();
        if canonical(&got_summary) != canonical(&want["summary"]) {
            failures.push(format!(
                "{name}: summary\n  got  {}\n  want {}",
                canonical(&got_summary),
                canonical(&want["summary"])
            ));
        }
        let got_scores = serde_json::to_value(&sol.scores).unwrap();
        if canonical(&got_scores) != canonical(&want["scores"]) {
            failures.push(format!("{name}: scores"));
        }
        if canonical(&serde_json::to_value(&sol.countries).unwrap()) != canonical(&want["countries"]) {
            failures.push(format!("{name}: countries"));
        }
        if let Err(why) = same_space(&sol, &want["space"]) {
            failures.push(format!("{name}: space: {why}"));
        } else if want["space"].is_object() && !exact_space(&sol, &want["space"]) {
            near += 1;
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
    // Most drawn spaces match to the bit; the rest hold a circle whose last digits went through
    // numpy's arcsin.
    assert!(near <= 30, "{near} drawn spaces only match within tolerance");
}

/// Same GeoJSON, to the bit.
fn exact_space(sol: &heimdall_solver::Solution, want: &Value) -> bool {
    let geo = sol.space_geojson().unwrap().unwrap();
    hex::encode(Sha256::digest(canonical(&geo))) == want["geojson_sha256"].as_str().unwrap()
}

/// The drawn space against the reference's: counts exactly, and the coordinates either to the bit
/// or, where the reference kept the GeoJSON, within 1e-9 degrees (see the generator).
fn same_space(sol: &heimdall_solver::Solution, want: &Value) -> Result<(), String> {
    let got = space_stats(sol);
    if want.is_null() || got.is_null() {
        return if want.is_null() && got.is_null() { Ok(()) } else { Err(format!("got {got}, want {want}")) };
    }
    for k in ["polygons", "vertices"] {
        if got[k] != want[k] {
            return Err(format!("{k}: got {}, want {}", got[k], want[k]));
        }
    }
    if got["geojson_sha256"] == want["geojson_sha256"] {
        return if canonical(&got) == canonical(&strip_geojson(want)) {
            Ok(())
        } else {
            Err(format!("got {got}, want {want}"))
        };
    }
    let Some(_) = want["geojson"].as_object() else {
        return Err("a large space differs and the reference kept only its hash".into());
    };
    close(&sol.space_geojson().unwrap().unwrap(), &want["geojson"], "$")?;
    close(&got["bounds"], &want["bounds"], "bounds")?;
    let (a, b) = (got["planar_area"].as_f64().unwrap(), want["planar_area"].as_f64().unwrap());
    if (a - b).abs() > 1e-9 * b.abs().max(1.0) {
        return Err(format!("planar area {a} against {b}"));
    }
    Ok(())
}

fn strip_geojson(v: &Value) -> Value {
    let mut v = v.clone();
    v.as_object_mut().unwrap().remove("geojson");
    v
}

/// Same structure, numbers within 1e-9.
fn close(a: &Value, b: &Value, at: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            if (x - y).abs() <= 1e-9 { Ok(()) } else { Err(format!("{at}: {x} against {y}")) }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().try_for_each(|(i, (p, q))| close(p, q, &format!("{at}[{i}]")))
        }
        (Value::Object(x), Value::Object(y)) if x.len() == y.len() => x.iter().try_for_each(|(k, p)| {
            close(p, y.get(k).ok_or(format!("{at}.{k} missing"))?, &format!("{at}.{k}"))
        }),
        _ if a == b => Ok(()),
        _ => Err(format!("{at}: {a} against {b}")),
    }
}

fn space_stats(sol: &heimdall_solver::Solution) -> Value {
    let Some(parts) = &sol.space else { return Value::Null };
    let geo = sol.space_geojson().unwrap().unwrap();
    let mut vertices = 0;
    let mut area = Vec::new();
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in parts {
        use heimdall_solver::geos::Geom;
        vertices += p.get_num_coordinates().unwrap();
        area.push(p.area().unwrap());
        b[0] = b[0].min(p.get_x_min().unwrap());
        b[1] = b[1].min(p.get_y_min().unwrap());
        b[2] = b[2].max(p.get_x_max().unwrap());
        b[3] = b[3].max(p.get_y_max().unwrap());
    }
    json!({
        "polygons": parts.len(),
        "vertices": vertices,
        "bounds": if parts.is_empty() { Value::Null } else { json!(b) },
        "planar_area": if parts.is_empty() { 0.0 } else { np_sum(&area) },
        "geojson_sha256": hex::encode(Sha256::digest(canonical(&geo))),
    })
}

fn np_sum(v: &[f64]) -> f64 {
    // numpy's pairwise sum, as the generator's `shapely.area(parts).sum()`.
    if v.len() < 8 {
        return v.iter().fold(-0.0, |a, b| a + b);
    }
    if v.len() <= 128 {
        let mut r = [0.0; 8];
        r.copy_from_slice(&v[..8]);
        let mut i = 8;
        while i < v.len() - v.len() % 8 {
            for j in 0..8 {
                r[j] += v[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        for x in &v[i..] {
            res += x;
        }
        return res;
    }
    let mut n2 = v.len() / 2;
    n2 -= n2 % 8;
    np_sum(&v[..n2]) + np_sum(&v[n2..])
}

#[test]
fn geometry_helpers_return_python_coordinates() {
    let doc = fixture("geometry.json");
    let mut failures = Vec::new();
    for c in doc["circles"].as_array().unwrap() {
        let (lon, lat, r) =
            (c["lon"].as_f64().unwrap(), c["lat"].as_f64().unwrap(), c["radius_m"].as_f64().unwrap());
        let got = to_geojson(&geodesic_circle(lon, lat, r).unwrap()).unwrap();
        // Within 1e-9 degrees: the reference's latitudes go through numpy's arcsin (see above).
        if let Err(why) = close(&got, &c["geometry"], "$") {
            failures.push(format!("circle {lon} {lat} {r}: {why}"));
        }
    }
    for a in doc["areas"].as_array().unwrap() {
        let got = to_geojson(&area_geometry(a["input"].as_object().unwrap()).unwrap()).unwrap();
        if canonical(&got) != canonical(&a["geometry"]) {
            failures.push(format!(
                "area {}\n  got  {}\n  want {}",
                a["input"],
                canonical(&got),
                canonical(&a["geometry"])
            ));
        }
    }
    for b in doc["bboxes"].as_array().unwrap() {
        let parts: Vec<Arc<heimdall_solver::geos::Geometry>> = b["boxes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let v: Vec<f64> = serde_json::from_value(p.clone()).unwrap();
                let wkt = format!(
                    "POLYGON (({x1} {y0}, {x1} {y1}, {x0} {y1}, {x0} {y0}, {x1} {y0}))",
                    x0 = v[0],
                    y0 = v[1],
                    x1 = v[2],
                    y1 = v[3]
                );
                Arc::new(heimdall_solver::geos::Geometry::new_from_wkt(&wkt).unwrap())
            })
            .collect();
        let got = lon_lat_bbox(&parts).unwrap();
        assert_eq!(serde_json::to_value(got).unwrap(), b["bbox"], "{}", b["boxes"]);
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}
