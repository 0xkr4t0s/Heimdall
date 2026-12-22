//! The job input of `geo_weather`: a place, days, and what a picture shows of the weather.

use heimdall_adapter_sdk::{AdapterInput, InputError, from_serde};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::macros::format_description;
use time::{Date, Time};

use crate::weather::{ARCHIVE_START, DAY, Seen};

/// A place and the days to look up, both included, in UTC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherInput {
    pub latitude: f64,
    pub longitude: f64,
    /// `2024-06-01`.
    pub date_from: String,
    pub date_to: String,
    /// With it, the run says which hours fit.
    #[serde(default)]
    pub seen: Option<Seen>,
}

/// Midnight UTC of a day written `2024-06-01`.
fn midnight(text: &str) -> Option<i64> {
    let day = Date::parse(text, format_description!("[year]-[month]-[day]")).ok()?;
    Some(day.with_time(Time::MIDNIGHT).assume_utc().unix_timestamp())
}

impl WeatherInput {
    /// The first and last moment of the days asked about.
    pub fn span(&self) -> Option<(i64, i64)> {
        Some((midnight(&self.date_from)?, midnight(&self.date_to)? + DAY - 1))
    }
}

/// Errors for a place that isn't on the globe.
pub fn check_place(latitude: f64, longitude: f64, errors: &mut Vec<InputError>) {
    if !(-90.0..=90.0).contains(&latitude) {
        errors.push(InputError::at("latitude", "Input should be between -90 and 90"));
    }
    if !(-180.0..=180.0).contains(&longitude) {
        errors.push(InputError::at("longitude", "Input should be between -180 and 180"));
    }
}

impl AdapterInput for WeatherInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let input: Self = from_serde(raw)?;
        let mut errors = Vec::new();
        check_place(input.latitude, input.longitude, &mut errors);
        for (field, text) in [("date_from", &input.date_from), ("date_to", &input.date_to)] {
            match midnight(text) {
                None => errors.push(InputError::at(field, "Input should be a day written YYYY-MM-DD")),
                Some(at) if at < ARCHIVE_START => {
                    errors.push(InputError::at(field, "the archive begins on 1940-01-01"));
                }
                Some(_) => {}
            }
        }
        if errors.is_empty() && input.span().is_some_and(|(from, to)| from > to) {
            errors.push(InputError::at("date_to", "date_to is before date_from"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let day = |title: &str, description: &str| json!({"description": description, "format": "date", "title": title, "type": "string"});
        let mut seen = Seen::json_schema();
        seen["description"] =
            json!("What the picture shows of the weather; the run then lists the hours that fit");
        json!({
            "additionalProperties": false,
            "properties": {
                "latitude": {"maximum": 90, "minimum": -90, "title": "Latitude", "type": "number"},
                "longitude": {"maximum": 180, "minimum": -180, "title": "Longitude", "type": "number"},
                "date_from": day("First day", "The first day to look up (UTC)"),
                "date_to": day("Last day", "The last day to look up (UTC), at most a year after the first"),
                "seen": {"anyOf": [seen, {"type": "null"}], "default": null, "title": "Seen"},
            },
            "required": ["latitude", "longitude", "date_from", "date_to"],
            "title": "WeatherInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}
