//! Geometries as the files store them (WKB), and what the search measures on them.
//!
//! Distances are measured on a plane around the place in question, which is off by less than 0.5% over
//! the distances a constraint allows.

use crate::tree::{Rect, Tree};

pub type Point = [f64; 2];

const EARTH_RADIUS_M: f64 = 6_371_008.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Points,
    Lines,
    /// The parts are rings; a point inside an odd number of them is inside.
    Area,
}

/// A geometry, longitude before latitude.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub kind: Kind,
    pub parts: Vec<Vec<Point>>,
}

/// Reads a WKB geometry. None when it is cut short, empty or of a kind the files don't have.
pub fn wkb(raw: &[u8]) -> Option<Shape> {
    let mut out: Option<Shape> = None;
    read(&mut { raw }, &mut out, 0)?;
    out.filter(|s| s.parts.iter().any(|p| !p.is_empty()))
}

fn read(raw: &mut &[u8], out: &mut Option<Shape>, depth: usize) -> Option<()> {
    let little = *raw.split_off_first()? == 1;
    let number = |raw: &mut &[u8]| {
        let b: [u8; 4] = raw.split_off(..4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let kind = number(raw)?;
    let mut part = |raw: &mut &[u8], n: u32, kind: Kind| {
        // The length is checked before anything is set aside for it.
        let mut bytes = raw.split_off(..usize::try_from(n).ok()?.checked_mul(16)?)?;
        let mut points = Vec::with_capacity(bytes.len() / 16);
        while !bytes.is_empty() {
            let mut xy = [0.0; 2];
            for v in &mut xy {
                let b: [u8; 8] = bytes.split_off(..8)?.try_into().ok()?;
                *v = if little { f64::from_le_bytes(b) } else { f64::from_be_bytes(b) };
            }
            if !xy.iter().all(|v| v.is_finite()) {
                return None;
            }
            points.push(xy);
        }
        let shape = out.get_or_insert_with(|| Shape { kind, parts: Vec::new() });
        (shape.kind == kind).then(|| shape.parts.push(points))
    };
    match kind {
        1 => part(raw, 1, Kind::Points),
        2 => {
            let n = number(raw)?;
            part(raw, n, Kind::Lines)
        }
        3 => {
            for _ in 0..number(raw)? {
                let n = number(raw)?;
                part(raw, n, Kind::Area)?;
            }
            Some(())
        }
        4..=6 if depth == 0 => {
            for _ in 0..number(raw)? {
                read(raw, out, depth + 1)?;
            }
            Some(())
        }
        _ => None,
    }
}

/// A plane that touches the globe near a place, in metres.
#[derive(Debug, Clone, Copy)]
pub struct Plane {
    at: Point,
    x: f64,
    y: f64,
}

impl Plane {
    pub fn at(at: Point) -> Self {
        let y = EARTH_RADIUS_M.to_radians();
        Self { at, x: y * at[1].to_radians().cos(), y }
    }

    pub fn to(&self, p: Point) -> Point {
        [(p[0] - self.at[0]) * self.x, (p[1] - self.at[1]) * self.y]
    }

    pub fn from(&self, p: Point) -> Point {
        [p[0] / self.x + self.at[0], p[1] / self.y + self.at[1]]
    }
}

pub fn distance_m(a: Point, b: Point) -> f64 {
    let p = Plane::at([a[0], f64::midpoint(a[1], b[1])]).to(b);
    let q = Plane::at([a[0], f64::midpoint(a[1], b[1])]).to(a);
    (p[0] - q[0]).hypot(p[1] - q[1])
}

pub fn length_m(line: &[Point]) -> f64 {
    line.windows(2).map(|w| distance_m(w[0], w[1])).sum()
}

fn between(a: Point, b: Point, t: f64) -> Point {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// The stretch of a line from one fraction of its length to another.
pub fn stretch(line: &[Point], from: f64, to: f64) -> Vec<Point> {
    let total = length_m(line);
    let (from, to) = (from.clamp(0.0, 1.0) * total, to.clamp(0.0, 1.0) * total);
    if line.len() < 2 || total == 0.0 || from >= to {
        return Vec::new();
    }
    let mut out: Vec<Point> = Vec::new();
    let mut at = 0.0;
    // A vertex this near to an end is that end; positions are stored to about a centimetre.
    let hair = 0.01;
    for w in line.windows(2) {
        let step = distance_m(w[0], w[1]);
        let end = at + step;
        if end > from && at < to && step > 0.0 {
            if out.is_empty() {
                out.push(if (from - at).abs() < hair {
                    w[0]
                } else {
                    between(w[0], w[1], (from - at) / step)
                });
            }
            out.push(if end <= to + hair { w[1] } else { between(w[0], w[1], (to - at) / step) });
        }
        at = end;
    }
    out
}

/// A line cut into pieces of at most `most` metres.
pub fn pieces(line: &[Point], most: f64) -> Vec<Vec<Point>> {
    let mut out = Vec::new();
    let Some(first) = line.first() else { return out };
    let mut piece = vec![*first];
    let mut left = most;
    for w in line.windows(2) {
        let step = distance_m(w[0], w[1]);
        let mut done = 0.0;
        while step - done > left {
            done += left;
            let p = between(w[0], w[1], done / step);
            piece.push(p);
            out.push(std::mem::replace(&mut piece, vec![p]));
            left = most;
        }
        piece.push(w[1]);
        left -= step - done;
    }
    if piece.len() > 1 || out.is_empty() {
        out.push(piece);
    }
    out
}

/// The point halfway along a line.
pub fn middle(line: &[Point]) -> Option<Point> {
    match line {
        [] => None,
        [p] => Some(*p),
        _ => stretch(line, 0.0, 0.5).last().copied().or(line.first().copied()),
    }
}

/// Whether a point lies inside rings, by the even-odd rule.
pub fn inside<'r>(rings: impl IntoIterator<Item = &'r Vec<Point>>, p: Point) -> bool {
    let crossings = rings.into_iter().flat_map(|r| r.windows(2)).filter(|w| crosses(w[0], w[1], p)).count();
    crossings % 2 == 1
}

/// Whether the ray from `p` to the east crosses an edge.
pub fn crosses(a: Point, b: Point, p: Point) -> bool {
    (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
}

/// A point of an area to show it by: the middle of its box if that is inside, else the middle of the
/// widest part of the area at that height.
pub fn inner_point(rings: &[Vec<Point>]) -> Option<Point> {
    let rect = rings.iter().fold(Rect::EMPTY, |r, ring| r.with(&Rect::of(ring)));
    if !rect.west.is_finite() {
        return None;
    }
    let centre = [f64::midpoint(rect.west, rect.east), f64::midpoint(rect.south, rect.north)];
    if inside(rings, centre) {
        return Some(centre);
    }
    let y = centre[1];
    let mut at: Vec<f64> = rings
        .iter()
        .flat_map(|r| r.windows(2))
        .filter(|w| (w[0][1] > y) != (w[1][1] > y))
        .map(|w| w[0][0] + (w[1][0] - w[0][0]) * (y - w[0][1]) / (w[1][1] - w[0][1]))
        .collect();
    at.sort_unstable_by(f64::total_cmp);
    let widest = at.chunks_exact(2).max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])));
    widest.map(|w| [f64::midpoint(w[0], w[1]), y]).or_else(|| rings[0].first().copied())
}

/// The longest side of an area's box, in metres.
pub fn extent_m(rings: &[Vec<Point>]) -> f64 {
    let r = rings.iter().fold(Rect::EMPTY, |r, ring| r.with(&Rect::of(ring)));
    let y = f64::midpoint(r.south, r.north);
    distance_m([r.west, y], [r.east, y]).max(distance_m([r.west, r.south], [r.west, r.north]))
}

/// The nearest points of two segments (either may be a single point) on a plane.
fn nearest_of(a: [Point; 2], b: [Point; 2]) -> (f64, Point, Point) {
    let sub = |p: Point, q: Point| [p[0] - q[0], p[1] - q[1]];
    let cross = |p: Point, q: Point| p[0] * q[1] - p[1] * q[0];
    let (r, s) = (sub(a[1], a[0]), sub(b[1], b[0]));
    let det = cross(r, s);
    if det != 0.0 {
        let gap = sub(b[0], a[0]);
        let (t, u) = (cross(gap, s) / det, cross(gap, r) / det);
        if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
            let p = between(a[0], a[1], t);
            return (0.0, p, p);
        }
    }
    let onto = |p: Point, s: [Point; 2]| {
        let d = sub(s[1], s[0]);
        let len = d[0] * d[0] + d[1] * d[1];
        let t = if len == 0.0 { 0.0 } else { ((p[0] - s[0][0]) * d[0] + (p[1] - s[0][1]) * d[1]) / len };
        let q = between(s[0], s[1], t.clamp(0.0, 1.0));
        ((p[0] - q[0]).hypot(p[1] - q[1]), q)
    };
    let mut best = (f64::INFINITY, a[0], b[0]);
    for p in a {
        let (d, q) = onto(p, b);
        if d < best.0 {
            best = (d, p, q);
        }
    }
    for q in b {
        let (d, p) = onto(q, a);
        if d < best.0 {
            best = (d, p, q);
        }
    }
    best
}

fn segments(points: &[Point]) -> impl Iterator<Item = [Point; 2]> + '_ {
    let alone = (points.len() == 1).then(|| [points[0], points[0]]);
    alone.into_iter().chain(points.windows(2).map(|w| [w[0], w[1]]))
}

/// The nearest feature of an [`Index`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Near {
    pub distance_m: f64,
    /// The feature's place in the list the index was made from.
    pub feature: u32,
    /// The nearest point of the shape asked about, and of the feature.
    pub here: Point,
    pub there: Point,
}

/// Segments per entry of an index: few enough that a long river's boxes stay near its course.
const RUN: usize = 8;

/// Many shapes, to ask which is nearest.
pub struct Index<'a> {
    runs: Vec<(u32, &'a [Point])>,
    tree: Tree,
    areas: Vec<(u32, &'a Shape)>,
    area_tree: Tree,
}

fn runs(part: &[Point]) -> impl Iterator<Item = &[Point]> {
    let last = part.len().saturating_sub(1).max(1);
    (0..last).step_by(RUN).map(move |i| &part[i..(i + RUN + 1).min(part.len())])
}

impl<'a> Index<'a> {
    pub fn new(shapes: impl IntoIterator<Item = &'a Shape>) -> Self {
        let (mut all, mut areas) = (Vec::new(), Vec::new());
        for (i, shape) in (0..).zip(shapes) {
            for part in shape.parts.iter().filter(|p| !p.is_empty()) {
                all.extend(runs(part).map(|r| (i, r)));
            }
            if shape.kind == Kind::Area {
                areas.push((i, shape));
            }
        }
        let cover = |s: &Shape| s.parts.iter().fold(Rect::EMPTY, |r, p| r.with(&Rect::of(p)));
        Self {
            tree: Tree::new(all.iter().map(|(_, r)| Rect::of(r))),
            area_tree: Tree::new(areas.iter().map(|(_, s)| cover(s))),
            runs: all,
            areas,
        }
    }

    /// Whether something may be within `metres` of a box (never wrong when it says no).
    pub fn may_reach(&self, rect: &Rect, metres: f64) -> bool {
        let area = rect.grown(metres);
        self.tree.any(&area) || self.area_tree.any(&area)
    }

    /// The nearest feature within `metres` of a shape.
    pub fn nearest(&self, shape: &Shape, metres: f64) -> Option<Near> {
        let start = *shape.parts.iter().find_map(|p| p.first())?;
        // Inside one of the areas.
        let mut holder = None;
        self.area_tree.each(&Rect::of(&[start]), |i| {
            let (feature, area) = self.areas[i as usize];
            if inside(&area.parts, start) {
                holder = Some(feature);
            }
            holder.is_none()
        });
        if let Some(feature) = holder {
            return Some(Near { distance_m: 0.0, feature, here: start, there: start });
        }
        // Holding one of the features.
        if shape.kind == Kind::Area {
            let cover = shape.parts.iter().fold(Rect::EMPTY, |r, p| r.with(&Rect::of(p)));
            let mut held = None;
            self.tree.each(&cover, |i| {
                let (feature, run) = self.runs[i as usize];
                if inside(&shape.parts, run[0]) {
                    held = Some(Near { distance_m: 0.0, feature, here: run[0], there: run[0] });
                }
                held.is_none()
            });
            if held.is_some() {
                return held;
            }
        }
        // Near things first: over a long distance there may be thousands of candidates.
        for reach in [metres / 64.0, metres / 8.0, metres] {
            let mut best: Option<Near> = None;
            for run in shape.parts.iter().filter(|p| !p.is_empty()).flat_map(|p| runs(p)) {
                let plane = Plane::at(run[0]);
                let here: Vec<[Point; 2]> = segments(run).map(|s| s.map(|p| plane.to(p))).collect();
                self.tree.each(&Rect::of(run).grown(reach), |i| {
                    let (feature, there) = self.runs[i as usize];
                    for b in segments(there) {
                        let b = b.map(|p| plane.to(p));
                        for a in &here {
                            let (d, p, q) = nearest_of(*a, b);
                            if d <= reach && best.is_none_or(|n| d < n.distance_m) {
                                let (here, there) = (plane.from(p), plane.from(q));
                                best = Some(Near { distance_m: d, feature, here, there });
                            }
                        }
                    }
                    best.is_none_or(|n| n.distance_m > 0.0)
                });
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[Point]) -> Shape {
        Shape { kind: Kind::Lines, parts: vec![points.to_vec()] }
    }

    fn square(x: f64, y: f64, side: f64) -> Vec<Point> {
        vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side], [x, y]]
    }

    fn close(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b}");
    }

    #[test]
    fn geo029_geometries_are_read_in_both_byte_orders() {
        let mut raw = vec![1, 2, 0, 0, 0, 2, 0, 0, 0];
        raw.extend([1.0_f64, 2.0, 3.0, 4.0].iter().flat_map(|v| v.to_le_bytes()));
        assert_eq!(wkb(&raw), Some(line(&[[1.0, 2.0], [3.0, 4.0]])));
        assert_eq!(wkb(&raw[..raw.len() - 1]), None);

        let mut many = vec![0, 0, 0, 0, 4, 0, 0, 0, 2];
        for v in [5.0_f64, 6.0] {
            many.extend([0, 0, 0, 0, 1]);
            many.extend([v, v].iter().flat_map(|v| v.to_be_bytes()));
        }
        assert_eq!(
            wkb(&many),
            Some(Shape { kind: Kind::Points, parts: vec![vec![[5.0, 5.0]], vec![[6.0, 6.0]]] })
        );
        // A length that isn't there must not be believed.
        assert_eq!(wkb(&[1, 2, 0, 0, 0, 255, 255, 255, 255]), None);
        assert_eq!(wkb(&[1, 7, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(wkb(&[]), None);
    }

    #[test]
    fn geo029_a_stretch_starts_and_ends_at_its_fractions() {
        let along = [[10.0, 50.0], [10.01, 50.0], [10.02, 50.0], [10.04, 50.0]];
        let cut = stretch(&along, 0.125, 0.75);
        assert_eq!(cut.len(), 4);
        close(cut[0][0], 10.005, 1e-9);
        close(cut[3][0], 10.03, 1e-9);
        close(length_m(&cut), 0.625 * length_m(&along), 0.01);
        assert_eq!(stretch(&along, 0.0, 1.0), along);
        assert_eq!(stretch(&along, 0.5, 0.5), Vec::<Point>::new());
    }

    #[test]
    fn geo029_pieces_make_up_the_line() {
        let along = [[10.0, 50.0], [10.03, 50.0], [10.03, 50.001]];
        let cut = pieces(&along, 500.0);
        assert_eq!(cut.len(), 5);
        assert!(cut.iter().all(|p| length_m(p) < 500.1));
        close(cut.iter().map(|p| length_m(p)).sum(), length_m(&along), 0.01);
        assert_eq!(pieces(&along[..1], 500.0).len(), 1);
    }

    #[test]
    fn geo029_distances_and_nearest_points() {
        // A degree of longitude at 60° north is half of one at the equator.
        close(distance_m([10.0, 60.0], [10.01, 60.0]), 555.97, 0.1);
        let shapes = [
            line(&[[10.0, 50.01], [10.1, 50.01]]),
            Shape { kind: Kind::Points, parts: vec![vec![[10.05, 50.002]]] },
            Shape { kind: Kind::Area, parts: vec![square(11.0, 50.0, 0.1), square(11.04, 50.04, 0.02)] },
        ];
        let index = Index::new(&shapes);
        let here = line(&[[10.04, 50.0], [10.06, 50.0]]);
        let near = index.nearest(&here, 5000.0).unwrap();
        assert_eq!(near.feature, 1);
        close(near.distance_m, 222.4, 0.5);
        close(near.here[0], 10.05, 1e-6);
        assert_eq!(index.nearest(&here, 200.0), None);
        // Crossing, inside an area, in its hole, and around a feature.
        let over = index.nearest(&line(&[[10.02, 50.0], [10.02, 50.02]]), 100.0).unwrap();
        assert_eq!((over.feature, over.distance_m), (0, 0.0));
        close(over.here[1], 50.01, 1e-9);
        let point = |p| Shape { kind: Kind::Points, parts: vec![vec![p]] };
        assert_eq!(index.nearest(&point([11.02, 50.02]), 1.0).unwrap().distance_m, 0.0);
        close(index.nearest(&point([11.05, 50.05]), 2000.0).unwrap().distance_m, 714.8, 2.0);
        let around = Shape { kind: Kind::Area, parts: vec![square(10.04, 50.0, 0.02)] };
        assert_eq!(index.nearest(&around, 1.0).unwrap().feature, 1);
        assert!(index.may_reach(&Rect::of(&[[10.05, 50.0]]), 300.0));
        assert!(!index.may_reach(&Rect::of(&[[10.05, 49.9]]), 300.0));
    }

    #[test]
    fn geo029_an_areas_point_lies_inside_it() {
        assert_eq!(inner_point(&[square(1.0, 1.0, 2.0)]), Some([2.0, 2.0]));
        // A U: the middle of its box is outside.
        let u = vec![
            [0.0, 0.0],
            [5.0, 0.0],
            [5.0, 4.0],
            [4.0, 4.0],
            [4.0, 1.0],
            [2.0, 1.0],
            [2.0, 4.0],
            [0.0, 4.0],
            [0.0, 0.0],
        ];
        let p = inner_point(std::slice::from_ref(&u)).unwrap();
        assert_eq!(p, [1.0, 2.0]);
        assert!(inside([&u], p));
        close(extent_m(&[square(10.0, 60.0, 0.01)]), 1111.9, 0.5);
        assert_eq!(middle(&[[0.0, 0.0], [0.0, 2.0]]).unwrap()[1], 1.0);
    }
}
