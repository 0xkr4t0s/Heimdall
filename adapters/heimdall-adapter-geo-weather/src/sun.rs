//! When the sun stood where the shadows say, at one place.

use heimdall_geoint_types::SunValue;
use heimdall_imaging::solar;

use crate::span::{Span, normalise};

const MINUTE: i64 = 60;
/// The sun is up: its upper limb, with refraction (as the solver counts it, 13 §4.1).
const HORIZON_DEG: f64 = -0.833;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

fn angle_between(a: f64, b: f64) -> f64 {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
}

/// The minutes of `within` (closed at both ends) in which the sun's azimuth, and elevation where it
/// was measured, are within the tolerance. `radius_m` is how far off the place may be, which moves the
/// sun a little. A window reaches one minute past the first and last minute that fit, so that the
/// step hides nothing.
///
/// The constraint's own `time_from` and `time_to` are not used: they say what a check assumed, not
/// what the shadows show.
pub fn windows(lat: f64, lon: f64, radius_m: f64, sun: &SunValue, within: &[Span]) -> Vec<Span> {
    let tolerance = sun.tolerance_deg + (radius_m / EARTH_RADIUS_M).to_degrees();
    let fits = |unix: i64| {
        #[allow(clippy::cast_precision_loss)] // exact far beyond any calendar date
        let (sub_lat, sub_lon) = solar::subsolar_point(unix as f64);
        let (azimuth, elevation) = solar::azimuth_elevation(lat, lon, sub_lat, sub_lon);
        elevation > HORIZON_DEG
            && angle_between(azimuth, sun.azimuth_deg) <= tolerance
            && sun.elevation_deg.is_none_or(|want| (elevation - want).abs() <= tolerance)
    };
    let mut found = Vec::new();
    for span in within {
        let (Some(from), Some(to)) = (span.from, span.to) else { continue };
        let mut open: Option<i64> = None;
        let mut at = from;
        loop {
            match (fits(at), open) {
                (true, None) => open = Some(at),
                (false, Some(start)) => {
                    found.push(Span::new((start - MINUTE).max(from), at));
                    open = None;
                }
                _ => {}
            }
            if at >= to {
                break;
            }
            at = (at + MINUTE).min(to);
        }
        if let Some(start) = open {
            found.push(Span::new((start - MINUTE).max(from), to));
        }
    }
    normalise(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    /// 2024-06-20T00:00:00Z.
    const JUNE_20: i64 = 1_718_841_600;

    fn sun(azimuth_deg: f64, elevation_deg: Option<f64>, tolerance_deg: f64) -> SunValue {
        SunValue { azimuth_deg, elevation_deg, tolerance_deg, time_from: None, time_to: None }
    }

    #[test]
    fn geo025_the_sun_is_due_south_around_noon_in_greenwich() {
        let week = [Span::new(JUNE_20, JUNE_20 + 7 * DAY)];
        let found = windows(51.4779, -0.0015, 0.0, &sun(180.0, None, 2.0), &week);
        assert_eq!(found.len(), 7, "once a day");
        let (from, to) = (found[0].from.unwrap() - JUNE_20, found[0].to.unwrap() - JUNE_20);
        // The equation of time is under two minutes then, and 2° of azimuth pass in about four.
        assert!((11 * 3600 + 3300..12 * 3600).contains(&from), "{from}");
        assert!((12 * 3600..12 * 3600 + 600).contains(&to), "{to}");
        // At 62° high: the other way round the year it is much lower.
        assert_eq!(windows(51.4779, -0.0015, 0.0, &sun(180.0, Some(62.0), 2.0), &week).len(), 7);
        assert_eq!(windows(51.4779, -0.0015, 0.0, &sun(180.0, Some(30.0), 2.0), &week), []);
    }

    #[test]
    fn geo025_north_wraps_and_a_night_sun_does_not_count() {
        // Sydney's midday sun stands in the north, on both sides of 0°.
        let day = [Span::new(JUNE_20 - 10 * 3600, JUNE_20 + 14 * 3600)];
        assert_eq!(windows(-33.8688, 151.2093, 0.0, &sun(359.0, None, 5.0), &day).len(), 1);
        // In London the sun is in the north only at night.
        assert_eq!(windows(51.5, 0.0, 0.0, &sun(0.0, None, 5.0), &day), []);
    }

    #[test]
    fn geo025_a_window_stays_inside_the_time_asked_about() {
        let noon = JUNE_20 + 12 * 3600;
        let short = [Span::new(noon, noon + 30), Span::new(noon + 90, noon + 90)];
        assert_eq!(windows(51.4779, -0.0015, 0.0, &sun(180.0, None, 5.0), &short), short);
        assert_eq!(windows(51.4779, -0.0015, 0.0, &sun(180.0, None, 5.0), &[Span::ALWAYS]), []);
    }
}
