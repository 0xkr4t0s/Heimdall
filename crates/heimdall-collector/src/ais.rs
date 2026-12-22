//! What an aiscast server says on its `/v1/stream` (Open Waters AIS, 11-data-sources, Ships): frames of
//! JSON, each a decoded AIS message with the vessel's place, the receiver that heard it and the credit
//! its data asks for. The message's fields have the names and the "not available" values of AIS.

use heimdall_core::timeutil::utcnow;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

/// A position older than this when it arrives is not kept. The server repeats
/// the ships it heard in the last half hour, and their last position can be older than that.
const MAX_AGE: Duration = Duration::hours(1);
/// Nor one from the future, beyond what clocks differ.
const MAX_AHEAD: Duration = Duration::minutes(1);

/// Where a vessel was at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct ShipSighting {
    pub mmsi: i32,
    /// When it was heard, to the millisecond.
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub sog_kt: Option<f32>,
    pub cog_deg: Option<f32>,
    pub heading_deg: Option<i16>,
    /// The AIS code: 0 under way, 1 at anchor, 5 moored, ...
    pub nav_status: Option<i16>,
    /// The kind of report: `class_a`, `class_b` or `long_range`.
    pub method: &'static str,
    /// The receiver or feed that heard it.
    pub source: String,
}

/// What a vessel says it is. A field it left out is `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Particulars {
    pub name: Option<String>,
    pub callsign: Option<String>,
    pub imo: Option<i32>,
    pub ship_type: Option<i16>,
    pub length_m: Option<i16>,
    pub beam_m: Option<i16>,
    /// Only the full report of a class A vessel has it.
    pub voyage: Option<Voyage>,
}

/// What a vessel says of its current voyage. A new one replaces the last, blanks included.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Voyage {
    pub draught_m: Option<f32>,
    pub destination: Option<String>,
    /// `MM-DD HH:MM` in UTC. AIS has no year.
    pub eta: Option<String>,
}

impl Particulars {
    /// Takes over what `newer` says.
    pub fn update(&mut self, newer: Self) {
        fn put<T>(old: &mut Option<T>, new: Option<T>) {
            if new.is_some() {
                *old = new;
            }
        }
        put(&mut self.name, newer.name);
        put(&mut self.callsign, newer.callsign);
        put(&mut self.imo, newer.imo);
        put(&mut self.ship_type, newer.ship_type);
        put(&mut self.length_m, newer.length_m);
        put(&mut self.beam_m, newer.beam_m);
        put(&mut self.voyage, newer.voyage);
    }
}

/// Who to credit for a kind of source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credit {
    /// The part of the source before the first colon: a feed's name, or `station` for a volunteer's
    /// receiver.
    pub source_kind: String,
    pub license: String,
    pub attribution: String,
}

/// One message of a vessel.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub mmsi: i32,
    pub ts: OffsetDateTime,
    /// Latitude and longitude. For a message without a position, the last one the server knows: good
    /// for telling which area it is about, but no sighting.
    pub place: Option<(f64, f64)>,
    pub sighting: Option<ShipSighting>,
    pub particulars: Option<Particulars>,
    pub credit: Credit,
}

/// What the server allows this connection. Without a number there is no limit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limits {
    /// Of all boxes together, in square degrees. Below zero no box is allowed.
    pub area: Option<f64>,
    pub mmsis: Option<usize>,
    /// Each box has to lie in one of these: south, west, north, east.
    pub within: Vec<[f64; 4]>,
}

/// A frame from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// The first one, and again when the limits change.
    Welcome(Limits),
    /// A refusal. The connection may stay open.
    Error(String),
    Report(Box<Report>),
    /// A message of something that isn't a ship, or of a kind that says nothing we keep.
    Other,
}

/// Whether `mmsi` can be a vessel's: nine digits, and none of the coast stations, groups and aircraft
/// that start with 0 or 1.
pub fn is_vessel(mmsi: i64) -> bool {
    (200_000_000..=999_999_999).contains(&mmsi)
}

/// A text field as it was typed, without the padding. AIS has 64 printable characters.
fn text(message: &Value, key: &str, max: usize) -> Option<String> {
    let text = message[key].as_str()?.trim_end_matches(['@', ' ']).trim_start();
    let usable = !text.is_empty() && text.len() <= max && text.bytes().all(|b| (b' '..=b'~').contains(&b));
    usable.then(|| text.to_owned())
}

/// A number below `limit`, from which on AIS says "not available".
#[allow(clippy::cast_possible_truncation)] // one decimal
fn below(message: &Value, key: &str, limit: f64) -> Option<f32> {
    message[key].as_f64().filter(|v| (0.0..limit).contains(v)).map(|v| v as f32)
}

/// A whole number of 1 to `max`; AIS says 0 for "not available".
fn from_one(message: &Value, key: &str, max: i16) -> Option<i16> {
    message[key].as_i64().and_then(|v| i16::try_from(v).ok()).filter(|v| (1..=max).contains(v))
}

/// A dimension: from the antenna to one side and to the other.
fn across(dimension: &Value, one: &str, other: &str) -> Option<i16> {
    let sum = dimension[one].as_i64()?.checked_add(dimension[other].as_i64()?)?;
    i16::try_from(sum).ok().filter(|v| (1..=1022).contains(v))
}

fn eta(message: &Value) -> Option<String> {
    let eta = &message["Eta"];
    let part = |key: &str| eta[key].as_u64();
    let (month, day) = (part("Month")?, part("Day")?);
    let (hour, minute) = (part("Hour")?, part("Minute")?);
    let given = (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60;
    given.then(|| format!("{month:02}-{day:02} {hour:02}:{minute:02}"))
}

fn sighting(
    kind: &str,
    message: &Value,
    mmsi: i32,
    ts: OffsetDateTime,
    source: &str,
) -> Option<ShipSighting> {
    let method = match kind {
        "PositionReport" => "class_a",
        "StandardClassBPositionReport" | "ExtendedClassBPositionReport" => "class_b",
        "LongRangeAisBroadcastMessage" => "long_range",
        _ => return None,
    };
    let (lat, lon) = (message["Latitude"].as_f64()?, message["Longitude"].as_f64()?);
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        // 91 and 181: no fix.
        return None;
    }
    // The long-range report counts speed in whole knots, with 63 for "not available".
    let no_speed = if method == "long_range" { 63.0 } else { 102.3 };
    Some(ShipSighting {
        mmsi,
        ts,
        lat,
        lon,
        sog_kt: below(message, "Sog", no_speed),
        cog_deg: below(message, "Cog", 360.0),
        heading_deg: message["TrueHeading"]
            .as_i64()
            .and_then(|v| i16::try_from(v).ok())
            .filter(|v| (0..360).contains(v)),
        nav_status: message["NavigationalStatus"]
            .as_i64()
            .and_then(|v| i16::try_from(v).ok())
            .filter(|v| (0..15).contains(v)),
        method,
        source: source.to_owned(),
    })
}

fn particulars(kind: &str, message: &Value, mmsi: i32) -> Option<Particulars> {
    // A boat that belongs to a ship (98...) has the ship's MMSI where others have their size.
    let size = |of: &Value| {
        let size = &of["Dimension"];
        if mmsi / 10_000_000 == 98 { (None, None) } else { (across(size, "A", "B"), across(size, "C", "D")) }
    };
    let said = match kind {
        "ShipStaticData" => {
            let (length_m, beam_m) = size(message);
            Particulars {
                name: text(message, "Name", 20),
                callsign: text(message, "CallSign", 7),
                imo: message["ImoNumber"]
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .filter(|v| (1_000_000..=9_999_999).contains(v)),
                ship_type: from_one(message, "Type", 255),
                length_m,
                beam_m,
                voyage: Some(Voyage {
                    draught_m: below(message, "MaximumStaticDraught", 25.6).filter(|v| *v > 0.0),
                    destination: text(message, "Destination", 20),
                    eta: eta(message),
                }),
            }
        }
        "ExtendedClassBPositionReport" => {
            let (length_m, beam_m) = size(message);
            Particulars {
                name: text(message, "Name", 20),
                ship_type: from_one(message, "Type", 255),
                length_m,
                beam_m,
                ..Particulars::default()
            }
        }
        // One of two halves. The other is there too, empty and marked as not valid.
        "StaticDataReport" => {
            let mut said = Particulars::default();
            let (a, b) = (&message["ReportA"], &message["ReportB"]);
            if a["Valid"] == true {
                said.name = text(a, "Name", 20);
            }
            if b["Valid"] == true {
                (said.length_m, said.beam_m) = size(b);
                said.callsign = text(b, "CallSign", 7);
                said.ship_type = from_one(b, "ShipType", 255);
            }
            said
        }
        _ => return None,
    };
    (said != Particulars::default()).then_some(said)
}

fn clipped(value: &Value, max: usize) -> String {
    value.as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(max).collect()
}

fn limits(welcome: &Value) -> Limits {
    let limits = &welcome["limits"];
    let within = limits["bbox"].as_array().into_iter().flatten();
    Limits {
        area: limits["area"].as_f64().filter(|v| *v != 0.0),
        mmsis: limits["mmsis"].as_u64().filter(|v| *v != 0).and_then(|v| usize::try_from(v).ok()),
        within: within.filter_map(|b| serde_json::from_value(b.clone()).ok()).collect(),
    }
}

fn report(event: &Value, now: OffsetDateTime) -> Option<Report> {
    let mmsi = event["mmsi"].as_i64().filter(|v| is_vessel(*v))?;
    let mmsi = i32::try_from(mmsi).ok()?;
    let ts = OffsetDateTime::parse(event["time"].as_str()?, &Rfc3339).ok()?;
    let ts = ts.to_offset(time::UtcOffset::UTC);
    let ts = ts.replace_millisecond(ts.millisecond()).ok()?;
    let (kind, message) = (event["msg_type"].as_str()?, &event["message"]);
    if message["Valid"] == false {
        return None;
    }
    let source = clipped(&event["source"], 200);
    // After a restart the server makes up messages from what it remembers of a ship. Its position is
    // one, but not as it was received (always class A), and what else it said is left blank. They have no
    // `id`. The `synthesized` mark is wider: live messages of feeds that aren't raw AIS have it too.
    let made_up = event["id"].is_null();
    let current = now - ts <= MAX_AGE && ts - now <= MAX_AHEAD;
    let sighting = sighting(kind, message, mmsi, ts, &source).filter(|_| current && !made_up);
    let mut particulars = particulars(kind, message, mmsi);
    if made_up {
        particulars.iter_mut().for_each(|said| said.voyage = None);
        particulars = particulars.filter(|said| *said != Particulars::default());
    }
    if sighting.is_none() && particulars.is_none() {
        return None;
    }
    let place = match &sighting {
        Some(s) => Some((s.lat, s.lon)),
        None => event["lat"].as_f64().zip(event["lon"].as_f64()),
    };
    let source_kind = source.split(':').next().unwrap_or_default().chars().take(64).collect();
    let credit = Credit {
        source_kind,
        license: clipped(&event["license"], 200),
        attribution: clipped(&event["attribution"], 500),
    };
    // A report's own time, unless its clock is ahead of ours.
    Some(Report { mmsi, ts: ts.min(now), place, sighting, particulars, credit })
}

/// Reads one frame. `None` when it is no JSON object: this isn't the server we think it is.
pub fn read(frame: &str) -> Option<Frame> {
    read_at(frame, utcnow())
}

fn read_at(frame: &str, now: OffsetDateTime) -> Option<Frame> {
    let frame: Value = serde_json::from_str(frame).ok().filter(Value::is_object)?;
    Some(match frame["type"].as_str() {
        Some("welcome") => Frame::Welcome(limits(&frame)),
        Some("error") => Frame::Error(clipped(&frame["error"], 200)),
        Some("event") => report(&frame, now).map_or(Frame::Other, |r| Frame::Report(Box::new(r))),
        _ => Frame::Other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-22 12:00:00 UTC);

    fn event(kind: &str, message: Value) -> Value {
        json!({"type": "event", "id": "x", "time": "2026-12-22T11:59:58.342871Z", "source": "station:ed25519:abc",
               "license": "ODbL-1.0", "attribution": "Open Waters AIS", "station": "s", "channel": "A",
               "mmsi": 244_123_456, "msg_type": kind, "lat": 51.5, "lon": 3.5, "message": message,
               "synthesized": false})
    }

    fn reported(event: &Value) -> Option<Report> {
        match read_at(&event.to_string(), NOW).unwrap() {
            Frame::Report(report) => Some(*report),
            Frame::Other => None,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn geo002_a_position_report_is_read() {
        let message = json!({"MessageID": 1, "UserID": 244_123_456, "Valid": true, "NavigationalStatus": 0,
            "Sog": 12.3, "Longitude": 3.61, "Latitude": 51.42, "Cog": 215.4, "TrueHeading": 214});
        let report = reported(&event("PositionReport", message)).unwrap();
        assert_eq!(
            report.sighting,
            Some(ShipSighting {
                mmsi: 244_123_456,
                ts: datetime!(2026-12-22 11:59:58.342 UTC),
                lat: 51.42,
                lon: 3.61,
                sog_kt: Some(12.3),
                cog_deg: Some(215.4),
                heading_deg: Some(214),
                nav_status: Some(0),
                method: "class_a",
                source: "station:ed25519:abc".to_owned(),
            })
        );
        assert_eq!((report.place, report.particulars), (Some((51.42, 3.61)), None));
        assert_eq!(report.credit.source_kind, "station");
    }

    #[test]
    fn geo002_not_available_is_not_a_value() {
        let position = |kind, sog, cog| {
            let message = json!({"Valid": true, "NavigationalStatus": 15, "Sog": sog, "Cog": cog,
                "TrueHeading": 511, "Latitude": 1.0, "Longitude": 2.0});
            reported(&event(kind, message)).unwrap().sighting.unwrap()
        };
        for s in [
            position("PositionReport", json!(102.3), json!(360)),
            position("LongRangeAisBroadcastMessage", json!(63), json!(511)),
        ] {
            assert_eq!((s.sog_kt, s.cog_deg, s.heading_deg, s.nav_status), (None, None, None, None));
        }
        let no_fix = json!({"Valid": true, "Latitude": 91.0, "Longitude": 181.0});
        assert_eq!(reported(&event("PositionReport", no_fix)), None);
    }

    #[test]
    fn geo002_static_data_is_read_and_is_no_sighting() {
        let message = json!({"Valid": true, "ImoNumber": 9_321_483, "CallSign": "PABC@@@", "Name": "NOORDZEE           ",
            "Type": 70, "Dimension": {"A": 150, "B": 30, "C": 12, "D": 16}, "Eta": {"Month": 12, "Day": 24, "Hour": 6, "Minute": 0},
            "MaximumStaticDraught": 9.8, "Destination": "ROTTERDAM@@@@@@@@@@@"});
        let report = reported(&event("ShipStaticData", message)).unwrap();
        // The server says where the ship was last. That is no new position.
        assert_eq!((report.place, report.sighting), (Some((51.5, 3.5)), None));
        assert_eq!(
            report.particulars,
            Some(Particulars {
                name: Some("NOORDZEE".to_owned()),
                callsign: Some("PABC".to_owned()),
                imo: Some(9_321_483),
                ship_type: Some(70),
                length_m: Some(180),
                beam_m: Some(28),
                voyage: Some(Voyage {
                    draught_m: Some(9.8),
                    destination: Some("ROTTERDAM".to_owned()),
                    eta: Some("12-24 06:00".to_owned()),
                }),
            })
        );
        // Nothing filled in: the voyage is still known to be blank.
        let blank = json!({"Valid": true, "ImoNumber": 0, "CallSign": "@@@@@@@", "Name": "", "Type": 0,
            "Dimension": {"A": 0, "B": 0, "C": 0, "D": 0}, "Eta": {"Month": 0, "Day": 0, "Hour": 24, "Minute": 60},
            "MaximumStaticDraught": 0, "Destination": ""});
        let said = reported(&event("ShipStaticData", blank)).unwrap().particulars.unwrap();
        assert_eq!(said, Particulars { voyage: Some(Voyage::default()), ..Particulars::default() });
    }

    #[test]
    fn geo002_what_the_server_makes_up_blanks_no_voyage_and_is_no_sighting() {
        let made_up = |kind, message| {
            let mut event = event(kind, message);
            event["synthesized"] = json!(true);
            let live = reported(&event);
            event.as_object_mut().unwrap().remove("id");
            (live, reported(&event))
        };
        let named = json!({"Valid": true, "ImoNumber": 0, "CallSign": "", "Name": "NOORDZEE", "Type": 70,
            "Dimension": {"A": 0, "B": 0, "C": 0, "D": 0}, "Eta": {"Month": 0, "Day": 0, "Hour": 0, "Minute": 0},
            "MaximumStaticDraught": 0, "Destination": ""});
        let (live, rebuilt) = made_up("ShipStaticData", named);
        assert!(live.unwrap().particulars.unwrap().voyage.is_some());
        let said = rebuilt.unwrap().particulars.unwrap();
        assert_eq!((said.name.as_deref(), said.ship_type, said.voyage), (Some("NOORDZEE"), Some(70), None));
        assert_eq!(made_up("ShipStaticData", json!({"Valid": true, "Name": "", "Type": 0})).1, None);
        let here = json!({"Valid": true, "Latitude": 1.0, "Longitude": 2.0, "Sog": 3.0});
        let (live, rebuilt) = made_up("PositionReport", here);
        assert!(live.unwrap().sighting.is_some(), "a converted live message is one");
        assert_eq!(rebuilt, None);
    }

    #[test]
    fn geo002_a_small_boats_halves_are_put_together() {
        let empty = json!({"Valid": false, "Name": "", "CallSign": "", "ShipType": 0,
            "Dimension": {"A": 0, "B": 0, "C": 0, "D": 0}});
        let a = json!({"Valid": true, "PartNumber": false, "ReportA": {"Valid": true, "Name": "ZEEHOND"}, "ReportB": empty});
        let b = json!({"Valid": true, "PartNumber": true, "ReportA": {"Valid": false, "Name": ""},
            "ReportB": {"Valid": true, "ShipType": 36, "CallSign": "PD1234", "Dimension": {"A": 6, "B": 5, "C": 2, "D": 2}}});
        let mut said = reported(&event("StaticDataReport", a)).unwrap().particulars.unwrap();
        said.update(reported(&event("StaticDataReport", b.clone())).unwrap().particulars.unwrap());
        assert_eq!((said.name.as_deref(), said.callsign.as_deref()), (Some("ZEEHOND"), Some("PD1234")));
        assert_eq!(
            (said.ship_type, said.length_m, said.beam_m, said.voyage),
            (Some(36), Some(11), Some(4), None)
        );
        let mut tender = event("StaticDataReport", b);
        tender["mmsi"] = json!(982_441_234);
        assert_eq!(reported(&tender).unwrap().particulars.unwrap().length_m, None);
    }

    #[test]
    fn geo002_what_is_no_ship_or_not_current_is_left_out() {
        let here = json!({"Valid": true, "Latitude": 1.0, "Longitude": 2.0});
        assert_eq!(reported(&event("BaseStationReport", here.clone())), None);
        assert_eq!(reported(&event("AidsToNavigationReport", here.clone())), None);
        for (key, value) in [
            ("mmsi", json!(2_442_000)),
            ("mmsi", json!(111_244_001)),
            ("time", json!("2026-12-22T10:59:00Z")),
            ("time", json!("2026-12-22T12:05:00Z")),
            ("time", json!("yesterday")),
        ] {
            let mut odd = event("PositionReport", here.clone());
            odd[key] = value.clone();
            assert_eq!(reported(&odd), None, "{key} {value}");
        }
    }

    #[test]
    fn geo002_limits_are_read() {
        let frame = json!({"type": "welcome", "role": "anonymous", "limits": {"conns": 2, "rate": 20, "area": 100, "mmsis": 10}});
        let limits = Limits { area: Some(100.0), mmsis: Some(10), within: vec![] };
        assert_eq!(read(&frame.to_string()), Some(Frame::Welcome(limits)));
        // Absent is unlimited.
        assert_eq!(read(r#"{"type":"welcome","limits":{}}"#), Some(Frame::Welcome(Limits::default())));
        assert_eq!(
            read(r#"{"type":"error","error":"bad\nframe"}"#),
            Some(Frame::Error("badframe".to_owned()))
        );
        assert_eq!((read("<html>"), read("[]")), (None, None));
    }
}
