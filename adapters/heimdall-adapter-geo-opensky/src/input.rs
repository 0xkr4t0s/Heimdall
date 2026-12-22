//! The job input: an aircraft and a window in the last 30 days.

use heimdall_adapter_sdk::{AdapterInput, InputError};
use heimdall_core::timeutil::utcnow;
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

const REQUIRED: &str = "Field required";
/// OpenSky's own limit for tracks.
pub const REACH: Duration = Duration::days(30);
/// The most tracks one run asks for: each can cost 30 of the day's 4,000 credits.
pub const MAX_TRACKS: i64 = 40;
const DEFAULT_TRACKS: i64 = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct OpenskyInput {
    /// Six hex digits, lower case.
    pub icao24: String,
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
    /// How many flights get their track, newest first. The others are listed without.
    pub max_tracks: usize,
}

fn icao24(value: &Value) -> Result<String, String> {
    let text = value.as_str().ok_or("Input should be a valid string")?.trim().to_ascii_lowercase();
    if text.len() == 6 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text)
    } else {
        Err("Value error, an ICAO address has six hex digits, like 3c66b0".to_owned())
    }
}

fn moment(value: &Value) -> Result<OffsetDateTime, String> {
    let bad = || "Input should be a valid datetime with a time zone, like 2026-12-20T08:00:00Z".to_owned();
    OffsetDateTime::parse(value.as_str().ok_or_else(bad)?.trim(), &Rfc3339).map_err(|_| bad())
}

fn tracks(value: &Value) -> Result<i64, String> {
    match lax::int(value)? {
        n if n > MAX_TRACKS => Err(format!("Input should be less than or equal to {MAX_TRACKS}")),
        n if n < 1 => Err("Input should be greater than or equal to 1".to_owned()),
        n => Ok(n),
    }
}

impl OpenskyInput {
    /// Reads the input as of `now`.
    pub fn read(raw: &Value, now: OffsetDateTime) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            let message = "Input should be a valid dictionary or instance of OpenskyInput";
            return Err(vec![InputError::new(Vec::new(), message)]);
        };
        let mut errors = Vec::new();
        let icao24 = field(object, "icao24", None, &mut errors, icao24);
        let from = field(object, "from", None, &mut errors, moment);
        let to = field(object, "to", Some(now), &mut errors, moment);
        let max_tracks = field(object, "max_tracks", Some(DEFAULT_TRACKS), &mut errors, tracks);
        if let (Some(from), Some(to)) = (from, to) {
            // An hour more, for a form that was filled in a while ago.
            if from < now - REACH - Duration::HOUR {
                errors.push(InputError::at(
                    "from",
                    "Value error, OpenSky keeps the tracks of the last 30 days",
                ));
            } else if to <= from {
                errors.push(InputError::at("to", "Value error, the window has to end after it starts"));
            } else if from > now {
                errors.push(InputError::at("from", "Value error, the window starts in the future"));
            }
        }
        match (icao24, from, to, max_tracks) {
            (Some(icao24), Some(from), Some(to), Some(n)) if errors.is_empty() => {
                Ok(Self { icao24, from, to, max_tracks: usize::try_from(n).unwrap_or(1) })
            }
            _ => Err(errors),
        }
    }
}

/// Reads one field; absent or null is `default`, or "Field required" without one.
fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: Option<T>,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    match object.get(name) {
        None | Some(Value::Null) => {
            if default.is_none() {
                errors.push(InputError::at(name, REQUIRED));
            }
            default
        }
        Some(value) => read(value).map_err(|msg| errors.push(InputError::at(name, msg))).ok(),
    }
}

impl AdapterInput for OpenskyInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        Self::read(raw, utcnow())
    }

    fn json_schema() -> Value {
        json!({
            "title": "OpenskyInput",
            "type": "object",
            "required": ["icao24", "from"],
            "properties": {
                "icao24": {
                    "type": "string", "title": "ICAO address", "pattern": "^[0-9a-fA-F]{6}$",
                    "description": "The aircraft's transponder address, six hex digits",
                },
                "from": {
                    "type": "string", "format": "date-time", "title": "From",
                    "description": "At most 30 days ago, with a time zone: 2026-12-20T08:00:00Z",
                },
                "to": {
                    "anyOf": [{"type": "string", "format": "date-time"}, {"type": "null"}],
                    "default": null, "title": "To", "description": "Default now",
                },
                "max_tracks": {
                    "type": "integer", "minimum": 1, "maximum": MAX_TRACKS, "default": DEFAULT_TRACKS,
                    "title": "Most tracks",
                    "description": "Newest flights first; the others are listed without their track",
                },
            },
        })
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({
            "icao24": self.icao24,
            "from": self.from.format(&Rfc3339).ok()?,
            "to": self.to.format(&Rfc3339).ok()?,
            "max_tracks": self.max_tracks,
        }))
    }
}
