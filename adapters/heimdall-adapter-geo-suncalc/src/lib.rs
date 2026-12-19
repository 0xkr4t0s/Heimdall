//! `geo_suncalc`: sun and shadow checks computed locally, with no network (MG.5b, GEO-016, card
//! A15). Port of `backend/heimdall/adapters/geo_suncalc/`.
//!
//! Three modes:
//!
//! - `position`: the sun's azimuth and elevation at a place and time.
//! - `times`: at a known place, the times in a window when the sun matched what the picture shows:
//!   a shadow bearing (or the sun's azimuth) and/or a shadow-to-object ratio (or the sun's elevation).
//! - `latitudes`: at a known UTC time (or at local solar noon on a date), the latitudes where the
//!   sun stood at the elevation a shadow ratio implies; along one meridian if the longitude is
//!   given, otherwise the whole circle of places that saw the sun at that elevation.
//!
//! Each run returns constraints in the solver's vocabulary (`sun` and `lat_band`) and a GeoJSON
//! FeatureCollection for the map. Shadow bearings are true-north bearings from the object's foot to
//! the tip of its shadow; a ratio is shadow length over object height on level ground. Nothing is
//! captured and nothing is emitted to the graph.

pub mod calc;
pub mod py;
pub mod solar;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
};
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::lax;
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use calc::{
    Stop, SunResult, SunSample, SunWindow, run_latitudes, run_position, run_times, sample, solar_noon,
};
pub use py::Crash;

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_suncalc's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoSuncalc {
    GeoSuncalc
}

/// The mode of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Position,
    Times,
    Latitudes,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Position => "position",
            Mode::Times => "times",
            Mode::Latitudes => "latitudes",
        }
    }
}

/// The job input (`SunInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct SunInput {
    pub mode: Mode,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// With a timezone or offset (position, latitudes).
    pub time: Option<PyDateTime>,
    pub time_from: Option<PyDateTime>,
    pub time_to: Option<PyDateTime>,
    /// The picture was taken at local solar noon on the date of `time`.
    pub local_noon: bool,
    /// True north, object → shadow tip.
    pub shadow_bearing_deg: Option<f64>,
    pub sun_azimuth_deg: Option<f64>,
    pub azimuth_tolerance_deg: f64,
    /// Shadow length / object height.
    pub shadow_ratio: Option<f64>,
    /// Fraction of the ratio, 0.1 = ±10%.
    pub ratio_tolerance: f64,
    pub sun_elevation_deg: Option<f64>,
    pub elevation_tolerance_deg: f64,
}

impl SunInput {
    /// An input with the defaults and this mode.
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            latitude: None,
            longitude: None,
            time: None,
            time_from: None,
            time_to: None,
            local_noon: false,
            shadow_bearing_deg: None,
            sun_azimuth_deg: None,
            azimuth_tolerance_deg: 5.0,
            shadow_ratio: None,
            ratio_tolerance: 0.1,
            sun_elevation_deg: None,
            elevation_tolerance_deg: 2.0,
        }
    }

    /// The sun's azimuth the measurement implies (a shadow points away from the sun).
    pub fn azimuth(&self) -> Option<f64> {
        match self.shadow_bearing_deg {
            Some(b) => Some(py::modulo(b + 180.0, 360.0)),
            None => self.sun_azimuth_deg,
        }
    }

    /// (nominal, low, high) apparent elevation the measurement implies, degrees.
    pub fn elevation_band(&self) -> Option<(f64, f64, f64)> {
        if let Some(r) = self.shadow_ratio {
            let t = self.ratio_tolerance;
            return Some((
                solar::elevation_from_ratio(r),
                solar::elevation_from_ratio(r * (1.0 + t)),
                solar::elevation_from_ratio(r * (1.0 - t)),
            ));
        }
        self.sun_elevation_deg.map(|e| {
            let t = self.elevation_tolerance_deg;
            (e, py::max(0.0, e - t), py::min(90.0, e + t))
        })
    }
}

/// A bound of a float field, checked in pydantic's order (`le`, `lt`, `ge`, `gt`), so NaN fails the
/// upper bound every field here has.
#[derive(Clone, Copy)]
enum Bound {
    Le(i64),
    Lt(i64),
    Ge(i64),
    Gt(i64),
}

fn checked_float(value: &Value, bounds: &[Bound]) -> Result<f64, String> {
    let f = lax::float(value)?;
    #[allow(clippy::cast_precision_loss)] // small bounds
    for bound in bounds {
        let ok = match *bound {
            Bound::Le(b) => f <= b as f64,
            Bound::Lt(b) => f < b as f64,
            Bound::Ge(b) => f >= b as f64,
            Bound::Gt(b) => f > b as f64,
        };
        if !ok {
            return Err(match *bound {
                Bound::Le(b) => format!("Input should be less than or equal to {b}"),
                Bound::Lt(b) => format!("Input should be less than {b}"),
                Bound::Ge(b) => format!("Input should be greater than or equal to {b}"),
                Bound::Gt(b) => format!("Input should be greater than {b}"),
            });
        }
    }
    Ok(f)
}

/// A bool field. `lax::boolean` names every number it can't read "unable to interpret input";
/// pydantic says that only for a number it can read as an integer, and "Input should be a valid
/// boolean" for a float with a fraction or beyond an i64 (as in `demo_echo`).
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

/// An `AwareDatetime` field: a `datetime` read as pydantic reads it (speedate, pydantic-core's own
/// parser, with pydantic's settings), then refused without a zone.
fn read_aware(value: &Value) -> Result<PyDateTime, String> {
    let t = read_datetime(value)?;
    if t.offset.is_none() {
        return Err("Input should have timezone info".to_owned());
    }
    Ok(t)
}

/// pydantic's settings for speedate: timestamps in seconds or milliseconds by size, extra fraction
/// digits cut, a timestamp read as UTC.
const TIME_CONFIG: speedate::DateTimeConfig = speedate::DateTimeConfig {
    timestamp_unit: speedate::TimestampUnit::Infer,
    time_config: speedate::TimeConfig {
        microseconds_precision_overflow_behavior: speedate::MicrosecondsPrecisionOverflowBehavior::Truncate,
        unix_timestamp_offset: Some(0),
    },
};

fn speedate_message(prefix: &str, err: speedate::ParseError) -> String {
    use strum::EnumMessage as _;
    format!("{prefix}, {}", err.get_documentation().unwrap_or_default())
}

/// A `datetime` field in lax mode: text through speedate's datetime (a number string is a
/// timestamp), else a bare date at midnight, else the date parser's error; a number as a timestamp.
fn read_datetime(value: &Value) -> Result<PyDateTime, String> {
    let parsed = match value {
        Value::String(text) => {
            let bytes = text.as_bytes();
            match speedate::DateTime::parse_bytes_with_config(bytes, &TIME_CONFIG) {
                Ok(dt) => dt,
                Err(_) => {
                    return match speedate::Date::parse_bytes_with_config(
                        bytes,
                        &speedate::DateConfig::default(),
                    ) {
                        Ok(d) => to_py(d, (0, 0, 0, 0), None),
                        Err(err) => Err(speedate_message("Input should be a valid datetime or date", err)),
                    };
                }
            }
        }
        Value::Number(n) => {
            let made = match n.as_i64() {
                Some(ts) => speedate::DateTime::from_timestamp_with_config(ts, 0, &TIME_CONFIG),
                None if n.is_f64() => {
                    let f = n.as_f64().unwrap_or(f64::NAN);
                    if f.is_nan() {
                        return Err("Input should be a valid datetime, NaN values not permitted".to_owned());
                    }
                    speedate::DateTime::from_float_with_config(f, &TIME_CONFIG)
                }
                // Beyond an i64 is far beyond year 9999.
                None => Err(speedate::ParseError::DateTooLarge),
            };
            made.map_err(|err| speedate_message("Input should be a valid datetime", err))?
        }
        _ => return Err("Input should be a valid datetime".to_owned()),
    };
    let t = parsed.time;
    to_py(parsed.date, (t.hour, t.minute, t.second, t.microsecond), t.tz_offset)
}

fn to_py(
    date: speedate::Date,
    (hour, minute, second, micro): (u8, u8, u8, u32),
    offset: Option<i32>,
) -> Result<PyDateTime, String> {
    use time::{PrimitiveDateTime, UtcOffset};
    let invalid = || "Input should be a valid datetime".to_owned();
    let month = time::Month::try_from(date.month).map_err(|_| invalid())?;
    let day = time::Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())?;
    let at = time::Time::from_hms_micro(hour, minute, second, micro).map_err(|_| invalid())?;
    let offset = offset.map(UtcOffset::from_whole_seconds).transpose().map_err(|_| invalid())?;
    Ok(PyDateTime { local: PrimitiveDateTime::new(day, at), offset })
}

fn read_mode(value: &Value) -> Result<Mode, String> {
    match value.as_str() {
        Some("position") => Ok(Mode::Position),
        Some("times") => Ok(Mode::Times),
        Some("latitudes") => Ok(Mode::Latitudes),
        _ => Err("Input should be 'position', 'times' or 'latitudes'".to_owned()),
    }
}

/// An optional field: missing or null is None, anything else goes through `read`.
fn optional<T>(
    object: &Map<String, Value>,
    name: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    match object.get(name) {
        None | Some(Value::Null) => None,
        Some(value) => read(value).map_err(|msg| errors.push(InputError::at(name, msg))).ok(),
    }
}

/// A field with a default.
fn with_default<T>(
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

impl AdapterInput for SunInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        use Bound::{Ge, Gt, Le, Lt};
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of SunInput",
            )]);
        };
        let mut errors = Vec::new();
        let mode = match object.get("mode") {
            None => {
                errors.push(InputError::at("mode", "Field required"));
                None
            }
            Some(value) => read_mode(value).map_err(|msg| errors.push(InputError::at("mode", msg))).ok(),
        };
        let mut input = SunInput::new(mode.unwrap_or(Mode::Position));
        input.latitude = optional(object, "latitude", &mut errors, |v| checked_float(v, &[Le(90), Ge(-90)]));
        input.longitude =
            optional(object, "longitude", &mut errors, |v| checked_float(v, &[Le(180), Ge(-180)]));
        input.time = optional(object, "time", &mut errors, read_aware);
        input.time_from = optional(object, "time_from", &mut errors, read_aware);
        input.time_to = optional(object, "time_to", &mut errors, read_aware);
        input.local_noon = with_default(object, "local_noon", false, &mut errors, read_bool);
        input.shadow_bearing_deg =
            optional(object, "shadow_bearing_deg", &mut errors, |v| checked_float(v, &[Lt(360), Ge(0)]));
        input.sun_azimuth_deg =
            optional(object, "sun_azimuth_deg", &mut errors, |v| checked_float(v, &[Lt(360), Ge(0)]));
        input.azimuth_tolerance_deg = with_default(object, "azimuth_tolerance_deg", 5.0, &mut errors, |v| {
            checked_float(v, &[Le(90), Gt(0)])
        });
        input.shadow_ratio =
            optional(object, "shadow_ratio", &mut errors, |v| checked_float(v, &[Le(1000), Gt(0)]));
        input.ratio_tolerance =
            with_default(object, "ratio_tolerance", 0.1, &mut errors, |v| checked_float(v, &[Lt(1), Gt(0)]));
        input.sun_elevation_deg =
            optional(object, "sun_elevation_deg", &mut errors, |v| checked_float(v, &[Le(90), Gt(0)]));
        input.elevation_tolerance_deg =
            with_default(object, "elevation_tolerance_deg", 2.0, &mut errors, |v| {
                checked_float(v, &[Le(45), Gt(0)])
            });
        if !errors.is_empty() {
            return Err(errors);
        }
        // The model validator runs only on valid fields.
        let shape = if input.shadow_bearing_deg.is_some() && input.sun_azimuth_deg.is_some() {
            Some("Value error, give a shadow bearing or a sun azimuth, not both")
        } else if input.shadow_ratio.is_some() && input.sun_elevation_deg.is_some() {
            Some("Value error, give a shadow ratio or a sun elevation, not both")
        } else {
            None
        };
        match shape {
            Some(msg) => Err(vec![InputError::new(Vec::new(), msg)]),
            None => Ok(input),
        }
    }

    /// `model_dump(mode="json")`: every field, floats as floats, times as pydantic writes them.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "mode": self.mode.as_str(),
            "latitude": self.latitude,
            "longitude": self.longitude,
            "time": self.time,
            "time_from": self.time_from,
            "time_to": self.time_to,
            "local_noon": self.local_noon,
            "shadow_bearing_deg": self.shadow_bearing_deg,
            "sun_azimuth_deg": self.sun_azimuth_deg,
            "azimuth_tolerance_deg": self.azimuth_tolerance_deg,
            "shadow_ratio": self.shadow_ratio,
            "ratio_tolerance": self.ratio_tolerance,
            "sun_elevation_deg": self.sun_elevation_deg,
            "elevation_tolerance_deg": self.elevation_tolerance_deg,
        }))
    }

    fn json_schema() -> Value {
        let number = |extra: Value| {
            let mut schema = json!({"type": "number"});
            if let (Some(s), Value::Object(e)) = (schema.as_object_mut(), extra) {
                s.extend(e);
            }
            schema
        };
        let nullable = |inner: Value, title: &str| json!({"anyOf": [inner, {"type": "null"}], "default": null, "title": title});
        let with_description = |mut v: Value, d: &str| {
            if let Some(o) = v.as_object_mut() {
                o.insert("description".into(), d.into());
            }
            v
        };
        let datetime = json!({"format": "date-time", "type": "string"});
        json!({
            "properties": {
                "mode": {"enum": ["position", "times", "latitudes"], "title": "Mode", "type": "string"},
                "latitude": nullable(number(json!({"maximum": 90, "minimum": -90})), "Latitude"),
                "longitude": nullable(number(json!({"maximum": 180, "minimum": -180})), "Longitude"),
                "time": with_description(
                    nullable(datetime.clone(), "Time"),
                    "With a timezone or offset (position, latitudes)",
                ),
                "time_from": nullable(datetime.clone(), "From (times)"),
                "time_to": nullable(datetime, "To (times)"),
                "local_noon": {
                    "default": false,
                    "description": "The picture was taken at local solar noon on the date of `time`",
                    "title": "At local solar noon (latitudes)",
                    "type": "boolean",
                },
                "shadow_bearing_deg": with_description(
                    nullable(number(json!({"exclusiveMaximum": 360, "minimum": 0})), "Shadow bearing"),
                    "True north, object \u{2192} shadow tip",
                ),
                "sun_azimuth_deg": nullable(number(json!({"exclusiveMaximum": 360, "minimum": 0})), "Sun azimuth"),
                "azimuth_tolerance_deg": number(json!({
                    "default": 5.0, "exclusiveMinimum": 0, "maximum": 90, "title": "Azimuth tolerance",
                })),
                "shadow_ratio": with_description(
                    nullable(number(json!({"exclusiveMinimum": 0, "maximum": 1000})), "Shadow ratio"),
                    "Shadow length / object height",
                ),
                "ratio_tolerance": number(json!({
                    "default": 0.1,
                    "description": "Fraction of the ratio, 0.1 = \u{b1}10%",
                    "exclusiveMaximum": 1,
                    "exclusiveMinimum": 0,
                    "title": "Ratio tolerance",
                })),
                "sun_elevation_deg": nullable(number(json!({"exclusiveMinimum": 0, "maximum": 90})), "Sun elevation"),
                "elevation_tolerance_deg": number(json!({
                    "default": 2.0, "exclusiveMinimum": 0, "maximum": 45, "title": "Elevation tolerance",
                })),
            },
            "required": ["mode"],
            "title": "SunInput",
            "type": "object",
        })
    }
}

/// A config value as `float(ctx.config.get(name, default))` reads it.
fn config_float(config: &Map<String, Value>, name: &str, default: f64) -> Result<f64, Crash> {
    config.get(name).map_or(Ok(default), py::float_of)
}

/// The run's message for its result.
pub fn message(res: &SunResult) -> String {
    match res.mode {
        Mode::Position => {
            let (az, el) = res.position.as_ref().map_or((0.0, 0.0), |p| (p.azimuth_deg, p.elevation_deg));
            format!("sun at azimuth {az:.1}°, elevation {el:.1}°")
        }
        Mode::Times => {
            let kept = res.windows.len();
            let mut msg = format!("{} matching time window(s)", res.windows_total);
            if usize::try_from(res.windows_total).unwrap_or(usize::MAX) > kept {
                msg.push_str(&format!(", best {kept} kept"));
            }
            msg
        }
        Mode::Latitudes => {
            let bands: Vec<String> =
                res.latitude_bands.iter().map(|[a, b]| format!("{a:.2}…{b:.2}")).collect();
            format!("latitudes {}", if bands.is_empty() { "none".to_owned() } else { bands.join(", ") })
        }
    }
}

fn adapter_error(stop: Stop) -> AdapterError {
    match stop {
        Stop::Invalid(msg) => AdapterError::invalid_input(msg),
        // Python lets these escape (an internal error there); a ParseError with the same text here.
        Stop::Crash(Crash(msg)) => AdapterError::parse_error(msg),
    }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoSuncalc;

#[async_trait]
impl Adapter for GeoSuncalc {
    type Input = SunInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: SunInput) -> Result<RunSummary, AdapterError> {
        ctx.rate().acquire().await?;
        let config = ctx.config().clone();
        let fail = |stop: Stop| adapter_error(stop);
        let line_m = config_float(&config, "line_km", 5.0).map_err(|c| fail(c.into()))? * 1000.0;
        let res = match input.mode {
            Mode::Position => run_position(&input, line_m).map_err(fail)?,
            Mode::Times => {
                let max_days = config_float(&config, "max_days", 366.0).map_err(|c| fail(c.into()))?;
                let max_windows =
                    config.get("max_windows").map_or(Ok(50), py::int_of).map_err(|c| fail(c.into()))?;
                tokio::task::spawn_blocking(move || run_times(&input, max_days, max_windows, line_m))
                    .await
                    .map_err(|e| AdapterError::parse_error(format!("the calculation stopped: {e}")))?
                    .map_err(fail)?
            }
            Mode::Latitudes => tokio::task::spawn_blocking(move || run_latitudes(&input))
                .await
                .map_err(|e| AdapterError::parse_error(format!("the calculation stopped: {e}")))?
                .map_err(fail)?,
        };
        let msg = message(&res);
        emit_result(ctx, &res).await?;
        ctx.progress(100.0, &msg).await?;
        Ok(RunSummary {
            message: msg,
            results: 1,
            evidence: 0,
            tool_version: Some(format!("noaa-solar/{}", META.version)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "geo_suncalc");
    }
}
