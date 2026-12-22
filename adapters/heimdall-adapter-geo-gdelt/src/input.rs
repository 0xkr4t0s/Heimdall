//! The job input: an area, a range of days, and which events.

use heimdall_adapter_sdk::{AdapterInput, InputError, from_serde};
use heimdall_geoint_types::Area;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::format_description::BorrowedFormatItem;
use time::macros::{date, format_description};
use time::{Date, Duration};

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

/// The first day GDELT has a file of its own for.
pub const FIRST_DAY: Date = date!(2013 - 04 - 01);
/// The most days one run reads: about 3,000 files and 200 MB with the translated ones.
pub const MAX_DAYS: i64 = 31;
/// The most reports one run lists.
pub const MAX_RESULTS: i64 = 1000;

/// Which events, by the first two digits of their CAMEO code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Events {
    #[default]
    Violence,
    Protest,
    All,
}

impl Events {
    pub fn roots(self) -> &'static [&'static str] {
        match self {
            Self::Violence => &["18", "19", "20"],
            Self::Protest => &["14"],
            Self::All => &["14", "15", "17", "18", "19", "20"],
        }
    }
}

/// Where to look.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// West, south, east, north.
    Bbox([f64; 4]),
    Polygon(Area),
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct GdeltInput {
    pub place: Place,
    pub date_from: Date,
    /// The last day, included.
    pub date_to: Date,
    pub events: Events,
    /// Also what GDELT read in other languages than English.
    pub translated: bool,
    /// Leave out what GDELT could place only in a region or a country.
    pub exact_places: bool,
    pub min_mentions: i64,
    pub max_results: i64,
    pub add_to_graph: bool,
}

const fn yes() -> bool {
    true
}
const fn one() -> i64 {
    1
}
const fn listed() -> i64 {
    200
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    bbox: Option<Vec<f64>>,
    #[serde(default)]
    polygon: Option<Area>,
    date_from: String,
    date_to: String,
    #[serde(default)]
    events: Events,
    #[serde(default = "yes")]
    translated: bool,
    #[serde(default = "yes")]
    exact_places: bool,
    #[serde(default = "one")]
    min_mentions: i64,
    #[serde(default = "listed")]
    max_results: i64,
    #[serde(default)]
    add_to_graph: bool,
}

fn read_bbox(b: &[f64]) -> Option<[f64; 4]> {
    let [west, south, east, north] = *b else { return None };
    let fits =
        (-180.0..east).contains(&west) && east <= 180.0 && (-90.0..north).contains(&south) && north <= 90.0;
    fits.then_some([west, south, east, north])
}

pub(crate) fn day_text(day: Date) -> String {
    day.format(DATE).unwrap_or_default()
}

impl AdapterInput for GdeltInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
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
        let mut day = |field: &str, text: &str| match Date::parse(text, DATE) {
            Ok(day) if day >= FIRST_DAY => Some(day),
            Ok(_) => {
                errors.push(InputError::at(field, format!("GDELT's daily files start on {FIRST_DAY}")));
                None
            }
            Err(_) => {
                errors.push(InputError::at(field, "Input should be a valid date in the format YYYY-MM-DD"));
                None
            }
        };
        let (from, to) = (day("date_from", &raw.date_from), day("date_to", &raw.date_to));
        if let (Some(from), Some(to)) = (from, to) {
            if to < from {
                errors.push(InputError::at("date_to", "date_to is before date_from"));
            } else if to - from >= Duration::days(MAX_DAYS) {
                errors.push(InputError::at("date_to", format!("one run covers at most {MAX_DAYS} days")));
            }
        }
        if !(1..=1000).contains(&raw.min_mentions) {
            errors.push(InputError::at("min_mentions", "Input should be from 1 to 1000"));
        }
        if !(1..=MAX_RESULTS).contains(&raw.max_results) {
            errors.push(InputError::at("max_results", format!("Input should be from 1 to {MAX_RESULTS}")));
        }
        match (place, from, to) {
            (Some(place), Some(date_from), Some(date_to)) if errors.is_empty() => Ok(Self {
                place,
                date_from,
                date_to,
                events: raw.events,
                translated: raw.translated,
                exact_places: raw.exact_places,
                min_mentions: raw.min_mentions,
                max_results: raw.max_results,
                add_to_graph: raw.add_to_graph,
            }),
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        let (bbox, polygon) = match &self.place {
            Place::Bbox(b) => (json!(b), Value::Null),
            Place::Polygon(area) => (Value::Null, json!(area)),
        };
        Some(json!({
            "bbox": bbox,
            "polygon": polygon,
            "date_from": day_text(self.date_from),
            "date_to": day_text(self.date_to),
            "events": self.events,
            "translated": self.translated,
            "exact_places": self.exact_places,
            "min_mentions": self.min_mentions,
            "max_results": self.max_results,
            "add_to_graph": self.add_to_graph,
        }))
    }

    fn json_schema() -> Value {
        json!({
            "title": "GdeltInput",
            "type": "object",
            "description": "Give either bbox or polygon.",
            "properties": {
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
                "date_from": {
                    "type": "string",
                    "format": "date",
                    "title": "From",
                    "description": "First day (UTC), 2013-04-01 or later",
                },
                "date_to": {
                    "type": "string",
                    "format": "date",
                    "title": "To",
                    "description": format!("Last day (UTC), included; at most {MAX_DAYS} days in all"),
                },
                "events": {
                    "type": "string",
                    "enum": ["violence", "protest", "all"],
                    "default": "violence",
                    "title": "Events",
                    "description": "violence: assaults, fighting and mass violence. protest: demonstrations, strikes and riots. all: both, with shows of force and coercion such as arrests",
                },
                "translated": {
                    "type": "boolean",
                    "default": true,
                    "title": "News in other languages",
                    "description": "Also events read from news that isn't in English (from 2015-02-19 on)",
                },
                "exact_places": {
                    "type": "boolean",
                    "default": true,
                    "title": "Only named places",
                    "description": "Leave out events placed only in a region or a country: they sit on its middle point",
                },
                "min_mentions": {
                    "type": "integer",
                    "default": 1,
                    "minimum": 1,
                    "maximum": 1000,
                    "title": "Fewest mentions",
                    "description": "How often the news mentioned the event in the first 15 minutes; a higher number leaves out more noise",
                },
                "max_results": {
                    "type": "integer",
                    "default": 200,
                    "minimum": 1,
                    "maximum": MAX_RESULTS,
                    "title": "Most reports",
                    "description": "The most mentioned come first",
                },
                "add_to_graph": {
                    "type": "boolean",
                    "default": false,
                    "title": "Add to the graph",
                    "description": "Also save each listed report as a conflict event entity. They then show among the case's entities and incidents too",
                },
            },
            "required": ["date_from", "date_to"],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(extra: Value) -> Result<GdeltInput, String> {
        let mut raw = json!({"bbox": [22, 44, 40, 53], "date_from": "2026-12-19", "date_to": "2026-12-20"});
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        GdeltInput::validate(&raw).map_err(|e| e[0].to_string())
    }

    #[test]
    fn geo006_an_input_names_an_area_and_a_range_of_days() {
        let input = read(json!({})).unwrap();
        assert_eq!(input.place, Place::Bbox([22.0, 44.0, 40.0, 53.0]));
        assert_eq!((input.events, input.translated, input.exact_places), (Events::Violence, true, true));
        assert_eq!((input.min_mentions, input.max_results, input.add_to_graph), (1, 200, false));
        let ring = json!([[22, 44], [40, 44], [40, 53], [22, 44]]);
        let polygon = json!({"bbox": null, "polygon": {"type": "Polygon", "coordinates": [ring]}});
        let input = read(polygon).unwrap();
        assert!(matches!(input.place, Place::Polygon(_)));
        assert_eq!(GdeltInput::validate(&input.dump().unwrap()).unwrap(), input);
    }

    #[test]
    fn geo006_what_cannot_be_searched_is_refused_where_it_stands() {
        let refused = |extra| read(extra).unwrap_err();
        assert!(refused(json!({"bbox": null})).contains("either bbox or polygon"));
        assert!(refused(json!({"bbox": [170, 0, -170, 10]})).contains("180th"));
        assert!(refused(json!({"date_from": "20/12/2026"})).starts_with("date_from: "));
        assert!(refused(json!({"date_from": "2013-03-31", "date_to": "2013-04-01"})).contains("2013-04-01"));
        assert!(refused(json!({"date_to": "2026-12-18"})).contains("before date_from"));
        assert!(read(json!({"date_from": "2026-11-20"})).is_ok());
        assert!(refused(json!({"date_from": "2026-11-19"})).contains("at most 31 days"));
        assert!(refused(json!({"events": "war"})).starts_with("events"));
        assert!(refused(json!({"min_mentions": 0})).starts_with("min_mentions: "));
        assert!(refused(json!({"max_results": 1001})).starts_with("max_results: "));
    }
}
