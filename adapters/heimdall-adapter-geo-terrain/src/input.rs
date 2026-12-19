//! The job input (`TerrainInput`, `Viewpoint`), checked as pydantic checks it: lax numbers and
//! booleans, bounds in pydantic's order (`le`, `lt`, `ge`, `gt`), list lengths as pydantic-core
//! counts them, and its messages and error locations.

use heimdall_adapter_sdk::{AdapterInput, InputError, LocPart};
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

/// One viewpoint: a point, and where the camera points (None: the full circle).
#[derive(Debug, Clone, PartialEq)]
pub struct Viewpoint {
    pub latitude: f64,
    pub longitude: f64,
    pub heading: Option<f64>,
    pub label: Option<String>,
}

/// The job input.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainInput {
    /// At least one; each gets a rendered skyline, and with a trace they are ranked.
    pub viewpoints: Vec<Viewpoint>,
    /// Horizontal, degrees (5..360, default 60).
    pub fov: f64,
    /// Eye height above ground, metres (0..10,000, default 2).
    pub eye_height_m: f64,
    /// How far to look, km (1..400, default 60).
    pub max_distance_km: f64,
    /// [x, y] points along the skyline in the picture, each 0..1 from the top-left corner (3..2000).
    pub trace: Option<Vec<[f64; 2]>>,
    /// Picture width / height, for the trace (0.1 < aspect < 20, default 1.5).
    pub aspect: f64,
    /// How far off a heading may be, degrees (0..180, default 10).
    pub heading_tolerance: f64,
    /// 0.2 tries fields of view ±20 % (0..0.5, default 0).
    pub fov_tolerance: f64,
    /// Treat everything below sea level as sea (default true).
    pub floor_at_sea_level: bool,
    /// The elevation source; None: the configured one.
    pub source: Option<String>,
}

impl TerrainInput {
    /// An input with the defaults and these viewpoints.
    pub fn new(viewpoints: Vec<Viewpoint>) -> Self {
        Self {
            viewpoints,
            fov: 60.0,
            eye_height_m: 2.0,
            max_distance_km: 60.0,
            trace: None,
            aspect: 1.5,
            heading_tolerance: 10.0,
            fov_tolerance: 0.0,
            floor_at_sea_level: true,
            source: None,
        }
    }
}

/// A bound of a float field, with the number as pydantic prints it.
#[derive(Clone, Copy)]
enum Bound {
    Le(f64, &'static str),
    Lt(f64, &'static str),
    Ge(f64, &'static str),
    Gt(f64, &'static str),
}

#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN fails every bound, as in pydantic
fn read_float(bounds: &'static [Bound]) -> impl Fn(&Value) -> Result<f64, String> {
    move |value| {
        let f = lax::float(value)?;
        // pydantic checks le, lt, ge, gt in this order; NaN fails the first.
        let mut ordered: Vec<&Bound> = bounds.iter().collect();
        ordered.sort_by_key(|b| match b {
            Bound::Le(..) => 0,
            Bound::Lt(..) => 1,
            Bound::Ge(..) => 2,
            Bound::Gt(..) => 3,
        });
        for b in ordered {
            match *b {
                Bound::Le(v, s) if !(f <= v) => {
                    return Err(format!("Input should be less than or equal to {s}"));
                }
                Bound::Lt(v, s) if !(f < v) => return Err(format!("Input should be less than {s}")),
                Bound::Ge(v, s) if !(f >= v) => {
                    return Err(format!("Input should be greater than or equal to {s}"));
                }
                Bound::Gt(v, s) if !(f > v) => return Err(format!("Input should be greater than {s}")),
                _ => {}
            }
        }
        Ok(f)
    }
}

/// A bool field. `lax::boolean` names every number it can't read "unable to interpret input";
/// pydantic says that only for a number it can read as an integer, and "Input should be a valid
/// boolean" for a float with a fraction or beyond an i64.
fn read_bool(value: &Value) -> Result<bool, String> {
    if let Value::Number(n) = value {
        let integral = if n.is_f64() {
            let f = n.as_f64().unwrap_or(f64::NAN);
            f.fract() == 0.0 && f > -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0
        } else {
            n.as_i64().is_some()
        };
        if !integral {
            return Err("Input should be a valid boolean".to_owned());
        }
    }
    lax::boolean(value)
}

fn read_opt_str(max_chars: Option<usize>) -> impl Fn(&Value) -> Result<Option<String>, String> {
    move |value| match value {
        Value::Null => Ok(None),
        Value::String(text) => match max_chars {
            Some(max) if text.chars().count() > max => {
                Err(format!("String should have at most {max} characters"))
            }
            _ => Ok(Some(text.clone())),
        },
        _ => Err("Input should be a valid string".to_owned()),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "item" } else { "items" }
}

/// Reads one field with `read`, or takes `default` when it is missing; errors go in `errors`.
fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: T,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> T {
    match object.get(name) {
        None => default,
        Some(value) => read(value).unwrap_or_else(|msg| {
            errors.push(InputError::at(name, msg));
            default
        }),
    }
}

fn prefixed(prefix: &[LocPart], error: InputError) -> InputError {
    let mut loc = prefix.to_vec();
    loc.extend(error.loc);
    InputError::new(loc, error.msg)
}

const LAT: &[Bound] = &[Bound::Ge(-85.0, "-85"), Bound::Le(85.0, "85")];
const LON: &[Bound] = &[Bound::Ge(-180.0, "-180"), Bound::Le(180.0, "180")];
const HEADING: &[Bound] = &[Bound::Ge(0.0, "0"), Bound::Lt(360.0, "360")];
const FOV: &[Bound] = &[Bound::Ge(5.0, "5"), Bound::Le(360.0, "360")];
const EYE: &[Bound] = &[Bound::Ge(0.0, "0"), Bound::Le(10_000.0, "10000")];
const DISTANCE: &[Bound] = &[Bound::Ge(1.0, "1"), Bound::Le(400.0, "400")];
const ASPECT: &[Bound] = &[Bound::Gt(0.1, "0.1"), Bound::Lt(20.0, "20")];
const HEADING_TOLERANCE: &[Bound] = &[Bound::Ge(0.0, "0"), Bound::Le(180.0, "180")];
const FOV_TOLERANCE: &[Bound] = &[Bound::Ge(0.0, "0"), Bound::Le(0.5, "0.5")];

fn read_viewpoint(value: &Value) -> Result<Viewpoint, Vec<InputError>> {
    let Some(object) = value.as_object() else {
        return Err(vec![InputError::new(
            Vec::new(),
            "Input should be a valid dictionary or instance of Viewpoint",
        )]);
    };
    let mut errors = Vec::new();
    let required = |name: &str, bounds: &'static [Bound], errors: &mut Vec<InputError>| match object.get(name)
    {
        None => {
            errors.push(InputError::at(name, "Field required"));
            0.0
        }
        Some(v) => read_float(bounds)(v).unwrap_or_else(|msg| {
            errors.push(InputError::at(name, msg));
            0.0
        }),
    };
    let latitude = required("latitude", LAT, &mut errors);
    let longitude = required("longitude", LON, &mut errors);
    let heading = field(object, "heading", None, &mut errors, |v| {
        if v.is_null() { Ok(None) } else { read_float(HEADING)(v).map(Some) }
    });
    let label = field(object, "label", None, &mut errors, read_opt_str(Some(120)));
    if errors.is_empty() { Ok(Viewpoint { latitude, longitude, heading, label }) } else { Err(errors) }
}

/// pydantic-core's list validation: items in order, their errors at their index; more than `max`
/// items is one error that replaces the others, as soon as the count passes it; fewer than `min`
/// only when every item passed.
fn read_list<T>(
    value: &Value,
    min: usize,
    max: Option<usize>,
    item: impl Fn(&Value) -> Result<T, Vec<InputError>>,
) -> Result<Vec<T>, Vec<InputError>> {
    let Value::Array(items) = value else {
        return Err(vec![InputError::new(Vec::new(), "Input should be a valid list")]);
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for (i, raw) in items.iter().enumerate() {
        let result = item(raw);
        if let Some(max) = max
            && i + 1 > max
        {
            return Err(vec![InputError::new(
                Vec::new(),
                format!(
                    "List should have at most {max} {} after validation, not {}",
                    plural(max),
                    items.len()
                ),
            )]);
        }
        match result {
            Ok(v) => out.push(v),
            Err(errs) => errors.extend(errs.into_iter().map(|e| prefixed(&[LocPart::Index(i)], e))),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    if out.len() < min {
        return Err(vec![InputError::new(
            Vec::new(),
            format!("List should have at least {min} {} after validation, not {}", plural(min), out.len()),
        )]);
    }
    Ok(out)
}

fn read_point(value: &Value) -> Result<[f64; 2], Vec<InputError>> {
    let xs = read_list(value, 2, Some(2), |v| {
        lax::float(v).map_err(|msg| vec![InputError::new(Vec::new(), msg)])
    })?;
    Ok([xs[0], xs[1]])
}

impl AdapterInput for TerrainInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of TerrainInput",
            )]);
        };
        let mut errors = Vec::new();
        let viewpoints = match object.get("viewpoints") {
            None => {
                errors.push(InputError::at("viewpoints", "Field required"));
                Vec::new()
            }
            Some(value) => read_list(value, 1, None, read_viewpoint).unwrap_or_else(|errs| {
                errors.extend(errs.into_iter().map(|e| prefixed(&[LocPart::from("viewpoints")], e)));
                Vec::new()
            }),
        };
        let mut input = TerrainInput::new(viewpoints);
        input.fov = field(object, "fov", 60.0, &mut errors, read_float(FOV));
        input.eye_height_m = field(object, "eye_height_m", 2.0, &mut errors, read_float(EYE));
        input.max_distance_km = field(object, "max_distance_km", 60.0, &mut errors, read_float(DISTANCE));
        input.trace = match object.get("trace") {
            None | Some(Value::Null) => None,
            Some(value) => read_list(value, 3, Some(2000), read_point).map(Some).unwrap_or_else(|errs| {
                errors.extend(errs.into_iter().map(|e| prefixed(&[LocPart::from("trace")], e)));
                None
            }),
        };
        input.aspect = field(object, "aspect", 1.5, &mut errors, read_float(ASPECT));
        input.heading_tolerance =
            field(object, "heading_tolerance", 10.0, &mut errors, read_float(HEADING_TOLERANCE));
        input.fov_tolerance = field(object, "fov_tolerance", 0.0, &mut errors, read_float(FOV_TOLERANCE));
        input.floor_at_sea_level = field(object, "floor_at_sea_level", true, &mut errors, read_bool);
        input.source = field(object, "source", None, &mut errors, read_opt_str(None));
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "viewpoints": self.viewpoints.iter().map(|v| json!({
                "latitude": v.latitude,
                "longitude": v.longitude,
                "heading": v.heading,
                "label": v.label,
            })).collect::<Vec<_>>(),
            "fov": self.fov,
            "eye_height_m": self.eye_height_m,
            "max_distance_km": self.max_distance_km,
            "trace": self.trace,
            "aspect": self.aspect,
            "heading_tolerance": self.heading_tolerance,
            "fov_tolerance": self.fov_tolerance,
            "floor_at_sea_level": self.floor_at_sea_level,
            "source": self.source,
        }))
    }

    fn json_schema() -> Value {
        json!({
            "$defs": {
                "Viewpoint": {
                    "properties": {
                        "latitude": {"maximum": 85.0, "minimum": -85.0, "title": "Latitude", "type": "number"},
                        "longitude": {"maximum": 180, "minimum": -180, "title": "Longitude", "type": "number"},
                        "heading": {
                            "anyOf": [{"exclusiveMaximum": 360, "minimum": 0, "type": "number"}, {"type": "null"}],
                            "default": null,
                            "description": "Where the camera points, degrees clockwise from north. Empty: the full circle.",
                            "title": "Heading",
                        },
                        "label": {
                            "anyOf": [{"maxLength": 120, "type": "string"}, {"type": "null"}],
                            "default": null,
                            "title": "Label",
                        },
                    },
                    "required": ["latitude", "longitude"],
                    "title": "Viewpoint",
                    "type": "object",
                },
            },
            "properties": {
                "viewpoints": {
                    "description": "Each gets a rendered skyline; with a trace they are ranked",
                    "items": {"$ref": "#/$defs/Viewpoint"},
                    "minItems": 1,
                    "title": "Viewpoints",
                    "type": "array",
                },
                "fov": {"default": 60.0, "description": "Horizontal, degrees", "maximum": 360, "minimum": 5, "title": "Field of view", "type": "number"},
                "eye_height_m": {"default": 2.0, "maximum": 10000, "minimum": 0, "title": "Eye height above ground (m)", "type": "number"},
                "max_distance_km": {"default": 60.0, "maximum": 400, "minimum": 1, "title": "How far to look (km)", "type": "number"},
                "trace": {
                    "anyOf": [
                        {
                            "items": {"items": {"type": "number"}, "maxItems": 2, "minItems": 2, "type": "array"},
                            "maxItems": 2000,
                            "minItems": 3,
                            "type": "array",
                        },
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "[x, y] points along the skyline in the picture, each 0..1 from the top-left corner",
                    "title": "Traced skyline",
                },
                "aspect": {"default": 1.5, "exclusiveMaximum": 20, "exclusiveMinimum": 0.1, "title": "Picture width / height (for the trace)", "type": "number"},
                "heading_tolerance": {"default": 10.0, "description": "How far off a heading may be, degrees", "maximum": 180, "minimum": 0, "title": "Heading tolerance", "type": "number"},
                "fov_tolerance": {"default": 0.0, "description": "0.2 tries fields of view \u{b1}20%", "maximum": 0.5, "minimum": 0, "title": "Field-of-view tolerance", "type": "number"},
                "floor_at_sea_level": {"default": true, "description": "Off for land below sea level", "title": "Treat everything below sea level as sea", "type": "boolean"},
                "source": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": null, "description": "Default: the configured one", "title": "Elevation source"},
            },
            "required": ["viewpoints"],
            "title": "TerrainInput",
            "type": "object",
        })
    }
}
