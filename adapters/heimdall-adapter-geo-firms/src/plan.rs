//! What to ask FIRMS for: which product holds which days, and the boxes around a place. Pure.
//!
//! Each satellite has two products: the standard one, made months later, and the near-real-time one
//! for the days the standard one hasn't reached. FIRMS says which days each holds.

use heimdall_adapter_sdk::AdapterError;
use heimdall_geoint_types::{Area, Ring};
use time::macros::format_description;
use time::{Date, Duration};

use crate::input::{Place, day_text};

/// The most days in one request.
const DAYS_AT_ONCE: usize = 5;
/// Half the diagonal of the biggest pixel there is, one of MODIS at the edge of its view (4.8 by 2 km).
const BIGGEST_REACH_KM: f64 = 2.7;
const EARTH_KM: f64 = 6371.0;
/// A little under the real length, so that a box is never too small.
const KM_PER_DEGREE: f64 = 110.5;

/// A satellite, or a pair with the same instrument, as FIRMS names its products.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Satellite {
    /// `<id>_SP` and `<id>_NRT`.
    pub id: &'static str,
    pub name: &'static str,
}

/// Landsat is left out: it covers only the United States and Canada.
pub const SATELLITES: [Satellite; 4] = [
    Satellite { id: "VIIRS_SNPP", name: "Suomi NPP" },
    Satellite { id: "VIIRS_NOAA20", name: "NOAA-20" },
    Satellite { id: "VIIRS_NOAA21", name: "NOAA-21" },
    Satellite { id: "MODIS", name: "Terra and Aqua" },
];

/// The days a product has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub product: String,
    pub first: Date,
    pub last: Date,
}

/// One request: `days` days of `product` from `first` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub satellite: Satellite,
    pub product: String,
    pub first: Date,
    pub days: usize,
}

/// Days a satellite has nothing for: not "no fires", but nobody knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub satellite: Satellite,
    pub days: Vec<Date>,
}

/// The answer to `data_availability`: `data_id,min_date,max_date`.
pub fn read_held(table: &str) -> Result<Vec<Held>, AdapterError> {
    let day = |text: &str| Date::parse(text.trim(), format_description!("[year]-[month]-[day]")).ok();
    let held: Vec<Held> = table
        .lines()
        .filter_map(|line| {
            let [product, first, last] = line.split(',').collect::<Vec<_>>()[..] else { return None };
            Some(Held { product: product.trim().to_owned(), first: day(first)?, last: day(last)? })
        })
        .collect();
    if held.is_empty() {
        return Err(AdapterError::parse_error("FIRMS: the list of available days can't be read"));
    }
    Ok(held)
}

/// The requests for the days from `from` to `to`, and the days there is nothing for.
pub fn plan(held: &[Held], from: Date, to: Date) -> (Vec<Request>, Vec<Gap>) {
    let (mut requests, mut gaps) = (Vec::<Request>::new(), Vec::new());
    for satellite in SATELLITES {
        let mut missing = Vec::new();
        let mut day = Some(from);
        while let Some(today) = day.filter(|d| *d <= to) {
            let product = ["SP", "NRT"].iter().find_map(|kind| {
                let name = format!("{}_{kind}", satellite.id);
                held.iter().find(|h| h.product == name && h.first <= today && today <= h.last)
            });
            match (product, requests.last_mut()) {
                (None, _) => missing.push(today),
                (Some(held), Some(last))
                    if last.product == held.product
                        && last.days < DAYS_AT_ONCE
                        && last.first.saturating_add(days(last.days)) == today =>
                {
                    last.days += 1;
                }
                (Some(held), _) => {
                    requests.push(Request {
                        satellite,
                        product: held.product.clone(),
                        first: today,
                        days: 1,
                    });
                }
            }
            day = today.next_day();
        }
        if !missing.is_empty() {
            gaps.push(Gap { satellite, days: missing });
        }
    }
    (requests, gaps)
}

fn days(n: usize) -> Duration {
    Duration::days(i64::try_from(n).unwrap_or(0))
}

impl Gap {
    /// `NOAA-21 on 2026-12-20`.
    pub fn text(&self) -> String {
        let name = self.satellite.name;
        match self.days.as_slice() {
            [] => name.to_owned(),
            [day] => format!("{name} on {}", day_text(*day)),
            [first, .., last] => {
                let n = self.days.len();
                format!("{name} on {n} days from {} to {}", day_text(*first), day_text(*last))
            }
        }
    }
}

/// The boxes (west, south, east, north) that hold a place, two when it lies across the 180th meridian.
pub fn boxes(place: &Place) -> Vec<[f64; 4]> {
    match place {
        Place::Bbox(b) => vec![*b],
        Place::Polygon(area) => {
            let mut b = [180.0_f64, 90.0, -180.0, -90.0];
            for p in rings(area).flat_map(|r| &r.0) {
                b = [b[0].min(p.lon), b[1].min(p.lat), b[2].max(p.lon), b[3].max(p.lat)];
            }
            vec![b]
        }
        Place::Around { lat, lon, radius_km } => {
            let reach = (radius_km + BIGGEST_REACH_KM) / KM_PER_DEGREE;
            let (south, north) = ((lat - reach).max(-90.0), (lat + reach).min(90.0));
            // The circle is widest where it comes closest to a pole.
            let narrow = south.abs().max(north.abs()).to_radians().cos();
            let wide = reach / narrow.max(1e-9);
            if wide >= 180.0 {
                return vec![[-180.0, south, 180.0, north]];
            }
            let (west, east) = (lon - wide, lon + wide);
            if west < -180.0 {
                vec![[west + 360.0, south, 180.0, north], [-180.0, south, east, north]]
            } else if east > 180.0 {
                vec![[west, south, 180.0, north], [-180.0, south, east - 360.0, north]]
            } else {
                vec![[west, south, east, north]]
            }
        }
    }
}

fn rings(area: &Area) -> Box<dyn Iterator<Item = &Ring> + '_> {
    match area {
        Area::Polygon { coordinates } => Box::new(coordinates.iter()),
        Area::MultiPolygon { coordinates } => Box::new(coordinates.iter().flatten()),
    }
}

/// Whether a point is inside the rings (even-odd, so a second ring is a hole).
fn inside(rings: &[Ring], lon: f64, lat: f64) -> bool {
    let mut odd = false;
    for pair in rings.iter().flat_map(|r| r.0.windows(2)) {
        let (a, b) = (&pair[0], &pair[1]);
        if (a.lat > lat) != (b.lat > lat) && lon < (b.lon - a.lon) * (lat - a.lat) / (b.lat - a.lat) + a.lon {
            odd = !odd;
        }
    }
    odd
}

/// Metres between two points.
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat_a, lat_b) = (a.0.to_radians(), b.0.to_radians());
    let (up, across) = ((lat_b - lat_a) / 2.0, (b.1 - a.1).to_radians() / 2.0);
    let h = up.sin().powi(2) + lat_a.cos() * lat_b.cos() * across.sin().powi(2);
    2.0 * EARTH_KM * 1000.0 * h.sqrt().min(1.0).asin()
}

/// Whether a detection belongs to the place, with its distance from the point there is. In an area
/// the pixel's middle decides; around a point, whether the fire can lie within the radius.
pub fn within(place: &Place, lat: f64, lon: f64, error_m: f64) -> Option<Option<f64>> {
    match place {
        Place::Around { lat: at, lon: on, radius_km } => {
            let distance = distance_m((*at, *on), (lat, lon));
            (distance - error_m <= radius_km * 1000.0).then_some(Some(distance))
        }
        Place::Bbox([w, s, e, n]) => ((*w..=*e).contains(&lon) && (*s..=*n).contains(&lat)).then_some(None),
        Place::Polygon(Area::Polygon { coordinates }) => inside(coordinates, lon, lat).then_some(None),
        Place::Polygon(Area::MultiPolygon { coordinates }) => {
            coordinates.iter().any(|p| inside(p, lon, lat)).then_some(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use time::macros::date;

    const HELD: &str = "data_id,min_date,max_date\n\
        MODIS_NRT,2026-09-01,2026-12-20\nMODIS_SP,2000-11-01,2026-08-31\n\
        VIIRS_NOAA20_NRT,2026-10-01,2026-12-20\nVIIRS_NOAA20_SP,2018-04-01,2026-09-30\n\
        VIIRS_NOAA21_NRT,2024-01-17,2026-12-20\n\
        VIIRS_SNPP_NRT,2026-10-01,2026-11-02\nVIIRS_SNPP_SP,2012-01-20,2026-09-30\n\
        BA_MODIS,2000-11-01,2026-09-01\n";

    fn asked(from: Date, to: Date) -> (Vec<String>, Vec<String>) {
        let (requests, gaps) = plan(&read_held(HELD).unwrap(), from, to);
        (
            requests.iter().map(|r| format!("{} {} {}", r.product, r.first, r.days)).collect(),
            gaps.iter().map(Gap::text).collect(),
        )
    }

    #[test]
    fn geo030_each_day_is_asked_of_the_product_that_has_it() {
        let (requests, gaps) = asked(date!(2026 - 09 - 28), date!(2026 - 10 - 07));
        assert_eq!(
            requests,
            [
                "VIIRS_SNPP_SP 2026-09-28 3",
                "VIIRS_SNPP_NRT 2026-10-01 5",
                "VIIRS_SNPP_NRT 2026-10-06 2",
                "VIIRS_NOAA20_SP 2026-09-28 3",
                "VIIRS_NOAA20_NRT 2026-10-01 5",
                "VIIRS_NOAA20_NRT 2026-10-06 2",
                "VIIRS_NOAA21_NRT 2026-09-28 5",
                "VIIRS_NOAA21_NRT 2026-10-03 5",
                "MODIS_NRT 2026-09-28 5",
                "MODIS_NRT 2026-10-03 5",
            ]
        );
        assert_eq!(gaps, [""; 0]);
    }

    #[test]
    fn geo030_a_day_without_data_is_a_gap_and_not_a_request() {
        let (requests, gaps) = asked(date!(2026 - 12 - 20), date!(2026 - 12 - 21));
        assert_eq!(requests.len(), 3);
        assert_eq!(
            gaps,
            [
                "Suomi NPP on 2 days from 2026-12-20 to 2026-12-21",
                "NOAA-20 on 2026-12-21",
                "NOAA-21 on 2026-12-21",
                "Terra and Aqua on 2026-12-21",
            ]
        );
        assert_eq!(asked(date!(1999 - 01 - 01), date!(1999 - 01 - 01)).0, [""; 0]);
        assert!(read_held("<html>").is_err());
    }

    #[test]
    fn geo030_the_boxes_hold_the_whole_circle() {
        let around = |lat, lon, radius_km| Place::Around { lat, lon, radius_km };
        for (lat, lon, n) in
            [(0.0, 0.0, 1), (70.0, 25.0, 1), (-17.0, 179.99, 2), (65.0, -179.9, 2), (89.9, 10.0, 1)]
        {
            let place = around(lat, lon, 50.0);
            let boxes = boxes(&place);
            assert_eq!(boxes.len(), n, "{lat} {lon}");
            for [w, s, e, n] in &boxes {
                assert!(-180.0 <= *w && w < e && *e <= 180.0 && -90.0 <= *s && s < n && *n <= 90.0);
            }
            // Points all round, 50 km out plus the biggest pixel's reach.
            for bearing in 0..360 {
                let (d, b) = ((50.0 + BIGGEST_REACH_KM) / EARTH_KM, f64::from(bearing).to_radians());
                let (a, o) = (lat.to_radians(), lon.to_radians());
                let to = (a.sin() * d.cos() + a.cos() * d.sin() * b.cos()).asin();
                let on = o + (b.sin() * d.sin() * a.cos()).atan2(d.cos() - a.sin() * to.sin());
                let (to, on) = (to.to_degrees(), (on.to_degrees() + 540.0).rem_euclid(360.0) - 180.0);
                assert!((distance_m((lat, lon), (to, on)) - 52_700.0).abs() < 1.0);
                let held =
                    boxes.iter().any(|[w, s, e, n]| (*w..=*e).contains(&on) && (*s..=*n).contains(&to));
                assert!(held, "{to} {on} not in {boxes:?}");
            }
        }
    }

    #[test]
    fn geo030_around_a_point_a_fire_that_may_be_within_the_radius_counts() {
        let place = Place::Around { lat: 0.0, lon: 0.0, radius_km: 1.0 };
        // 0.01 degrees are 1,112 m.
        assert!(within(&place, 0.01, 0.0, 100.0).is_none());
        let distance = within(&place, 0.01, 0.0, 300.0).unwrap().unwrap();
        assert!((distance - 1112.0).abs() < 1.0, "{distance}");
    }
}
