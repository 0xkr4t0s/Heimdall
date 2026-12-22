//! Answers of the ADS-B services. All three run readsb and give its `jv2` format (the ADS-B Exchange
//! API v2): a list of aircraft under `ac`, and `now`, which every age in the answer counts back from.
//! Fields a receiver didn't hear are left out.

use heimdall_core::AdapterError;
use serde_json::Value;
use time::{Duration, OffsetDateTime};

/// A position older than this when it was reported is not kept.
const MAX_AGE_S: f64 = 3600.0;
/// An answer whose clock is off by more than this gives no usable times.
const MAX_CLOCK_OFFSET: Duration = Duration::minutes(10);

/// Where an aircraft was at one moment, and what the service says it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Sighting {
    /// Six hex digits in lower case, with a `~` in front when it isn't an ICAO address.
    pub icao24: String,
    /// When the position was received, to the millisecond.
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub alt_baro_ft: Option<i32>,
    pub gs_kt: Option<f32>,
    pub track_deg: Option<f32>,
    pub on_ground: bool,
    pub callsign: Option<String>,
    pub squawk: Option<String>,
    /// How the position was made: `adsb_icao`, `mlat`, `tisb_other`, ...
    pub method: Option<String>,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub military: bool,
}

/// Whether `text` is a transponder address as [`Sighting::icao24`] holds it.
pub fn is_icao24(text: &str) -> bool {
    let digits = text.strip_prefix('~').unwrap_or(text);
    digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A text field without the padding, if it is printable ASCII and not too long. Callsigns come from
/// the radio, so anything can be in them.
fn text(aircraft: &Value, key: &str, max: usize) -> Option<String> {
    let text = aircraft[key].as_str()?.trim();
    let usable = !text.is_empty() && text.len() <= max && text.bytes().all(|b| (b' '..=b'~').contains(&b));
    usable.then(|| text.to_owned())
}

#[allow(clippy::cast_possible_truncation)] // a speed or a course; stored as a single
fn single(aircraft: &Value, key: &str) -> Option<f32> {
    aircraft[key].as_f64().map(|v| v as f32).filter(|v| v.is_finite())
}

fn sighting(aircraft: &Value, now: OffsetDateTime) -> Option<Sighting> {
    let icao24 = aircraft["hex"].as_str()?.trim().to_ascii_lowercase();
    if !is_icao24(&icao24) {
        return None;
    }
    // A position over a minute old moves to `lastPosition`. The rough guess from where the receivers
    // stand (`rr_lat`, `rr_lon`) is no position.
    let place = if aircraft["lat"].is_number() { aircraft } else { &aircraft["lastPosition"] };
    let (lat, lon) = (place["lat"].as_f64()?, place["lon"].as_f64()?);
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    let age = place["seen_pos"].as_f64()?;
    if !(0.0..=MAX_AGE_S).contains(&age) {
        return None;
    }
    let ts = now - Duration::seconds_f64(age);
    let ts = ts.replace_millisecond(ts.millisecond()).ok()?;
    // Feet, or the word "ground".
    let altitude = &aircraft["alt_baro"];
    #[allow(clippy::cast_possible_truncation)] // checked
    let alt_baro_ft = altitude.as_f64().filter(|ft| ft.abs() < 200_000.0).map(|ft| ft.round() as i32);
    let squawk =
        text(aircraft, "squawk", 4).filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()));
    Some(Sighting {
        icao24,
        ts,
        lat,
        lon,
        alt_baro_ft,
        gs_kt: single(aircraft, "gs"),
        track_deg: single(aircraft, "track"),
        on_ground: altitude == "ground",
        callsign: text(aircraft, "flight", 8),
        squawk,
        method: text(aircraft, "type", 16),
        registration: text(aircraft, "r", 16),
        type_code: text(aircraft, "t", 8),
        military: aircraft["dbFlags"].as_u64().is_some_and(|flags| flags & 1 == 1),
    })
}

/// The answer's own time. The `jv2` format counts milliseconds, readsb's other ones seconds.
fn clock(answer: &Value) -> Option<OffsetDateTime> {
    let now = answer["now"].as_f64()?;
    let millis = if now > 1e11 { now } else { now * 1000.0 };
    #[allow(clippy::cast_possible_truncation)] // out-of-range times are refused by the conversion
    let nanos = (millis.round() as i128).checked_mul(1_000_000)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()
}

/// Every aircraft of the answer with a position, as of `received`, our own time of the answer.
pub fn parse(source: &str, body: &[u8], received: OffsetDateTime) -> Result<Vec<Sighting>, AdapterError> {
    let unreadable = |what: &str| AdapterError::parse_error(format!("{source}: {what}"));
    let answer: Value = serde_json::from_slice(body).map_err(|_| unreadable("the answer is not JSON"))?;
    let aircraft = answer.get("ac").or_else(|| answer.get("aircraft"));
    let aircraft = match aircraft {
        Some(Value::Array(aircraft)) => aircraft.as_slice(),
        // What an ADS-B Exchange server answers when it has none.
        Some(Value::Null) => &[],
        _ => return Err(unreadable("the answer has no list of aircraft")),
    };
    let now = clock(&answer).ok_or_else(|| unreadable("the answer has no time"))?;
    if (now - received).abs() > MAX_CLOCK_OFFSET {
        return Err(unreadable("the answer's clock is more than ten minutes off"));
    }
    Ok(aircraft.iter().filter_map(|a| sighting(a, now)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);
    const NOW_MS: i64 = 1_797_768_000_000;

    fn read(ac: Value) -> Vec<Sighting> {
        parse("adsb.lol", json!({"ac": ac, "now": NOW_MS}).to_string().as_bytes(), NOW).unwrap()
    }

    #[test]
    fn geo001_a_position_is_dated_by_its_age() {
        let seen = read(json!([{
            "hex": "3C66B0", "type": "adsb_icao", "flight": "DLH7YA  ", "r": "D-AIUP", "t": "A320",
            "alt_baro": 25125, "gs": 446.5, "track": 309.04, "squawk": "1000", "lat": 49.2633,
            "lon": 10.614239, "seen_pos": 1.25, "seen": 0.1, "dbFlags": 0
        }]));
        assert_eq!(
            seen,
            [Sighting {
                icao24: "3c66b0".to_owned(),
                ts: datetime!(2026-12-20 11:59:58.75 UTC),
                lat: 49.2633,
                lon: 10.614239,
                alt_baro_ft: Some(25125),
                gs_kt: Some(446.5),
                track_deg: Some(309.04),
                on_ground: false,
                callsign: Some("DLH7YA".to_owned()),
                squawk: Some("1000".to_owned()),
                method: Some("adsb_icao".to_owned()),
                registration: Some("D-AIUP".to_owned()),
                type_code: Some("A320".to_owned()),
                military: false,
            }]
        );
    }

    #[test]
    fn geo001_sparse_and_odd_aircraft_are_read_as_far_as_they_go() {
        let seen = read(json!([
            {"hex": "ae01ce", "lat": 1, "lon": 2, "seen_pos": 0, "alt_baro": "ground", "dbFlags": 9},
            // Not heard for a while: the last position with its age.
            {"hex": "~2a1b3c", "lastPosition": {"lat": 3.0, "lon": 4.0, "seen_pos": 90.0}, "rr_lat": 9.0, "rr_lon": 9.0},
            // A callsign off the radio can hold anything, and the database takes no NUL.
            {"hex": "4ca87c", "lat": 5.0, "lon": 6.0, "seen_pos": 1, "flight": "AB\u{0}C", "squawk": "12"},
        ]));
        assert_eq!(seen.len(), 3);
        assert!(seen[0].on_ground && seen[0].military && seen[0].alt_baro_ft.is_none());
        assert_eq!((seen[1].lat, seen[1].ts), (3.0, datetime!(2026-12-20 11:58:30 UTC)));
        assert_eq!((seen[2].callsign.as_deref(), seen[2].squawk.as_deref()), (None, None));
    }

    #[test]
    fn geo001_aircraft_without_a_usable_position_are_left_out() {
        let seen = read(json!([
            {"hex": "4ca87c"},
            {"hex": "4ca87c", "rr_lat": 1.0, "rr_lon": 2.0},
            {"hex": "4ca87c", "lat": 1.0, "lon": 2.0},
            {"hex": "4ca87c", "lat": 1.0, "lon": 2.0, "seen_pos": 4000},
            {"hex": "4ca87c", "lat": 91.0, "lon": 2.0, "seen_pos": 1},
            {"hex": "xyz", "lat": 1.0, "lon": 2.0, "seen_pos": 1},
            {"lat": 1.0, "lon": 2.0, "seen_pos": 1},
            7,
        ]));
        assert_eq!(seen, []);
    }

    #[test]
    fn geo001_both_forms_of_the_answer_are_read_and_others_refused() {
        let plane = json!({"hex": "4ca87c", "lat": 1.0, "lon": 2.0, "seen_pos": 0});
        let read = |answer: Value| parse("adsb.fi", answer.to_string().as_bytes(), NOW);
        let seconds = json!({"aircraft": [plane], "now": NOW_MS as f64 / 1000.0});
        assert_eq!(read(seconds).unwrap()[0].ts, NOW);
        assert_eq!(read(json!({"ac": null, "now": NOW_MS})).unwrap(), []);
        for bad in
            [json!({"now": NOW_MS}), json!({"ac": []}), json!({"ac": [], "now": NOW_MS - 700_000}), json!([])]
        {
            assert_eq!(read(bad).unwrap_err().error_class(), "ParseError");
        }
        assert!(parse("adsb.fi", b"<html>", NOW).unwrap_err().message.starts_with("adsb.fi: "));
    }
}
