//! One thing that was there, or may have been: how far, when, and how exact both are. Pure.

use std::collections::BTreeSet;

use heimdall_collector::near::{Fix, Mover, Track};
use heimdall_graph::routes::output::{opt_time, time as as_time};
use heimdall_timeline::{ConfirmedLocation, MediaTimeline, Span};
use serde::Serialize;
use serde_json::{Map, Value, json};
use time::format_description::BorrowedFormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime};

use crate::place::{Nearest, Pass, Place, Visit};
use crate::question::{Question, Window};

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

// How far off a position is taken to be where its source doesn't say (docs/03 §13).
/// What an aircraft or a ship sends from its own navigation.
const SENT_M: f64 = 100.0;
/// What others worked out: from when receivers heard it, or by radar.
const WORKED_OUT_M: f64 = 1_000.0;
/// A news event is put at the middle of the town or place it names.
pub const NAMED_PLACE_M: f64 = 10_000.0;
/// The coordinates a camera or phone wrote into a file.
const FILE_M: f64 = 100.0;
/// A confirmed location without an accuracy of its own.
const CONFIRMED_M: f64 = 100.0;
/// An answer to another question that is vaguer than this says nothing about the place.
const VAGUE_M: f64 = 50_000.0;
/// How far off the times of the collector's own positions are.
const COLLECTED_S: f64 = 1.0;
/// Sentinel-2 names the start of the strip; a scene was taken up to this much later.
pub const STRIP: Duration = Duration::minutes(40);
/// The visits listed of one mover.
const MAX_VISITS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Aircraft,
    Ship,
    Fire,
    ConflictEvent,
    SatelliteScene,
    /// An image or video of a case.
    Media,
}

/// Whether it was in the place, or in the window, with all that is uncertain about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    Inside,
    /// It can have been outside: the source isn't exact enough, or doesn't say how exact it is.
    Maybe,
}

/// How a position is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionBasis {
    /// Sent by the aircraft or the ship.
    Sent,
    /// Worked out by receivers, or by radar.
    WorkedOut,
    /// On the straight line between two received positions.
    Between,
    /// The middle of a pixel of a satellite.
    Pixel,
    /// The middle of the town or place a report names.
    NamedPlace,
    /// Somewhere in the area that was searched.
    SearchedArea,
    /// The mean of a ship's positions.
    Mean,
    /// The port's anchorage.
    Port,
    /// The picture shows the place.
    Covers,
    /// The operator confirmed it.
    Confirmed,
    /// The file says so.
    File,
}

/// What `from` and `to` say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    /// The first and the last time it was in the place.
    Seen,
    /// It lasted from the one to the other.
    Lasted,
    /// It happened at one moment between the two.
    Moment,
    /// The day of the news about it, and the day before.
    NewsDay,
    /// Nothing says when it was made, only that it existed by `to`.
    Undated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Case {
    pub id: String,
    pub title: String,
}

/// Where a hit is from, for opening it or adding it to a case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Origin {
    /// Not for positions the collector stored: they belong to no case.
    pub case: Option<Case>,
    pub job_id: Option<String>,
    pub run_id: Option<String>,
    pub result_id: Option<String>,
    pub entity_id: Option<String>,
    /// While the case still has it.
    pub evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    /// The same for the same thing in the next answer.
    pub id: String,
    pub kind: Kind,
    /// `aircraft`, `ships` or `media` for what Heimdall holds itself, else the adapter.
    pub source: String,
    pub title: String,
    pub lat: f64,
    pub lon: f64,
    /// From the point asked about; from the edge of an area, 0 inside.
    pub distance_m: f64,
    /// How far off the position can be; None: the source doesn't say.
    pub position_error_m: Option<f64>,
    pub position_basis: PositionBasis,
    pub in_place: Fit,
    #[serde(serialize_with = "opt_time")]
    pub from: Option<OffsetDateTime>,
    /// None: it hadn't ended when the source last looked.
    #[serde(serialize_with = "opt_time")]
    pub to: Option<OffsetDateTime>,
    /// How far off `from` and `to` can be; None: the source doesn't say.
    pub time_error_s: Option<f64>,
    pub time_basis: TimeBasis,
    pub in_window: Fit,
    /// When it was at `lat`, `lon`, for what moved.
    #[serde(serialize_with = "opt_time")]
    pub nearest_at: Option<OffsetDateTime>,
    /// When it was in the place, for what moved; away for a quarter of an hour ends a visit. At most 50.
    pub visits: Vec<VisitOut>,
    #[serde(flatten)]
    pub origin: Origin,
    /// What the source says about it, in the source's own fields.
    pub details: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VisitOut {
    #[serde(serialize_with = "as_time")]
    pub from: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub to: OffsetDateTime,
}

impl From<&Visit> for VisitOut {
    fn from(v: &Visit) -> Self {
        Self { from: v.from, to: v.to }
    }
}

/// What became of one row.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Hit(Box<Hit>),
    /// Not there, or not then.
    Elsewhere,
    /// Too inexact to say anything about this place.
    Vague,
}

impl Read {
    pub fn of(hit: Option<Hit>) -> Self {
        hit.map_or(Self::Elsewhere, |hit| Self::Hit(Box::new(hit)))
    }
}

/// Whether something `beyond_m` from the edge (less than 0 inside) was in the place.
pub fn in_place(beyond_m: f64, error_m: Option<f64>) -> Option<Fit> {
    let error = error_m.unwrap_or_default();
    match error_m {
        Some(_) if beyond_m + error <= 0.0 => Some(Fit::Inside),
        _ if beyond_m - error <= 0.0 => Some(Fit::Maybe),
        _ => None,
    }
}

/// Something that happened at one moment between two.
pub fn at_a_moment(from: OffsetDateTime, to: OffsetDateTime, window: &Window) -> Option<Fit> {
    if from > window.to || to < window.from {
        None
    } else if from >= window.from && to <= window.to {
        Some(Fit::Inside)
    } else {
        Some(Fit::Maybe)
    }
}

/// Something that lasted from one moment to another, or still does.
pub fn lasting(
    from: OffsetDateTime,
    to: Option<OffsetDateTime>,
    error_s: Option<f64>,
    window: &Window,
) -> Option<Fit> {
    let error = Duration::seconds_f64(error_s.unwrap_or_default());
    let to = to.unwrap_or(window.to);
    if from - error > window.to || to + error < window.from {
        None
    } else if error_s.is_some() && from + error <= window.to && to - error >= window.from {
        Some(Fit::Inside)
    } else {
        Some(Fit::Maybe)
    }
}

/// The least a hit needs; the rest has defaults.
struct Found {
    lat: f64,
    lon: f64,
    error_m: Option<f64>,
    basis: PositionBasis,
}

impl Found {
    /// The distance and whether it is in the place; None when it isn't.
    fn place(&self, place: &Place) -> Option<(f64, Fit)> {
        let off = place.off(self.lat, self.lon);
        Some((off.distance_m, in_place(off.beyond_m, self.error_m)?))
    }
}

/// When a hit was.
struct When {
    from: Option<OffsetDateTime>,
    to: Option<OffsetDateTime>,
    error_s: Option<f64>,
    basis: TimeBasis,
    fit: Fit,
}

fn hit(
    kind: Kind,
    id: String,
    title: String,
    at: &Found,
    (distance_m, in_place): (f64, Fit),
    when: When,
) -> Hit {
    Hit {
        id,
        kind,
        source: String::new(),
        title,
        lat: at.lat,
        lon: at.lon,
        distance_m: distance_m.round(),
        position_error_m: at.error_m.map(f64::round),
        position_basis: at.basis,
        in_place,
        from: when.from,
        to: when.to,
        time_error_s: when.error_s,
        time_basis: when.basis,
        in_window: when.fit,
        nearest_at: None,
        visits: Vec::new(),
        origin: Origin::default(),
        details: Value::Null,
    }
}

// --- what moved ------------------------------------------------------------------------------------

fn how_known(nearest: &Nearest) -> (PositionBasis, f64) {
    let sent = ["adsb", "adsr", "adsc", "class_", "long_range"].iter().any(|m| nearest.method.starts_with(m));
    let own = if sent { SENT_M } else { WORKED_OUT_M };
    match nearest.between_m {
        // It can have flown a curve: off the line by up to half the way to the nearer position.
        Some(way) => (PositionBasis::Between, own + way / 2.0),
        None if sent => (PositionBasis::Sent, own),
        None => (PositionBasis::WorkedOut, own),
    }
}

/// An aircraft or a ship that passed through the place. `error_s` is how far off its times are.
pub fn mover(track: &Track, pass: &Pass, error_s: Option<f64>) -> Option<Hit> {
    let near = &pass.nearest;
    let (basis, error_m) = how_known(near);
    let (kind, id) = match &track.mover {
        Mover::Aircraft { icao24 } => (Kind::Aircraft, format!("aircraft:{icao24}")),
        Mover::Ship { mmsi } => (Kind::Ship, format!("ship:{mmsi}")),
    };
    let at = Found { lat: near.lat, lon: near.lon, error_m: Some(error_m), basis };
    // A line's end is on the edge of the circle, give or take.
    let fit = in_place(near.off.beyond_m, Some(error_m))?;
    let when = When {
        from: pass.visits.first().map(|v| v.from),
        to: pass.visits.last().map(|v| v.to),
        error_s: Some(error_s.unwrap_or(COLLECTED_S)),
        basis: TimeBasis::Seen,
        fit: Fit::Inside, // only positions of the window were read
    };
    let mut out = hit(kind, id, name_of(&track.mover, None), &at, (near.off.distance_m, fit), when);
    out.nearest_at = Some(near.at);
    out.visits = pass.visits.iter().take(MAX_VISITS).map(VisitOut::from).collect();
    out.details = json!({
        "alt_ft": near.alt_ft,
        "method": near.method,
        "positions": pass.positions,
        "visits": pass.visits.len(),
        "callsigns": track.callsigns,
    });
    match &track.mover {
        Mover::Aircraft { icao24 } => out.details["icao24"] = json!(icao24),
        Mover::Ship { mmsi } => out.details["mmsi"] = json!(mmsi),
    }
    Some(out)
}

/// What a mover is called where nothing better is known.
pub fn name_of(mover: &Mover, name: Option<&str>) -> String {
    match (name.map(str::trim).filter(|n| !n.is_empty()), mover) {
        (Some(name), _) => name.to_owned(),
        (None, Mover::Aircraft { icao24 }) => format!("Aircraft {icao24}"),
        (None, Mover::Ship { mmsi }) => format!("Ship {mmsi}"),
    }
}

/// The track in an `AircraftSeen` of the archive, and how exact its times are.
pub fn archive_track(payload: &Value) -> Option<(Track, f64)> {
    let fix = |p: &Value| {
        Some(Fix {
            ts: moment(p.get("ts")?.as_str()?)?,
            lat: p.get("lat")?.as_f64()?,
            lon: p.get("lon")?.as_f64()?,
            alt_ft: p.get("alt_baro_ft").and_then(Value::as_i64).and_then(|a| i32::try_from(a).ok()),
            still: p.get("on_ground").and_then(Value::as_bool).unwrap_or_default()
                && p.get("gs_kt").and_then(Value::as_f64).is_none_or(|kt| kt < 0.5),
            method: text(p, "by").unwrap_or("other").to_owned(),
        })
    };
    let icao24 = text(payload, "icao24")?.to_owned();
    // `points` is thinned, so the nearest position may not be among them.
    let points = payload.get("points").and_then(Value::as_array).into_iter().flatten();
    let mut fixes: Vec<Fix> = points.chain(payload.get("nearest")).filter_map(fix).collect();
    in_order(&mut fixes);
    let callsigns: BTreeSet<String> = strings(payload, "callsigns").map(str::to_owned).collect();
    let within_s = payload.get("within_s").and_then(Value::as_f64).unwrap_or(10.0);
    Some((Track { mover: Mover::Aircraft { icao24 }, fixes, callsigns }, within_s))
}

/// Oldest first, each moment once.
pub fn in_order(fixes: &mut Vec<Fix>) {
    fixes.sort_by_key(|f| f.ts);
    fixes.dedup_by_key(|f| f.ts);
}

// --- results of adapters ---------------------------------------------------------------------------

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn strings<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

fn moment(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

/// The fields of a result without the ones a hit already has or that are large.
pub fn details(payload: &Value) -> Value {
    const LEFT_OUT: [&str; 8] =
        ["rank", "lat", "lon", "distance_m", "points", "geometry", "evidence_sha256", "seen_hours"];
    let fields = payload.as_object().into_iter().flatten();
    let kept: Map<String, Value> = fields
        .filter(|(k, _)| !LEFT_OUT.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(kept)
}

/// Reads a result of `geo_firms`, `geo_gfw`, `geo_gdelt` or `geo_cdse`. `own` says that it answers this
/// very question, so that a ship "somewhere in the area" was in the area asked about.
pub fn result(kind: &str, payload: &Value, q: &Question, own: bool) -> Read {
    let mut read = match kind {
        "FireDetection" => Read::of(fire(payload, q)),
        "ConflictEvent" => conflict(payload, q),
        "ShipActivity" => ship(payload, q, own),
        "SentinelScene" => Read::of(scene(payload, q)),
        _ => return Read::Elsewhere,
    };
    if let Read::Hit(hit) = &mut read {
        hit.details = details(payload);
    }
    read
}

fn fire(p: &Value, q: &Question) -> Option<Hit> {
    let at = Found {
        lat: number(p, "lat")?,
        lon: number(p, "lon")?,
        error_m: number(p, "position_error_m"),
        basis: PositionBasis::Pixel,
    };
    let place = at.place(&q.place)?;
    let seen = moment(text(p, "seen_at")?)?;
    let error_s = number(p, "seen_at_error_s");
    let until = seen + Duration::seconds_f64(error_s.unwrap_or_default());
    let when = When {
        from: Some(seen),
        to: Some(until),
        error_s: Some(0.0),
        basis: TimeBasis::Moment,
        fit: at_a_moment(seen, until, &q.window)?,
    };
    let satellite = text(p, "satellite").unwrap_or("a satellite");
    let id = format!("fire:{satellite}:{}:{}:{}", text(p, "seen_at")?, at.lat, at.lon);
    Some(hit(Kind::Fire, id, format!("Fire seen by {satellite}"), &at, place, when))
}

fn conflict(p: &Value, q: &Question) -> Read {
    // The middle of a state or a country.
    if text(p, "precision") != Some("place") {
        return Read::Vague;
    }
    let read = || {
        let at = Found {
            lat: number(p, "lat")?,
            lon: number(p, "lon")?,
            error_m: Some(NAMED_PLACE_M),
            basis: PositionBasis::NamedPlace,
        };
        let place = at.place(&q.place)?;
        let day = Date::parse(text(p, "date")?, DATE).ok()?.midnight().assume_utc();
        // An article is nearly always about the day it came out on or the one before.
        let (from, to) = (day - Duration::DAY, day + Duration::DAY - Duration::SECOND);
        let when = When {
            from: Some(from),
            to: Some(to),
            error_s: None,
            basis: TimeBasis::NewsDay,
            fit: at_a_moment(from, to, &q.window)?,
        };
        let what = text(p, "event_type").unwrap_or("event").replace('_', " ");
        let title = match text(p, "place") {
            Some(name) => format!("{what}, {name}"),
            None => what,
        };
        let id = format!("conflict:{}:{}", text(p, "source")?, text(p, "event_id")?);
        Some(hit(Kind::ConflictEvent, id, title, &at, place, when))
    };
    Read::of(read())
}

fn ship(p: &Value, q: &Question, own: bool) -> Read {
    let error_m = number(p, "position_within_km").map(|km| km * 1000.0);
    let basis = match text(p, "position_basis") {
        Some("area") => PositionBasis::SearchedArea,
        Some("port") => PositionBasis::Port,
        _ => PositionBasis::Mean,
    };
    let searched = basis == PositionBasis::SearchedArea;
    if !own && (error_m.is_some_and(|m| m > VAGUE_M) || (searched && error_m.is_none())) {
        return Read::Vague;
    }
    let read = || {
        let at = Found { lat: number(p, "lat")?, lon: number(p, "lon")?, error_m, basis };
        let place = if own && searched && matches!(q.place, Place::Area(_)) {
            (0.0, Fit::Inside)
        } else {
            at.place(&q.place)?
        };
        let from = moment(text(p, "start")?)?;
        let to = text(p, "end").and_then(moment);
        let error_s = number(p, "time_within_minutes").map(|m| m * 60.0);
        let fit = lasting(from, to, error_s, &q.window)?;
        let when = When { from: Some(from), to, error_s, basis: TimeBasis::Lasted, fit };
        let mmsi = text(p, "mmsi").unwrap_or("without an MMSI");
        let name = text(p, "name").map_or_else(|| format!("Ship {mmsi}"), str::to_owned);
        let activity = text(p, "activity").unwrap_or("present");
        let title = match (activity, p.get("other_ship").and_then(|o| text(o, "name"))) {
            ("meeting", Some(other)) => format!("{name} beside {other}"),
            ("meeting", None) => format!("{name} beside another ship"),
            ("loitering", _) => format!("{name} drifting"),
            ("port_visit", _) => format!("{name} in port"),
            ("ais_gap", _) => format!("{name} without a signal"),
            _ => name,
        };
        let id = match text(p, "event_id") {
            Some(event) => format!("ship_activity:{event}"),
            None => {
                let ship = text(p, "vessel_id").unwrap_or(mmsi);
                format!("ship_activity:{ship}:{activity}:{}", text(p, "start")?)
            }
        };
        Some(hit(Kind::Ship, id, title, &at, place, when))
    };
    Read::of(read())
}

fn scene(p: &Value, q: &Question) -> Option<Hit> {
    let id = text(p, "id")?;
    if !q.place.under(p.get("geometry")?)? {
        return None;
    }
    let (lat, lon) = q.place.middle();
    let radar = text(p, "collection").is_some_and(|c| c.starts_with("sentinel-1"));
    let taken = moment(text(p, "acquired_at")?)?;
    let until = taken + if radar { Duration::MINUTE } else { STRIP };
    let when = When {
        from: Some(taken),
        to: Some(until),
        error_s: Some(0.0),
        basis: TimeBasis::Moment,
        fit: at_a_moment(taken, until, &q.window)?,
    };
    let at = Found { lat, lon, error_m: Some(0.0), basis: PositionBasis::Covers };
    let title = if radar { "Sentinel-1 radar image" } else { "Sentinel-2 image" };
    Some(hit(Kind::SatelliteScene, format!("scene:{id}"), title.to_owned(), &at, (0.0, Fit::Inside), when))
}

// --- images and videos of the cases ----------------------------------------------------------------

/// The position a file gives, from a `MediaMetadata` result.
#[derive(Debug, Clone, PartialEq)]
pub struct FilePlace {
    pub sha256: String,
    pub lat: f64,
    pub lon: f64,
    pub run_id: String,
    pub job_id: String,
    pub result_id: String,
}

fn file_at(file: &FilePlace) -> Found {
    Found { lat: file.lat, lon: file.lon, error_m: Some(FILE_M), basis: PositionBasis::File }
}

/// Whether the file says it was made in the place.
pub fn file_in(file: &FilePlace, q: &Question) -> bool {
    file_at(file).place(&q.place).is_some()
}

/// When an image or video can have been made, against the window.
fn made(media: &MediaTimeline, window: &Window) -> Option<When> {
    let span = Span::new(window.from, window.to);
    let best = &media.best;
    if best.windows.iter().all(|w| w.intersect(&span).is_none()) {
        return None;
    }
    let dated = best.earliest.is_some();
    let whole = dated
        && best
            .windows
            .iter()
            .all(|w| w.start.is_some_and(|s| s >= window.from) && w.end.is_some_and(|e| e <= window.to));
    Some(When {
        from: best.earliest,
        to: best.latest,
        error_s: Some(0.0),
        basis: if dated { TimeBasis::Moment } else { TimeBasis::Undated },
        fit: if whole { Fit::Inside } else { Fit::Maybe },
    })
}

/// An image or video at the nearest of its confirmed locations, else where its file says.
pub fn media(
    media: &MediaTimeline,
    confirmed: &[ConfirmedLocation],
    file: Option<&FilePlace>,
    q: &Question,
) -> Option<Hit> {
    let when = made(media, &q.window)?;
    let title = media.name.clone().unwrap_or_else(|| "Image or video without a name".to_owned());
    let id = format!("media:{}", media.sha256);
    let details = json!({
        "media_kind": media.media_kind,
        "mime": media.mime,
        "source_url": media.source_url,
        "time_trust": media.best.trust,
    });
    let mut best: Option<(Found, (f64, Fit), &ConfirmedLocation)> = None;
    for location in confirmed {
        let at = Found {
            lat: location.latitude,
            lon: location.longitude,
            error_m: Some(location.accuracy_m.unwrap_or(CONFIRMED_M)),
            basis: PositionBasis::Confirmed,
        };
        if let Some(place) = at.place(&q.place)
            && best.as_ref().is_none_or(|(_, (distance, _), _)| place.0 < *distance)
        {
            best = Some((at, place, location));
        }
    }
    let mut out = if let Some((at, place, location)) = best {
        let mut out = hit(Kind::Media, id, title, &at, place, when);
        out.origin.entity_id = Some(location.entity_id.clone());
        out
    } else {
        // What the operator confirmed goes before what the file says.
        let file = file.filter(|_| confirmed.is_empty())?;
        let at = file_at(file);
        let mut out = hit(Kind::Media, id, title, &at, at.place(&q.place)?, when);
        out.origin = Origin {
            run_id: Some(file.run_id.clone()),
            job_id: Some(file.job_id.clone()),
            result_id: Some(file.result_id.clone()),
            ..Origin::default()
        };
        out
    };
    out.origin.evidence_sha256 = Some(media.sha256.clone());
    out.details = details;
    Some(out)
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;
    use crate::question::Raw;

    /// Around 55° N 12° E, 5 km, on 20 December from 08:00 to 10:00.
    fn question(extra: Value) -> Question {
        let mut raw = json!({"point": {"lat": 55, "lon": 12}, "from": "2026-12-20T08:00:00Z",
                             "to": "2026-12-20T10:00:00Z"});
        for (key, value) in extra.as_object().unwrap() {
            raw[key] = value.clone();
        }
        let raw: Raw = serde_json::from_value(raw).unwrap();
        Question::read(raw, datetime!(2026-12-22 12:00 UTC)).unwrap()
    }

    /// The hit's fits, or how it was left out.
    fn fits(kind: &str, payload: &Value, q: &Question, own: bool) -> Result<(Fit, Fit), Read> {
        match result(kind, payload, q, own) {
            Read::Hit(hit) => Ok((hit.in_place, hit.in_window)),
            other => Err(other),
        }
    }

    const IN: Fit = Fit::Inside;
    const MAYBE: Fit = Fit::Maybe;

    #[test]
    fn geo030_a_position_is_inside_only_when_all_of_its_error_is() {
        assert_eq!(in_place(-500.0, Some(499.0)), Some(IN));
        assert_eq!(in_place(-500.0, Some(501.0)), Some(MAYBE));
        assert_eq!(in_place(500.0, Some(501.0)), Some(MAYBE));
        assert_eq!(in_place(500.0, Some(499.0)), None);
        assert_eq!(in_place(-500.0, None), Some(MAYBE), "the source doesn't say how exact it is");
        assert_eq!(in_place(1.0, None), None);
    }

    #[test]
    fn geo030_a_fire_is_as_exact_as_its_pixel_and_its_strip() {
        let fire = |lat: f64, seen_at: &str| {
            json!({"rank": 1, "lat": lat, "lon": 12, "position_error_m": 300, "pixel_m": [400, 400],
                   "distance_m": 7, "seen_at": seen_at, "seen_at_error_s": 360, "satellite": "NOAA-20",
                   "power_mw": 4.5, "evidence_sha256": "ab"})
        };
        let q = question(json!({}));
        let on = |lat, at| fits("FireDetection", &fire(lat, at), &q, false);
        assert_eq!(on(55.01, "2026-12-20T09:00:00Z"), Ok((IN, IN)));
        assert_eq!(on(55.0455, "2026-12-20T09:00:00Z"), Ok((MAYBE, IN)));
        assert_eq!(on(55.05, "2026-12-20T09:00:00Z"), Err(Read::Elsewhere));
        assert_eq!(on(55.01, "2026-12-20T07:56:00Z"), Ok((IN, MAYBE)), "the strip took until 08:02");
        assert_eq!(on(55.01, "2026-12-20T07:53:00Z"), Err(Read::Elsewhere));
        let Read::Hit(hit) = result("FireDetection", &fire(55.01, "2026-12-20T09:00:00Z"), &q, false) else {
            panic!("a hit")
        };
        assert_eq!((hit.distance_m, hit.position_error_m), (1_112.0, Some(300.0)));
        assert_eq!(
            hit.details,
            json!({"position_error_m": 300, "pixel_m": [400, 400], "satellite": "NOAA-20",
            "seen_at": "2026-12-20T09:00:00Z", "seen_at_error_s": 360, "power_mw": 4.5})
        );
    }

    #[test]
    fn geo030_news_is_about_its_day_or_the_one_before_and_about_a_whole_town() {
        let report = |date: &str, lat: f64, precision: &str| {
            json!({"source": "gdelt", "event_id": "1", "date": date, "event_type": "use_of_force", "lat": lat,
                   "lon": 12, "place": "Vordingborg, Denmark", "precision": precision})
        };
        let q = question(json!({}));
        let on = |date, lat, precision| fits("ConflictEvent", &report(date, lat, precision), &q, true);
        assert_eq!(on("2026-12-20", 55.0, "place"), Ok((MAYBE, MAYBE)));
        assert_eq!(on("2026-12-21", 55.13, "place"), Ok((MAYBE, MAYBE)), "14 km away, give or take 10");
        assert_eq!(on("2026-12-21", 55.14, "place"), Err(Read::Elsewhere));
        assert_eq!(on("2026-12-19", 55.0, "place"), Err(Read::Elsewhere));
        assert_eq!(on("2026-12-22", 55.0, "place"), Err(Read::Elsewhere));
        assert_eq!(on("2026-12-20", 55.0, "country"), Err(Read::Vague));
        let days = question(json!({"radius_m": 20_000, "from": "2026-12-15T00:00:00Z"}));
        assert_eq!(fits("ConflictEvent", &report("2026-12-17", 55.0, "place"), &days, true), Ok((IN, IN)));
    }

    #[test]
    fn geo030_a_ship_somewhere_in_a_searched_area_counts_for_that_search_only() {
        let ship = |basis: &str, within: Value| {
            json!({"activity": "present", "vessel_id": "v", "mmsi": "219000001", "name": "ALBATROS",
                   "start": "2026-12-20T07:00:00Z", "end": "2026-12-20T08:45:00Z", "time_within_minutes": 60,
                   "lat": 55.0, "lon": 12.0, "position_basis": basis, "position_within_km": within,
                   "event_id": null})
        };
        let ring = json!([[11, 54], [13, 54], [13, 56], [11, 56], [11, 54]]);
        let area = question(json!({"point": null, "area": {"type": "Polygon", "coordinates": [ring]}}));
        let wide = ship("area", json!(128.0));
        assert_eq!(fits("ShipActivity", &wide, &area, true), Ok((IN, MAYBE)), "its times are an hour off");
        assert_eq!(fits("ShipActivity", &wide, &area, false), Err(Read::Vague));
        let point = question(json!({}));
        assert_eq!(fits("ShipActivity", &ship("area", json!(7.0)), &point, true), Ok((MAYBE, MAYBE)));
        // The mean of its positions, of which the source doesn't say how far they were apart.
        assert_eq!(fits("ShipActivity", &ship("mean", Value::Null), &point, false), Ok((MAYBE, MAYBE)));
        let mut met = ship("mean", Value::Null);
        met["activity"] = json!("meeting");
        met["other_ship"] = json!({"name": "HERON"});
        met["event_id"] = json!("e1");
        let Read::Hit(hit) = result("ShipActivity", &met, &point, false) else { panic!("a hit") };
        assert_eq!((hit.title.as_str(), hit.id.as_str()), ("ALBATROS beside HERON", "ship_activity:e1"));
        // Still there when the data was made.
        met["end"] = Value::Null;
        met["time_within_minutes"] = json!(0);
        assert_eq!(fits("ShipActivity", &met, &point, false), Ok((MAYBE, IN)));
    }

    #[test]
    fn geo030_a_scene_was_taken_up_to_forty_minutes_after_its_strip_began() {
        let ring = json!([[11, 54], [13, 54], [13, 56], [11, 56], [11, 54]]);
        let scene = |collection: &str, at: &str| {
            json!({"id": "S", "collection": collection, "acquired_at": at, "cloud_cover": 12.0,
                   "geometry": {"type": "Polygon", "coordinates": [ring]}})
        };
        let q = question(json!({}));
        let on = |collection, at| fits("SentinelScene", &scene(collection, at), &q, true);
        assert_eq!(on("sentinel-2-l2a", "2026-12-20T09:00:00.024000+00:00"), Ok((IN, IN)));
        assert_eq!(on("sentinel-2-l2a", "2026-12-20T07:30:00Z"), Ok((IN, MAYBE)));
        assert_eq!(on("sentinel-1-grd", "2026-12-20T07:30:00Z"), Err(Read::Elsewhere));
        let elsewhere = question(json!({"point": {"lat": 40, "lon": 12}}));
        assert_eq!(
            fits("SentinelScene", &scene("sentinel-2-l2a", "2026-12-20T09:00:00Z"), &elsewhere, true),
            Err(Read::Elsewhere)
        );
    }

    #[test]
    fn geo030_an_archived_track_is_read_with_its_nearest_position() {
        let point = |ts: &str, lat: f64| {
            json!({"ts": ts, "lat": lat, "lon": 12.0, "alt_baro_ft": 3000, "gs_kt": 120.0, "on_ground": false,
                   "by": "mlat"})
        };
        let mut nearest = point("2026-12-20T08:00:20Z", 55.001);
        nearest["distance_m"] = json!(111.0);
        let payload = json!({"icao24": "45ac31", "callsigns": ["RESCUE1"], "within_s": 10.0, "nearest": nearest,
                             "positions": 3, "points": [point("2026-12-20T08:00:00Z", 54.99),
                                                        point("2026-12-20T08:00:40Z", 55.01)]});
        let (track, within_s) = archive_track(&payload).unwrap();
        assert_eq!((track.fixes.len(), within_s), (3, 10.0));
        let q = question(json!({}));
        let hit = mover(&track, &q.place.pass(&track).unwrap(), Some(within_s)).unwrap();
        assert_eq!((hit.position_basis, hit.position_error_m), (PositionBasis::Between, Some(1_056.0)));
        assert_eq!((hit.in_place, hit.time_error_s), (IN, Some(10.0)));
    }

    #[test]
    fn geo030_a_result_that_cannot_be_read_is_no_hit() {
        for kind in ["FireDetection", "ConflictEvent", "ShipActivity", "SentinelScene", "Other"] {
            for payload in [json!({}), json!([]), json!({"lat": "x", "precision": "place"})] {
                assert!(!matches!(result(kind, &payload, &question(json!({})), true), Read::Hit(_)));
            }
        }
        assert_eq!(archive_track(&json!({"points": []})), None);
    }
}
