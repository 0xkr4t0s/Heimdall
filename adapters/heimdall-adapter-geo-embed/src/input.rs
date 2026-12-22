//! The job input. Flat numbers and one choice, so the job form can show it; nothing of the case can
//! reach the source but which files and parts are read.

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_geoint_types::lax;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The first year of the embeddings. The last grows by one a year; the index says.
pub const FIRST_YEAR: i64 = 2017;
const LAST_YEAR: i64 = 2100;
/// Cell sizes the files hold that make sense for a search, metres.
pub const RESOLUTIONS: [i64; 6] = [10, 20, 40, 80, 160, 320];

/// What to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Places that look like the patch.
    Similar,
    /// Places that look different in `compare_year`.
    Change,
}

/// An area, a year, and either a patch to look for or a second year to compare with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmbedInput {
    pub mode: Mode,
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
    pub year: i64,
    /// Centre of the patch, inside the area or anywhere else (`similar`).
    pub patch_latitude: Option<f64>,
    pub patch_longitude: Option<f64>,
    /// The year `year` is compared with (`change`).
    pub compare_year: Option<i64>,
    /// Side of the square that is compared: the patch, and every place it is held against.
    pub size_m: f64,
    /// Cell size; None: the finest the run's budget allows.
    pub resolution_m: Option<i64>,
    pub max_results: i64,
}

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

fn nullable<T>(read: impl Fn(&Value) -> Result<T, String>) -> impl Fn(&Value) -> Result<Option<T>, String> {
    move |value| if value.is_null() { Ok(None) } else { read(value).map(Some) }
}

fn mode(value: &Value) -> Result<Mode, String> {
    Mode::deserialize(value).map_err(|_| "Input should be 'similar' or 'change'".to_owned())
}

fn resolution(value: &Value) -> Result<i64, String> {
    let n = lax::int(value)?;
    if RESOLUTIONS.contains(&n) {
        Ok(n)
    } else {
        Err("Input should be 10, 20, 40, 80, 160 or 320".to_owned())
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

impl EmbedInput {
    /// What the fields must be together.
    fn check(self) -> Result<Self, Vec<InputError>> {
        let mut errors = Vec::new();
        if self.west >= self.east {
            errors.push(InputError::at(
                "east",
                "Should be east of west (split a box that crosses the antimeridian)",
            ));
        }
        if self.south >= self.north {
            errors.push(InputError::at("north", "Should be north of south"));
        }
        match self.mode {
            Mode::Similar => {
                for (name, value) in
                    [("patch_latitude", self.patch_latitude), ("patch_longitude", self.patch_longitude)]
                {
                    if value.is_none() {
                        errors.push(InputError::at(name, "Needed to look for similar places"));
                    }
                }
                if self.compare_year.is_some() {
                    errors.push(InputError::at("compare_year", "Only for change"));
                }
            }
            Mode::Change => {
                match self.compare_year {
                    None => errors.push(InputError::at("compare_year", "Needed to look for change")),
                    Some(year) if year == self.year => {
                        errors.push(InputError::at("compare_year", "Should be another year than year"));
                    }
                    Some(_) => {}
                }
                for (name, value) in
                    [("patch_latitude", self.patch_latitude), ("patch_longitude", self.patch_longitude)]
                {
                    if value.is_some() {
                        errors.push(InputError::at(name, "Only for similar"));
                    }
                }
            }
        }
        if errors.is_empty() { Ok(self) } else { Err(errors) }
    }
}

impl AdapterInput for EmbedInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of EmbedInput",
            )]);
        };
        let mut errors = Vec::new();
        let e = &mut errors;
        let mode = field(object, "mode", Some(Mode::Similar), e, mode);
        let west = field(object, "west", None, e, number(-180.0, 180.0));
        let south = field(object, "south", None, e, number(-80.0, 84.0));
        let east = field(object, "east", None, e, number(-180.0, 180.0));
        let north = field(object, "north", None, e, number(-80.0, 84.0));
        let year = field(object, "year", None, e, integer(FIRST_YEAR, LAST_YEAR));
        let patch_latitude = field(object, "patch_latitude", Some(None), e, nullable(number(-80.0, 84.0)));
        let patch_longitude =
            field(object, "patch_longitude", Some(None), e, nullable(number(-180.0, 180.0)));
        let compare_year =
            field(object, "compare_year", Some(None), e, nullable(integer(FIRST_YEAR, LAST_YEAR)));
        let size_m = field(object, "size_m", Some(100.0), e, number(10.0, 2000.0));
        let resolution_m = field(object, "resolution_m", Some(None), e, nullable(resolution));
        let max_results = field(object, "max_results", Some(20), e, integer(1, 100));
        match (mode, west, south, east, north, year) {
            (Some(mode), Some(west), Some(south), Some(east), Some(north), Some(year))
                if errors.is_empty() =>
            {
                Self {
                    mode,
                    west,
                    south,
                    east,
                    north,
                    year,
                    patch_latitude: patch_latitude.flatten(),
                    patch_longitude: patch_longitude.flatten(),
                    compare_year: compare_year.flatten(),
                    size_m: size_m.unwrap_or(100.0),
                    resolution_m: resolution_m.flatten(),
                    max_results: max_results.unwrap_or(20),
                }
                .check()
            }
            _ => Err(errors),
        }
    }

    fn json_schema() -> Value {
        let degrees = |title: &str, min: i64, max: i64| json!({"maximum": max, "minimum": min, "title": title, "type": "number"});
        json!({
            "properties": {
                "mode": {
                    "default": "similar",
                    "description": "similar: places that look like the patch; change: places that look different in the other year",
                    "enum": ["similar", "change"],
                    "title": "Look for",
                    "type": "string",
                },
                "west": degrees("Area: west", -180, 180),
                "south": degrees("Area: south", -80, 84),
                "east": degrees("Area: east", -180, 180),
                "north": degrees("Area: north", -80, 84),
                "year": {
                    "description": "2017 or later; each year's data comes out early in the next",
                    "maximum": LAST_YEAR,
                    "minimum": FIRST_YEAR,
                    "title": "Year",
                    "type": "integer",
                },
                "patch_latitude": {
                    "anyOf": [{"maximum": 84, "minimum": -80, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "description": "Similar: the middle of the example to look for; it may lie outside the area",
                    "title": "Patch: latitude",
                },
                "patch_longitude": {
                    "anyOf": [{"maximum": 180, "minimum": -180, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "title": "Patch: longitude",
                },
                "compare_year": {
                    "anyOf": [
                        {"maximum": LAST_YEAR, "minimum": FIRST_YEAR, "type": "integer"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "Change: the year to compare with",
                    "title": "Other year",
                },
                "size_m": {
                    "default": 100,
                    "description": "Side of the square that is compared, in metres: about the size of the thing looked for",
                    "maximum": 2000,
                    "minimum": 10,
                    "title": "Size (m)",
                    "type": "number",
                },
                "resolution_m": {
                    "anyOf": [{"enum": RESOLUTIONS, "type": "integer"}, {"type": "null"}],
                    "default": null,
                    "description": "Cell size in metres; left out, the finest that fits (10 m up to about 20 km across)",
                    "title": "Cell size (m)",
                },
                "max_results": {
                    "default": 20,
                    "description": "The most places listed, best first",
                    "maximum": 100,
                    "minimum": 1,
                    "title": "Places to list",
                    "type": "integer",
                },
            },
            "required": ["west", "south", "east", "north", "year"],
            "title": "EmbedInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}
