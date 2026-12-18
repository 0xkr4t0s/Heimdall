//! Geometry on the sphere and "soups" (sets of polygons that stand for a region), as the reference
//! builds them with shapely. Every operation is the GEOS call shapely makes, in the same order, so
//! the shapes come out the same.

use crate::SolverError;
use crate::py;
use geos::{CoordSeq, CoordType, Geom, Geometry, GeometryTypes, STRtree, SpatialIndex};
use serde_json::{Map, Value};
use std::f64::consts::PI;
use std::sync::Arc;

/// The mean Earth radius the reference uses, in metres.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A polygon shared between soups, layers and the trees over them.
pub type G = Arc<Geometry>;
/// A set of polygons that stands for a region.
pub type Soup = Vec<G>;

pub type GResult<T> = Result<T, SolverError>;

/// Anything that holds a GEOS geometry: an owned one, a shared one, or a reference.
pub trait AsGeom {
    fn g(&self) -> &Geometry;
}

impl AsGeom for Geometry {
    fn g(&self) -> &Geometry {
        self
    }
}

impl AsGeom for Arc<Geometry> {
    fn g(&self) -> &Geometry {
        self
    }
}

impl<T: AsGeom> AsGeom for &T {
    fn g(&self) -> &Geometry {
        (*self).g()
    }
}

/// shapely's `STRtree` default node capacity.
const NODE_CAPACITY: usize = 10;

pub fn rect(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> GResult<Geometry> {
    // shapely.box(..., ccw=True) starts at the lower right corner.
    polygon(&[(xmax, ymin), (xmax, ymax), (xmin, ymax), (xmin, ymin), (xmax, ymin)])
}

pub fn world() -> GResult<Geometry> {
    rect(-180.0, -90.0, 180.0, 90.0)
}

fn ring(points: &[(f64, f64)]) -> GResult<Geometry> {
    let mut flat: Vec<f64> = Vec::with_capacity(points.len() * 2 + 2);
    for (x, y) in points {
        flat.push(*x);
        flat.push(*y);
    }
    // shapely closes an open ring by repeating its first point.
    if let (Some(first), Some(last)) = (points.first(), points.last())
        && first != last
    {
        flat.push(first.0);
        flat.push(first.1);
    }
    let n = flat.len() / 2;
    Ok(Geometry::create_linear_ring(CoordSeq::new_from_buffer(&flat, n, CoordType::XY)?)?)
}

/// A polygon with one ring, closed if it isn't.
pub fn polygon(points: &[(f64, f64)]) -> GResult<Geometry> {
    if points.is_empty() {
        return Ok(Geometry::create_empty_polygon()?);
    }
    Ok(Geometry::create_polygon(ring(points)?, vec![])?)
}

fn polygon_with_holes(rings: &[Vec<(f64, f64)>]) -> GResult<Geometry> {
    let Some((shell, holes)) = rings.split_first() else {
        return Ok(Geometry::create_empty_polygon()?);
    };
    let holes = holes.iter().map(|h| ring(h)).collect::<GResult<Vec<_>>>()?;
    Ok(Geometry::create_polygon(ring(shell)?, holes)?)
}

pub fn point(x: f64, y: f64) -> GResult<Geometry> {
    Ok(Geometry::create_point(CoordSeq::new_from_buffer(&[x, y], 1, CoordType::XY)?)?)
}

/// `shapely.get_parts`: the members of a multi-part geometry or collection, or the geometry itself.
fn parts(g: &impl Geom) -> GResult<Vec<Geometry>> {
    match g.geometry_type()? {
        GeometryTypes::MultiPoint
        | GeometryTypes::MultiLineString
        | GeometryTypes::MultiPolygon
        | GeometryTypes::GeometryCollection => {
            let n = g.get_num_geometries()?;
            (0..n).map(|i| Ok(Geom::clone(&g.get_geometry_n(i)?)?)).collect()
        }
        _ => Ok(vec![Geom::clone(g)?]),
    }
}

/// Every non-empty polygon in the given geometries, flattened (`get_parts` twice, as the reference).
pub fn polygons<T: AsGeom>(geoms: &[T]) -> GResult<Soup> {
    let mut out = Vec::new();
    for g in geoms {
        for part in parts(g.g())? {
            for p in parts(&part)? {
                if p.geometry_type()? == GeometryTypes::Polygon && !p.is_empty()? {
                    out.push(Arc::new(p));
                }
            }
        }
    }
    Ok(out)
}

/// `shapely.union_all`: the geometries put in a collection and unioned.
pub fn union_all<T: AsGeom>(geoms: &[T]) -> GResult<Geometry> {
    let owned = geoms.iter().map(|g| Ok(Geom::clone(g.g())?)).collect::<GResult<Vec<_>>>()?;
    Ok(Geometry::create_geometry_collection(owned)?.unary_union()?)
}

/// West, south, east, north; NaN for an empty geometry (as shapely's `bounds`).
pub fn bounds(g: &impl Geom) -> GResult<[f64; 4]> {
    if g.is_empty()? {
        return Ok([f64::NAN; 4]);
    }
    Ok([g.get_x_min()?, g.get_y_min()?, g.get_x_max()?, g.get_y_max()?])
}

/// `shapely.transform` with a function of one coordinate.
pub fn transform(g: &impl Geom, f: impl Fn(f64, f64) -> (f64, f64)) -> GResult<Geometry> {
    g.transform_xy(|x, y| Ok::<_, geos::Error>(f(x, y))).map_err(SolverError::from)
}

fn shift(g: &impl Geom, dlon: f64) -> GResult<Geometry> {
    transform(g, |x, y| (x + dlon, y))
}

/// Bring a shape drawn with longitudes beyond ±180 back into -180..180, split at the antimeridian.
pub fn wrap(g: Geometry) -> GResult<Geometry> {
    let [minx, _, maxx, _] = bounds(&g)?;
    if minx >= -180.0 && maxx <= 180.0 {
        return Ok(g);
    }
    let mut pieces = vec![g.intersection(&world()?)?];
    if maxx > 180.0 {
        pieces.push(shift(&g.intersection(&rect(180.0, -90.0, 540.0, 90.0)?)?, -360.0)?);
    }
    if minx < -180.0 {
        pieces.push(shift(&g.intersection(&rect(-540.0, -90.0, -180.0, 90.0)?)?, 360.0)?);
    }
    union_all(&polygons(&pieces)?)
}

fn position(v: &Value) -> GResult<(f64, f64)> {
    let items = v.as_array().ok_or_else(|| SolverError::Input("a position is an array".into()))?;
    let num = |i: usize| {
        items
            .get(i)
            .and_then(Value::as_f64)
            .ok_or_else(|| SolverError::Input("a position holds numbers".into()))
    };
    Ok((num(0)?, num(1)?))
}

fn rings_of(v: &Value) -> GResult<Vec<Vec<(f64, f64)>>> {
    let rings = v.as_array().ok_or_else(|| SolverError::Input("polygon coordinates are an array".into()))?;
    rings
        .iter()
        .map(|r| {
            r.as_array()
                .ok_or_else(|| SolverError::Input("a ring is an array".into()))?
                .iter()
                .map(position)
                .collect()
        })
        .collect()
}

/// `shapely.geometry.shape` for the GeoJSON polygons the solver reads.
fn shape(geojson: &Map<String, Value>) -> GResult<Geometry> {
    let coords = geojson.get("coordinates").unwrap_or(&Value::Null);
    match geojson.get("type").and_then(Value::as_str) {
        Some("Polygon") => polygon_with_holes(&rings_of(coords)?),
        Some("MultiPolygon") => {
            let polys = coords
                .as_array()
                .ok_or_else(|| SolverError::Input("multipolygon coordinates are an array".into()))?
                .iter()
                .map(|p| {
                    let rings = rings_of(p)?;
                    if rings.is_empty() {
                        return Err(SolverError::Input("a polygon of a multipolygon has no rings".into()));
                    }
                    polygon_with_holes(&rings)
                })
                .collect::<GResult<Vec<_>>>()?;
            Ok(Geometry::create_multipolygon(polys)?)
        }
        other => Err(SolverError::Input(format!("not a GeoJSON polygon or multipolygon: {other:?}"))),
    }
}

/// A GeoJSON Polygon or MultiPolygon as a valid shape in -180..180. A polygon whose longitudes span
/// more than 180 degrees is read as crossing the antimeridian (the short way round).
pub fn area_geometry(geojson: &Map<String, Value>) -> GResult<Geometry> {
    let g = shape(geojson)?;
    let mut out: Vec<G> = Vec::new();
    for poly in polygons(&[g])? {
        let [minx, _, maxx, _] = bounds(poly.as_ref())?;
        let fixed = if maxx - minx > 180.0 {
            wrap(transform(poly.as_ref(), |x, y| (if x < 0.0 { x + 360.0 } else { x }, y))?)?
        } else {
            Geom::clone(poly.as_ref())?
        };
        out.extend(polygons(&[fixed.make_valid()?])?);
    }
    if out.is_empty() { Ok(Geometry::create_empty_polygon()?) } else { union_all(&out) }
}

/// Everything within `radius_m` of a point, as polygons in lon/lat. The outline is drawn just outside
/// the true circle, so nothing within the radius is left out.
pub fn geodesic_circle(lon: f64, lat: f64, radius_m: f64) -> GResult<Geometry> {
    const SEGMENTS: usize = 64;
    let segs = SEGMENTS as f64;
    let d = (radius_m / (PI / segs).cos() / EARTH_RADIUS_M).min(0.49 * PI);
    let phi = lat.to_radians();
    let step = (2.0 * PI - 0.0) / segs; // np.linspace(0, 2π, 64, endpoint=False)
    let mut lats = Vec::with_capacity(SEGMENTS);
    let mut dlons = Vec::with_capacity(SEGMENTS);
    for i in 0..SEGMENTS {
        let theta = i as f64 * step + 0.0;
        let lat2 = (phi.sin() * d.cos() + phi.cos() * d.sin() * theta.cos()).clamp(-1.0, 1.0).asin();
        let dlon = (theta.sin() * d.sin() * phi.cos()).atan2(d.cos() - phi.sin() * lat2.sin());
        lats.push(lat2.to_degrees());
        dlons.push(dlon);
    }
    let north = phi + d >= PI / 2.0;
    let south = phi - d <= -PI / 2.0;
    if north || south {
        // The circle holds a pole: a cap bounded by one line across all longitudes.
        let lons: Vec<f64> =
            dlons.iter().map(|dl| py::modulo(lon + dl.to_degrees() + 180.0, 360.0) - 180.0).collect();
        let mut order: Vec<usize> = (0..SEGMENTS).collect();
        order.sort_by(|&a, &b| lons[a].total_cmp(&lons[b]));
        let lons: Vec<f64> = order.iter().map(|&i| lons[i]).collect();
        let lats: Vec<f64> = order.iter().map(|&i| lats[i]).collect();
        let (first_lon, last_lon) = (lons[0], lons[SEGMENTS - 1]);
        let (first_lat, last_lat) = (lats[0], lats[SEGMENTS - 1]);
        let gap = first_lon + 360.0 - last_lon;
        let edge =
            last_lat + (first_lat - last_lat) * (if gap > 0.0 { (180.0 - last_lon) / gap } else { 0.0 });
        let pole = if north { 90.0 } else { -90.0 };
        let mut ring = vec![(-180.0, edge)];
        ring.extend(lons.iter().copied().zip(lats.iter().copied()));
        ring.extend([(180.0, edge), (180.0, pole), (-180.0, pole)]);
        return Ok(polygon(&ring)?.make_valid()?);
    }
    let ring: Vec<(f64, f64)> =
        dlons.iter().zip(&lats).map(|(dl, la)| (lon + dl.to_degrees(), *la)).collect();
    wrap(polygon(&ring)?)
}

/// Area on the sphere: planar area in the cylindrical equal-area projection, in km².
pub fn area_km2(parts: &[G]) -> GResult<f64> {
    if parts.is_empty() {
        return Ok(0.0);
    }
    let mut areas = Vec::with_capacity(parts.len());
    for p in parts {
        let projected = transform(p.as_ref(), |x, y| (x.to_radians(), y.to_radians().sin()))?;
        areas.push(projected.area()?);
    }
    Ok(py::np_sum(&areas) * (EARTH_RADIUS_M / 1000.0).powi(2))
}

/// The planar areas of the parts.
pub fn areas(parts: &[G]) -> GResult<Vec<f64>> {
    parts.iter().map(|p| Ok(p.area()?)).collect()
}

/// Do any of the geometries have an area? `None` stands for the whole world.
pub fn has_area<T: AsGeom>(geoms: &[T]) -> GResult<bool> {
    for g in geoms {
        if g.g().area()? > 0.0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// West, south, east, north of the shapes, the short way round: west > east means the box crosses
/// the antimeridian.
pub fn lon_lat_bbox(parts: &[G]) -> GResult<Option<[f64; 4]>> {
    if parts.is_empty() {
        return Ok(None);
    }
    let b = parts.iter().map(|p| bounds(p.as_ref())).collect::<GResult<Vec<_>>>()?;
    let south = b.iter().map(|x| x[1]).fold(f64::INFINITY, np_min);
    let north = b.iter().map(|x| x[3]).fold(f64::NEG_INFINITY, np_max);
    let mut spans: Vec<(f64, f64)> = b.iter().map(|x| (x[0], x[2])).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut merged: Vec<[f64; 2]> = Vec::new();
    for (lo, hi) in spans {
        match merged.last_mut() {
            Some(last) if lo <= last[1] => last[1] = last[1].max(hi),
            _ => merged.push([lo, hi]),
        }
    }
    let (mut west, mut east) = (merged[0][0], merged[merged.len() - 1][1]);
    let mut widest = west + 360.0 - east; // the gap that holds the antimeridian
    for pair in merged.windows(2) {
        let (a_hi, b_lo) = (pair[0][1], pair[1][0]);
        if b_lo - a_hi > widest {
            (widest, west, east) = (b_lo - a_hi, b_lo, a_hi);
        }
    }
    Ok(Some([py::round(west, 5), py::round(south, 5), py::round(east, 5), py::round(north, 5)]))
}

/// numpy's `min`/`max` reductions propagate NaN.
fn np_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

fn np_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

/// A GEOS STRtree over the non-empty geometries of a soup, built the way shapely builds one.
pub struct Tree {
    tree: STRtree<usize>,
}

impl Tree {
    pub fn new<T: AsGeom>(geoms: &[T]) -> GResult<Self> {
        let mut tree = STRtree::with_capacity(NODE_CAPACITY)?;
        for (i, g) in geoms.iter().enumerate() {
            if !g.g().is_empty()? {
                tree.insert(g.g(), i);
            }
        }
        // GEOS builds a tree on its first query. Do that now, so later queries only read it and the
        // tree can be shared between threads.
        tree.query(&point(0.0, 0.0)?, |_: &usize| {});
        Ok(Self { tree })
    }

    /// Indices of the tree's geometries whose envelope meets `g`'s, in the tree's order.
    fn candidates(&self, g: &impl Geom) -> GResult<Vec<usize>> {
        let mut hits = Vec::new();
        if g.is_empty()? {
            return Ok(hits);
        }
        self.tree.query(g, |i: &usize| hits.push(*i));
        Ok(hits)
    }

    /// `tree.query(g, predicate="intersects")`.
    pub fn intersecting<T: AsGeom>(&self, items: &[T], g: &impl Geom) -> GResult<Vec<usize>> {
        let mut out = Vec::new();
        for i in self.candidates(g)? {
            if g.intersects(items[i].g())? {
                out.push(i);
            }
        }
        Ok(out)
    }

    /// `tree.query(geoms, predicate="intersects")`: pairs of (input index, tree index).
    pub fn intersecting_pairs<T: AsGeom, U: AsGeom>(
        &self,
        items: &[T],
        geoms: &[U],
    ) -> GResult<Vec<(usize, usize)>> {
        let mut out = Vec::new();
        for (a, g) in geoms.iter().enumerate() {
            for b in self.intersecting(items, g.g())? {
                out.push((a, b));
            }
        }
        Ok(out)
    }
}

/// The intersection of two soups; `None` stands for the whole world.
pub fn intersect(a: Option<&Soup>, b: &Soup) -> GResult<Soup> {
    let Some(a) = a else {
        return Ok(b.clone());
    };
    if a.is_empty() || b.is_empty() {
        return Ok(Vec::new());
    }
    let pairs = Tree::new(b)?.intersecting_pairs(b, a)?;
    let pieces =
        pairs.iter().map(|&(i, j)| Ok(a[i].intersection(b[j].as_ref())?)).collect::<GResult<Vec<_>>>()?;
    polygons(&pieces)
}

/// A soup with another taken away; `None` stands for the whole world.
pub fn subtract(a: Option<&Soup>, b: &Soup) -> GResult<Soup> {
    let a: Soup = match a {
        Some(a) => a.clone(),
        None => vec![Arc::new(world()?)],
    };
    if a.is_empty() || b.is_empty() {
        return Ok(a);
    }
    let pairs = Tree::new(b)?.intersecting_pairs(b, &a)?;
    let mut out: Vec<Geometry> = Vec::with_capacity(a.len());
    for (i, piece) in a.iter().enumerate() {
        let hits: Vec<&G> = pairs.iter().filter(|(x, _)| *x == i).map(|(_, j)| &b[*j]).collect();
        if hits.is_empty() {
            out.push(Geom::clone(piece.as_ref())?);
        } else {
            out.push(piece.difference(&union_all(&hits)?)?);
        }
    }
    polygons(&out)
}

/// The number of coordinates of the parts.
pub fn num_coordinates(parts: &[G]) -> GResult<usize> {
    let mut n = 0;
    for p in parts {
        n += p.get_num_coordinates()?;
    }
    Ok(n)
}

fn ring_coords(r: &impl Geom) -> GResult<Value> {
    let buf = r.get_coord_seq()?.as_buffer(Some(CoordType::XY))?;
    Ok(Value::Array(buf.chunks(2).map(|c| serde_json::json!([c[0], c[1]])).collect()))
}

/// The parts as a GeoJSON MultiPolygon, coordinates exactly as stored.
pub fn multipolygon_geojson(parts: &[G]) -> GResult<Value> {
    let mut polys = Vec::with_capacity(parts.len());
    for p in parts {
        let mut rings = vec![ring_coords(&p.get_exterior_ring()?)?];
        for i in 0..p.get_num_interior_rings()? {
            rings.push(ring_coords(&p.get_interior_ring_n(i)?)?);
        }
        polys.push(Value::Array(rings));
    }
    Ok(serde_json::json!({"type": "MultiPolygon", "coordinates": polys}))
}

/// Any geometry as GeoJSON (for tests and callers that want one shape).
pub fn to_geojson(g: &impl Geom) -> GResult<Value> {
    let text = g.to_geojson()?;
    serde_json::from_str(&text).map_err(|e| SolverError::Geometry(e.to_string()))
}
