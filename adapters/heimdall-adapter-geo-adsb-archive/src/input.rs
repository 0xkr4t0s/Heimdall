//! The job input: a place and a window of at most a day.

use heimdall_adapter_sdk::{AdapterInput, InputError, from_serde};
use heimdall_geoint_types::{Area, Ring};
use serde::Deserialize;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

/// The first day of the archive.
pub const FIRST: OffsetDateTime = datetime!(2023-02-16 00:00 UTC);
/// The longest window: 48 or 49 snapshots, about 850 MB.
pub const LONGEST: Duration = Duration::hours(24);
/// The most aircraft one run lists.
pub const MAX_RESULTS: i64 = 1000;
const DEFAULT_RADIUS_M: f64 = 20_000.0;
const MAX_RADIUS_M: f64 = 500_000.0;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Where to look.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Circle {
        lat: f64,
        lon: f64,
        radius_m: f64,
    },
    /// West, south, east, north.
    Bbox([f64; 4]),
    Polygon(Area),
}

/// Great-circle distance in metres.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let (dp, dl) = (p2 - p1, (lon2 - lon1).to_radians());
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.sqrt().min(1.0).asin()
}

/// Whether a point is inside the rings (even-odd, so a second ring is a hole).
fn inside(rings: &[Ring], lat: f64, lon: f64) -> bool {
    let mut odd = false;
    for pair in rings.iter().flat_map(|r| r.0.windows(2)) {
        let (a, b) = (&pair[0], &pair[1]);
        if (a.lat > lat) != (b.lat > lat) && lon < (b.lon - a.lon) * (lat - a.lat) / (b.lat - a.lat) + a.lon {
            odd = !odd;
        }
    }
    odd
}

impl Place {
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        match self {
            Self::Circle { lat: y, lon: x, radius_m } => {
                // Most of the world is ruled out by latitude alone; a degree is over 110 km.
                (lat - y).abs() * 110_000.0 <= *radius_m && distance_m(*y, *x, lat, lon) <= *radius_m
            }
            Self::Bbox([w, s, e, n]) => (*w..=*e).contains(&lon) && (*s..=*n).contains(&lat),
            Self::Polygon(Area::Polygon { coordinates }) => inside(coordinates, lat, lon),
            Self::Polygon(Area::MultiPolygon { coordinates }) => {
                coordinates.iter().any(|p| inside(p, lat, lon))
            }
        }
    }

    /// How far a point is from the one asked about; None for an area.
    pub fn distance(&self, lat: f64, lon: f64) -> Option<f64> {
        match self {
            Self::Circle { lat: y, lon: x, .. } => Some(distance_m(*y, *x, lat, lon)),
            _ => None,
        }
    }
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct AdsbArchiveInput {
    pub place: Place,
    pub from: OffsetDateTime,
    /// The end of the window, itself not in it.
    pub to: OffsetDateTime,
    pub max_results: usize,
}

const fn listed() -> i64 {
    200
}

#[derive(Deserialize)]
struct Raw {
    lat: Option<f64>,
    lon: Option<f64>,
    radius_m: Option<f64>,
    bbox: Option<Vec<f64>>,
    polygon: Option<Area>,
    from: String,
    to: String,
    #[serde(default = "listed")]
    max_results: i64,
}

fn read_place(raw: &mut Raw) -> Result<Place, InputError> {
    match (raw.lat, raw.lon, raw.bbox.take(), raw.polygon.take()) {
        (Some(lat), Some(lon), None, None) => {
            let radius_m = raw.radius_m.unwrap_or(DEFAULT_RADIUS_M);
            if !(-90.0..=90.0).contains(&lat) {
                return Err(InputError::at("lat", "Input should be from -90 to 90"));
            }
            if !(-180.0..=180.0).contains(&lon) {
                return Err(InputError::at("lon", "Input should be from -180 to 180"));
            }
            if !(1.0..=MAX_RADIUS_M).contains(&radius_m) {
                return Err(InputError::at("radius_m", format!("Input should be from 1 to {MAX_RADIUS_M}")));
            }
            Ok(Place::Circle { lat, lon, radius_m })
        }
        (None, None, Some(b), None) => {
            let fits = |b: &[f64; 4]| {
                let [west, south, east, north] = *b;
                (-180.0..east).contains(&west)
                    && east <= 180.0
                    && (-90.0..north).contains(&south)
                    && north <= 90.0
            };
            <[f64; 4]>::try_from(b).ok().filter(fits).map(Place::Bbox).ok_or_else(|| {
                InputError::at(
                    "bbox",
                    "bbox is [west, south, east, north] with west < east and south < north (split a box that \
                     crosses the 180th meridian)",
                )
            })
        }
        (None, None, None, Some(area)) => Ok(Place::Polygon(area)),
        _ => Err(InputError::new(Vec::new(), "give one of: lat and lon, bbox, or polygon")),
    }
}

impl AdapterInput for AdsbArchiveInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let mut raw: Raw = from_serde(raw)?;
        let mut errors = Vec::new();
        let place = read_place(&mut raw).map_err(|e| errors.push(e)).ok();
        let mut moment = |field: &str, text: &str| match OffsetDateTime::parse(text.trim(), &Rfc3339) {
            Ok(at) if at >= FIRST => Some(at),
            Ok(_) => {
                errors.push(InputError::at(field, "the archive starts on 2023-02-16"));
                None
            }
            Err(_) => {
                let message = "Input should be a valid datetime with a time zone, like 2026-12-20T08:00:00Z";
                errors.push(InputError::at(field, message));
                None
            }
        };
        let (from, to) = (moment("from", &raw.from), moment("to", &raw.to));
        if let (Some(from), Some(to)) = (from, to) {
            if to <= from {
                errors.push(InputError::at("to", "the window has to end after it starts"));
            } else if to - from > LONGEST {
                errors.push(InputError::at("to", "one run covers at most 24 hours"));
            }
        }
        if !(1..=MAX_RESULTS).contains(&raw.max_results) {
            errors.push(InputError::at("max_results", format!("Input should be from 1 to {MAX_RESULTS}")));
        }
        match (place, from, to) {
            (Some(place), Some(from), Some(to)) if errors.is_empty() => {
                Ok(Self { place, from, to, max_results: usize::try_from(raw.max_results).unwrap_or(1) })
            }
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        let mut out = json!({
            "lat": null, "lon": null, "radius_m": null, "bbox": null, "polygon": null,
            "from": self.from.format(&Rfc3339).ok()?,
            "to": self.to.format(&Rfc3339).ok()?,
            "max_results": self.max_results,
        });
        match &self.place {
            Place::Circle { lat, lon, radius_m } => {
                (out["lat"], out["lon"], out["radius_m"]) = (json!(lat), json!(lon), json!(radius_m));
            }
            Place::Bbox(b) => out["bbox"] = json!(b),
            Place::Polygon(area) => out["polygon"] = json!(area),
        }
        Some(out)
    }

    fn json_schema() -> Value {
        let number = |title: &str, about: &str, low: f64, high: f64| {
            json!({
                "anyOf": [{"type": "number", "minimum": low, "maximum": high}, {"type": "null"}],
                "default": null, "title": title, "description": about,
            })
        };
        json!({
            "title": "AdsbArchiveInput",
            "type": "object",
            "description": "Give a point (lat and lon), a bbox or a polygon.",
            "properties": {
                "lat": number("Latitude", "Of a point to look around", -90.0, 90.0),
                "lon": number("Longitude", "Of a point to look around", -180.0, 180.0),
                "radius_m": number(
                    "Radius (m)", "How far around the point to look; 20,000 m unless set", 1.0, MAX_RADIUS_M
                ),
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
                    "type": "string", "format": "date-time", "title": "From",
                    "description": "2023-02-16 or later, with a time zone: 2026-12-20T08:00:00Z",
                },
                "to": {
                    "type": "string", "format": "date-time", "title": "To",
                    "description": "At most 24 hours later. Each half hour is a download of 10 to 25 MB; a day is out the next morning (UTC)",
                },
                "max_results": {
                    "type": "integer", "default": listed(), "minimum": 1, "maximum": MAX_RESULTS,
                    "title": "Most aircraft",
                    "description": "Around a point the nearest come first, in an area those that were there longest",
                },
            },
            "required": ["from", "to"],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(extra: Value) -> Result<AdsbArchiveInput, String> {
        let mut raw =
            json!({"lat": 51.47, "lon": -0.45, "from": "2026-12-20T08:00:00Z", "to": "2026-12-20T09:00:00Z"});
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        AdsbArchiveInput::validate(&raw).map_err(|e| e[0].to_string())
    }

    #[test]
    fn geo030_an_input_names_a_place_and_a_window() {
        let ring = json!([[0, 50], [2, 50], [2, 52], [0, 50]]);
        let polygon = json!({"type": "Polygon", "coordinates": [ring]});
        let point = read(json!({})).unwrap();
        assert_eq!(point.place, Place::Circle { lat: 51.47, lon: -0.45, radius_m: 20_000.0 });
        assert_eq!(point.max_results, 200);
        let schema = AdsbArchiveInput::json_schema();
        for place in [
            json!({"radius_m": 500}),
            json!({"lat": null, "lon": null, "bbox": [-1, 51, 0, 52]}),
            json!({"lat": null, "lon": null, "polygon": polygon}),
        ] {
            let input = read(place).unwrap();
            let dumped = input.dump().unwrap();
            assert_eq!(AdsbArchiveInput::validate(&dumped).unwrap(), input);
            assert!(dumped.as_object().unwrap().keys().all(|k| schema["properties"].get(k).is_some()));
        }
    }

    #[test]
    fn geo030_what_cannot_be_searched_is_refused_where_it_stands() {
        let refused = |extra| read(extra).unwrap_err();
        assert!(refused(json!({"lon": null})).contains("give one of"));
        assert!(refused(json!({"bbox": [0, 0, 1, 1]})).contains("give one of"));
        assert!(refused(json!({"lat": null, "lon": null, "bbox": [170, 0, -170, 1]})).contains("180th"));
        assert!(refused(json!({"lat": 91})).starts_with("lat: "));
        assert!(refused(json!({"radius_m": 0})).starts_with("radius_m: "));
        assert!(refused(json!({"from": "2026-12-20 08:00"})).starts_with("from: "));
        assert!(refused(json!({"from": "2023-02-15T23:59:59Z"})).contains("2023-02-16"));
        assert!(refused(json!({"to": "2026-12-20T08:00:00Z"})).contains("end after it starts"));
        assert!(read(json!({"to": "2026-12-21T08:00:00Z"})).is_ok());
        assert!(refused(json!({"to": "2026-12-21T08:00:01Z"})).contains("24 hours"));
        assert!(refused(json!({"max_results": 1001})).starts_with("max_results: "));
    }

    #[test]
    fn geo030_a_place_holds_what_lies_in_it() {
        let circle = Place::Circle { lat: 0.0, lon: 179.9, radius_m: 30_000.0 };
        assert!(circle.contains(0.0, -179.9), "over the 180th meridian");
        assert!(!circle.contains(0.0, 179.6) && !circle.contains(0.28, 179.9));
        assert!((circle.distance(0.0, -179.9).unwrap() - 22_239.0).abs() < 1.0);
        let bbox = Place::Bbox([-1.0, 51.0, 0.0, 52.0]);
        assert!(bbox.contains(51.5, -0.5) && !bbox.contains(51.5, 0.5));
        assert_eq!(bbox.distance(51.5, -0.5), None);
    }
}
