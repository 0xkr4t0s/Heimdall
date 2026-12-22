//! OpenSky's answers, and the days they are asked for (pure).

use serde::Serialize;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

/// One flight of the aircraft: the result of a run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlightTrack {
    pub icao24: String,
    pub callsign: Option<String>,
    /// ICAO codes of the airports OpenSky thinks it left from and arrived at. None: it can't tell, or
    /// it hasn't processed the flight yet.
    pub departure: Option<String>,
    pub arrival: Option<String>,
    pub first_seen: String,
    pub last_seen: String,
    /// Empty when OpenSky has no track of the flight, or it wasn't asked for.
    pub points: Vec<TrackPoint>,
    /// The answer the track is from.
    pub track_sha256: Option<String>,
    /// The answer that lists the flight; none when only the track was found.
    pub flights_sha256: Option<String>,
    #[serde(skip)]
    pub span: (i64, i64),
}

/// A point of a track, with the fields of the collector's own (07 §2, `/geo/tracks`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrackPoint {
    pub ts: String,
    pub lat: f64,
    pub lon: f64,
    pub alt_baro_ft: Option<i32>,
    pub track_deg: Option<f64>,
    pub on_ground: bool,
}

/// Unix seconds as the results write them.
pub fn iso(seconds: i64) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(seconds).ok()?.format(&Rfc3339).ok()
}

/// A callsign or an airport code without its padding.
fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The windows to list flights in, oldest first. A flight is only listed in a window that holds all
/// of it, so each window is two days (the most there can be) and starts a day after the one before:
/// a flight of up to a day is whole in one of them. The first starts the day before `from`, for a
/// flight that was under way then. Flights are processed at night, so today's have no window.
pub fn windows(from: OffsetDateTime, to: OffsetDateTime, now: OffsetDateTime) -> Vec<(i64, i64)> {
    const DAY: i64 = 86_400;
    let day = |at: OffsetDateTime| at.unix_timestamp().div_euclid(DAY);
    (day(from) - 1..=day(to).min(day(now) - 1))
        .map(|d| (d * DAY, ((d + 2) * DAY - 1).min(now.unix_timestamp())))
        .collect()
}

/// The flights of an answer that were under way between `from` and `to`. `None` when it isn't a list
/// of flights.
pub fn parse_flights(
    data: &Value,
    icao24: &str,
    from: i64,
    to: i64,
    sha256: &str,
) -> Option<Vec<FlightTrack>> {
    let read = |flight: &Value| {
        let span = (flight["firstSeen"].as_i64()?, flight["lastSeen"].as_i64()?);
        Some(FlightTrack {
            icao24: icao24.to_owned(),
            callsign: text(&flight["callsign"]),
            departure: text(&flight["estDepartureAirport"]),
            arrival: text(&flight["estArrivalAirport"]),
            first_seen: iso(span.0)?,
            last_seen: iso(span.1)?,
            points: Vec::new(),
            track_sha256: None,
            flights_sha256: Some(sha256.to_owned()),
            span,
        })
    };
    let flights = data.as_array()?.iter().map(read).collect::<Option<Vec<_>>>()?;
    Some(flights.into_iter().filter(|f| f.span.0 <= to && f.span.1 >= from).collect())
}

/// A track as a flight of its own. `None` when the answer isn't a track.
pub fn parse_track(data: &Value, icao24: &str, sha256: &str) -> Option<FlightTrack> {
    let point = |p: &Value| {
        #[allow(clippy::cast_possible_truncation)] // checked
        let feet =
            p[3].as_f64().map(|m| m / 0.3048).filter(|ft| ft.abs() < 200_000.0).map(|ft| ft.round() as i32);
        Some(TrackPoint {
            ts: iso(p[0].as_i64()?)?,
            lat: p[1].as_f64().filter(|lat| lat.abs() <= 90.0)?,
            lon: p[2].as_f64().filter(|lon| lon.abs() <= 180.0)?,
            alt_baro_ft: feet,
            track_deg: p[4].as_f64(),
            on_ground: p[5].as_bool().unwrap_or_default(),
        })
    };
    // Whole seconds, but written as floats at times (`1.6e9`).
    #[allow(clippy::cast_possible_truncation)]
    let seconds = |v: &Value| v.as_i64().or_else(|| v.as_f64().map(|s| s as i64));
    let span = (seconds(&data["startTime"])?, seconds(&data["endTime"])?);
    Some(FlightTrack {
        icao24: icao24.to_owned(),
        // The documentation spells it `calllsign`, the service `callsign`.
        callsign: text(&data["callsign"]).or_else(|| text(&data["calllsign"])),
        departure: None,
        arrival: None,
        first_seen: iso(span.0)?,
        last_seen: iso(span.1)?,
        points: data["path"].as_array()?.iter().filter_map(point).collect(),
        track_sha256: Some(sha256.to_owned()),
        flights_sha256: None,
        span,
    })
}

/// A moment in the middle of the flight, which any of its tracks holds.
pub fn midway((first, last): (i64, i64)) -> i64 {
    first + (last - first) / 2
}

/// Whether two spans share a moment.
pub fn overlap(a: (i64, i64), b: (i64, i64)) -> bool {
    a.0 <= b.1 && b.0 <= a.1
}

/// Until when OpenSky's nightly batch can have come: the start of today.
pub fn unprocessed_from(now: OffsetDateTime) -> OffsetDateTime {
    now.replace_time(time::Time::MIDNIGHT)
}

/// The time to ask today's track for: 0, "the flight under way", for a window that ends about now.
pub fn todays_moment(to: OffsetDateTime, now: OffsetDateTime) -> i64 {
    if now - to < Duration::minutes(10) { 0 } else { to.unix_timestamp() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use time::macros::datetime;

    #[test]
    fn geo008_every_flight_of_a_day_is_whole_in_one_window() {
        let now = datetime!(2026-12-20 10:00 UTC);
        let days = |from, to| -> Vec<String> {
            windows(from, to, now)
                .iter()
                .map(|w| format!("{} {}", iso(w.0).unwrap(), iso(w.1).unwrap()))
                .collect()
        };
        assert_eq!(
            days(datetime!(2026-12-10 08:00 UTC), datetime!(2026-12-11 08:00 UTC)),
            [
                "2026-12-09T00:00:00Z 2026-12-10T23:59:59Z",
                "2026-12-10T00:00:00Z 2026-12-11T23:59:59Z",
                "2026-12-11T00:00:00Z 2026-12-12T23:59:59Z",
            ]
        );
        // Today's flights aren't processed, and nothing is asked about the future.
        assert_eq!(days(datetime!(2026-12-20 08:00 UTC), now), ["2026-12-19T00:00:00Z 2026-12-20T10:00:00Z"]);
    }
}
