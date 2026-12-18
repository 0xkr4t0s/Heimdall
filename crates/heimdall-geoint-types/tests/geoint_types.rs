//! The geolocation workbench vocabulary (13 §5.3, §5.4; GEO-010): closed lists that match doc 13,
//! and constraint values checked before they reach the solver. Ported from the reference's
//! `backend/tests/unit/test_geoint_types.py` (its run-context test moves to the adapter SDK, R13).

#![allow(clippy::unwrap_used)]

use heimdall_geoint_types::{CLUE_TYPES, CONSTRAINT_KINDS, CandidateIn, ClueIn, ClueType, Constraint};
use pretty_assertions::assert_eq;
use regex::Regex;
use serde_json::{Value, json};

const DOC: &str = include_str!("../../../docs/13-geolocation.md");

fn section(title: &str) -> &'static str {
    let start = DOC.find(title).unwrap();
    let end = DOC[start + 1..].find("\n#").map_or(DOC.len(), |i| start + 1 + i);
    &DOC[start..end]
}

#[test]
fn geo010_clue_types_match_doc_13() {
    let body = section("### 5.3 Clue types").splitn(3, '\n').nth(2).unwrap();
    let body = Regex::new(r"\([^)]*\)").unwrap().replace_all(body, ""); // drop notes
    let names: Vec<&str> = Regex::new(r"`([a-z_]+)`")
        .unwrap()
        .captures_iter(&body)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    assert_eq!(names, CLUE_TYPES);
}

#[test]
fn geo010_constraint_kinds_match_doc_13() {
    let rows: Vec<&str> = Regex::new(r"(?m)^\| `([a-z_]+)` \|")
        .unwrap()
        .captures_iter(section("### 5.4 Constraint vocabulary"))
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    assert_eq!(rows, CONSTRAINT_KINDS);
}

fn constraint(value: Value) -> Result<Constraint, serde_json::Error> {
    serde_json::from_value(value)
}

#[test]
fn geo010_constraints_accepted() {
    let accepted = [
        json!({"kind": "country_in", "value": ["pl", "PL", "de"]}),
        json!({"kind": "country_not_in", "value": ["GB"]}),
        json!({"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}}),
        json!({"kind": "lat_band", "value": [-10, 35.5]}),
        json!({"kind": "biome", "value": [4, 12]}),
        json!({"kind": "near_feature", "value": {"tags": {"railway": "rail"}, "co_occurs": [{"tags": {"waterway": null}}]}}),
        json!({"kind": "sun", "value": {"azimuth_deg": 210, "time_from": "2024-06-01T10:00:00Z"}}),
        json!({"kind": "driving_side", "value": "left"}),
        json!({"kind": "time_range", "value": {"latest": "2019-12-31T00:00:00Z"}}),
        json!({"kind": "viewpoint", "value": {"point": [7.65, 45.97], "heading_deg": 300}}),
    ];
    let mut kinds = Vec::new();
    for value in accepted {
        let parsed = constraint(value.clone()).unwrap_or_else(|e| panic!("{value}: {e}"));
        kinds.push(parsed.kind());
    }
    let mut every: Vec<&str> = CONSTRAINT_KINDS.into_iter().filter(|k| *k != "not_within").collect();
    every.sort_unstable();
    kinds.sort_unstable();
    assert_eq!(kinds, every);
}

#[test]
fn geo010_country_sets_are_normalised() {
    let parsed = constraint(json!({"kind": "country_in", "value": ["pl", "PL", "de"]})).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), json!({"kind": "country_in", "value": ["DE", "PL"]}));
}

#[test]
fn geo010_constraints_refused() {
    let refused = [
        json!({"kind": "country_in", "value": []}),
        json!({"kind": "country_in", "value": ["POL"]}),
        json!({"kind": "within", "value": {"type": "Point", "coordinates": [0, 0]}}),
        json!({"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1]]]}}),
        json!({"kind": "lat_band", "value": [10, -10]}),
        json!({"kind": "lat_band", "value": [0, 95]}),
        json!({"kind": "biome", "value": [15]}),
        json!({"kind": "near_feature", "value": {"tags": {}}}),
        json!({"kind": "sun", "value": {"azimuth_deg": 360}}),
        json!({"kind": "driving_side", "value": "middle"}),
        json!({"kind": "time_range", "value": {}}),
        json!({"kind": "time_range", "value": {"earliest": "2020-01-01T00:00:00Z", "latest": "2019-01-01T00:00:00Z"}}),
        json!({"kind": "viewpoint", "value": {"point": [200, 0], "heading_deg": 10}}),
        json!({"kind": "teleport", "value": 1}),
        json!({"kind": "driving_side", "value": "left", "weight": 2}),
        json!(["driving_side", "left"]),
    ];
    for value in refused {
        assert!(constraint(value.clone()).is_err(), "accepted {value}");
    }
}

#[test]
fn geo010_clue_and_candidate_shapes() {
    let clue: ClueIn = serde_json::from_value(
        json!({"type": "bollard", "bbox": [0, 0, 1, 1], "skill": "bollards@2.10.0", "confidence": 1}),
    )
    .unwrap();
    assert_eq!(clue.clue_type, ClueType::Bollard);
    assert_eq!(serde_json::to_value(ClueIn::new(ClueType::Script)).unwrap()["confidence"], json!(0.5));
    for bad in [
        json!({"type": "bollard", "bbox": [0, 0, 1.2, 1]}),
        json!({"type": "bollard", "bbox": [0.5, 0, 0.5, 1]}),
        json!({"type": "bollard", "skill": "bollards"}),
        json!({"type": "bollard", "confidence": 1.5}),
        json!({"type": "bollard", "frame_sha256": "ABC"}),
    ] {
        assert!(serde_json::from_value::<ClueIn>(bad.clone()).is_err(), "accepted {bad}");
    }
    let candidate = json!({"geom": {"type": "Point", "coordinates": [-73.98, 40.75]}, "radius_m": 50});
    assert!(serde_json::from_value::<CandidateIn>(candidate).is_ok());
    for bad in [
        json!({"geom": {"type": "Point", "coordinates": [40.75, -95]}}),
        json!({"geom": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}}),
    ] {
        assert!(serde_json::from_value::<CandidateIn>(bad.clone()).is_err(), "accepted {bad}");
    }
}
