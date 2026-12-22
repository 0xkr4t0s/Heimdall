//! The area searched: a box, a polygon, or a country's outline.

use heimdall_geoint_types::{Area, Position, Ring};

use crate::shape::{Point, crosses, distance_m};
use crate::tree::Rect;

/// Horizontal bands the edges are sorted into, so a test looks at a few edges, not a whole coastline.
const BANDS: usize = 1024;
/// The most polygons and rings the workbench's area type takes.
const MAX_POLYGONS: usize = 500;
const MAX_RINGS: usize = 100;

/// Polygons, each an outer ring and its holes.
#[derive(Debug)]
pub struct Region {
    pub polygons: Vec<Vec<Vec<Point>>>,
    pub rect: Rect,
    bands: Vec<Vec<[Point; 2]>>,
}

fn ring_area_km2(ring: &[Point]) -> f64 {
    let Some(at) = ring.first() else { return 0.0 };
    let twice: f64 = ring
        .windows(2)
        .map(|w| {
            // Wide polygons are measured strip by strip, each at its own latitude.
            let shrink = f64::midpoint(w[0][1], w[1][1]).to_radians().cos();
            (w[1][1] - w[0][1]) * (f64::midpoint(w[0][0], w[1][0]) - at[0]) * shrink * 2.0
        })
        .sum();
    (twice / 2.0).abs() * 111.195 * 111.195
}

impl Region {
    /// None when there is no polygon with an area.
    pub fn new(mut polygons: Vec<Vec<Vec<Point>>>) -> Option<Self> {
        for polygon in &mut polygons {
            polygon.retain(|ring| ring.len() >= 4);
        }
        polygons.retain(|p| !p.is_empty());
        polygons.sort_by(|a, b| ring_area_km2(&b[0]).total_cmp(&ring_area_km2(&a[0])));
        polygons.truncate(MAX_POLYGONS);
        for polygon in &mut polygons {
            polygon[1..].sort_by(|a, b| ring_area_km2(b).total_cmp(&ring_area_km2(a)));
            polygon.truncate(MAX_RINGS);
        }
        let rect = polygons.iter().flatten().fold(Rect::EMPTY, |r, ring| r.with(&Rect::of(ring)));
        if !(rect.west < rect.east && rect.south < rect.north) {
            return None;
        }
        let mut out = Self { polygons, rect, bands: vec![Vec::new(); BANDS] };
        for edge in out.polygons.iter().flatten().flat_map(|r| r.windows(2)) {
            let (low, high) = (edge[0][1].min(edge[1][1]), edge[0][1].max(edge[1][1]));
            for band in out.band(low)..=out.band(high) {
                out.bands[band].push([edge[0], edge[1]]);
            }
        }
        Some(out)
    }

    pub fn of_box([west, south, east, north]: [f64; 4]) -> Option<Self> {
        let ring = vec![[west, south], [east, south], [east, north], [west, north], [west, south]];
        Self::new(vec![vec![ring]])
    }

    pub fn of_area(area: &Area) -> Option<Self> {
        let rings = |rings: &Vec<Ring>| {
            rings.iter().map(|r| r.0.iter().map(|p| [p.lon, p.lat]).collect()).collect::<Vec<_>>()
        };
        Self::new(match area {
            Area::Polygon { coordinates } => vec![rings(coordinates)],
            Area::MultiPolygon { coordinates } => coordinates.iter().map(rings).collect(),
        })
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    fn band(&self, lat: f64) -> usize {
        let part = (lat - self.rect.south) / (self.rect.north - self.rect.south);
        ((part * BANDS as f64) as usize).min(BANDS - 1)
    }

    pub fn contains(&self, p: Point) -> bool {
        self.rect.contains(p)
            && self.bands[self.band(p[1])].iter().filter(|[a, b]| crosses(*a, *b, p)).count() % 2 == 1
    }

    /// Whether some of a box lies inside. It may say yes to a box that just misses.
    pub fn touches(&self, r: &Rect) -> bool {
        if !self.rect.touches(r) {
            return false;
        }
        if self.contains([r.west, r.south]) {
            return true;
        }
        // No corner inside: only if an edge passes through (or the region lies within) the box.
        let bands = self.band(r.south.max(self.rect.south))..=self.band(r.north.min(self.rect.north));
        self.bands[bands].iter().flatten().any(|[a, b]| Rect::of(&[*a, *b]).touches(r) && passes(*a, *b, r))
    }

    pub fn area_km2(&self) -> f64 {
        let one =
            |p: &Vec<Vec<Point>>| ring_area_km2(&p[0]) - p[1..].iter().map(|r| ring_area_km2(r)).sum::<f64>();
        self.polygons.iter().map(one).sum()
    }

    /// As the solver takes a searched area.
    pub fn area(&self) -> Result<Area, String> {
        let ring = |r: &Vec<Point>| r.iter().map(|p| Position::new(p[0], p[1])).collect::<Result<_, _>>();
        let polygon = |p: &Vec<Vec<Point>>| p.iter().map(|r| ring(r).map(Ring)).collect::<Result<_, _>>();
        Ok(Area::MultiPolygon { coordinates: self.polygons.iter().map(polygon).collect::<Result<_, _>>()? })
    }
}

/// Whether the line through an edge has corners of the box on both sides.
fn passes(a: Point, b: Point, r: &Rect) -> bool {
    let side = |x: f64, y: f64| (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
    let s = [side(r.west, r.south), side(r.east, r.south), side(r.east, r.north), side(r.west, r.north)];
    !(s.iter().all(|v| *v > 0.0) || s.iter().all(|v| *v < 0.0))
}

/// A ring with fewer points that stays within `metres` of it (Douglas and Peucker). A ring too small
/// to survive becomes its box, so an islet isn't lost.
pub fn simplified(ring: &[Point], metres: f64) -> Vec<Point> {
    if ring.len() < 5 {
        return ring.to_vec();
    }
    // A closed line has no ends to start from: split it at the point furthest from the first.
    let far = (0..ring.len())
        .max_by(|a, b| distance_m(ring[0], ring[*a]).total_cmp(&distance_m(ring[0], ring[*b])))
        .unwrap_or(0);
    let mut keep = vec![false; ring.len()];
    for i in [0, far, ring.len() - 1] {
        keep[i] = true;
    }
    let mut open = vec![(0, far), (far, ring.len() - 1)];
    while let Some((from, to)) = open.pop() {
        let (a, b) = (ring[from], ring[to]);
        let plane = crate::shape::Plane::at(a);
        let end = plane.to(b);
        let len = end[0].hypot(end[1]);
        let off = |i: usize| {
            let p = plane.to(ring[i]);
            if len == 0.0 {
                return p[0].hypot(p[1]);
            }
            let t = ((p[0] * end[0] + p[1] * end[1]) / (len * len)).clamp(0.0, 1.0);
            (p[0] - t * end[0]).hypot(p[1] - t * end[1])
        };
        if let Some((i, d)) = (from + 1..to).map(|i| (i, off(i))).max_by(|a, b| a.1.total_cmp(&b.1))
            && d > metres
        {
            keep[i] = true;
            open.extend([(from, i), (i, to)]);
        }
    }
    let out: Vec<Point> = ring.iter().zip(&keep).filter(|(_, k)| **k).map(|(p, _)| *p).collect();
    if out.len() >= 4 {
        return out;
    }
    let r = Rect::of(ring);
    vec![[r.west, r.south], [r.east, r.south], [r.east, r.north], [r.west, r.north], [r.west, r.south]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, side: f64) -> Vec<Point> {
        vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side], [x, y]]
    }

    #[test]
    fn geo029_a_region_knows_its_holes_and_parts() {
        let region = Region::new(vec![
            vec![square(20.0, 0.0, 1.0)],
            vec![square(0.0, 0.0, 10.0), square(4.0, 4.0, 2.0)],
        ])
        .unwrap();
        assert!(region.contains([1.0, 1.0]) && region.contains([20.5, 0.5]));
        assert!(!region.contains([5.0, 5.0]) && !region.contains([15.0, 0.5]));
        let rect = |west, south, side| Rect { west, south, east: west + side, north: south + side };
        assert!(region.touches(&rect(9.5, 9.5, 3.0)));
        assert!(region.touches(&rect(-1.0, -1.0, 30.0)));
        assert!(region.touches(&rect(3.5, 3.5, 1.0)));
        assert!(!region.touches(&rect(4.5, 4.5, 1.0)));
        assert!(!region.touches(&rect(12.0, 0.0, 2.0)));
        assert!((region.area_km2() / (97.0 * 111.195 * 111.195) - 1.0).abs() < 0.01);
        assert!(Region::new(vec![vec![vec![[0.0, 0.0], [1.0, 1.0]]]]).is_none());
        assert!(
            matches!(region.area().unwrap(), Area::MultiPolygon { coordinates } if coordinates.len() == 2)
        );
    }

    #[test]
    fn geo029_a_simplified_outline_stays_close_and_keeps_islets() {
        let mut ring: Vec<Point> = (0..=360)
            .map(|i| f64::from(i).to_radians())
            .map(|a| [10.0 + a.cos() * (1.0 + 0.001 * (a * 40.0).sin()), a.sin()])
            .collect();
        ring[360] = ring[0];
        let out = simplified(&ring, 500.0);
        assert!(out.len() < 80 && out.first() == out.last(), "{}", out.len());
        assert_eq!(simplified(&square(1.0, 1.0, 1e-4), 500.0).len(), 5);
        let small: Vec<Point> = ring.iter().map(|p| [p[0] * 1e-4, p[1] * 1e-4]).collect();
        assert_eq!(simplified(&small, 500.0).len(), 5);
    }
}
