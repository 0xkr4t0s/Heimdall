//! The job input: a point or an area, a window of time, and which detections.

use heimdall_adapter_sdk::{AdapterInput, InputError, from_serde};
use heimdall_geoint_types::Area;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::format_description::BorrowedFormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::{format_description, time};
use time::{Date, Duration, OffsetDateTime, UtcOffset};

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

/// The most days one run asks for.
pub const MAX_DAYS: i64 = 31;
/// The most detections one run lists.
pub const MAX_RESULTS: i64 = 1000;
pub const MAX_RADIUS_KM: f64 = 200.0;

/// How sure NASA's software is that a pixel holds a fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    #[default]
    Low,
    Nominal,
    High,
}

/// Where to look.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Around {
        lat: f64,
        lon: f64,
        radius_km: f64,
    },
    /// West, south, east, north.
    Bbox([f64; 4]),
    Polygon(Area),
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct FirmsInput {
    pub place: Place,
    /// UTC, as is `to`; both ends count.
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
    pub min_confidence: Confidence,
    pub max_results: usize,
}

#[derive(Clone, Copy, Deserialize)]
struct Point {
    lat: f64,
    lon: f64,
}

const fn radius() -> f64 {
    5.0
}
const fn listed() -> i64 {
    200
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    point: Option<Point>,
    #[serde(default = "radius")]
    radius_km: f64,
    #[serde(default)]
    bbox: Option<Vec<f64>>,
    #[serde(default)]
    polygon: Option<Area>,
    from: String,
    to: String,
    #[serde(default)]
    min_confidence: Confidence,
    #[serde(default = "listed")]
    max_results: i64,
}

fn read_bbox(b: &[f64]) -> Option<[f64; 4]> {
    let [west, south, east, north] = *b else { return None };
    let fits =
        (-180.0..east).contains(&west) && east <= 180.0 && (-90.0..north).contains(&south) && north <= 90.0;
    fits.then_some([west, south, east, north])
}

fn read_place(raw: Raw, errors: &mut Vec<InputError>) -> Option<Place> {
    match (raw.point, raw.bbox, raw.polygon) {
        (Some(Point { lat, lon }), None, None) => {
            if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) {
                errors.push(InputError::at("point", "lat is from -90 to 90 and lon from -180 to 180"));
            }
            if !(0.0..=MAX_RADIUS_KM).contains(&raw.radius_km) {
                errors
                    .push(InputError::at("radius_km", format!("Input should be from 0 to {MAX_RADIUS_KM}")));
            }
            Some(Place::Around { lat, lon, radius_km: raw.radius_km })
        }
        (None, Some(b), None) => {
            let bbox = read_bbox(&b);
            if bbox.is_none() {
                errors.push(InputError::at(
                    "bbox",
                    "bbox is [west, south, east, north] with west < east and south < north (split a box that \
                     crosses the 180th meridian)",
                ));
            }
            bbox.map(Place::Bbox)
        }
        (None, None, Some(area)) => Some(Place::Polygon(area)),
        _ => {
            errors.push(InputError::new(Vec::new(), "give one of point, bbox and polygon"));
            None
        }
    }
}

/// A moment, or a whole day (UTC): its first second, or with `end` its last.
fn moment(text: &str, end: bool) -> Option<OffsetDateTime> {
    if let Ok(day) = Date::parse(text, DATE) {
        return Some(day.with_time(if end { time!(23:59:59) } else { time!(0:00) }).assume_utc());
    }
    OffsetDateTime::parse(text, &Rfc3339).ok()?.checked_to_offset(UtcOffset::UTC)
}

pub(crate) fn day_text(day: Date) -> String {
    day.format(DATE).unwrap_or_default()
}

pub(crate) fn moment_text(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

impl AdapterInput for FirmsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let raw: Raw = from_serde(raw)?;
        let mut errors = Vec::new();
        let mut read = |field: &str, text: &str, end: bool| {
            let at = moment(text.trim(), end);
            if at.is_none() {
                errors.push(InputError::at(
                    field,
                    "Input should be a day like 2026-12-20 or a time with its zone like 2026-12-20T08:00:00Z",
                ));
            }
            at
        };
        let (from, to) = (read("from", &raw.from, false), read("to", &raw.to, true));
        if let (Some(from), Some(to)) = (from, to) {
            if to < from {
                errors.push(InputError::at("to", "the window ends before it starts"));
            } else if to.date() - from.date() >= Duration::days(MAX_DAYS) {
                errors.push(InputError::at("to", format!("one run covers at most {MAX_DAYS} days")));
            }
        }
        if !(1..=MAX_RESULTS).contains(&raw.max_results) {
            errors.push(InputError::at("max_results", format!("Input should be from 1 to {MAX_RESULTS}")));
        }
        let (min_confidence, max_results) =
            (raw.min_confidence, usize::try_from(raw.max_results).unwrap_or(1));
        match (read_place(raw, &mut errors), from, to) {
            (Some(place), Some(from), Some(to)) if errors.is_empty() => {
                Ok(Self { place, from, to, min_confidence, max_results })
            }
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        let mut out = json!({
            "from": moment_text(self.from),
            "to": moment_text(self.to),
            "min_confidence": self.min_confidence,
            "max_results": self.max_results,
        });
        match &self.place {
            Place::Around { lat, lon, radius_km } => {
                out["point"] = json!({"lat": lat, "lon": lon});
                out["radius_km"] = json!(radius_km);
            }
            Place::Bbox(b) => out["bbox"] = json!(b),
            Place::Polygon(area) => out["polygon"] = json!(area),
        }
        Some(out)
    }

    fn json_schema() -> Value {
        json!({
            "title": "FirmsInput",
            "type": "object",
            "description": "Give one of point, bbox and polygon.",
            "properties": {
                "point": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": {"lat": {"type": "number"}, "lon": {"type": "number"}},
                            "required": ["lat", "lon"],
                        },
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "{\"lat\": 38.72, \"lon\": -9.14}",
                    "title": "Point",
                },
                "radius_km": {
                    "type": "number",
                    "default": 5,
                    "minimum": 0,
                    "maximum": MAX_RADIUS_KM,
                    "title": "Radius (km)",
                    "description": "Around the point. A fire that may lie within it counts too: a satellite places one to a few hundred metres at best",
                },
                "bbox": {
                    "anyOf": [
                        {"items": {"type": "number"}, "maxItems": 4, "minItems": 4, "type": "array"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "[west, south, east, north] in degrees",
                    "title": "Box",
                },
                "polygon": {
                    "anyOf": [{"type": "object"}, {"type": "null"}],
                    "default": null,
                    "description": "A GeoJSON Polygon or MultiPolygon",
                    "title": "Polygon",
                },
                "from": {
                    "type": "string",
                    "title": "From",
                    "description": "A day (UTC) like 2026-12-20, or a time like 2026-12-20T08:00:00Z",
                },
                "to": {
                    "type": "string",
                    "title": "To",
                    "description": format!("The same; a day counts whole. At most {MAX_DAYS} days in all"),
                },
                "min_confidence": {
                    "type": "string",
                    "enum": ["low", "nominal", "high"],
                    "default": "low",
                    "title": "Lowest confidence",
                    "description": "low lists everything, also what may be sun glint",
                },
                "max_results": {
                    "type": "integer",
                    "default": 200,
                    "minimum": 1,
                    "maximum": MAX_RESULTS,
                    "title": "Most detections",
                    "description": "The nearest to the point come first, in an area the strongest",
                },
            },
            "required": ["from", "to"],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn read(extra: Value) -> Result<FirmsInput, String> {
        let mut raw = json!({"bbox": [22, 44, 40, 53], "from": "2026-12-19", "to": "2026-12-20"});
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        FirmsInput::validate(&raw).map_err(|e| e[0].to_string())
    }

    #[test]
    fn geo030_an_input_names_a_place_and_a_window() {
        let input = read(json!({})).unwrap();
        assert_eq!(input.place, Place::Bbox([22.0, 44.0, 40.0, 53.0]));
        assert_eq!(input.from, datetime!(2026-12-19 0:00 UTC));
        assert_eq!(input.to, datetime!(2026-12-20 23:59:59 UTC));
        assert_eq!((input.min_confidence, input.max_results), (Confidence::Low, 200));

        let ring = json!([[22, 44], [40, 44], [40, 53], [22, 44]]);
        let polygon = json!({"type": "Polygon", "coordinates": [ring]});
        let point = json!({"bbox": null, "point": {"lat": 1, "lon": 2}, "to": "2026-12-20T01:30:00+02:00"});
        assert_eq!(read(point.clone()).unwrap().to, datetime!(2026-12-19 23:30 UTC));
        for extra in [json!({}), json!({"bbox": null, "polygon": polygon}), point] {
            let input = read(extra).unwrap();
            let dumped = input.dump().unwrap();
            assert_eq!(FirmsInput::validate(&dumped).unwrap(), input);
            let schema = FirmsInput::json_schema();
            assert!(dumped.as_object().unwrap().keys().all(|k| schema["properties"].get(k).is_some()));
        }
    }

    #[test]
    fn geo030_what_cannot_be_searched_is_refused_where_it_stands() {
        let refused = |extra| read(extra).unwrap_err();
        assert!(refused(json!({"bbox": null})).contains("give one of"));
        assert!(refused(json!({"point": {"lat": 1, "lon": 2}})).contains("give one of"));
        assert!(refused(json!({"bbox": [170, 0, -170, 10]})).contains("180th"));
        assert!(refused(json!({"bbox": null, "point": {"lat": 91, "lon": 2}})).starts_with("point: "));
        let far = json!({"bbox": null, "point": {"lat": 1, "lon": 2}, "radius_km": 201});
        assert!(refused(far).starts_with("radius_km: "));
        assert!(refused(json!({"from": "2026-12-19T08:00:00"})).starts_with("from: "));
        assert!(refused(json!({"to": "2026-12-18"})).contains("ends before"));
        assert!(read(json!({"from": "2026-11-20"})).is_ok());
        assert!(refused(json!({"from": "2026-11-19"})).contains("at most 31 days"));
        assert!(refused(json!({"min_confidence": "sure"})).starts_with("min_confidence"));
        assert!(refused(json!({"max_results": 1001})).starts_with("max_results: "));
    }
}
