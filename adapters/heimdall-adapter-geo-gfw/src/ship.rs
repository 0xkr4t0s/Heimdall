//! Global Fishing Watch's answers as ship activities (pure).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::format_description::BorrowedFormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

use crate::input::{Activity, Place};

const HOUR: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day] [hour]:[minute]");

/// A ship as its AIS signal describes it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Ship {
    /// Nine digits as a rule; what the ship sends isn't checked.
    pub mmsi: Option<String>,
    pub imo: Option<String>,
    pub name: Option<String>,
    pub callsign: Option<String>,
    /// ISO 3166 alpha-3.
    pub flag: Option<String>,
    /// Global Fishing Watch's own guess, such as `cargo` or `fishing`. Not the number of the AIS signal,
    /// which the live ship tracking calls `ship_type`.
    pub vessel_type: Option<String>,
    /// Its id at Global Fishing Watch: one ship under one identity.
    pub vessel_id: Option<String>,
}

/// What `lat` and `lon` stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionBasis {
    /// The middle of the area searched: the ship was somewhere in it.
    Area,
    /// The mean of the ship's positions.
    Mean,
    /// The port's anchorage.
    Port,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
}

/// One thing one ship did: the result of a run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShipActivity {
    pub activity: Activity,
    #[serde(flatten)]
    pub ship: Ship,
    /// The ship it met.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_ship: Option<Ship>,
    pub start: String,
    /// None: it hadn't ended when the data was made.
    pub end: Option<String>,
    /// How far off `start` and `end` can be, where the source says.
    pub time_within_minutes: Option<u32>,
    pub lat: f64,
    pub lon: f64,
    pub position_basis: PositionBasis,
    /// How far from `lat`, `lon` the ship can have been in that time. None: the source doesn't say.
    pub position_within_km: Option<f64>,
    /// How long it was in the area, met, loitered, stayed in port or was silent. In the area it is counted
    /// over the whole days (UTC) of the window, unless `seen_hours` lists the hours.
    pub hours: Option<f64>,
    /// The hours (UTC) it was in the area, for a window of at most two days.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seen_hours: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<Port>,
    /// Before and after a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_signal: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_signal: Option<Point>,
    /// Between the two ships of a meeting, the middle value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_apart_km: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_kt: Option<f64>,
    pub event_id: Option<String>,
    /// With its version.
    pub dataset: String,
    /// The answer it is from. The parsers leave it empty, for the run to fill in.
    pub evidence_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Port {
    pub name: Option<String>,
    pub flag: Option<String>,
    pub at_dock: Option<bool>,
    /// 2 low, 3 medium, 4 high: how many of entry, stop and exit were seen.
    pub confidence: Option<String>,
}

/// The time asked for.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
}

impl Window {
    /// Whether something from `start` to `end` shares time with the window.
    fn meets(&self, start: OffsetDateTime, end: Option<OffsetDateTime>) -> bool {
        start < self.to && end.is_none_or(|end| end > self.from)
    }

    /// Its days, the last one excluded, as the service takes them.
    pub fn days(&self) -> (time::Date, time::Date) {
        let last = (self.to - Duration::SECOND).date();
        (self.from.date(), last.next_day().unwrap_or(last))
    }
}

fn iso(at: OffsetDateTime) -> Option<String> {
    at.format(&Rfc3339).ok()
}

/// A number; the service writes some of them as text.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn moment(value: &Value) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value.as_str()?.trim(), &Rfc3339).ok()
}

fn point(value: &Value) -> Option<Point> {
    let (lat, lon) = (number(&value["lat"])?, number(&value["lon"])?);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some(Point { lat, lon })
}

fn round(n: f64) -> f64 {
    (n * 100.0).round() / 100.0
}

/// Kilometres between two points on a sphere.
fn distance_km(a: Point, b: Point) -> f64 {
    let (dlat, dlon) = ((b.lat - a.lat).to_radians(), (b.lon - a.lon).to_radians());
    let h = (dlat / 2.0).sin().powi(2)
        + a.lat.to_radians().cos() * b.lat.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().min(1.0).asin()
}

/// The middle of the area and how far its farthest corner is from there.
pub fn middle(place: &Place) -> (Point, f64) {
    let mut corners = place.corners();
    let span = |c: &[(f64, f64)], pick: fn(&(f64, f64)) -> f64| {
        c.iter().map(pick).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)))
    };
    let (mut west, mut east) = span(&corners, |c| c.0);
    if east - west > 180.0 {
        // Two parts, one on each side of the 180th meridian.
        for corner in corners.iter_mut().filter(|c| c.0 < 0.0) {
            corner.0 += 360.0;
        }
        (west, east) = span(&corners, |c| c.0);
    }
    let (south, north) = span(&corners, |c| c.1);
    let lon = f64::midpoint(west, east);
    let centre = Point { lat: f64::midpoint(south, north), lon: if lon > 180.0 { lon - 360.0 } else { lon } };
    let far = corners.iter().map(|c| distance_km(centre, Point { lat: c.1, lon: c.0 })).fold(0.0, f64::max);
    (centre, round(far))
}

/// An answer that isn't what it should be.
pub type Unreadable = &'static str;

#[derive(Deserialize)]
struct Report {
    /// Each a dataset's name with its rows, or null without any.
    entries: Vec<BTreeMap<String, Option<Vec<Row>>>>,
}

/// A ship in the area, in all the time or in one hour of it.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Row {
    date: Value,
    hours: Value,
    entry_timestamp: Value,
    exit_timestamp: Value,
    vessel_id: Value,
    mmsi: Value,
    imo: Value,
    ship_name: Value,
    callsign: Value,
    flag: Value,
    vessel_type: Value,
}

#[derive(Default)]
struct Stay {
    ship: Ship,
    hours: f64,
    span: Option<(OffsetDateTime, OffsetDateTime)>,
    seen: BTreeSet<OffsetDateTime>,
    dataset: String,
}

/// The ships of a presence report that were in the area within the window.
pub fn parse_presence(body: &[u8], place: &Place, window: Window) -> Result<Vec<ShipActivity>, Unreadable> {
    let report: Report = serde_json::from_slice(body).map_err(|_| "not a report of ships")?;
    let mut stays: BTreeMap<String, Stay> = BTreeMap::new();
    for (dataset, rows) in report.entries.into_iter().flatten() {
        for row in rows.unwrap_or_default() {
            let Some(key) = text(&row.vessel_id).or_else(|| text(&row.mmsi)) else {
                return Err("a ship without an id");
            };
            let hour = row
                .date
                .as_str()
                .and_then(|date| PrimitiveDateTime::parse(date, HOUR).ok())
                .map(PrimitiveDateTime::assume_utc);
            let span = match hour {
                Some(hour) => Some((hour, hour + Duration::HOUR)),
                None => moment(&row.entry_timestamp).zip(moment(&row.exit_timestamp)),
            };
            // The days asked for can hold more than the window.
            if span.is_some_and(|(start, end)| !window.meets(start, Some(end.max(start + Duration::SECOND))))
            {
                continue;
            }
            let stay = stays.entry(key).or_insert_with(|| Stay {
                ship: Ship {
                    mmsi: text(&row.mmsi),
                    imo: text(&row.imo),
                    name: text(&row.ship_name),
                    callsign: text(&row.callsign),
                    flag: text(&row.flag),
                    vessel_type: text(&row.vessel_type).map(|t| t.to_lowercase()),
                    vessel_id: text(&row.vessel_id),
                },
                dataset: dataset.clone(),
                ..Stay::default()
            });
            stay.hours += number(&row.hours).unwrap_or_default();
            stay.seen.extend(hour);
            if let Some((start, end)) = span {
                let (first, last) = stay.span.unwrap_or((start, end));
                stay.span = Some((first.min(start), last.max(end)));
            }
        }
    }
    let (centre, within) = middle(place);
    let ships = stays.into_values().filter_map(|stay| {
        let known = stay.span.is_some();
        let (start, end) = stay.span.unwrap_or((window.from, window.to));
        Some(ShipActivity {
            activity: Activity::Present,
            ship: stay.ship,
            other_ship: None,
            start: iso(start)?,
            end: Some(iso(end)?),
            // Presence is one position an hour.
            time_within_minutes: known.then_some(60),
            lat: centre.lat,
            lon: centre.lon,
            position_basis: PositionBasis::Area,
            position_within_km: Some(within),
            hours: Some(round(stay.hours)),
            seen_hours: stay.seen.into_iter().filter_map(iso).collect(),
            port: None,
            last_signal: None,
            next_signal: None,
            distance_apart_km: None,
            speed_kt: None,
            event_id: None,
            dataset: stay.dataset,
            evidence_sha256: String::new(),
        })
    });
    Ok(ships.collect())
}

fn event_ship(value: &Value) -> Ship {
    Ship {
        mmsi: text(&value["ssvid"]),
        name: text(&value["name"]),
        flag: text(&value["flag"]),
        vessel_type: text(&value["type"]).map(|t| t.to_lowercase()),
        vessel_id: text(&value["id"]),
        ..Ship::default()
    }
}

/// How far the corners of an event's box are from its position. The service doesn't keep to an order
/// of west and east.
fn reach(event: &Value, at: Point) -> Option<f64> {
    let b: Vec<f64> = event["boundingBox"].as_array()?.iter().filter_map(number).collect();
    let [lon1, lat1, lon2, lat2] = b[..] else { return None };
    let far = [(lon1, lat1), (lon1, lat2), (lon2, lat1), (lon2, lat2)]
        .into_iter()
        .map(|(lon, lat)| distance_km(at, Point { lat, lon }))
        .fold(0.0, f64::max);
    Some(round(far))
}

fn parse_event(event: &Value, activity: Activity, dataset: &str) -> Option<(Window, ShipActivity)> {
    let start = moment(&event["start"])?;
    let end = moment(&event["end"]);
    let at = point(&event["position"])?;
    #[allow(clippy::cast_precision_loss)] // seconds of an event
    let lasted = end.map(|end| (end - start).whole_seconds() as f64 / 3600.0);
    let mut found = ShipActivity {
        activity,
        ship: event_ship(&event["vessel"]),
        other_ship: None,
        start: iso(start)?,
        end: end.and_then(iso),
        time_within_minutes: None,
        lat: at.lat,
        lon: at.lon,
        position_basis: PositionBasis::Mean,
        position_within_km: reach(event, at),
        hours: lasted.map(round),
        seen_hours: Vec::new(),
        port: None,
        last_signal: None,
        next_signal: None,
        distance_apart_km: None,
        speed_kt: None,
        event_id: text(&event["id"]),
        dataset: dataset.to_owned(),
        evidence_sha256: String::new(),
    };
    match activity {
        Activity::Meeting => {
            let meeting = &event["encounter"];
            found.other_ship = Some(event_ship(&meeting["vessel"]));
            found.distance_apart_km = number(&meeting["medianDistanceKilometers"]);
            found.speed_kt = number(&meeting["medianSpeedKnots"]).map(round);
            // Both tracks are put on a grid of ten minutes to be compared.
            found.time_within_minutes = Some(10);
        }
        Activity::Loitering => {
            found.speed_kt = number(&event["loitering"]["averageSpeedKnots"]).map(round);
        }
        Activity::PortVisit => {
            // The documentation has both spellings.
            let visit = event.get("port_visit").unwrap_or(&event["portVisit"]);
            let anchorages = ["intermediateAnchorage", "startAnchorage", "endAnchorage"].map(|k| &visit[k]);
            let main = anchorages.into_iter().find(|a| a.is_object()).unwrap_or(&Value::Null);
            found.port = Some(Port {
                name: text(&main["name"]).or_else(|| text(&main["id"])),
                flag: text(&main["flag"]),
                at_dock: main["atDock"].as_bool(),
                confidence: text(&visit["confidence"]),
            });
            found.position_basis = PositionBasis::Port;
            // A visit begins within 3 km of an anchorage.
            let far = anchorages
                .into_iter()
                .filter_map(point)
                .map(|anchorage| distance_km(at, anchorage))
                .fold(found.position_within_km.unwrap_or_default(), f64::max);
            found.position_within_km = Some(round(far + 3.0));
        }
        Activity::AisGap => {
            let gap = &event["gap"];
            found.last_signal = point(&gap["offPosition"]);
            found.next_signal = point(&gap["onPosition"]);
            found.speed_kt = number(&gap["impliedSpeedKnots"]).map(round);
            // Nobody knows where it went without a signal.
            found.position_within_km = None;
        }
        Activity::Present => {}
    }
    Some((Window { from: start, to: end.unwrap_or(start) }, found))
}

/// A page of events.
pub struct Page {
    pub found: Vec<ShipActivity>,
    /// Where the next page starts.
    pub next: Option<u64>,
}

pub fn parse_events(
    body: &[u8],
    activity: Activity,
    window: Window,
    dataset: &str,
) -> Result<Page, Unreadable> {
    const WRONG: Unreadable = "not a list of events";
    let data: Value = serde_json::from_slice(body).map_err(|_| WRONG)?;
    let mut found = Vec::new();
    for event in data["entries"].as_array().ok_or(WRONG)? {
        let (span, event) =
            parse_event(event, activity, dataset).ok_or("an event without a time or a place")?;
        if window.meets(span.from, event.end.is_some().then_some(span.to)) {
            found.push(event);
        }
    }
    Ok(Page { found, next: data["nextOffset"].as_u64() })
}

/// Each meeting once: the service lists it for either ship.
pub fn merge_meetings(meetings: Vec<ShipActivity>) -> Vec<ShipActivity> {
    let mut seen = BTreeSet::new();
    let id = |ship: &Ship| ship.vessel_id.clone().or_else(|| ship.mmsi.clone());
    meetings
        .into_iter()
        .filter(|m| {
            let mut pair = [id(&m.ship), m.other_ship.as_ref().and_then(id)];
            pair.sort();
            // Without both ids nothing says that two are the same.
            pair.contains(&None) || seen.insert((m.start.clone(), m.end.clone(), pair))
        })
        .collect()
}

/// The `most` longest, in the order of time. What hasn't ended comes first among the long ones.
pub fn longest(mut found: Vec<ShipActivity>, most: usize) -> Vec<ShipActivity> {
    let hours = |a: &ShipActivity| a.hours.unwrap_or(f64::INFINITY);
    found.sort_by(|a, b| hours(b).total_cmp(&hours(a)).then_with(|| a.start.cmp(&b.start)));
    found.truncate(most);
    found.sort_by(|a, b| a.start.cmp(&b.start));
    found
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pretty_assertions::assert_eq;
    use serde_json::json;
    use time::macros::datetime;

    use super::*;

    #[test]
    fn geo030_a_position_says_how_exact_it_is() {
        // One degree of latitude is 111 km, one of longitude at 60 degrees north half that.
        let (centre, within) = middle(&Place::Bbox([10.0, 59.0, 12.0, 61.0]));
        assert_eq!((centre.lat, centre.lon), (60.0, 11.0));
        assert!((within - 125.0).abs() < 2.0, "{within}");
        // Two boxes on either side of the 180th meridian lie next to each other.
        let part = |w: f64, e: f64| json!([[[w, 0], [e, 0], [e, 1], [w, 1], [w, 0]]]);
        let area = json!({"type": "MultiPolygon", "coordinates": [part(179.0, 180.0), part(-180.0, -179.0)]});
        let (centre, within) = middle(&Place::Polygon(serde_json::from_value(area).unwrap()));
        assert_eq!((centre.lat, centre.lon.abs()), (0.5, 180.0));
        assert!((within - 124.0).abs() < 2.0, "{within}");
    }

    #[test]
    fn geo030_a_window_is_asked_for_by_whole_days() {
        let days = |from, to| {
            let (first, end) = Window { from, to }.days();
            format!("{first} {end}")
        };
        assert_eq!(
            days(datetime!(2026-12-10 08:00 UTC), datetime!(2026-12-10 09:00 UTC)),
            "2026-12-10 2026-12-11"
        );
        assert_eq!(
            days(datetime!(2026-12-10 0:00 UTC), datetime!(2026-12-12 0:00 UTC)),
            "2026-12-10 2026-12-12"
        );
    }
}
