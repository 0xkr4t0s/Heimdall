//! Which sightings say something new. The same position comes back in every answer until a newer one
//! is heard, from two services with slightly different times, and an aircraft parked in an area
//! repeats itself all day.

use std::collections::HashMap;

use time::{Duration, OffsetDateTime};

use crate::adsb::Sighting;
use crate::area::distance_nm;

/// Two positions this close in time are the same one.
const SAME: Duration = Duration::seconds(1);
/// An aircraft that stands still is stored this often.
const PARKED_EVERY: Duration = Duration::minutes(10);
const PARKED_WITHIN_NM: f64 = 100.0 / 1852.0;
/// How long an aircraft is remembered after its last position. A reported position is never older.
const REMEMBERED: Duration = Duration::hours(2);

/// The newest position stored of one aircraft.
#[derive(Debug, Clone, PartialEq)]
pub struct Last {
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub on_ground: bool,
}

/// The newest stored position of each aircraft seen lately.
#[derive(Debug, Clone, Default)]
pub struct Known(HashMap<String, Last>);

impl Known {
    pub fn new(last: impl IntoIterator<Item = (String, Last)>) -> Self {
        Self(last.into_iter().collect())
    }

    /// Whether the sighting is worth a row.
    pub fn is_new(&self, seen: &Sighting) -> bool {
        let Some(last) = self.0.get(&seen.icao24) else { return true };
        let since = seen.ts - last.ts;
        if since < SAME {
            return false;
        }
        let still = seen.on_ground
            && last.on_ground
            && distance_nm([seen.lon, seen.lat], [last.lon, last.lat]) < PARKED_WITHIN_NM;
        !still || since >= PARKED_EVERY
    }

    /// Takes note of what was stored, and forgets aircraft not heard for long.
    pub fn stored(&mut self, seen: &[Sighting], now: OffsetDateTime) {
        for s in seen {
            let last = Last { ts: s.ts, lat: s.lat, lon: s.lon, on_ground: s.on_ground };
            self.0.insert(s.icao24.clone(), last);
        }
        self.0.retain(|_, last| now - last.ts < REMEMBERED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const T: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn at(seconds: i64, lat: f64, on_ground: bool) -> Sighting {
        Sighting {
            icao24: "4ca87c".to_owned(),
            ts: T + Duration::seconds(seconds),
            lat,
            lon: 5.0,
            alt_baro_ft: None,
            gs_kt: None,
            track_deg: None,
            on_ground,
            callsign: None,
            squawk: None,
            method: None,
            registration: None,
            type_code: None,
            military: false,
        }
    }

    #[test]
    fn nfr010_repeats_are_not_stored() {
        let mut known = Known::default();
        assert!(known.is_new(&at(0, 50.0, false)));
        known.stored(&[at(0, 50.0, false)], T);
        assert!(!known.is_new(&at(0, 50.0, false)));
        assert!(!known.is_new(&at(-20, 49.9, false)), "older than what is stored");
        assert!(known.is_new(&at(30, 50.0, false)), "in the air, even over one spot");
    }

    #[test]
    fn nfr010_a_parked_aircraft_is_stored_every_ten_minutes() {
        let known = Known::new([("4ca87c".to_owned(), Last { ts: T, lat: 50.0, lon: 5.0, on_ground: true })]);
        assert!(!known.is_new(&at(300, 50.0005, true)), "55 m away");
        assert!(known.is_new(&at(300, 50.002, true)), "220 m away");
        assert!(known.is_new(&at(300, 50.0, false)), "took off");
        assert!(known.is_new(&at(600, 50.0, true)));
    }

    #[test]
    fn aircraft_not_heard_for_two_hours_are_forgotten() {
        let mut known =
            Known::new([("4ca87c".to_owned(), Last { ts: T, lat: 50.0, lon: 5.0, on_ground: true })]);
        known.stored(&[], T + Duration::hours(3));
        assert!(known.0.is_empty());
    }
}
