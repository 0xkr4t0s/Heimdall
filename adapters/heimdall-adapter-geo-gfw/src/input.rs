//! The job input: an area, a time window, and what to look for.

use heimdall_adapter_sdk::{AdapterInput, InputError, from_serde};
use heimdall_core::timeutil::utcnow;
use heimdall_geoint_types::Area;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

/// The source has nothing older.
const FIRST: OffsetDateTime = datetime!(2012-01-01 0:00 UTC);
/// The longest window of one run.
pub const MAX_DAYS: i64 = 31;
/// The most results of each kind one run lists.
pub const MAX_RESULTS: usize = 1000;
const DEFAULT_RESULTS: usize = 200;

/// What a ship did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// It was in the area.
    Present,
    /// It lay beside another ship.
    Meeting,
    /// It drifted or went very slowly, far from the coast.
    Loitering,
    PortVisit,
    /// Its AIS signal stopped for a long time.
    AisGap,
}

impl Activity {
    pub const ALL: [Self; 5] = [Self::Present, Self::Meeting, Self::Loitering, Self::PortVisit, Self::AisGap];
}

/// Where to look.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// West, south, east, north.
    Bbox([f64; 4]),
    Polygon(Area),
}

impl Place {
    /// As GeoJSON.
    pub fn geometry(&self) -> Value {
        match self {
            Self::Bbox([w, s, e, n]) => {
                json!({"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]})
            }
            Self::Polygon(area) => json!(area),
        }
    }

    /// The outer corners, as (lon, lat).
    pub fn corners(&self) -> Vec<(f64, f64)> {
        match self {
            Self::Bbox([w, s, e, n]) => vec![(*w, *s), (*e, *s), (*e, *n), (*w, *n)],
            Self::Polygon(Area::Polygon { coordinates }) => outer(coordinates.first()),
            Self::Polygon(Area::MultiPolygon { coordinates }) => {
                coordinates.iter().flat_map(|polygon| outer(polygon.first())).collect()
            }
        }
    }
}

fn outer(ring: Option<&heimdall_geoint_types::Ring>) -> Vec<(f64, f64)> {
    ring.map(|ring| ring.0.iter().map(|p| (p.lon, p.lat)).collect()).unwrap_or_default()
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct GfwInput {
    pub place: Place,
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
    /// Each once, in the order of [`Activity::ALL`].
    pub activities: Vec<Activity>,
    /// Of each activity; the longest are listed.
    pub max_results: usize,
}

fn all() -> Vec<Activity> {
    Activity::ALL.to_vec()
}
const fn listed() -> usize {
    DEFAULT_RESULTS
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    bbox: Option<Vec<f64>>,
    #[serde(default)]
    polygon: Option<Area>,
    from: String,
    #[serde(default)]
    to: Option<String>,
    #[serde(default = "all")]
    activities: Vec<Activity>,
    #[serde(default = "listed")]
    max_results: usize,
}

fn read_bbox(b: &[f64]) -> Option<[f64; 4]> {
    let [west, south, east, north] = *b else { return None };
    let fits =
        (-180.0..east).contains(&west) && east <= 180.0 && (-90.0..north).contains(&south) && north <= 90.0;
    fits.then_some([west, south, east, north])
}

impl GfwInput {
    /// Reads the input as of `now`.
    pub fn read(raw: &Value, now: OffsetDateTime) -> Result<Self, Vec<InputError>> {
        let raw: Raw = from_serde(raw)?;
        let mut errors = Vec::new();
        let place = match (raw.bbox, raw.polygon) {
            (Some(b), None) => read_bbox(&b).map(Place::Bbox).or_else(|| {
                errors.push(InputError::at(
                    "bbox",
                    "bbox is [west, south, east, north] with west < east and south < north (split a box that \
                     crosses the 180th meridian)",
                ));
                None
            }),
            (None, Some(area)) => Some(Place::Polygon(area)),
            _ => {
                errors.push(InputError::new(Vec::new(), "give either bbox or polygon"));
                None
            }
        };
        let mut moment = |field: &str, text: &str| {
            let read = OffsetDateTime::parse(text.trim(), &Rfc3339).ok();
            if read.is_none() {
                let message = "Input should be a valid datetime with a time zone, like 2026-12-20T08:00:00Z";
                errors.push(InputError::at(field, message));
            }
            read.map(|at| at.to_offset(time::UtcOffset::UTC))
        };
        let from = moment("from", &raw.from);
        let to = raw.to.as_deref().map_or(Some(now), |text| moment("to", text));
        if let (Some(from), Some(to)) = (from, to) {
            if from < FIRST {
                errors.push(InputError::at("from", "Global Fishing Watch's data starts on 2012-01-01"));
            } else if from > now {
                errors.push(InputError::at("from", "the window starts in the future"));
            } else if to <= from {
                errors.push(InputError::at("to", "the window has to end after it starts"));
            } else if to - from > Duration::days(MAX_DAYS) {
                errors.push(InputError::at("to", format!("one run covers at most {MAX_DAYS} days")));
            }
        }
        if raw.activities.is_empty() {
            errors.push(InputError::at("activities", "choose at least one"));
        }
        if !(1..=MAX_RESULTS).contains(&raw.max_results) {
            errors.push(InputError::at("max_results", format!("Input should be from 1 to {MAX_RESULTS}")));
        }
        match (place, from, to) {
            (Some(place), Some(from), Some(to)) if errors.is_empty() => Ok(Self {
                place,
                from,
                to,
                activities: Activity::ALL.into_iter().filter(|a| raw.activities.contains(a)).collect(),
                max_results: raw.max_results,
            }),
            _ => Err(errors),
        }
    }
}

impl AdapterInput for GfwInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        Self::read(raw, utcnow())
    }

    fn dump(&self) -> Option<Value> {
        let (bbox, polygon) = match &self.place {
            Place::Bbox(b) => (json!(b), Value::Null),
            Place::Polygon(area) => (Value::Null, json!(area)),
        };
        Some(json!({
            "bbox": bbox,
            "polygon": polygon,
            "from": self.from.format(&Rfc3339).ok()?,
            "to": self.to.format(&Rfc3339).ok()?,
            "activities": self.activities,
            "max_results": self.max_results,
        }))
    }

    fn json_schema() -> Value {
        json!({
            "title": "GfwInput",
            "type": "object",
            "description": "Give either bbox or polygon.",
            "required": ["from"],
            "properties": {
                "bbox": {
                    "anyOf": [
                        {"items": {"type": "number"}, "maxItems": 4, "minItems": 4, "type": "array"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "[west, south, east, north] in degrees. A smaller area says more exactly where a ship was",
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
                    "description": "2012 or later, with a time zone: 2026-12-10T08:00:00Z",
                },
                "to": {
                    "anyOf": [{"type": "string", "format": "date-time"}, {"type": "null"}],
                    "default": null, "title": "To",
                    "description": format!("Default now; at most {MAX_DAYS} days after the start. The data is about four days behind"),
                },
                "activities": {
                    "type": "array",
                    "items": {"type": "string", "enum": Activity::ALL},
                    "minItems": 1,
                    "uniqueItems": true,
                    "default": Activity::ALL,
                    "title": "What to look for",
                    "description": "present: ships in the area. meeting: two ships side by side at sea. loitering: drifting far from the coast. port_visit: calls at a port. ais_gap: the signal stopped",
                },
                "max_results": {
                    "type": "integer", "minimum": 1, "maximum": MAX_RESULTS, "default": DEFAULT_RESULTS,
                    "title": "Most results of each kind",
                    "description": "The longest are listed",
                },
            },
        })
    }
}
