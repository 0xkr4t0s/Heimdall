//! Overpass QL for a `near_feature` constraint (13 §5.4), and the size of a search area: port of
//! `query.py`. Pure functions, no I/O (04 §3 rule 2), so the query text is fixed by a golden test.
//!
//! A `near_feature` names a main feature (its OSM tags) and up to five features that must co-occur,
//! each within its own `distance_m` of the main one. The query collects each feature over the area
//! into its own set, keeps the main features that have each co-occurring set within its distance,
//! and prints them with their tags and a centre point, one more than the cap so a cut list shows.
//! The main feature's own `distance_m` is not part of the query: it is the radius around a hit
//! within which the picture may have been taken, and it is returned with each hit.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::pyfloat::format_g;
use heimdall_adapter_sdk::{AdapterError, pystr};
use heimdall_geoint_types::NearFeatureValue;

pub const EARTH_RADIUS_KM: f64 = 6371.0088;
/// A polygon filter longer than this is refused; simplify it first.
pub const MAX_RING_POSITIONS: usize = 500;
/// OSM's own limit for keys and values.
pub const MAX_TAG_CHARS: usize = 255;

/// Where to search: a `[west, south, east, north]` box or one closed lon/lat ring.
#[derive(Debug, Clone, Copy)]
pub enum Area<'a> {
    Bbox([f64; 4]),
    Ring(&'a [Vec<f64>]),
}

/// A closed lon/lat ring for `[west, south, east, north]`.
pub fn bbox_ring([west, south, east, north]: [f64; 4]) -> Vec<Vec<f64>> {
    vec![vec![west, south], vec![east, south], vec![east, north], vec![west, north], vec![west, south]]
}

/// `math.radians`: CPython multiplies by `pi / 180`.
fn radians(x: f64) -> f64 {
    x * (std::f64::consts::PI / 180.0)
}

/// Area of a closed lon/lat ring on the sphere, in km² (Chamberlain and Duquette, 2007), with the
/// reference's operations in its order. Each position has at least two numbers.
pub fn ring_area_km2(ring: &[Vec<f64>]) -> f64 {
    let mut total = 0.0;
    for pair in ring.windows(2) {
        let (lon1, lat1, lon2, lat2) = (pair[0][0], pair[0][1], pair[1][0], pair[1][1]);
        total += radians(lon2 - lon1) * (2.0 + radians(lat1).sin() + radians(lat2).sin());
    }
    total.abs() * EARTH_RADIUS_KM.powf(2.0) / 2.0
}

/// `f"{value:.6f}"`.
fn num(value: f64) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        format!("{value:.6}")
    }
}

fn quote(text: &str) -> Result<String, AdapterError> {
    let head = pystr::repr(pystr::prefix(text, 40));
    if text.is_empty() || pystr::len(text) > MAX_TAG_CHARS {
        return Err(AdapterError::invalid_input(format!(
            "OSM tag keys and values are 1 to {MAX_TAG_CHARS} characters: {head}"
        )));
    }
    if text.chars().any(|c| u32::from(c) < 32) {
        return Err(AdapterError::invalid_input(format!("OSM tag {head} has a control character")));
    }
    Ok(format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// `["key"="value"]` per tag, `["key"]` for a key with any value; sorted (by code point, as Python
/// sorts), so the text is stable.
pub fn tag_filter(tags: &BTreeMap<String, Option<String>>) -> Result<String, AdapterError> {
    let mut out = String::new();
    for (key, value) in tags {
        match value {
            None => out += &format!("[{}]", quote(key)?),
            Some(value) => out += &format!("[{}={}]", quote(key)?, quote(value)?),
        }
    }
    Ok(out)
}

/// `(poly:"lat lon …")`: Overpass takes latitude first and one ring, without holes.
pub fn poly_filter(ring: &[Vec<f64>]) -> Result<String, AdapterError> {
    if ring.len() > MAX_RING_POSITIONS {
        return Err(AdapterError::invalid_input(format!(
            "the polygon has {} positions; at most {MAX_RING_POSITIONS}",
            ring.len()
        )));
    }
    let points: Vec<String> = ring.iter().map(|p| format!("{} {}", num(p[1]), num(p[0]))).collect();
    Ok(format!("(poly:\"{}\")", points.join(" ")))
}

/// The Overpass QL for `feature` over `area`.
pub fn build_query(
    feature: &NearFeatureValue,
    area: Area<'_>,
    max_results: i64,
    timeout_s: i64,
    maxsize_bytes: i64,
) -> Result<String, AdapterError> {
    let mut settings = format!("[out:json][timeout:{timeout_s}][maxsize:{maxsize_bytes}]");
    let filter = match area {
        Area::Bbox([west, south, east, north]) => {
            settings += &format!("[bbox:{},{},{},{}]", num(south), num(west), num(north), num(east));
            String::new()
        }
        Area::Ring(ring) => poly_filter(ring)?,
    };
    let mut lines = vec![settings + ";"];
    lines.push(format!("nwr{}{filter}->.f0;", tag_filter(&feature.tags)?));
    for (i, f) in feature.co_occurs.iter().enumerate() {
        lines.push(format!("nwr{}{filter}->.f{};", tag_filter(&f.tags)?, i + 1));
    }
    for (i, f) in feature.co_occurs.iter().enumerate() {
        lines.push(format!("nwr.f0(around.f{}:{})->.f0;", i + 1, format_g(f.distance_m)));
    }
    lines.push(format!(".f0 out tags center {};", i128::from(max_results) + 1));
    Ok(lines.join("\n") + "\n")
}
