//! Sun position from date, time and place: the NOAA solar calculator's algorithm (after Meeus).
//! Port of `geo_suncalc/solar.py`, operation for operation, so the doubles are Python's.
//!
//! Accurate to about 0.01 degrees in azimuth and elevation for years 1800-2100 against NREL's SPA.
//! Longitude is east-positive, azimuth is degrees clockwise from true north, times are UTC
//! microseconds since 1970 (see [`crate::py`]).

use crate::py::{self, degrees, radians};

/// Mean Earth radius, metres.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;
const J2000: f64 = 2_451_545.0;

/// Where the sun is, seen from one place at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunPosition {
    /// Clockwise from true north, 0 <= az < 360.
    pub azimuth_deg: f64,
    /// Apparent elevation, corrected for standard atmospheric refraction.
    pub elevation_deg: f64,
    pub geometric_elevation_deg: f64,
    pub declination_deg: f64,
    pub equation_of_time_min: f64,
    /// Local apparent solar time, minutes after local midnight (720 = solar noon).
    pub solar_time_min: f64,
}

/// Where the sun is overhead at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Subsolar {
    pub declination_deg: f64,
    pub equation_of_time_min: f64,
    pub latitude: f64,
    pub longitude: f64,
}

/// `julian_day(t)`.
pub fn julian_day(t_us: i64) -> f64 {
    py::timestamp(t_us) / 86400.0 + 2_440_587.5
}

/// Declination (degrees) and equation of time (minutes) at Julian day `jd`.
#[allow(clippy::many_single_char_names)] // the reference's names
fn sun_terms(jd: f64) -> (f64, f64) {
    let c = (jd - J2000) / 36525.0;
    let l0 = py::modulo(280.46646 + c * (36000.76983 + c * 0.0003032), 360.0);
    let m = 357.52911 + c * (35999.05029 - 0.0001537 * c);
    let e = 0.016708634 - c * (0.000042037 + 0.0000001267 * c);
    let mr = radians(m);
    let centre = mr.sin() * (1.914602 - c * (0.004817 + 0.000014 * c))
        + (2.0 * mr).sin() * (0.019993 - 0.000101 * c)
        + (3.0 * mr).sin() * 0.000289;
    let true_long = l0 + centre;
    let omega = radians(125.04 - 1934.136 * c);
    let app_long = radians(true_long - 0.00569 - 0.00478 * omega.sin());
    let eps0 = 23.0 + (26.0 + (21.448 - c * (46.815 + c * (0.00059 - c * 0.001813))) / 60.0) / 60.0;
    let eps = radians(eps0 + 0.00256 * omega.cos());
    let decl = degrees((eps.sin() * app_long.sin()).asin());
    let y = (eps / 2.0).tan().powf(2.0);
    let l0r = radians(l0);
    let eot = 4.0
        * degrees(
            y * (2.0 * l0r).sin() - 2.0 * e * mr.sin() + 4.0 * e * y * mr.sin() * (2.0 * l0r).cos()
                - 0.5 * y * y * (4.0 * l0r).sin()
                - 1.25 * e * e * (2.0 * mr).sin(),
        );
    (decl, eot)
}

/// Standard atmospheric refraction (NOAA's piecewise fit), degrees to add to the true elevation.
pub fn refraction_deg(geometric_elevation_deg: f64) -> f64 {
    let h = geometric_elevation_deg;
    if h > 85.0 {
        return 0.0;
    }
    let te = radians(h).tan();
    let arcsec = if h > 5.0 {
        58.1 / te - 0.07 / te.powf(3.0) + 0.000086 / te.powf(5.0)
    } else if h > -0.575 {
        1735.0 + h * (-518.2 + h * (103.4 + h * (-12.79 + h * 0.711)))
    } else {
        -20.774 / te
    };
    arcsec / 3600.0
}

/// Inverts [`refraction_deg`] (a few fixed-point steps; refraction changes slowly).
pub fn apparent_to_geometric(apparent_deg: f64) -> f64 {
    let mut h = apparent_deg;
    for _ in 0..4 {
        h = apparent_deg - refraction_deg(h);
    }
    h
}

/// `_minutes_of_day(t)`: UTC minutes after midnight.
fn minutes_of_day(t_us: i64) -> f64 {
    let t = py::utc(t_us);
    f64::from(t.hour()) * 60.0
        + f64::from(t.minute())
        + (f64::from(t.second()) + f64::from(t.microsecond()) / 1e6) / 60.0
}

/// Where the sun is overhead at `t`.
pub fn subsolar(t_us: i64) -> Subsolar {
    let (decl, eot) = sun_terms(julian_day(t_us));
    let lon = (720.0 - minutes_of_day(t_us) - eot) / 4.0;
    let lon = py::modulo(lon + 180.0, 360.0) - 180.0;
    Subsolar { declination_deg: decl, equation_of_time_min: eot, latitude: decl, longitude: lon }
}

/// The sun seen from (lat, lon) at `t`.
pub fn sun_position(lat: f64, lon: f64, t_us: i64) -> SunPosition {
    let (decl, eot) = sun_terms(julian_day(t_us));
    let tst = py::modulo(minutes_of_day(t_us) + eot + 4.0 * lon, 1440.0);
    let ha = radians(tst / 4.0 - 180.0);
    let (phi, d) = (radians(lat), radians(decl));
    let cos_zen = phi.sin() * d.sin() + phi.cos() * d.cos() * ha.cos();
    let zen = py::max(-1.0, py::min(1.0, cos_zen)).acos();
    let geo_elev = 90.0 - degrees(zen);
    let az = degrees(ha.sin().atan2(ha.cos() * phi.sin() - d.tan() * phi.cos()));
    let az = py::modulo(az + 180.0, 360.0);
    SunPosition {
        azimuth_deg: az,
        elevation_deg: geo_elev + refraction_deg(geo_elev),
        geometric_elevation_deg: geo_elev,
        declination_deg: decl,
        equation_of_time_min: eot,
        solar_time_min: tst,
    }
}

/// Smallest absolute difference between two bearings, degrees.
pub fn angle_diff(a: f64, b: f64) -> f64 {
    (py::modulo(a - b + 180.0, 360.0) - 180.0).abs()
}

/// Great-circle destination point; (lat, lon) with lon in [-180, 180).
pub fn destination(lat: f64, lon: f64, bearing_deg: f64, distance_m: f64) -> (f64, f64) {
    let delta = distance_m / EARTH_RADIUS_M;
    let (phi1, lam1, th) = (radians(lat), radians(lon), radians(bearing_deg));
    let phi2 = (phi1.sin() * delta.cos() + phi1.cos() * delta.sin() * th.cos()).asin();
    let lam2 = lam1 + (th.sin() * delta.sin() * phi1.cos()).atan2(delta.cos() - phi1.sin() * phi2.sin());
    let lon2 = py::modulo(degrees(lam2) + 180.0, 360.0) - 180.0;
    (degrees(phi2), lon2)
}

/// Sun elevation (degrees) from shadow length / object height on level ground.
pub fn elevation_from_ratio(shadow_ratio: f64) -> f64 {
    degrees(1.0_f64.atan2(shadow_ratio))
}
