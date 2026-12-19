//! Pure parsing of Overpass JSON answers (`[out:json]`, `out tags center`) into hits (04 §3 rule 2):
//! port of `parse.py`, over the values `json.loads` makes ([`PyJson`]).

use std::collections::BTreeMap;

use heimdall_adapter_sdk::pyjson::PyJson;
use serde::Serialize;

/// One OSM feature that matched, as a point: a node's position or a way's or relation's centre.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverpassHit {
    /// `node`, `way` or `relation`.
    pub osm_type: String,
    pub osm_id: i64,
    pub lat: f64,
    pub lon: f64,
    pub tags: BTreeMap<String, String>,
    /// The main feature's `distance_m`: where around the hit the picture may be.
    pub radius_m: f64,
    /// The feature on openstreetmap.org.
    pub url: String,
}

/// What an answer holds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverpassAnswer {
    pub hits: Vec<OverpassHit>,
    /// Overpass reports runtime errors (timeouts, memory) here, with HTTP 200.
    pub remark: Option<String>,
    /// How fresh the instance's data is.
    pub osm_timestamp: Option<String>,
}

/// Why an answer could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFail {
    /// The reference's `ParseError`.
    NotAnAnswer(String),
    /// An exception the reference doesn't catch, as `Type: message` (`OverflowError` from `float()`
    /// of an integer too large for a float).
    Uncaught(String),
}

/// The ID as Python holds it (`isinstance(x, int)` takes `True` too) and as an f-string writes it.
fn osm_id(value: Option<&PyJson>) -> Option<(i64, String)> {
    match value? {
        PyJson::Bool(b) => Some((i64::from(*b), if *b { "True" } else { "False" }.to_owned())),
        // An ID beyond 64 bits is skipped here (Python keeps it); OSM IDs are far below.
        PyJson::Int(digits) => digits.parse::<i64>().ok().map(|n| (n, digits.clone())),
        _ => None,
    }
}

/// `float(x)` of an `int | float` (a bool included); None for anything else.
fn coordinate(value: Option<&PyJson>) -> Option<Result<f64, ParseFail>> {
    Some(Ok(match value? {
        PyJson::Bool(b) => f64::from(u8::from(*b)),
        PyJson::Float(f) => *f,
        PyJson::Int(digits) => {
            // Correctly rounded, as `float(int)` is; past the float range Python raises.
            let f = digits.parse::<f64>().unwrap_or(f64::INFINITY);
            if f.is_infinite() {
                return Some(Err(ParseFail::Uncaught(
                    "OverflowError: int too large to convert to float".to_owned(),
                )));
            }
            f
        }
        _ => return None,
    }))
}

/// `parse_answer(data, radius_m=…)`.
pub fn parse_answer(data: &PyJson, radius_m: f64) -> Result<OverpassAnswer, ParseFail> {
    let Some(PyJson::List(elements)) = data.get("elements") else {
        return Err(ParseFail::NotAnAnswer("not an Overpass JSON answer (no elements list)".to_owned()));
    };
    let mut hits = Vec::new();
    for el in elements {
        if !matches!(el, PyJson::Dict(_)) {
            continue;
        }
        let kind = match el.get("type").and_then(PyJson::as_str) {
            Some(k @ ("node" | "way" | "relation")) => k.to_owned(),
            _ => continue,
        };
        let Some((id, id_text)) = osm_id(el.get("id")) else { continue };
        let place = if kind == "node" { Some(el) } else { el.get("center") };
        let Some(place @ PyJson::Dict(_)) = place else {
            continue; // a way or relation without geometry (e.g. all its members outside the data)
        };
        // Python reads both before it checks either: `float()` runs only once both are numbers.
        let (Some(lat), Some(lon)) = (coordinate(place.get("lat")), coordinate(place.get("lon"))) else {
            continue;
        };
        let (lat, lon) = (lat?, lon?);
        let tags = match el.get("tags") {
            Some(PyJson::Dict(pairs)) => {
                pairs.iter().map(|(k, v)| (k.as_str().to_owned(), v.py_str())).collect()
            }
            _ => BTreeMap::new(),
        };
        hits.push(OverpassHit {
            url: format!("https://www.openstreetmap.org/{kind}/{id_text}"),
            osm_type: kind,
            osm_id: id,
            lat,
            lon,
            tags,
            radius_m,
        });
    }
    let text = |v: Option<&PyJson>| v.filter(|v| v.truthy()).map(PyJson::py_str);
    let stamp = match data.get("osm3s") {
        Some(osm3s @ PyJson::Dict(_)) => text(osm3s.get("timestamp_osm_base")),
        _ => None,
    };
    Ok(OverpassAnswer { hits, remark: text(data.get("remark")), osm_timestamp: stamp })
}
