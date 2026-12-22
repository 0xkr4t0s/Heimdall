//! An area of interest: a polygon in longitude and latitude, and the circle around it that the ADS-B
//! services are asked for.

use serde_json::{Value, json};

/// The widest circle a service answers for, in nautical miles.
pub const MAX_RADIUS_NM: u32 = 250;
/// Corners an area may have, over all its rings.
pub const MAX_POINTS: usize = 1000;

const EARTH_RADIUS_NM: f64 = 6_371.008_8 / 1.852;
/// Points looked at along each side when the circle is drawn: a side is straight on the map, not on
/// the globe, so its middle can lie farther out than its ends.
const STEPS: u32 = 16;

/// A place, longitude first as GeoJSON has it.
pub type Position = [f64; 2];

/// A circle that holds the whole area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Circle {
    pub lat: f64,
    pub lon: f64,
    pub radius_nm: u32,
}

/// A polygon that doesn't cross the antimeridian and fits in one circle of [`MAX_RADIUS_NM`].
#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    /// The outer ring, then its holes. Each is closed.
    rings: Vec<Vec<Position>>,
    circle: Circle,
}

fn position(value: &Value) -> Result<Position, String> {
    let bad = || "each position needs a longitude (-180 to 180) and a latitude (-90 to 90)".to_owned();
    let numbers = value.as_array().filter(|p| p.len() >= 2).ok_or_else(bad)?;
    let (lon, lat) = (numbers[0].as_f64().ok_or_else(bad)?, numbers[1].as_f64().ok_or_else(bad)?);
    if lon.abs() <= 180.0 && lat.abs() <= 90.0 { Ok([lon, lat]) } else { Err(bad()) }
}

/// Great-circle distance in nautical miles.
pub fn distance_nm(a: Position, b: Position) -> f64 {
    let (lat_a, lat_b) = (a[1].to_radians(), b[1].to_radians());
    let (d_lat, d_lon) = (lat_b - lat_a, (b[0] - a[0]).to_radians());
    let h = (d_lat / 2.0).sin().powi(2) + lat_a.cos() * lat_b.cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_NM * h.sqrt().min(1.0).asin()
}

impl Area {
    /// Reads a GeoJSON `Polygon`. The error is for the operator.
    pub fn from_geojson(geometry: &Value) -> Result<Self, String> {
        if geometry["type"] != "Polygon" {
            return Err("the area has to be a GeoJSON Polygon".to_owned());
        }
        let rings = geometry["coordinates"].as_array().filter(|r| !r.is_empty());
        let rings = rings.ok_or("the polygon has no coordinates")?;
        let mut read = Vec::with_capacity(rings.len());
        let mut points = 0;
        for ring in rings {
            let ring = ring.as_array().ok_or("a ring of the polygon is not a list of positions")?;
            points += ring.len();
            if points > MAX_POINTS {
                return Err(format!("the area has more than {MAX_POINTS} corners"));
            }
            let ring = ring.iter().map(position).collect::<Result<Vec<_>, _>>()?;
            if ring.len() < 4 || ring.first() != ring.last() {
                return Err("a ring needs at least three corners and has to end where it starts".to_owned());
            }
            read.push(ring);
        }
        let circle = circle_around(&read[0])?;
        Ok(Self { rings: read, circle })
    }

    pub fn to_geojson(&self) -> Value {
        json!({"type": "Polygon", "coordinates": self.rings})
    }

    pub fn circle(&self) -> Circle {
        self.circle
    }

    /// Its west, south, east and north ends.
    pub fn bounds(&self) -> [f64; 4] {
        bounds(&self.rings[0])
    }

    /// Whether a place is in the area: inside the outer ring and in no hole.
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        let mut inside = false;
        // Even-odd over every ring: a hole's sides count like the outer ones.
        for side in self.rings.iter().flat_map(|ring| ring.windows(2)) {
            let ([x1, y1], [x2, y2]) = (side[0], side[1]);
            if (y1 > lat) != (y2 > lat) && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
        }
        inside
    }

    /// How far a place is from the nearest side, in nautical miles, inside or out. Measured on the flat
    /// around the place, so good to about a percent within a degree of it.
    pub fn distance_to_border_nm(&self, lat: f64, lon: f64) -> f64 {
        let east = 60.0 * lat.to_radians().cos();
        let flat = |[x, y]: Position| [(x - lon) * east, (y - lat) * 60.0];
        let sides = self.rings.iter().flat_map(|ring| ring.windows(2));
        let distances = sides.map(|side| {
            let ([x1, y1], [x2, y2]) = (flat(side[0]), flat(side[1]));
            let (dx, dy) = (x2 - x1, y2 - y1);
            let length = dx * dx + dy * dy;
            let along = if length > 0.0 { (-(x1 * dx + y1 * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
            (x1 + along * dx).hypot(y1 + along * dy)
        });
        distances.fold(f64::INFINITY, f64::min)
    }
}

fn bounds(ring: &[Position]) -> [f64; 4] {
    let ends = |axis: usize| {
        ring.iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), p| (low.min(p[axis]), high.max(p[axis])))
    };
    let ((west, east), (south, north)) = (ends(0), ends(1));
    [west, south, east, north]
}

fn circle_around(ring: &[Position]) -> Result<Circle, String> {
    let [west, south, east, north] = bounds(ring);
    let too_wide = || {
        format!(
            "the area doesn't fit in a circle of {MAX_RADIUS_NM} nautical miles, the most a source answers \
             for; draw it as several smaller ones (one on each side of the 180° meridian)"
        )
    };
    if east - west > 180.0 {
        return Err(too_wide());
    }
    let centre = [(west + east) / 2.0, (south + north) / 2.0];
    let mut farthest = 0.0_f64;
    for side in ring.windows(2) {
        for step in 0..STEPS {
            let t = f64::from(step) / f64::from(STEPS);
            let at = [0, 1].map(|axis| side[0][axis] + t * (side[1][axis] - side[0][axis]));
            farthest = farthest.max(distance_nm(centre, at));
        }
    }
    // The services take whole miles.
    let radius = farthest.ceil().max(1.0);
    if radius > f64::from(MAX_RADIUS_NM) {
        return Err(too_wide());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 1 to 250
    let radius_nm = radius as u32;
    Ok(Circle { lat: centre[1], lon: centre[0], radius_nm })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(rings: Value) -> Result<Area, String> {
        Area::from_geojson(&json!({"type": "Polygon", "coordinates": rings}))
    }

    #[test]
    fn geo001_an_area_knows_what_is_in_it() {
        let area = polygon(json!([
            [[4.0, 51.0], [6.0, 51.0], [6.0, 53.0], [4.0, 53.0], [4.0, 51.0]],
            [[4.5, 51.5], [5.0, 51.5], [5.0, 52.0], [4.5, 52.0], [4.5, 51.5]]
        ]))
        .unwrap();
        assert!(area.contains(52.5, 5.5));
        assert!(!area.contains(51.7, 4.7), "in the hole");
        assert!(!area.contains(50.9, 5.0) && !area.contains(52.0, 6.1));
        assert_eq!(Area::from_geojson(&area.to_geojson()), Ok(area));
    }

    #[test]
    fn geo007_the_distance_to_the_border() {
        let area =
            polygon(json!([[[4.0, 60.0], [6.0, 60.0], [6.0, 61.0], [4.0, 61.0], [4.0, 60.0]]])).unwrap();
        // A degree of longitude is half as long at 60 degrees north.
        for (lat, lon, nm) in [(60.5, 6.1, 2.95), (60.5, 5.9, 2.95), (61.1, 5.0, 6.0), (60.0, 5.0, 0.0)] {
            assert!((area.distance_to_border_nm(lat, lon) - nm).abs() < 0.05, "{lat}, {lon}");
        }
        assert!((area.distance_to_border_nm(61.1, 6.2) - 6.0_f64.hypot(5.8)).abs() < 0.1, "a corner");
    }

    #[test]
    fn geo001_the_circle_holds_every_side() {
        // A long side along a parallel in the north bulges on the globe.
        let area =
            polygon(json!([[[0.0, 70.0], [15.0, 70.0], [15.0, 74.0], [0.0, 74.0], [0.0, 70.0]]])).unwrap();
        let circle = area.circle();
        assert_eq!((circle.lat, circle.lon), (72.0, 7.5));
        for i in 0..=150 {
            for lat in [70.0, 72.0, 74.0] {
                let at = [f64::from(i) / 10.0, lat];
                assert!(distance_nm([circle.lon, circle.lat], at) <= f64::from(circle.radius_nm), "{at:?}");
            }
        }
        // A degree of latitude is 60 nautical miles.
        assert!((distance_nm([5.0, 50.0], [5.0, 51.0]) - 60.04).abs() < 0.01);
    }

    #[test]
    fn geo001_an_area_that_no_source_answers_for_is_refused() {
        let square = |w: f64, s: f64, side: f64| {
            polygon(json!([[[w, s], [w + side, s], [w + side, s + side], [w, s + side], [w, s]]]))
        };
        assert!(square(5.0, 45.0, 5.0).is_ok());
        for wide in [
            square(5.0, 40.0, 10.0),
            polygon(json!([[[179.0, 0.0], [-179.0, 0.0], [-179.0, 1.0], [179.0, 0.0]]])),
        ] {
            assert!(wide.unwrap_err().contains("250 nautical miles"));
        }
        for bad in [
            json!([]),
            json!([[]]),
            json!([[[0, 0], [1, 0], [0, 0]]]),
            json!([[[0, 0], [1, 0], [1, 1], [0, 1]]]),
            json!([[[0, 0], [1, 0], [1, 91], [0, 0]]]),
            json!([[[0, 0], ["1", 0], [1, 1], [0, 0]]]),
            json!([vec![[0, 0]; MAX_POINTS + 1]]),
            json!("x"),
        ] {
            assert!(polygon(bad.clone()).is_err(), "{bad}");
        }
        assert!(Area::from_geojson(&json!({"type": "Point", "coordinates": [0, 0]})).is_err());
    }
}
