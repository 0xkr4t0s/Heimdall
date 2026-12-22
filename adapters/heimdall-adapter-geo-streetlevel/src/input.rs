//! The job input: numbers only, so nothing from the case can reach Mapillary but a position.

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_geoint_types::lax;
use serde::Serialize;
use serde_json::{Map, Value, json};

/// A point, how far around it to look, and how many photos to list and to capture.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreetLevelInput {
    pub latitude: f64,
    pub longitude: f64,
    /// Metres around the point.
    pub radius_m: f64,
    /// The most photos listed as results, nearest first.
    pub max_results: i64,
    /// How many of those are captured as evidence, nearest first.
    pub capture: i64,
    /// Only photos looking this way (degrees clockwise from north); 360° photos look every way.
    pub heading: Option<f64>,
    /// How far a photo's compass angle may be from `heading`, either way.
    pub heading_tolerance: f64,
}

/// A finite number within `min..=max`, read as pydantic reads a float field.
fn number(min: f64, max: f64) -> impl Fn(&Value) -> Result<f64, String> {
    move |value| {
        let f = lax::float(value)?;
        if f.is_nan() || f > max {
            Err(format!("Input should be less than or equal to {max}"))
        } else if f < min {
            Err(format!("Input should be greater than or equal to {min}"))
        } else {
            Ok(f)
        }
    }
}

fn integer(min: i64, max: i64) -> impl Fn(&Value) -> Result<i64, String> {
    move |value| match lax::int(value)? {
        n if n < min => Err(format!("Input should be greater than or equal to {min}")),
        n if n > max => Err(format!("Input should be less than or equal to {max}")),
        n => Ok(n),
    }
}

/// Reads one field; absent is `default`, or "Field required" without one.
fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: Option<T>,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    let Some(value) = object.get(name) else {
        if default.is_none() {
            errors.push(InputError::at(name, "Field required"));
        }
        return default;
    };
    read(value).map_err(|msg| errors.push(InputError::at(name, msg))).ok()
}

impl AdapterInput for StreetLevelInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of StreetLevelInput",
            )]);
        };
        let mut errors = Vec::new();
        let e = &mut errors;
        let latitude = field(object, "latitude", None, e, number(-85.0, 85.0));
        let longitude = field(object, "longitude", None, e, number(-180.0, 180.0));
        let radius_m = field(object, "radius_m", Some(50.0), e, number(1.0, 1000.0));
        let max_results = field(object, "max_results", Some(20), e, integer(1, 100));
        let capture = field(object, "capture", Some(4), e, integer(0, 20));
        let heading = field(object, "heading", Some(None), e, |value| {
            if value.is_null() { Ok(None) } else { number(0.0, 360.0)(value).map(Some) }
        });
        let heading_tolerance = field(object, "heading_tolerance", Some(45.0), e, number(1.0, 180.0));
        match (latitude, longitude, radius_m, max_results, capture, heading, heading_tolerance) {
            (
                Some(latitude),
                Some(longitude),
                Some(radius_m),
                Some(max_results),
                Some(capture),
                Some(heading),
                Some(heading_tolerance),
            ) => Ok(Self { latitude, longitude, radius_m, max_results, capture, heading, heading_tolerance }),
            _ => Err(errors),
        }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "latitude": {"maximum": 85, "minimum": -85, "title": "Latitude", "type": "number"},
                "longitude": {"maximum": 180, "minimum": -180, "title": "Longitude", "type": "number"},
                "radius_m": {
                    "default": 50,
                    "description": "How far around the point to look, in metres",
                    "maximum": 1000,
                    "minimum": 1,
                    "title": "Radius (m)",
                    "type": "number",
                },
                "max_results": {
                    "default": 20,
                    "description": "The most photos listed, nearest first",
                    "maximum": 100,
                    "minimum": 1,
                    "title": "Photos to list",
                    "type": "integer",
                },
                "capture": {
                    "default": 4,
                    "description": "How many of the nearest listed photos are saved as evidence",
                    "maximum": 20,
                    "minimum": 0,
                    "title": "Photos to capture",
                    "type": "integer",
                },
                "heading": {
                    "anyOf": [{"maximum": 360, "minimum": 0, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "description": "Only photos looking this way, in degrees clockwise from north (360° photos always count)",
                    "title": "Heading",
                },
                "heading_tolerance": {
                    "default": 45,
                    "description": "How far a photo's direction may be from the heading, either way",
                    "maximum": 180,
                    "minimum": 1,
                    "title": "Heading tolerance",
                    "type": "number",
                },
            },
            "required": ["latitude", "longitude"],
            "title": "StreetLevelInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}
