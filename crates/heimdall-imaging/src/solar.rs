//! Where the sun is: the subsolar point at a time, and azimuth and elevation seen from a place. Port
//! of `heimdall.core.solar`.
//!
//! Local arithmetic, no network. The low-precision solar coordinates of the Astronomical Almanac, good
//! to about 0.01 degrees between 1950 and 2050; refraction is left out (at most 0.6 degrees, at the
//! horizon). The solver uses it to test `sun` constraints (13 §5.4), and `geo_suncalc` can build on it.
//!
//! Seen from a place, the sun stands in the direction of the subsolar point: its azimuth is the
//! great-circle bearing to that point and its elevation is 90 degrees minus the angle to it.
//!
//! Python works on numpy arrays; these functions take one value, and a caller maps them over many.

use time::{OffsetDateTime, PrimitiveDateTime};

/// 2000-01-01T12:00:00Z.
const J2000_UNIX: f64 = 946_728_000.0;

/// Python's float `%` (and numpy's): the result takes the divisor's sign, and zero is +0.0.
fn py_mod(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 { if (b < 0.0) != (m < 0.0) { m + b } else { m } } else { 0.0_f64.copysign(b) }
}

/// Seconds since 1970 as Python's `datetime.timestamp()` gives them (microseconds; exact within
/// about 285 years of 1970).
pub fn unix_seconds(t: OffsetDateTime) -> f64 {
    let micros = t.unix_timestamp_nanos().div_euclid(1000);
    micros as f64 / 1e6
}

/// A time without a zone is read as UTC, as Python does.
pub fn unix_seconds_naive(t: PrimitiveDateTime) -> f64 {
    unix_seconds(t.assume_utc())
}

/// Latitude (the sun's declination) and longitude of the subsolar point, in degrees, at `unix`.
pub fn subsolar_point(unix: f64) -> (f64, f64) {
    let n = (unix - J2000_UNIX) / 86_400.0; // days since J2000.0
    let mean_lon = py_mod(280.460 + 0.985_647_4 * n, 360.0).to_radians();
    let anomaly = py_mod(357.528 + 0.985_600_3 * n, 360.0).to_radians();
    let ecliptic_lon =
        mean_lon + 1.915_f64.to_radians() * anomaly.sin() + 0.020_f64.to_radians() * (2.0 * anomaly).sin();
    let obliquity = (23.439 - 0.000_000_4 * n).to_radians();
    let declination = (obliquity.sin() * ecliptic_lon.sin()).asin();
    let right_ascension = (obliquity.cos() * ecliptic_lon.sin()).atan2(ecliptic_lon.cos());
    // Greenwich mean sidereal time
    let sidereal = py_mod(280.460_618_37 + 360.985_647_366_29 * n, 360.0).to_radians();
    let lon = (right_ascension - sidereal).to_degrees();
    (declination.to_degrees(), py_mod(lon + 180.0, 360.0) - 180.0)
}

/// The sun's azimuth (degrees clockwise from north, 0-360) and elevation (degrees above the
/// horizon) at the place `lat`, `lon` for the subsolar point `sub_lat`, `sub_lon`.
pub fn azimuth_elevation(lat: f64, lon: f64, sub_lat: f64, sub_lon: f64) -> (f64, f64) {
    let (phi, delta) = (lat.to_radians(), sub_lat.to_radians());
    let hour = (lon - sub_lon).to_radians(); // the local hour angle
    let sin_el = phi.sin() * delta.sin() + phi.cos() * delta.cos() * hour.cos();
    let elevation = sin_el.clamp(-1.0, 1.0).asin().to_degrees();
    let azimuth = (-hour.sin() * delta.cos())
        .atan2(phi.cos() * delta.sin() - phi.sin() * delta.cos() * hour.cos())
        .to_degrees();
    (py_mod(azimuth, 360.0), elevation)
}

/// Azimuth and elevation of the sun at one place and time, in degrees.
pub fn sun_position(lat: f64, lon: f64, t: OffsetDateTime) -> (f64, f64) {
    let (sub_lat, sub_lon) = subsolar_point(unix_seconds(t));
    azimuth_elevation(lat, lon, sub_lat, sub_lon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    /// place, latitude, longitude, time (UTC), azimuth, elevation; from an independent ephemeris
    /// without refraction (the Python test's table).
    const REFERENCE: [(&str, f64, f64, OffsetDateTime, f64, f64); 12] = [
        ("Greenwich", 51.4779, -0.0015, datetime!(2024-06-20 12:00 UTC), 179.16, 61.96),
        ("Sydney", -33.8688, 151.2093, datetime!(2024-12-21 01:30 UTC), 27.53, 78.39),
        ("Quito", -0.1807, -78.4678, datetime!(2024-03-20 17:00 UTC), 85.56, 84.71),
        ("Tromso", 69.6492, 18.9553, datetime!(2024-06-21 23:00 UTC), 3.17, 3.12),
        ("Suva", -18.1416, 178.4419, datetime!(2023-09-23 00:30 UTC), 336.43, 70.22),
        ("Apia", -13.8333, -171.7667, datetime!(2025-01-15 22:00 UTC), 110.55, 65.89),
        ("Anchorage", 61.2181, -149.9003, datetime!(2022-12-21 21:00 UTC), 166.71, 4.54),
        ("Cape Town", -33.9249, 18.4241, datetime!(2026-06-21 09:00 UTC), 27.94, 27.14),
        ("Tokyo", 35.6762, 139.6503, datetime!(2021-11-03 06:00 UTC), 235.02, 18.13),
        ("Kyiv", 50.4501, 30.5234, datetime!(2022-03-01 07:15 UTC), 132.79, 20.73),
        ("McMurdo", -77.8419, 166.6863, datetime!(2024-01-01 12:00 UTC), 193.26, 11.20),
        ("Nairobi", -1.2921, 36.8219, datetime!(2030-09-01 13:45 UTC), 279.73, 26.42),
    ];

    #[test]
    fn geo012_sun_position_matches_the_reference() {
        for (place, lat, lon, when, azimuth, elevation) in REFERENCE {
            let (az, el) = sun_position(lat, lon, when);
            // near the zenith a small angle on the sky is a large change of azimuth
            let az_tolerance = 0.05 / elevation.to_radians().cos().max(0.05);
            assert!((py_mod(az - azimuth + 180.0, 360.0) - 180.0).abs() <= az_tolerance, "{place}: {az}");
            assert!((el - elevation).abs() <= 0.05, "{place}: {el}");
        }
    }

    #[test]
    fn a_time_without_a_zone_is_utc() {
        let naive = time::macros::datetime!(2024-06-20 12:00);
        assert_eq!(unix_seconds_naive(naive), unix_seconds(naive.assume_utc()));
    }

    #[test]
    fn subsolar_point_through_the_year() {
        let at = |t: OffsetDateTime| subsolar_point(unix_seconds(t));
        assert!((at(datetime!(2024-06-20 20:51 UTC)).0 - 23.44).abs() <= 0.01); // June solstice
        assert!((at(datetime!(2024-12-21 09:21 UTC)).0 + 23.44).abs() <= 0.01); // December solstice
        assert!(at(datetime!(2024-03-20 03:06 UTC)).0.abs() < 0.02); // March equinox
        // at 12:00 UTC the sun is over Greenwich give or take the equation of time (under 17 minutes)
        for month in 1..=12_u8 {
            let month = time::Month::try_from(month).unwrap();
            let noon = time::Date::from_calendar_date(2024, month, 15).unwrap().with_hms(12, 0, 0).unwrap();
            assert!(at(noon.assume_utc()).1.abs() < 4.3);
        }
        // and it goes round once a day, westwards
        let six = at(datetime!(2024-04-15 18:00 UTC)).1;
        let noon = at(datetime!(2024-04-15 12:00 UTC)).1;
        assert!((six - (noon - 90.0)).abs() <= 0.05);
    }

    #[test]
    fn positions_over_places_and_times() {
        let places = [(51.4779, -0.0015), (-33.8688, 151.2093)];
        let hours = [6, 12, 18].map(|h| datetime!(2024-06-20 00:00 UTC).replace_hour(h).unwrap());
        let grid: Vec<Vec<(f64, f64)>> = places
            .iter()
            .map(|&(lat, lon)| {
                hours
                    .iter()
                    .map(|&t| {
                        let (sub_lat, sub_lon) = subsolar_point(unix_seconds(t));
                        azimuth_elevation(lat, lon, sub_lat, sub_lon)
                    })
                    .collect()
            })
            .collect();
        assert_eq!(grid[1][2], sun_position(-33.8688, 151.2093, hours[2]));
        assert!(grid[0][1].1 > 60.0); // noon in London in June
        assert!(grid[1][1].1 < 0.0); // night in Sydney
    }

    #[test]
    fn python_mod_semantics() {
        assert_eq!(py_mod(-1.0, 360.0), 359.0);
        assert_eq!(py_mod(-1e-20, 360.0), 360.0);
        assert!(py_mod(-0.0, 360.0).is_sign_positive());
        assert_eq!(py_mod(725.0, 360.0), 5.0);
    }
}
