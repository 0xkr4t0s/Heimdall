//! The job input: a `near_feature` constraint as the workbench stores it (and `geo_overpass` takes
//! it), and where to look: a country, a box or a polygon.
//!
//! Tags Overture can't answer are refused here, when the job is made, with what it can.

use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart, from_serde};
use heimdall_geoint_types::{Area, Constraint, NearFeatureValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::region::Region;
use crate::tags;

/// The most hits one run lists.
pub const MAX_RESULTS: i64 = 500;

/// Where to look.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// ISO 3166-1 alpha-2, in capitals.
    Country(String),
    Bbox([f64; 4]),
    Polygon(Area),
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct OvertureInput {
    pub constraint: NearFeatureValue,
    pub place: Place,
    /// Only features at least this long: a line's length (a bridge's or tunnel's, not that of the road
    /// it carries), or an area's longest side.
    pub min_length_m: Option<f64>,
    pub max_results: i64,
}

#[derive(Deserialize)]
struct Raw {
    constraint: Constraint,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    bbox: Option<Vec<f64>>,
    #[serde(default)]
    polygon: Option<Area>,
    #[serde(default)]
    min_length_m: Option<f64>,
    #[serde(default)]
    max_results: Option<i64>,
}

const BBOX: &str = "bbox is [west, south, east, north] with west < east and south < north (split a box that \
                    crosses the 180th meridian)";

fn read_bbox(b: &[f64]) -> Option<[f64; 4]> {
    let [west, south, east, north] = *b else { return None };
    let fits =
        (-180.0..east).contains(&west) && east <= 180.0 && (-90.0..north).contains(&south) && north <= 90.0;
    fits.then_some([west, south, east, north])
}

fn read_country(code: &str) -> Option<String> {
    let code = code.trim().to_ascii_uppercase();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())).then_some(code)
}

/// The tags of the constraint and of each feature that must be near it, with their place in the input.
fn refusals(constraint: &NearFeatureValue) -> Vec<InputError> {
    let at = |parts: &[LocPart]| {
        let mut loc = vec![LocPart::from("constraint"), LocPart::from("value")];
        loc.extend_from_slice(parts);
        loc.push(LocPart::from("tags"));
        loc
    };
    let mut out = Vec::new();
    if let Err(msg) = tags::routes(&constraint.tags) {
        out.push(InputError::new(at(&[]), msg));
    }
    for (i, other) in constraint.co_occurs.iter().enumerate() {
        if let Err(msg) = tags::routes(&other.tags) {
            out.push(InputError::new(at(&[LocPart::from("co_occurs"), LocPart::Index(i)]), msg));
        }
    }
    out
}

impl AdapterInput for OvertureInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let raw: Raw = from_serde(raw)?;
        let one = |field: &str, msg: &str| Err(vec![InputError::at(field, msg)]);
        let Constraint::NearFeature(constraint) = raw.constraint else {
            return one("constraint", "Input should be a near_feature constraint");
        };
        let place = match (raw.country, raw.bbox, raw.polygon) {
            (Some(code), None, None) => match read_country(&code) {
                Some(code) => Place::Country(code),
                None => return one("country", "a country is its two-letter ISO 3166-1 code, such as DE"),
            },
            (None, Some(b), None) => match read_bbox(&b) {
                Some(b) => Place::Bbox(b),
                None => return one("bbox", BBOX),
            },
            (None, None, Some(area)) if Region::of_area(&area).is_some() => Place::Polygon(area),
            (None, None, Some(_)) => return one("polygon", "the polygon has no area"),
            _ => return Err(vec![InputError::new(Vec::new(), "give one of country, bbox and polygon")]),
        };
        if raw.min_length_m.is_some_and(|m| !(1.0..=100_000.0).contains(&m)) {
            return one("min_length_m", "Input should be from 1 to 100000");
        }
        let max_results = raw.max_results.unwrap_or(100);
        if !(1..=MAX_RESULTS).contains(&max_results) {
            return one("max_results", &format!("Input should be from 1 to {MAX_RESULTS}"));
        }
        let refused = refusals(&constraint);
        if !refused.is_empty() {
            return Err(refused);
        }
        Ok(Self { constraint, place, min_length_m: raw.min_length_m, max_results })
    }

    fn json_schema() -> Value {
        let tags = json!({
            "additionalProperties": {"anyOf": [{"type": "string"}, {"type": "null"}]},
            "description": "OpenStreetMap tags; null means the key with any value",
            "maxProperties": 10,
            "minProperties": 1,
            "title": "Tags",
            "type": "object",
        });
        let distance = json!({
            "default": 200.0,
            "exclusiveMinimum": 0,
            "maximum": 50000,
            "title": "Distance M",
            "type": "number",
        });
        json!({
            "$defs": {
                "FeatureFilter": {
                    "additionalProperties": false,
                    "properties": {"tags": tags, "distance_m": distance},
                    "required": ["tags"],
                    "title": "FeatureFilter",
                    "type": "object",
                },
                "NearFeature": {
                    "additionalProperties": false,
                    "properties": {
                        "kind": {"const": "near_feature", "title": "Kind", "type": "string"},
                        "value": {"$ref": "#/$defs/NearFeatureValue"},
                    },
                    "required": ["kind", "value"],
                    "title": "NearFeature",
                    "type": "object",
                },
                "NearFeatureValue": {
                    "additionalProperties": false,
                    "properties": {
                        "tags": tags,
                        "distance_m": distance,
                        "co_occurs": {
                            "default": [],
                            "items": {"$ref": "#/$defs/FeatureFilter"},
                            "maxItems": 5,
                            "title": "Co Occurs",
                            "type": "array",
                        },
                    },
                    "required": ["tags"],
                    "title": "NearFeatureValue",
                    "type": "object",
                },
            },
            "properties": {
                "constraint": {
                    "$ref": "#/$defs/NearFeature",
                    "description": "The feature to find, and in co_occurs the ones that must be near it, each \
                                    within its own distance_m",
                },
                "country": {
                    "anyOf": [{"pattern": "^[A-Za-z]{2}$", "type": "string"}, {"type": "null"}],
                    "default": null,
                    "description": "Search a whole country: its two-letter ISO code. Give one of country, bbox \
                                    and polygon",
                    "title": "Country",
                },
                "bbox": {
                    "anyOf": [
                        {"items": {"type": "number"}, "maxItems": 4, "minItems": 4, "type": "array"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "[west, south, east, north]; may be as large as a country",
                    "title": "Bbox",
                },
                "polygon": {
                    "anyOf": [{"type": "object"}, {"type": "null"}],
                    "default": null,
                    "description": "A GeoJSON Polygon or MultiPolygon",
                    "title": "Polygon",
                },
                "min_length_m": {
                    "anyOf": [{"maximum": 100_000, "minimum": 1, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "description": "Only features at least this long, in metres: a bridge or tunnel from end to \
                                    end, another line as it is mapped, an area's longest side",
                    "title": "Min Length M",
                },
                "max_results": {
                    "default": 100,
                    "description": "The most hits listed, best first",
                    "maximum": MAX_RESULTS,
                    "minimum": 1,
                    "title": "Max Results",
                    "type": "integer",
                },
            },
            "required": ["constraint"],
            "title": "OvertureInput",
            "type": "object",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(extra: Value) -> Value {
        let mut raw = json!({
            "constraint": {"kind": "near_feature", "value": {
                "tags": {"railway": "rail", "bridge": "yes"},
                "distance_m": 300,
                "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 50}],
            }},
        });
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        raw
    }

    fn refused(extra: Value) -> String {
        OvertureInput::validate(&input(extra)).unwrap_err()[0].to_string()
    }

    #[test]
    fn geo029_an_input_names_one_area() {
        let read = |extra| OvertureInput::validate(&input(extra)).unwrap();
        let found = read(json!({"country": "de", "min_length_m": 100}));
        assert_eq!(found.place, Place::Country("DE".to_owned()));
        assert_eq!((found.min_length_m, found.max_results), (Some(100.0), 100));
        assert_eq!(read(json!({"bbox": [6, 50, 8, 52]})).place, Place::Bbox([6.0, 50.0, 8.0, 52.0]));
        let ring = json!([[6, 50], [8, 50], [8, 52], [6, 50]]);
        assert!(matches!(
            read(json!({"polygon": {"type": "Polygon", "coordinates": [ring]}, "country": null})).place,
            Place::Polygon(_)
        ));
        assert!(refused(json!({})).contains("give one of"));
        assert!(refused(json!({"country": "DE", "bbox": [6, 50, 8, 52]})).contains("give one of"));
        assert!(refused(json!({"country": "Germany"})).starts_with("country: "));
        assert!(refused(json!({"bbox": [170, 50, -170, 52]})).contains("180th"));
        assert!(refused(json!({"bbox": [6, 50, 8]})).starts_with("bbox: "));
        assert!(refused(json!({"country": "DE", "min_length_m": 0})).starts_with("min_length_m: "));
        assert!(refused(json!({"country": "DE", "max_results": 501})).starts_with("max_results: "));
    }

    #[test]
    fn geo029_tags_overture_lacks_are_refused_where_they_stand() {
        let mut raw = input(json!({"country": "DE"}));
        raw["constraint"]["value"]["co_occurs"][0]["tags"] = json!({"man_made": "windmill"});
        let errors = OvertureInput::validate(&raw).unwrap_err();
        assert!(
            errors[0]
                .to_string()
                .starts_with("constraint.value.co_occurs.0.tags: Overture has no man_made=windmill")
        );
        raw["constraint"] = json!({"kind": "lat_band", "value": [1, 2]});
        assert!(OvertureInput::validate(&raw).is_err());
    }
}
