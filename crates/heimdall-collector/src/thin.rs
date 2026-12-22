//! Which sightings say something new. The same position comes back in every answer until a newer one
//! is heard, from two services with slightly different times, and an aircraft parked in an area
//! repeats itself all day. A ship under way says where it is every few seconds, one in port all year.

use std::collections::HashMap;
use std::hash::Hash;

use time::{Duration, OffsetDateTime};

use crate::adsb::Sighting;
use crate::ais::ShipSighting;
use crate::area::distance_nm;

/// Two positions this close in time are the same one.
const SAME: Duration = Duration::seconds(1);
/// A ship is stored this often at most: in half a minute the fastest go half a mile.
const SHIP_EVERY: Duration = Duration::seconds(30);
/// An aircraft or ship that stands still is stored this often.
pub const PARKED_EVERY: Duration = Duration::minutes(10);
const PARKED_WITHIN_NM: f64 = 100.0 / 1852.0;
/// How long one is remembered after its last position. A reported position is never older.
const REMEMBERED: Duration = Duration::hours(2);

/// The newest position stored of one aircraft or ship.
#[derive(Debug, Clone, PartialEq)]
pub struct Last {
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    /// Always false for a ship.
    pub on_ground: bool,
}

impl Last {
    fn moved(&self, lat: f64, lon: f64) -> bool {
        distance_nm([lon, lat], [self.lon, self.lat]) >= PARKED_WITHIN_NM
    }
}

/// The newest stored position of each aircraft, by address, or ship, by MMSI, seen lately.
#[derive(Debug, Clone)]
pub struct Known<K>(HashMap<K, Last>);

impl<K> Default for Known<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Eq + Hash> Known<K> {
    pub fn new(last: impl IntoIterator<Item = (K, Last)>) -> Self {
        Self(last.into_iter().collect())
    }

    /// Takes note of what was stored.
    pub fn stored(&mut self, seen: impl IntoIterator<Item = (K, Last)>) {
        self.0.extend(seen);
    }

    /// Forgets what hasn't been heard for long.
    pub fn forget(&mut self, now: OffsetDateTime) {
        self.0.retain(|_, last| now - last.ts < REMEMBERED);
    }
}

impl Known<String> {
    /// Whether the sighting is worth a row.
    pub fn is_new(&self, seen: &Sighting) -> bool {
        let Some(last) = self.0.get(&seen.icao24) else { return true };
        let since = seen.ts - last.ts;
        if since < SAME {
            return false;
        }
        let still = seen.on_ground && last.on_ground && !last.moved(seen.lat, seen.lon);
        !still || since >= PARKED_EVERY
    }
}

impl Known<i32> {
    /// Whether the sighting is worth a row. Drifting slower than 100 m in ten minutes is lying still.
    pub fn is_new_ship(&self, seen: &ShipSighting) -> bool {
        let Some(last) = self.0.get(&seen.mmsi) else { return true };
        let since = seen.ts - last.ts;
        since >= SHIP_EVERY && (last.moved(seen.lat, seen.lon) || since >= PARKED_EVERY)
    }
}

impl From<&Sighting> for (String, Last) {
    fn from(s: &Sighting) -> Self {
        (s.icao24.clone(), Last { ts: s.ts, lat: s.lat, lon: s.lon, on_ground: s.on_ground })
    }
}

impl From<&ShipSighting> for (i32, Last) {
    fn from(s: &ShipSighting) -> Self {
        (s.mmsi, Last { ts: s.ts, lat: s.lat, lon: s.lon, on_ground: false })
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
        known.stored([(&at(0, 50.0, false)).into()]);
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
    fn nfr010_a_ship_is_stored_every_half_minute_and_in_port_every_ten() {
        let ship = |seconds: i64, lat: f64| ShipSighting {
            mmsi: 244_123_456,
            ts: T + Duration::seconds(seconds),
            lat,
            lon: 5.0,
            sog_kt: None,
            cog_deg: None,
            heading_deg: None,
            nav_status: None,
            method: "class_a",
            source: String::new(),
        };
        let mut known = Known::default();
        assert!(known.is_new_ship(&ship(0, 50.0)));
        known.stored([(&ship(0, 50.0)).into()]);
        assert!(!known.is_new_ship(&ship(10, 50.01)), "ten seconds on");
        assert!(!known.is_new_ship(&ship(-60, 49.9)), "older than what is stored");
        assert!(known.is_new_ship(&ship(30, 50.002)), "220 m away");
        assert!(!known.is_new_ship(&ship(300, 50.0005)), "55 m away");
        assert!(known.is_new_ship(&ship(600, 50.0)));
    }

    #[test]
    fn aircraft_not_heard_for_two_hours_are_forgotten() {
        let mut known =
            Known::new([("4ca87c".to_owned(), Last { ts: T, lat: 50.0, lon: 5.0, on_ground: true })]);
        known.forget(T + Duration::hours(3));
        assert!(known.0.is_empty());
    }
}
