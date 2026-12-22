//! A map block as SVG: the places on an outline of the land, which needs neither a browser nor a tile
//! server. The outlines are the solver's country layer.

use std::fmt::Write as _;

use heimdall_solver::geos::{CoordType, Geom, Geometry, GeometryTypes};
use heimdall_solver::{EARTH_RADIUS_M, SolverError, layers};

use super::live::MapNow;

const WIDTH: f64 = 900.0;
const MIN_HEIGHT: f64 = 260.0;
const MAX_HEIGHT: f64 = 560.0;
/// Mercator has no poles.
const MAX_LAT: f64 = 84.0;
/// Degrees of longitude under which the detailed outlines are drawn.
const DETAILED: f64 = 30.0;
/// The least a map around one place shows, in degrees.
const MIN_SPAN: f64 = 0.03;

/// Mercator, in degrees like the longitude.
fn mercator(lat: f64) -> f64 {
    let lat = lat.clamp(-MAX_LAT, MAX_LAT).to_radians();
    (lat.tan() + 1.0 / lat.cos()).ln().to_degrees()
}

fn inverse(y: f64) -> f64 {
    y.to_radians().sinh().atan().to_degrees()
}

/// Degrees of longitude under which a map is too close to be recognised by its outlines, and has a
/// smaller one in the corner that says where on earth it is; and what that one shows.
const CLOSE: f64 = 4.0;
const OVERVIEW: f64 = 16.0;
/// The smaller map's part of the width.
const INSET: f64 = 0.22;

/// What is drawn, `west` in -180..=180 and `east` up to 360 more; heights in Mercator.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    west: f64,
    east: f64,
    bottom: f64,
    top: f64,
}

impl Frame {
    fn of(map: &MapNow) -> Self {
        let (west, east, south, north) = match map.view {
            Some([west, south, east, north]) => {
                (west, if west < east { east } else { east + 360.0 }, south, north)
            }
            None => {
                let (west, east) = around(map.places.iter().map(|p| p.longitude).collect());
                let lats = || map.places.iter().map(|p| p.latitude);
                (west, east, lats().fold(f64::MAX, f64::min), lats().fold(f64::MIN, f64::max))
            }
        };
        let (mut bottom, mut top) = (mercator(south), mercator(north));
        let (mut west, mut east) = (west, east);
        if map.view.is_none() {
            let room = 0.14 * (east - west).max(top - bottom).max(MIN_SPAN);
            (west, east, bottom, top) = (west - room, east + room, bottom - room, top + room);
        }
        // The picture's shape: widened where it would be too tall, heightened where too flat.
        let shape = (top - bottom) / (east - west);
        if shape > MAX_HEIGHT / WIDTH {
            let more = ((top - bottom) * WIDTH / MAX_HEIGHT - (east - west)) / 2.0;
            (west, east) = (west - more, east + more);
        } else if shape < MIN_HEIGHT / WIDTH {
            let more = ((east - west) * MIN_HEIGHT / WIDTH - (top - bottom)) / 2.0;
            (bottom, top) = (bottom - more, top + more);
        }
        if east - west > 360.0 {
            let middle = (west + east) / 2.0;
            (west, east) = (middle - 180.0, middle + 180.0);
        }
        let limit = mercator(MAX_LAT);
        Self { west, east, bottom: bottom.max(-limit), top: top.min(limit) }
    }

    fn scale(&self) -> f64 {
        WIDTH / (self.east - self.west)
    }

    fn height(&self) -> f64 {
        (self.top - self.bottom) * self.scale()
    }

    fn x(&self, lon: f64) -> f64 {
        (lon - self.west) * self.scale()
    }

    fn y(&self, lat: f64) -> f64 {
        (self.top - mercator(lat)) * self.scale()
    }

    /// Where a place is drawn: it can be a turn of the globe away from its own longitude.
    fn point(&self, lon: f64, lat: f64) -> (f64, f64) {
        let turns = ((self.west - lon) / 360.0).ceil();
        (self.x(lon + 360.0 * turns), self.y(lat))
    }
}

/// The shortest stretch of the globe that has all the longitudes in it.
fn around(mut lons: Vec<f64>) -> (f64, f64) {
    lons.sort_by(f64::total_cmp);
    let (Some(&first), Some(&last)) = (lons.first(), lons.last()) else { return (-180.0, 180.0) };
    let (mut widest, mut out) = (first + 360.0 - last, (first, last));
    for pair in lons.windows(2) {
        if pair[1] - pair[0] > widest {
            widest = pair[1] - pair[0];
            out = (pair[1], pair[0] + 360.0);
        }
    }
    out
}

/// Adds the rings of a clipped country to `path`, without the points a pixel can't show.
fn trace(g: &impl Geom, frame: &Frame, shift: f64, path: &mut String) -> Result<(), SolverError> {
    match g.geometry_type()? {
        GeometryTypes::Polygon => {
            ring(&g.get_exterior_ring()?, frame, shift, path)?;
            for n in 0..g.get_num_interior_rings()? {
                ring(&g.get_interior_ring_n(n)?, frame, shift, path)?;
            }
        }
        GeometryTypes::MultiPolygon | GeometryTypes::GeometryCollection => {
            for n in 0..g.get_num_geometries()? {
                trace(&g.get_geometry_n(n)?, frame, shift, path)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn ring(ring: &impl Geom, frame: &Frame, shift: f64, path: &mut String) -> Result<(), SolverError> {
    let points = ring.get_coord_seq()?.as_buffer(Some(CoordType::XY))?;
    let mut last = None;
    let mut out = String::new();
    for point in points.chunks_exact(2) {
        let (x, y) = (frame.x(point[0] + shift), frame.y(point[1]));
        let near = last.is_some_and(|(a, b): (f64, f64)| (x - a).abs() < 0.6 && (y - b).abs() < 0.6);
        if !near {
            let _ = write!(out, "{}{x:.1} {y:.1}", if last.is_none() { "M" } else { "L" });
            last = Some((x, y));
        }
    }
    // Less than a triangle is an island too small to see.
    if out.matches('L').count() >= 2 {
        path.push_str(&out);
        path.push('Z');
    }
    Ok(())
}

/// The land inside the frame, a path for each country.
fn land(frame: &Frame) -> Result<String, SolverError> {
    let layers = layers()?;
    let tier = if frame.east - frame.west < DETAILED { &layers.fine } else { &layers.coarse };
    let mut out = String::new();
    // Past the edge, so that the straight cut isn't in the picture.
    let room = 0.02 * (frame.east - frame.west);
    let (south, north) = (inverse(frame.bottom - room), inverse(frame.top + room));
    for shift in [-360.0, 0.0, 360.0] {
        let west = (frame.west - room - shift).max(-180.0);
        let east = (frame.east + room - shift).min(180.0);
        if west >= east {
            continue;
        }
        for (unit, overlay) in tier.units.iter().zip(&layers.overlay) {
            if *overlay {
                continue;
            }
            let cut: Geometry = unit.clip_by_rect(west, south, east, north)?;
            if cut.is_empty()? {
                continue;
            }
            let mut path = String::new();
            trace(&cut, frame, shift, &mut path)?;
            if !path.is_empty() {
                let _ = write!(out, "<path d=\"{path}\"/>");
            }
        }
    }
    Ok(out)
}

/// A round distance that takes up about a fifth of the width.
fn scale_bar(frame: &Frame) -> (f64, String) {
    let middle = inverse((frame.top + frame.bottom) / 2.0);
    let metres_per_pixel = EARTH_RADIUS_M.to_radians() * middle.to_radians().cos() / frame.scale();
    let wanted = metres_per_pixel * WIDTH / 5.0;
    let ten = 10_f64.powf(wanted.log10().floor());
    let metres = [5.0, 2.0, 1.0].into_iter().map(|n| n * ten).find(|m| *m <= wanted).unwrap_or(ten);
    let label = if metres >= 1000.0 { format!("{} km", metres / 1000.0) } else { format!("{metres} m") };
    (metres / metres_per_pixel, label)
}

/// Lines a round number of degrees apart, named at the edge.
fn grid(frame: &Frame, out: &mut String) {
    let span = frame.east - frame.west;
    let step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 30.0, 60.0]
        .into_iter()
        .find(|step| span / step <= 6.0)
        .unwrap_or(60.0);
    let digits = if step < 0.1 { 2 } else { usize::from(step < 1.0) };
    let height = frame.height();
    let name = |value: f64, plus: &str, minus: &str| {
        let mark = if value.abs() < step / 2.0 || value.abs() > 179.99 {
            ""
        } else if value > 0.0 {
            plus
        } else {
            minus
        };
        format!("{:.digits$}°{mark}", value.abs())
    };
    let mut n = (frame.west / step).ceil();
    while n * step <= frame.east {
        let x = frame.x(n * step);
        let lon = (n * step + 180.0).rem_euclid(360.0) - 180.0;
        let _ = write!(
            out,
            "<line x1=\"{x:.1}\" y1=\"0\" x2=\"{x:.1}\" y2=\"{height:.1}\"/>\
             <text x=\"{:.1}\" y=\"{:.1}\">{}</text>",
            x + 3.0,
            height - 5.0,
            name(lon, "E", "W"),
        );
        n += 1.0;
    }
    let mut n = (inverse(frame.bottom) / step).ceil();
    while n * step <= inverse(frame.top) {
        let y = frame.y(n * step);
        let _ = write!(
            out,
            "<line x1=\"0\" y1=\"{y:.1}\" x2=\"{WIDTH}\" y2=\"{y:.1}\"/>\
             <text x=\"4\" y=\"{:.1}\">{}</text>",
            y - 3.0,
            name(n * step, "N", "S"),
        );
        n += 1.0;
    }
}

/// The surroundings of a close map, with a dot where it lies.
fn inset(frame: &Frame, out: &mut String) -> Result<(), SolverError> {
    let (lon, y) = ((frame.west + frame.east) / 2.0, (frame.bottom + frame.top) / 2.0);
    let (across, up) = (OVERVIEW / 2.0, OVERVIEW / 3.0);
    let around = Frame { west: lon - across, east: lon + across, bottom: y - up, top: y + up };
    let (width, height) = (WIDTH * INSET, around.height() * INSET);
    let _ = write!(
        out,
        "<svg class=\"inset\" x=\"{:.1}\" y=\"{:.1}\" width=\"{width:.1}\" height=\"{height:.1}\" \
         viewBox=\"0 0 {WIDTH} {:.1}\"><rect width=\"100%\" height=\"100%\"/><g class=\"land\">{}</g>\
         <rect width=\"100%\" height=\"100%\" style=\"fill:none\"/><circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"26\"/></svg>",
        WIDTH - width - 10.0,
        frame.height() - height - 10.0,
        around.height(),
        land(&around)?,
        around.x(lon),
        (around.top - y) * around.scale(),
    );
    Ok(())
}

/// The map, each place under its number in the block's list. None without a place or a view.
pub fn draw(map: &MapNow) -> Result<Option<String>, SolverError> {
    if map.places.is_empty() && map.view.is_none() {
        return Ok(None);
    }
    let frame = Frame::of(map);
    let height = frame.height();
    let mut out = format!(
        "<svg class=\"map\" viewBox=\"0 0 {WIDTH} {height:.1}\" role=\"img\" aria-label=\"Map of the places listed below\">\
         <g class=\"land\">{}</g><g class=\"grid\">",
        land(&frame)?
    );
    grid(&frame, &mut out);
    out.push_str("</g>");
    if frame.east - frame.west < CLOSE {
        inset(&frame, &mut out)?;
    }
    out.push_str("<g class=\"around\">");
    let points: Vec<(f64, f64)> = map.places.iter().map(|p| frame.point(p.longitude, p.latitude)).collect();
    for (place, (x, y)) in map.places.iter().zip(&points) {
        let metres = EARTH_RADIUS_M.to_radians() * place.latitude.to_radians().cos().max(0.05);
        let radius = place.accuracy_m.unwrap_or_default() / metres * frame.scale();
        if radius > 11.0 {
            let _ = write!(out, "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"{radius:.1}\"/>");
        }
    }
    out.push_str("</g><g class=\"places\">");
    // The first of the list on top.
    for (n, (x, y)) in points.iter().enumerate().rev() {
        let _ = write!(
            out,
            "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"10\"/><text x=\"{x:.1}\" y=\"{:.1}\">{}</text>",
            y + 3.8,
            n + 1
        );
    }
    let (bar, label) = scale_bar(&frame);
    let (right, top) = (WIDTH - 14.0, 20.0);
    let _ = write!(
        out,
        "</g><g class=\"scale\"><path d=\"M{:.1} {top}V{:.1}H{right}V{top}\"/>\
         <text x=\"{right}\" y=\"{:.1}\">{label}</text></g></svg>",
        right - bar,
        top + 5.0,
        top - 4.0,
    );
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dossier::live::{Named, Place};

    fn map(points: &[(f64, f64)], view: Option<[f64; 4]>) -> MapNow {
        let place = |(latitude, longitude): &(f64, f64)| Place {
            is: Named { id: "x".into(), schema: "Address".into(), caption: "x".into() },
            kind: "Address".into(),
            latitude: *latitude,
            longitude: *longitude,
            accuracy_m: Some(20.0),
            sources: Vec::new(),
        };
        MapNow { heading: String::new(), places: points.iter().map(place).collect(), total: 0, view }
    }

    #[test]
    fn places_on_both_sides_of_the_antimeridian_are_near_each_other() {
        assert_eq!(around(vec![179.0, -179.0, 178.0]), (178.0, 181.0));
        assert_eq!(around(vec![-10.0, 20.0]), (-10.0, 20.0));
        assert_eq!(around(vec![5.0]), (5.0, 5.0));
        let frame = Frame::of(&map(&[(-17.0, 178.0), (-14.0, -172.0)], None));
        assert!(frame.east - frame.west < 20.0, "{frame:?}");
        for (lon, lat) in [(178.0, -17.0), (-172.0, -14.0)] {
            let (x, y) = frame.point(lon, lat);
            assert!((0.0..=WIDTH).contains(&x) && (0.0..=frame.height()).contains(&y), "{x} {y}");
        }
    }

    #[test]
    fn every_place_is_inside_a_picture_of_a_bearable_size() {
        for points in [
            &[(48.85, 2.29)][..],
            &[(80.0, 0.0), (-80.0, 0.0)],
            &[(0.0, -179.0), (0.0, 0.0), (0.0, 179.0)],
            &[(89.9, 10.0), (89.0, -170.0)],
            &[(51.5, -0.1), (51.5001, -0.1001)],
            &[(60.0, 5.0), (70.0, 25.0)],
        ] {
            let map = map(points, None);
            let frame = Frame::of(&map);
            assert!((1.0..=1000.0).contains(&frame.height()), "{points:?} {frame:?}");
            for place in &map.places {
                let (x, y) = frame.point(place.longitude, place.latitude);
                assert!(
                    (0.0..=WIDTH).contains(&x) && (-0.1..=frame.height() + 0.1).contains(&y),
                    "{points:?}"
                );
            }
            let svg = draw(&map).unwrap().unwrap();
            assert!(!svg.contains("NaN") && !svg.contains("inf"), "{points:?}");
            assert!(svg.len() < 700_000, "{points:?}: {}", svg.len());
        }
    }

    #[test]
    fn land_is_drawn_where_there_is_some() {
        let paris = draw(&map(&[(48.85, 2.29)], None)).unwrap().unwrap();
        assert!(paris.contains("<g class=\"land\"><path"));
        // Seen from this close it is all land, so a smaller map says where it is.
        assert_eq!(paris.matches("class=\"land\"").count(), 2);
        let far = draw(&map(&[(48.85, 2.29), (52.5, 13.4)], None)).unwrap().unwrap();
        assert_eq!(far.matches("class=\"land\"").count(), 1);
        let ocean = draw(&map(&[(-48.0, -120.0)], None)).unwrap().unwrap();
        assert!(ocean.contains("<g class=\"land\"></g>"));
        let fiji = draw(&map(&[], Some([176.0, -20.0, -178.0, -15.0]))).unwrap().unwrap();
        assert!(fiji.contains("<path") && fiji.contains(">180°<"));
        assert!(draw(&map(&[], None)).unwrap().is_none());
    }
}
