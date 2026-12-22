//! The question: a place, a window of time, and what counts as two things staying near each other.

use heimdall_collector::near::Near;
use heimdall_geoint_types::Area;
use heimdall_graph::routes::output::{pydantic_time, time as as_time};
use heimdall_http::FieldError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, UtcOffset};

use crate::place::Place;

/// The longest window. The outside sources answer for 31 calendar days, and the days before and after the
/// window are asked for too where a source is only sure of the day.
pub const MAX_WINDOW: Duration = Duration::days(28);
const RADIUS_M: f64 = 5_000.0;

/// What is wrong with a question, and at which field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub field: Option<&'static str>,
    pub msg: String,
}

impl Fault {
    pub(crate) fn at(field: &'static str, msg: impl Into<String>) -> Self {
        Self { field: Some(field), msg: msg.into() }
    }

    pub(crate) fn whole(msg: impl Into<String>) -> Self {
        Self { field: None, msg: msg.into() }
    }

    /// As the error of a request body.
    pub fn in_body(self) -> FieldError {
        FieldError::new(["body"].into_iter().chain(self.field), self.msg)
    }
}

/// A question as it comes in.
#[derive(Debug, Clone, Deserialize)]
pub struct Raw {
    #[serde(default)]
    point: Option<Point>,
    #[serde(default)]
    radius_m: Option<f64>,
    #[serde(default)]
    area: Option<Area>,
    from: String,
    to: String,
    #[serde(default)]
    together: Together,
    /// The outside sources to ask, for a job; all of them when it isn't given.
    #[serde(default)]
    pub(crate) sources: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct Point {
    lat: f64,
    lon: f64,
}

/// Which movers count as having stayed near each other.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Together {
    pub within_m: f64,
    pub minutes: i64,
}

impl Default for Together {
    fn default() -> Self {
        Self { within_m: 500.0, minutes: 10 }
    }
}

impl Together {
    pub fn near(&self) -> Near {
        Near { within_m: self.within_m, at_least: Duration::minutes(self.minutes) }
    }
}

/// A checked question.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub place: Place,
    pub window: Window,
    pub together: Together,
}

/// From one moment to another, both in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Window {
    #[serde(serialize_with = "as_time")]
    pub from: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub to: OffsetDateTime,
}

fn moment(field: &'static str, text: &str, faults: &mut Vec<Fault>) -> Option<OffsetDateTime> {
    let read =
        OffsetDateTime::parse(text.trim(), &Rfc3339).ok().and_then(|at| at.checked_to_offset(UtcOffset::UTC));
    if read.is_none() {
        let msg = "Input should be a time with its zone, like 2026-12-20T08:00:00Z";
        faults.push(Fault::at(field, msg));
    }
    read
}

impl Question {
    /// Checks a question asked at `now`. A window that reaches past `now` ends there.
    pub fn read(raw: Raw, now: OffsetDateTime) -> Result<Self, Vec<Fault>> {
        let mut faults = Vec::new();
        let from = moment("from", &raw.from, &mut faults);
        let to = moment("to", &raw.to, &mut faults);
        if let (Some(from), Some(to)) = (from, to) {
            if to <= from {
                faults.push(Fault::at("to", "the window has to end after it starts"));
            } else if from >= now {
                faults.push(Fault::at("from", "the window starts in the future"));
            } else if to - from > MAX_WINDOW {
                let msg = format!("a window is at most {} days", MAX_WINDOW.whole_days());
                faults.push(Fault::at("to", msg));
            }
        }
        if !(50.0..=5_000.0).contains(&raw.together.within_m) {
            faults.push(Fault::at("together", "within_m is from 50 to 5000"));
        }
        if !(5..=1_440).contains(&raw.together.minutes) {
            faults.push(Fault::at("together", "minutes is from 5 to 1440"));
        }
        if raw.area.is_some() && raw.radius_m.is_some() {
            faults.push(Fault::at("radius_m", "a radius goes with a point"));
        }
        let point = raw.point.map(|p| (p.lat, p.lon));
        match (Place::read(point, raw.radius_m.unwrap_or(RADIUS_M), raw.area), from, to) {
            (Ok(place), Some(from), Some(to)) if faults.is_empty() => {
                Ok(Self { place, window: Window { from, to: to.min(now) }, together: raw.together })
            }
            (Err(fault), ..) => {
                faults.push(fault);
                Err(faults)
            }
            _ => Err(faults),
        }
    }

    /// As it is stored with a job and shown with an answer; [`Question::read`] takes it back.
    pub fn dump(&self) -> Value {
        let mut out = self.place.dump();
        out["from"] = json!(pydantic_time(self.window.from));
        out["to"] = json!(pydantic_time(self.window.to));
        out["together"] = json!(self.together);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-22 12:00 UTC);

    fn read(extra: Value) -> Result<Question, String> {
        let mut raw = json!({"point": {"lat": 55, "lon": 12.6}, "from": "2026-12-20T08:00:00+01:00",
                             "to": "2026-12-20T09:00:00Z"});
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        let raw: Raw = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        Question::read(raw, NOW).map_err(|f| format!("{}: {}", f[0].field.unwrap_or_default(), f[0].msg))
    }

    #[test]
    fn geo030_a_question_names_a_place_and_a_window_and_reads_back_as_it_is_stored() {
        let q = read(json!({})).unwrap();
        assert_eq!(q.place, Place::Around { lat: 55.0, lon: 12.6, radius_m: 5_000.0 });
        assert_eq!(q.window.from, datetime!(2026-12-20 07:00 UTC));
        assert_eq!(q.together, Together { within_m: 500.0, minutes: 10 });
        let ring = json!([[12, 55], [13, 55], [13, 56], [12, 55]]);
        let area = json!({"point": null, "area": {"type": "Polygon", "coordinates": [ring]}});
        let today = json!({"from": "2026-12-22T08:00:00Z", "to": "2026-12-23T00:00:00Z"});
        for extra in [json!({"radius_m": 1}), area, today] {
            let q = read(extra).unwrap();
            assert!(q.window.to <= NOW, "nothing is known of the future");
            let again: Raw = serde_json::from_value(q.dump()).unwrap();
            assert_eq!(Question::read(again, NOW).unwrap(), q);
        }
    }

    #[test]
    fn geo030_what_cannot_be_asked_is_refused_where_it_stands() {
        let refused = |extra| read(extra).unwrap_err();
        assert!(refused(json!({"point": null})).contains("either point or area"));
        assert!(refused(json!({"point": {"lat": 91, "lon": 0}})).starts_with("point: "));
        assert!(refused(json!({"radius_m": 100_001})).starts_with("radius_m: "));
        assert!(refused(json!({"radius_m": 0})).starts_with("radius_m: "));
        assert!(refused(json!({"from": "2026-12-20T08:00:00"})).starts_with("from: "));
        assert!(refused(json!({"to": "2026-12-20T07:00:00Z"})).contains("end after it starts"));
        assert!(
            refused(json!({"from": "2026-12-22T12:00:00Z", "to": "2026-12-23T00:00:00Z"})).contains("future")
        );
        assert!(read(json!({"from": "2026-11-22T09:00:00Z"})).is_ok());
        assert!(refused(json!({"from": "2026-11-22T08:59:59Z"})).contains("28 days"));
        assert!(refused(json!({"together": {"within_m": 10}})).starts_with("together: "));
        assert!(refused(json!({"together": {"minutes": 1}})).starts_with("together: "));
        let wide = json!([[0, 40], [10, 40], [10, 41], [0, 40]]);
        let area = |ring| json!({"point": null, "area": {"type": "Polygon", "coordinates": [ring]}});
        assert!(refused(area(wide)).contains("400 km"));
        assert!(refused(area(json!([[0, 40], [0, 40], [0, 40], [0, 40]]))).contains("empty"));
    }
}
