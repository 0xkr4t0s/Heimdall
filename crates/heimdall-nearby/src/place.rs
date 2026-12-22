//! Where was asked about, and how far from it something is. Pure.

use heimdall_collector::near::{Fix, Track, between, bridged, distance_m, turn};
use heimdall_geoint_types::Area;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};

use crate::question::Fault;

/// A degree of latitude.
const DEGREE_M: f64 = 111_195.08;
/// The widest circle, and the longest side of an area.
pub const MAX_RADIUS_M: f64 = 100_000.0;
pub const MAX_SIDE_M: f64 = 400_000.0;
/// Corners an area may have in all.
pub const MAX_POSITIONS: usize = 1000;

/// West, south, east, north.
pub type Bbox = [f64; 4];

/// A point with a circle around it, or an area.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Around { lat: f64, lon: f64, radius_m: f64 },
    Area(Area),
}

/// How far a position is from the place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Off {
    /// From the point asked about; for an area, from its edge, and 0 inside.
    pub distance_m: f64,
    /// Beyond the edge of the circle or the area, less than 0 inside.
    pub beyond_m: f64,
}

/// The rings of an area, as (longitude, latitude).
fn rings(area: &Area) -> Vec<Vec<(f64, f64)>> {
    let read = |rings: &Vec<heimdall_geoint_types::Ring>| -> Vec<Vec<(f64, f64)>> {
        rings.iter().map(|ring| ring.0.iter().map(|p| (p.lon, p.lat)).collect()).collect()
    };
    match area {
        Area::Polygon { coordinates } => read(coordinates),
        Area::MultiPolygon { coordinates } => coordinates.iter().flat_map(read).collect(),
    }
}

/// Whether a point is inside the rings (even-odd, so a second ring is a hole).
fn inside(rings: &[Vec<(f64, f64)>], lat: f64, lon: f64) -> bool {
    let sides = rings.iter().flat_map(|ring| ring.windows(2));
    let crossed = sides.filter(|side| {
        let ((x1, y1), (x2, y2)) = (side[0], side[1]);
        (y1 > lat) != (y2 > lat) && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1
    });
    crossed.count() % 2 == 1
}

/// The nearest point to the origin on the line from `a` to `b`: the share of the way, and how far.
fn nearest_on(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let share = if length > 0.0 { (-(a.0 * dx + a.1 * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
    (share, (a.0 + dx * share).hypot(a.1 + dy * share))
}

/// Metres east and north of (`lat`, `lon`), on a flat map around it.
fn flat(lat: f64, lon: f64, to: (f64, f64)) -> (f64, f64) {
    (turn(to.0 - lon) * lat.to_radians().cos() * DEGREE_M, (to.1 - lat) * DEGREE_M)
}

fn bounds(rings: &[Vec<(f64, f64)>]) -> Bbox {
    rings.iter().flatten().fold(
        [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
        |[w, s, e, n], &(lon, lat)| [w.min(lon), s.min(lat), e.max(lon), n.max(lat)],
    )
}

impl Place {
    /// Reads `point` and `radius_m`, or `area`.
    pub(crate) fn read(point: Option<(f64, f64)>, radius_m: f64, area: Option<Area>) -> Result<Self, Fault> {
        match (point, area) {
            (Some((lat, lon)), None) => {
                if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) {
                    return Err(Fault::at("point", "lat is from -90 to 90 and lon from -180 to 180"));
                }
                if !(1.0..=MAX_RADIUS_M).contains(&radius_m) {
                    return Err(Fault::at("radius_m", format!("Input should be from 1 to {MAX_RADIUS_M}")));
                }
                Ok(Self::Around { lat, lon, radius_m })
            }
            (None, Some(area)) => {
                let rings = rings(&area);
                if rings.iter().map(Vec::len).sum::<usize>() > MAX_POSITIONS {
                    return Err(Fault::at("area", format!("an area has at most {MAX_POSITIONS} corners")));
                }
                let [w, s, e, n] = bounds(&rings);
                if !(w < e && s < n) {
                    return Err(Fault::at("area", "the area is empty"));
                }
                // At the latitude in it where a degree of longitude is longest.
                let widest = if s <= 0.0 && n >= 0.0 { 0.0 } else { s.abs().min(n.abs()) };
                if (n - s) * DEGREE_M > MAX_SIDE_M
                    || (e - w) * widest.to_radians().cos() * DEGREE_M > MAX_SIDE_M
                {
                    let msg = format!("an area is at most {} km wide and high", MAX_SIDE_M / 1000.0);
                    return Err(Fault::at("area", msg));
                }
                Ok(Self::Area(area))
            }
            _ => Err(Fault::whole("give either point or area")),
        }
    }

    /// As it is asked and shown.
    pub fn dump(&self) -> Value {
        match self {
            Self::Around { lat, lon, radius_m } => {
                json!({"point": {"lat": lat, "lon": lon}, "radius_m": radius_m, "area": null})
            }
            Self::Area(area) => json!({"point": null, "radius_m": null, "area": area}),
        }
    }

    pub fn off(&self, lat: f64, lon: f64) -> Off {
        match self {
            Self::Around { lat: y, lon: x, radius_m } => {
                let distance_m = distance_m((*y, *x), (lat, lon));
                Off { distance_m, beyond_m: distance_m - radius_m }
            }
            Self::Area(area) => {
                let rings = rings(area);
                let edge = rings
                    .iter()
                    .flat_map(|ring| ring.windows(2))
                    .map(|side| nearest_on(flat(lat, lon, side[0]), flat(lat, lon, side[1])).1)
                    .fold(f64::INFINITY, f64::min);
                let beyond_m = if inside(&rings, lat, lon) { -edge } else { edge };
                Off { distance_m: beyond_m.max(0.0), beyond_m }
            }
        }
    }

    /// Whether the outline of something large, such as a satellite scene, holds or touches the place.
    /// None when it isn't a polygon.
    pub fn under(&self, outline: &Value) -> Option<bool> {
        let outline: Area = serde_json::from_value(outline.clone()).ok()?;
        let (lat, lon) = self.middle();
        let around = Self::Area(outline);
        let reach = match self {
            Self::Around { radius_m, .. } => *radius_m,
            // Any corner of the area in the outline, or of the outline in the area.
            Self::Area(area) => {
                let Self::Area(outline) = &around else { return None };
                let (own, theirs) = (rings(area), rings(outline));
                let touches = own.iter().flatten().any(|&(x, y)| inside(&theirs, y, x))
                    || theirs.iter().flatten().any(|&(x, y)| inside(&own, y, x));
                if touches {
                    return Some(true);
                }
                0.0
            }
        };
        Some(around.off(lat, lon).beyond_m <= reach)
    }

    /// The point, or the middle of the area's box.
    pub fn middle(&self) -> (f64, f64) {
        match self {
            Self::Around { lat, lon, .. } => (*lat, *lon),
            Self::Area(area) => {
                let [w, s, e, n] = bounds(&rings(area));
                (s.midpoint(n), w.midpoint(e))
            }
        }
    }

    /// The box that holds the place and `margin_m` around it, or the two of it on both sides of the
    /// 180th meridian.
    pub fn boxes(&self, margin_m: f64) -> Vec<Bbox> {
        let ([w, s, e, n], reach) = match self {
            Self::Around { lat, lon, radius_m } => ([*lon, *lat, *lon, *lat], radius_m + margin_m),
            Self::Area(area) => (bounds(&rings(area)), margin_m),
        };
        // A little more than needed, so that rounding never cuts the edge off.
        let up = reach / DEGREE_M * 1.001 + 1e-6;
        let (south, north) = ((s - up).max(-90.0), (n + up).min(90.0));
        let farthest = (s - up).abs().max((n + up).abs());
        if farthest >= 89.9 {
            return vec![[-180.0, south, 180.0, north]];
        }
        let aside = up / farthest.to_radians().cos();
        let (west, east) = (w - aside, e + aside);
        if east - west >= 360.0 {
            vec![[-180.0, south, 180.0, north]]
        } else if west < -180.0 {
            vec![[west + 360.0, south, 180.0, north], [-180.0, south, east, north]]
        } else if east > 180.0 {
            vec![[west, south, 180.0, north], [-180.0, south, east - 360.0, north]]
        } else {
            vec![[west, south, east, north]]
        }
    }

    /// Where a track came nearest to the place, and when it was in it. None when it never was.
    ///
    /// Between two positions that are close in time it went straight, or lay still.
    pub fn pass(&self, track: &Track) -> Option<Pass> {
        let mut nearest: Option<Nearest> = None;
        let mut visits: Vec<Visit> = Vec::new();
        let mut positions = 0;
        let mut seen = |part: Line| {
            match visits.last_mut().filter(|last| part.from - last.to <= ONE_VISIT) {
                Some(last) => last.to = last.to.max(part.to),
                None => visits.push(Visit { from: part.from, to: part.to }),
            }
            if nearest.as_ref().is_none_or(|best| part.nearest.off.beyond_m < best.off.beyond_m) {
                nearest = Some(part.nearest);
            }
        };
        let mut before: Option<&Fix> = None;
        for fix in &track.fixes {
            if let Some(before) = before.filter(|b| bridged(&track.mover, b, fix) && !(b.still && fix.still))
                && let Some(part) = self.line(before, fix)
            {
                seen(part);
            }
            let off = self.off(fix.lat, fix.lon);
            if off.beyond_m <= 0.0 {
                positions += 1;
                seen(Line { from: fix.ts, to: fix.ts, nearest: Nearest::at(fix, off) });
            }
            before = Some(fix);
        }
        nearest.map(|nearest| Pass { nearest, visits, positions })
    }

    /// The part of the way from `a` to `b` that is in the place.
    fn line(&self, a: &Fix, b: &Fix) -> Option<Line> {
        // An area is looked at in steps, a circle where the line comes nearest to its middle.
        let shares: Vec<f64> = match self {
            Self::Around { lat, lon, radius_m } => {
                let (from, to) = (flat(*lat, *lon, (a.lon, a.lat)), flat(*lat, *lon, (b.lon, b.lat)));
                let (share, apart) = nearest_on(from, to);
                if apart > *radius_m {
                    return None;
                }
                let length = (to.0 - from.0).hypot(to.1 - from.1);
                let half = (radius_m * radius_m - apart * apart).max(0.0).sqrt() / length.max(1.0);
                vec![(share - half).max(0.0), share, (share + half).min(1.0)]
            }
            Self::Area(_) => (0..=STEPS).map(|n| f64::from(n) / f64::from(STEPS)).collect(),
        };
        let apart = distance_m((a.lat, a.lon), (b.lat, b.lon));
        let when = |share: f64| a.ts + (b.ts - a.ts) * share;
        let mut out: Option<Line> = None;
        for share in shares {
            let at = between(a, b, share);
            let off = self.off(at.lat, at.lon);
            // The ends of a circle's part are on its edge, give or take the flat map.
            if off.beyond_m > 1.0 + apart * 1e-3 {
                continue;
            }
            // Nobody saw it there: it can have flown a curve.
            let to_a_fix = share.min(1.0 - share) * apart;
            let found = Nearest {
                at: when(share),
                lat: at.lat,
                lon: at.lon,
                alt_ft: at.alt_ft,
                off,
                method: a.method.clone(),
                between_m: (to_a_fix > 1.0).then_some(to_a_fix),
            };
            match &mut out {
                None => out = Some(Line { from: found.at, to: found.at, nearest: found }),
                Some(line) => {
                    line.to = found.at;
                    if found.off.beyond_m < line.nearest.off.beyond_m {
                        line.nearest = found;
                    }
                }
            }
        }
        out
    }
}

/// In the place again within this time is one visit.
const ONE_VISIT: Duration = Duration::minutes(15);
/// Points looked at on a line that may cross an area.
const STEPS: u32 = 20;

struct Line {
    from: OffsetDateTime,
    to: OffsetDateTime,
    nearest: Nearest,
}

/// Where something that moved came nearest.
#[derive(Debug, Clone, PartialEq)]
pub struct Nearest {
    pub at: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub alt_ft: Option<i32>,
    pub off: Off,
    pub method: String,
    /// It is on the line between two received positions, this far from the nearer one.
    pub between_m: Option<f64>,
}

impl Nearest {
    fn at(fix: &Fix, off: Off) -> Self {
        Self {
            at: fix.ts,
            lat: fix.lat,
            lon: fix.lon,
            alt_ft: fix.alt_ft,
            off,
            method: fix.method.clone(),
            between_m: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Visit {
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
}

/// What a track had to do with the place.
#[derive(Debug, Clone, PartialEq)]
pub struct Pass {
    pub nearest: Nearest,
    /// Oldest first.
    pub visits: Vec<Visit>,
    /// Received positions in the place.
    pub positions: usize,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use heimdall_collector::near::Mover;
    use time::macros::datetime;

    use super::*;

    const START: OffsetDateTime = datetime!(2026-12-20 08:00 UTC);

    fn around(lat: f64, lon: f64, radius_m: f64) -> Place {
        Place::Around { lat, lon, radius_m }
    }

    fn area(rings: Value) -> Place {
        Place::Area(serde_json::from_value(json!({"type": "Polygon", "coordinates": rings})).unwrap())
    }

    /// 1° by 1° with a hole of 0.2° in the middle.
    fn holed() -> Place {
        area(json!([
            [[10, 50], [11, 50], [11, 51], [10, 51], [10, 50]],
            [[10.4, 50.4], [10.6, 50.4], [10.6, 50.6], [10.4, 50.6], [10.4, 50.4]]
        ]))
    }

    /// An aircraft with a position at each (second, latitude, longitude).
    fn plane(fixes: &[(i64, f64, f64)]) -> Track {
        let fixes = fixes.iter().map(|&(s, lat, lon)| Fix {
            ts: START + Duration::seconds(s),
            lat,
            lon,
            alt_ft: Some(30_000),
            still: false,
            method: "adsb_icao".to_owned(),
        });
        Track {
            mover: Mover::Aircraft { icao24: "3c65cf".to_owned() },
            fixes: fixes.collect(),
            callsigns: BTreeSet::new(),
        }
    }

    fn near(a: f64, b: f64, within: f64) {
        assert!((a - b).abs() <= within, "{a} isn't {b}");
    }

    #[test]
    fn geo030_a_distance_is_from_the_point_or_from_the_edge_of_the_area() {
        let off = around(50.0, 10.0, 1_000.0).off(50.01, 10.0);
        near(off.distance_m, 1_112.0, 1.0);
        near(off.beyond_m, 112.0, 1.0);
        let place = holed();
        near(place.off(51.01, 10.5).distance_m, 1_112.0, 1.0); // north of it
        let inside = place.off(50.2, 10.1);
        assert_eq!(inside.distance_m, 0.0);
        near(inside.beyond_m, -7_120.0, 30.0); // 0.1° of longitude to the western edge
        let hole = place.off(50.5, 10.41);
        near(hole.distance_m, 707.0, 3.0); // the hole's edge is the nearest
        assert!(hole.beyond_m > 0.0, "a hole isn't in the area");
    }

    #[test]
    fn geo030_a_box_holds_the_place_and_its_margin_and_splits_at_the_180th_meridian() {
        let [[w, s, e, n]] = around(60.0, 10.0, 10_000.0).boxes(5_000.0)[..] else { panic!("one box") };
        assert!(
            distance_m((60.0, 10.0), (n, 10.0)) >= 15_000.0
                && distance_m((60.0, 10.0), (s, 10.0)) >= 15_000.0
        );
        // At the box's northern edge, where a degree is shortest.
        assert!(distance_m((n, 10.0), (n, e)) >= 15_000.0 && distance_m((n, 10.0), (n, w)) >= 15_000.0);
        assert!(distance_m((60.0, 10.0), (60.0, e)) < 15_200.0, "and not much more");

        let split = around(-17.0, 179.99, 10_000.0).boxes(0.0);
        assert_eq!(split.len(), 2);
        assert!(split[0][2] == 180.0 && split[1][0] == -180.0 && split[1][2] > -179.93, "{split:?}");
        let west = around(-17.0, -179.99, 10_000.0).boxes(0.0);
        assert!(west[0][0] > 179.9 && west[0][2] == 180.0 && west[1][0] == -180.0, "{west:?}");
        near(around(-17.0, 179.99, 10_000.0).off(-17.0, -179.99).distance_m, 2_127.0, 2.0);
        let [[w, s, e, n]] = around(89.99, 0.0, 10_000.0).boxes(0.0)[..] else { panic!("one box") };
        assert!(w == -180.0 && e == 180.0 && n == 90.0 && s < 89.91, "all round the pole");
    }

    #[test]
    fn geo030_something_fast_is_found_between_its_positions() {
        // 0.4° of latitude in 60 seconds, right over the point.
        let place = around(50.2, 10.0, 2_000.0);
        let pass = place.pass(&plane(&[(0, 50.0, 10.0), (60, 50.4, 10.0)])).unwrap();
        assert_eq!((pass.positions, pass.visits.len()), (0, 1));
        assert!(pass.nearest.off.distance_m < 5.0);
        assert_eq!(pass.nearest.at, START + Duration::seconds(30));
        near(pass.nearest.between_m.unwrap(), 22_239.0, 5.0);
        let visit = pass.visits[0];
        near((visit.to - visit.from).as_seconds_f64(), 5.4, 0.1); // 4 km at 741 m/s
        // Unheard for longer than two minutes, nobody knows how it went.
        assert_eq!(place.pass(&plane(&[(0, 50.0, 10.0), (180, 50.4, 10.0)])), None);
        // Past the place and back, but never in it.
        assert_eq!(place.pass(&plane(&[(0, 50.0, 10.1), (60, 50.4, 10.1)])), None);
        // Over the corner of an area.
        let over = holed().pass(&plane(&[(0, 50.9, 9.9), (60, 51.1, 10.3)])).unwrap();
        assert_eq!((over.positions, over.nearest.off.distance_m), (0, 0.0));
    }

    #[test]
    fn geo030_away_for_a_while_is_another_visit() {
        let place = around(50.0, 10.0, 1_000.0);
        let there = |s| (s, 50.0, 10.0);
        let away = |s| (s, 50.5, 10.0);
        let pass =
            place.pass(&plane(&[there(0), there(60), away(600), there(840), away(1_500), there(2_000)]));
        let pass = pass.unwrap();
        let visits: Vec<_> = pass
            .visits
            .iter()
            .map(|v| ((v.from - START).whole_seconds(), (v.to - START).whole_seconds()))
            .collect();
        assert_eq!(visits, [(0, 840), (2_000, 2_000)]);
        assert_eq!(pass.positions, 4);
    }

    #[test]
    fn geo030_a_scene_is_over_the_place_or_it_isnt() {
        let scene =
            json!({"type": "Polygon", "coordinates": [[[10, 50], [11, 50], [11, 51], [10, 51], [10, 50]]]});
        assert_eq!(around(50.5, 10.5, 100.0).under(&scene), Some(true));
        assert_eq!(around(50.5, 9.9, 100.0).under(&scene), Some(false));
        assert_eq!(around(50.5, 9.9, 8_000.0).under(&scene), Some(true), "its edge reaches into the circle");
        let within = area(json!([[[10.2, 50.2], [10.3, 50.2], [10.3, 50.3], [10.2, 50.2]]]));
        assert_eq!(within.under(&scene), Some(true));
        let bigger = area(json!([[[9, 49], [12, 49], [12, 52], [9, 52], [9, 49]]]));
        assert_eq!(bigger.under(&scene), Some(true));
        let beside = area(json!([[[12, 50], [13, 50], [13, 51], [12, 50]]]));
        assert_eq!(beside.under(&scene), Some(false));
        assert_eq!(beside.under(&json!({"type": "Point", "coordinates": [1, 2]})), None);
    }
}
