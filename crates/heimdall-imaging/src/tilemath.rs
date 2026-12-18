//! Web Mercator tile arithmetic (XYZ scheme, as MapLibre and PMTiles use it). Port of
//! `heimdall.core.tilemath`.

use crate::pytext::py_float;

/// Web Mercator's latitude limit.
pub const MAX_LAT: f64 = 85.0511287798066;

/// A box that fails [`BBox::parse`] or [`BBox::check`]; the message is the Python one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidBBox(pub &'static str);

/// West, south, east, north in degrees. West > east crosses the antimeridian.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl BBox {
    /// `"west,south,east,north"`, e.g. `"13.0,52.3,13.8,52.7"`, read as Python's `float` reads each.
    pub fn parse(text: &str) -> Result<BBox, InvalidBBox> {
        let numbers: Option<Vec<f64>> = text.split(',').map(py_float).collect();
        let Some([west, south, east, north]) = numbers.as_deref() else {
            return Err(InvalidBBox("bbox must be four numbers: west,south,east,north"));
        };
        let bbox = BBox { west: *west, south: *south, east: *east, north: *north };
        bbox.check()?;
        Ok(bbox)
    }

    /// Longitudes within -180..180, latitudes within -90..90 with south < north. NaN fails.
    pub fn check(&self) -> Result<(), InvalidBBox> {
        let lon_ok = |v: f64| (-180.0..=180.0).contains(&v);
        if !(lon_ok(self.west) && lon_ok(self.east)) {
            return Err(InvalidBBox("bbox longitudes must be within -180..180"));
        }
        if !(-90.0 <= self.south && self.south < self.north && self.north <= 90.0) {
            return Err(InvalidBBox("bbox latitudes must be within -90..90 with south < north"));
        }
        Ok(())
    }
}

/// Python's `max(-MAX_LAT, min(MAX_LAT, lat))`, which turns NaN into `MAX_LAT`.
fn clamp_lat(lat: f64) -> f64 {
    let upper = if lat < MAX_LAT { lat } else { MAX_LAT };
    if upper > -MAX_LAT { upper } else { -MAX_LAT }
}

fn mercator_y(lat: f64) -> f64 {
    let rad = clamp_lat(lat).to_radians();
    (1.0 - rad.tan().asinh() / std::f64::consts::PI) / 2.0
}

/// Python's `int()` of a float, clamped into `0..n`. (Python raises on NaN; here it is tile 0.)
fn clamp_index(value: f64, n: u64) -> u64 {
    (value.trunc() as i64).clamp(0, (n - 1) as i64) as u64
}

/// The tile at zoom `z` that holds the point (clamped to the Mercator square). `z` is at most 62.
pub fn lonlat_to_tile(lon: f64, lat: f64, z: u32) -> (u64, u64) {
    let n = 1_u64 << z;
    let x = (lon + 180.0) / 360.0 * n as f64;
    let y = mercator_y(lat) * n as f64;
    (clamp_index(x, n), clamp_index(y, n))
}

/// Global pixel coordinates of a point at zoom `z`, for tiles of `tile_size` pixels (Python's
/// default is 256).
pub fn lonlat_to_pixel(lon: f64, lat: f64, z: u32, tile_size: u64) -> (f64, f64) {
    let n = ((1_u64 << z) * tile_size) as f64;
    ((lon + 180.0) / 360.0 * n, mercator_y(lat) * n)
}

/// The tile's extent in degrees.
pub fn tile_bounds(z: u32, x: u64, y: u64) -> BBox {
    let n = (1_u64 << z) as f64;
    let lat = |yy: u64| (std::f64::consts::PI * (1.0 - 2.0 * yy as f64 / n)).sinh().atan().to_degrees();
    BBox {
        west: x as f64 / n * 360.0 - 180.0,
        south: lat(y + 1),
        east: (x + 1) as f64 / n * 360.0 - 180.0,
        north: lat(y),
    }
}

/// Whether `z`/`x`/`y` names a tile, up to zoom 24.
pub fn valid_tile(z: i64, x: i64, y: i64) -> bool {
    (0..=24).contains(&z) && (0..1_i64 << z).contains(&x) && (0..1_i64 << z).contains(&y)
}

fn x_ranges(bbox: &BBox, z: u32) -> Vec<(u64, u64)> {
    if bbox.west <= bbox.east {
        let (x0, _) = lonlat_to_tile(bbox.west, 0.0, z);
        let (x1, _) = lonlat_to_tile(bbox.east, 0.0, z);
        return vec![(x0, x1)];
    }
    let left = BBox { east: 180.0, ..*bbox };
    let right = BBox { west: -180.0, ..*bbox };
    let mut ranges = x_ranges(&left, z);
    ranges.extend(x_ranges(&right, z));
    ranges
}

fn y_range(bbox: &BBox, z: u32) -> (u64, u64) {
    let (_, y0) = lonlat_to_tile(0.0, bbox.north, z);
    let (_, y1) = lonlat_to_tile(0.0, bbox.south, z);
    (y0, y1)
}

/// How many tiles at zoom `z` touch the box.
pub fn tile_count(bbox: &BBox, z: u32) -> u64 {
    let (y0, y1) = y_range(bbox, z);
    let columns: u64 = x_ranges(bbox, z).iter().map(|(x0, x1)| x1 - x0 + 1).sum();
    columns * (y1 - y0 + 1)
}

/// `(x, y)` of every tile at zoom `z` that touches the box, column by column.
pub fn tiles_in_bbox(bbox: &BBox, z: u32) -> impl Iterator<Item = (u64, u64)> + use<> {
    let (y0, y1) = y_range(bbox, z);
    x_ranges(bbox, z)
        .into_iter()
        .flat_map(move |(x0, x1)| (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| (x, y))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BERLIN: BBox = BBox { west: 13.3, south: 52.45, east: 13.5, north: 52.55 };

    #[test]
    fn lonlat_to_tile_known_values() {
        assert_eq!(lonlat_to_tile(0.0, 0.0, 0), (0, 0));
        assert_eq!(lonlat_to_tile(13.4, 52.52, 10), (550, 335)); // Berlin
        assert_eq!(lonlat_to_tile(-180.0, 85.06, 3), (0, 0));
        assert_eq!(lonlat_to_tile(180.0, -85.06, 3), (7, 7)); // clamped into the square
    }

    #[test]
    fn tile_bounds_round_trip() {
        let b = tile_bounds(10, 550, 335);
        assert!(b.west <= 13.4 && 13.4 <= b.east && b.south <= 52.52 && 52.52 <= b.north);
        assert!((tile_bounds(0, 0, 0).north - 85.0511).abs() <= 1e-3);
    }

    #[test]
    fn tiles_in_bbox_and_antimeridian() {
        assert_eq!(tile_count(&BERLIN, 10), tiles_in_bbox(&BERLIN, 10).count() as u64);
        let fiji = BBox { west: 177.0, south: -19.0, east: -178.0, north: -16.0 }; // crosses 180°
        let xs: Vec<u64> = tiles_in_bbox(&fiji, 6).map(|(x, _)| x).collect();
        assert!(xs.contains(&0) && xs.contains(&63) && !xs.contains(&32));
    }

    #[test]
    fn bbox_parse_rejects_nonsense() {
        assert_eq!(BBox::parse("13.3,52.45,13.5,52.55"), Ok(BERLIN));
        for bad in ["1,2,3", "a,b,c,d", "0,10,1,5", "0,0,200,1"] {
            assert!(BBox::parse(bad).is_err_and(|e| e.0.contains("bbox")), "{bad}");
        }
    }

    #[test]
    fn valid_tile_bounds() {
        assert!(
            valid_tile(3, 7, 7) && !valid_tile(3, 8, 0) && !valid_tile(25, 0, 0) && !valid_tile(-1, 0, 0)
        );
    }
}
