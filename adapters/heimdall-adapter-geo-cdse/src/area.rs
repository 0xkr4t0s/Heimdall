//! Areas: the search area, how much of it a scene covers, and the frame of a render. Pure.

use serde_json::{Value, json};

/// Rings of (lon, lat), the outer one first.
pub type Rings = Vec<Vec<[f64; 2]>>;

/// The Earth's radius in Web Mercator, metres.
const RADIUS_M: f64 = 6_378_137.0;
/// Web Mercator's last latitude.
pub const MAX_LAT: f64 = 85.05;

/// Where to look: a box or a polygon.
#[derive(Debug, Clone, PartialEq)]
pub enum Area {
    /// West, south, east, north.
    Bbox([f64; 4]),
    Polygon(Rings),
}

/// Whether the point is inside the rings (even-odd, so a second ring is a hole).
fn inside(rings: &Rings, lon: f64, lat: f64) -> bool {
    let mut odd = false;
    for ring in rings {
        for pair in ring.windows(2) {
            let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
            if (y0 > lat) != (y1 > lat) && lon < (x1 - x0) * (lat - y0) / (y1 - y0) + x0 {
                odd = !odd;
            }
        }
    }
    odd
}

/// Points per side of the grid [`Area::covered_by`] counts on.
const GRID: u32 = 40;

impl Area {
    /// West, south, east, north.
    pub fn bounds(&self) -> [f64; 4] {
        match self {
            Area::Bbox(b) => *b,
            Area::Polygon(rings) => rings.iter().flatten().fold(
                [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
                |[w, s, e, n], [lon, lat]| [w.min(*lon), s.min(*lat), e.max(*lon), n.max(*lat)],
            ),
        }
    }

    /// The share of the area inside a footprint (a GeoJSON `Polygon` or `MultiPolygon`), 0 to 1 in
    /// hundredths, counted on a 40×40 grid; None when the footprint can't be read or the area is too
    /// thin for the grid.
    pub fn covered_by(&self, footprint: &Value) -> Option<f64> {
        let shapes = footprint_rings(footprint)?;
        let [w, s, e, n] = self.bounds();
        let (mut points, mut hits) = (0_u32, 0_u32);
        for row in 0..GRID {
            let lat = s + (n - s) * (f64::from(row) + 0.5) / f64::from(GRID);
            for col in 0..GRID {
                let lon = w + (e - w) * (f64::from(col) + 0.5) / f64::from(GRID);
                if let Area::Polygon(rings) = self
                    && !inside(rings, lon, lat)
                {
                    continue;
                }
                points += 1;
                hits += u32::from(shapes.iter().any(|rings| inside(rings, lon, lat)));
            }
        }
        (points > 0).then(|| (f64::from(hits) / f64::from(points) * 100.0).round() / 100.0)
    }
}

fn position(value: &Value) -> Option<[f64; 2]> {
    let items = value.as_array()?;
    Some([items.first()?.as_f64()?, items.get(1)?.as_f64()?])
}

fn rings(value: &Value) -> Option<Rings> {
    value.as_array()?.iter().map(|ring| ring.as_array()?.iter().map(position).collect()).collect()
}

fn footprint_rings(geometry: &Value) -> Option<Vec<Rings>> {
    let coordinates = geometry.get("coordinates")?;
    match geometry.get("type")?.as_str()? {
        "Polygon" => Some(vec![rings(coordinates)?]),
        "MultiPolygon" => coordinates.as_array()?.iter().map(rings).collect(),
        _ => None,
    }
}

/// The frame of a render: a Web Mercator box and its size in pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// West, south, east, north in degrees.
    pub bbox: [f64; 4],
    /// The same in Web Mercator metres (EPSG:3857).
    pub mercator: [f64; 4],
    pub width: u32,
    pub height: u32,
    /// Ground metres per pixel in the middle of the frame.
    pub resolution_m: f64,
}

/// A frame that would need more pixels than allowed at the resolution asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TooBig {
    /// The finest whole-metre resolution that fits.
    pub finest_m: f64,
}

impl Frame {
    /// The frame of `bbox`. Without `wanted_m` it takes the scene's `native_m`, or as coarse a
    /// resolution as keeps the longest side within `max_px`.
    pub fn new(bbox: [f64; 4], wanted_m: Option<f64>, native_m: f64, max_px: u32) -> Result<Self, TooBig> {
        let [west, south, east, north] = bbox;
        let x = |lon: f64| RADIUS_M * lon.to_radians();
        let y = |lat: f64| RADIUS_M * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().ln();
        let mercator = [x(west), y(south), x(east), y(north)];
        // Web Mercator stretches the ground by 1/cos(latitude).
        let shrink = f64::midpoint(south, north).to_radians().cos();
        let ground = [(mercator[2] - mercator[0]) * shrink, (mercator[3] - mercator[1]) * shrink];
        let longest = ground[0].max(ground[1]);
        let finest = longest / f64::from(max_px);
        let resolution_m = match wanted_m {
            Some(wanted) if wanted < finest => return Err(TooBig { finest_m: finest.ceil() }),
            Some(wanted) => wanted,
            None => native_m.max(finest),
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 1 to max_px
        let pixels = |metres: f64| (metres / resolution_m).round().clamp(1.0, f64::from(max_px)) as u32;
        Ok(Self { bbox, mercator, width: pixels(ground[0]), height: pixels(ground[1]), resolution_m })
    }

    /// The corners as a map's image layer takes them: top left, top right, bottom right, bottom left.
    pub fn corners(&self) -> Value {
        let [w, s, e, n] = self.bbox;
        json!([[w, n], [e, n], [e, s], [w, s]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: Area = Area::Bbox([10.0, 50.0, 11.0, 51.0]);

    fn polygon(ring: &Value) -> Value {
        json!({"type": "Polygon", "coordinates": [ring]})
    }

    #[test]
    fn coverage_counts_the_share_of_the_area_in_the_footprint() {
        let all = polygon(&json!([[9, 49], [12, 49], [12, 52], [9, 52], [9, 49]]));
        let west_half = polygon(&json!([[9, 49], [10.5, 49], [10.5, 52], [9, 52], [9, 49]]));
        let away = polygon(&json!([[20, 49], [21, 49], [21, 52], [20, 52], [20, 49]]));
        assert_eq!(BOX.covered_by(&all), Some(1.0));
        assert_eq!(BOX.covered_by(&west_half), Some(0.5));
        assert_eq!(BOX.covered_by(&away), Some(0.0));
        let both =
            json!({"type": "MultiPolygon", "coordinates": [west_half["coordinates"], away["coordinates"]]});
        assert_eq!(BOX.covered_by(&both), Some(0.5));
        for bad in [json!(null), json!({"type": "Point", "coordinates": [1, 2]}), polygon(&json!([["a", 1]]))]
        {
            assert_eq!(BOX.covered_by(&bad), None, "{bad}");
        }
    }

    #[test]
    fn coverage_of_a_polygon_leaves_out_what_is_outside_it_and_its_holes() {
        // The lower-left triangle; the footprint covers the upper-right corner only.
        let triangle = Area::Polygon(vec![vec![[10.0, 50.0], [11.0, 50.0], [10.0, 51.0], [10.0, 50.0]]]);
        assert_eq!(triangle.bounds(), [10.0, 50.0, 11.0, 51.0]);
        let corner = polygon(&json!([[10.8, 50.8], [12, 50.8], [12, 52], [10.8, 52], [10.8, 50.8]]));
        assert_eq!(triangle.covered_by(&corner), Some(0.0));
        assert_eq!(BOX.covered_by(&corner), Some(0.04));
        let holed = json!({"type": "Polygon", "coordinates": [
            [[9, 49], [12, 49], [12, 52], [9, 52], [9, 49]],
            [[10, 50], [10.5, 50], [10.5, 51], [10, 51], [10, 50]],
        ]});
        assert_eq!(BOX.covered_by(&holed), Some(0.5));
    }

    #[test]
    fn a_frame_has_square_ground_pixels() {
        // 0.1° of latitude is 11.1 km; at 60° north 0.2° of longitude is the same.
        let frame = Frame::new([10.0, 59.95, 10.2, 60.05], None, 10.0, 2048).unwrap();
        assert!((frame.resolution_m - 10.0).abs() < f64::EPSILON);
        assert!((1110..=1116).contains(&frame.width), "{frame:?}");
        assert!((1110..=1116).contains(&frame.height), "{frame:?}");
        // The projection's own numbers: 180° is π·R.
        let world = Frame::new([-180.0, 0.0, 180.0, 66.513_260_443], None, 10.0, 100).unwrap();
        assert!((world.mercator[2] - 20_037_508.342_789_244).abs() < 1e-6);
        assert!((world.mercator[3] - 10_018_754.17).abs() < 10.0, "{world:?}"); // 66.51° is halfway up
        assert_eq!(frame.corners(), json!([[10.0, 60.05], [10.2, 60.05], [10.2, 59.95], [10.0, 59.95]]));
    }

    #[test]
    fn a_big_area_gets_coarser_pixels_unless_the_input_insists() {
        let area = [10.0, 50.0, 12.0, 51.0]; // about 141 by 111 km
        let frame = Frame::new(area, None, 10.0, 1000).unwrap();
        assert_eq!(frame.width, 1000);
        assert!((140.0..142.0).contains(&frame.resolution_m), "{frame:?}");
        let Err(TooBig { finest_m }) = Frame::new(area, Some(10.0), 10.0, 1000) else { panic!() };
        assert!(Frame::new(area, Some(finest_m), 10.0, 1000).is_ok());
        // A tiny area still has a pixel.
        let dot = Frame::new([10.0, 50.0, 10.000_01, 50.000_01], None, 10.0, 1000).unwrap();
        assert_eq!((dot.width, dot.height), (1, 1));
    }
}
