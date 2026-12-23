//! One solver pass: constraints collected and ordered, time folded, sun windows resolved, the space
//! folded and drawn (the reference's `_Run`), then candidates judged.

use crate::geom::{self, G, GResult, Soup};
use crate::layers::{Layers, Tier};
use crate::{Options, SolverError, py};
use geos::{Geom, Geometry};
use heimdall_geoint_types::{
    CandidateScore, CandidateView, Challenge, ClueView, ConflictWhat, Constraint, ConstraintRole,
    Contradiction, NearFeatureValue, PyDateTime, Side, SolverConflict, SolverConstraint, SolverElimination,
    SolverFacts, SolverSpace, SolverTime,
};
use heimdall_imaging::solar;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use time::{OffsetDateTime, UtcOffset};

/// A space touching more countries than this reports only how many.
pub const MAX_COUNTRIES_LISTED: usize = 100;

/// Identifies a `near_feature` value, so hits find the constraints they answer.
pub fn feature_key(value: &NearFeatureValue) -> String {
    py::json_dumps_ascii(&serde_json::to_value(value).unwrap_or(Value::Null))
}

#[derive(Clone)]
enum Positive {
    Soup(Soup),
    Biomes(Vec<i64>),
}

impl Positive {
    fn soup(&self, tier: &Tier) -> Soup {
        match self {
            Self::Soup(s) => s.clone(),
            Self::Biomes(wanted) => tier
                .biomes
                .iter()
                .zip(&tier.biome_of)
                .filter(|(_, b)| wanted.contains(b))
                .map(|(g, _)| Arc::clone(g))
                .collect(),
        }
    }
}

#[derive(Clone)]
enum Region {
    None,
    In(BTreeSet<String>),
    Out(BTreeSet<String>),
    Positive(Positive),
    Negative(Soup),
}

/// One constraint of one clue, as the solver sees it.
struct Item {
    reference: String,
    clue_id: String,
    index: usize,
    kind: String,
    model: Option<Constraint>,
    accepted: bool,
    confidence: f64,
    weight: f64,
    role: ConstraintRole,
    note: String,
    region: Region,
    key: String,
}

impl Item {
    fn spatial(&self) -> bool {
        !matches!(self.region, Region::None)
    }

    fn view(&self) -> SolverConstraint {
        SolverConstraint {
            reference: self.reference.clone(),
            clue_id: self.clue_id.clone(),
            index: self.index as i64,
            kind: self.kind.clone(),
            role: self.role,
            weight: py::round(self.weight, 6),
            note: self.note.clone(),
        }
    }
}

struct Hits {
    points: Vec<(f64, f64)>,
    searched: Geometry,
    complete: bool,
}

/// Every search for the same feature combined: the points found and the area covered.
fn merge_hits(facts: Option<&SolverFacts>) -> GResult<BTreeMap<String, Hits>> {
    let mut grouped: BTreeMap<String, Vec<&heimdall_geoint_types::FeatureHits>> = BTreeMap::new();
    for hit in facts.map(|f| f.near_feature.as_slice()).unwrap_or_default() {
        grouped.entry(feature_key(&hit.value)).or_default().push(hit);
    }
    let mut out = BTreeMap::new();
    for (key, hits) in grouped {
        let mut points: Vec<(f64, f64)> =
            hits.iter().flat_map(|h| h.points.iter().map(|p| (p.lon, p.lat))).collect();
        // sorted({...}): unique, then in order.
        points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        points.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        let areas = hits.iter().map(|h| area_of(&h.searched)).collect::<GResult<Vec<_>>>()?;
        out.insert(
            key,
            Hits { points, searched: geom::union_all(&areas)?, complete: !hits.iter().any(|h| h.truncated) },
        );
    }
    Ok(out)
}

fn area_of(area: &heimdall_geoint_types::Area) -> GResult<Geometry> {
    match serde_json::to_value(area) {
        Ok(Value::Object(map)) => geom::area_geometry(&map),
        _ => Err(SolverError::Input("an area that isn't GeoJSON".into())),
    }
}

fn utc(t: Option<&PyDateTime>) -> Option<OffsetDateTime> {
    t.map(|t| t.utc().to_offset(UtcOffset::UTC))
}

/// Every constraint of every clue that isn't rejected, strongest first, with its role and region.
fn collect(
    clues: &[ClueView],
    hits: &BTreeMap<String, Hits>,
    lay: &Layers,
    opt: &Options,
) -> GResult<Vec<Item>> {
    let mut items = Vec::new();
    for clue in clues {
        if clue.status == "rejected" {
            continue;
        }
        let accepted = clue.status == "accepted";
        let weight = if accepted { 1.0 } else { opt.proposed_weight * clue.confidence };
        for (index, raw) in clue.constraints.iter().enumerate() {
            let role = if accepted || clue.confidence >= opt.enforce_min_confidence {
                ConstraintRole::Enforced
            } else {
                ConstraintRole::Soft
            };
            let mut item = Item {
                reference: format!("{}#{index}", clue.id),
                clue_id: clue.id.clone(),
                index,
                kind: raw.get("kind").map_or_else(|| "?".to_owned(), py::str_of),
                model: None,
                accepted,
                confidence: clue.confidence,
                weight,
                role,
                note: String::new(),
                region: Region::None,
                key: String::new(),
            };
            match serde_json::from_value::<Constraint>(Value::Object(raw.clone())) {
                Err(_) => {
                    item.role = ConstraintRole::Invalid;
                    item.note = "not a constraint of 13 §5.4".to_owned();
                }
                Ok(model) => {
                    item.model = Some(model);
                    region(&mut item, hits, lay, opt)?;
                }
            }
            items.push(item);
        }
    }
    // Accepted before proposed, then by confidence; the clue ID (a ULID, so its age) breaks ties.
    items.sort_by(|a, b| {
        (!a.accepted)
            .cmp(&!b.accepted)
            .then(py_float_cmp(-a.confidence, -b.confidence))
            .then_with(|| a.clue_id.cmp(&b.clue_id))
            .then(a.index.cmp(&b.index))
    });
    Ok(items)
}

fn region(item: &mut Item, hits: &BTreeMap<String, Hits>, lay: &Layers, opt: &Options) -> GResult<()> {
    let Some(model) = &item.model else { return Ok(()) };
    match model {
        Constraint::CountryIn(c) => item.region = Region::In(c.0.iter().cloned().collect()),
        Constraint::CountryNotIn(c) => item.region = Region::Out(c.0.iter().cloned().collect()),
        Constraint::DrivingSide(Side::Left) => item.region = Region::In(lay.left.clone()),
        Constraint::DrivingSide(Side::Right) => item.region = Region::Out(lay.left.clone()),
        Constraint::Within(area) => {
            item.region = Region::Positive(Positive::Soup(geom::polygons(&[area_of(area)?])?));
            item.key = format!("within:{}", item.reference);
        }
        Constraint::NotWithin(area) => {
            item.region = Region::Negative(geom::polygons(&[area_of(area)?])?);
            item.key = format!("not_within:{}", item.reference);
        }
        Constraint::LatBand(band) => {
            let [lo, hi] = band.0;
            let band_geom = geom::rect(-180.0, (-90.0_f64).max(lo - 1e-6), 180.0, 90.0_f64.min(hi + 1e-6))?;
            item.region = Region::Positive(Positive::Soup(geom::polygons(&[band_geom])?));
            item.key = format!("lat_band:{}:{}", py_num(lo), py_num(hi));
        }
        Constraint::Biome(b) => {
            let wanted: Vec<i64> = b.0.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
            item.key = format!("biome:{wanted:?}");
            item.region = Region::Positive(Positive::Biomes(wanted));
        }
        Constraint::NearFeature(value) => match hits.get(&feature_key(value)) {
            None => {
                item.role = ConstraintRole::Unresolved;
                item.note = "waits for a feature search".to_owned();
            }
            Some(found) if !found.complete => {
                item.role = ConstraintRole::Unresolved;
                item.note = "the feature search was cut short; its hits rule nothing out".to_owned();
            }
            Some(found) => {
                let circles = found
                    .points
                    .iter()
                    .map(|&(x, y)| geom::geodesic_circle(x, y, value.distance_m))
                    .collect::<GResult<Vec<_>>>()?;
                let near = if circles.is_empty() {
                    Geometry::create_empty_polygon()?
                } else {
                    geom::union_all(&circles)?.intersection(&found.searched)?
                };
                let outside = geom::world()?.difference(&found.searched)?;
                item.region = Region::Positive(Positive::Soup(geom::polygons(&[near, outside])?));
                item.key = format!("near_feature:{}", item.reference);
                let n = found.points.len();
                item.note = format!("{n} hit{}", if n == 1 { "" } else { "s" });
            }
        },
        Constraint::Viewpoint(v) => {
            let circle = geom::geodesic_circle(v.point.lon, v.point.lat, opt.viewpoint_radius_m)?;
            item.region = Region::Positive(Positive::Soup(geom::polygons(&[circle])?));
            item.key = format!("viewpoint:{}", item.reference);
        }
        // sun and time_range have no region; the run handles them.
        Constraint::Sun(_) | Constraint::TimeRange(_) => {}
    }
    Ok(())
}

fn py_num(x: f64) -> String {
    heimdall_core::canonical::py_float_repr(x)
}

// ---------- the space ----------

/// What is left: country units still in, whether places outside every unit are still in, and the
/// constraints with a shape, in the order they were applied.
#[derive(Clone)]
struct Space {
    mask: Option<Vec<bool>>,
    ocean: bool,
    shaped: Vec<usize>,
    allowed: Option<BTreeSet<String>>,
    banned: BTreeSet<String>,
}

impl Space {
    fn new() -> Self {
        Self { mask: None, ocean: true, shaped: Vec::new(), allowed: None, banned: BTreeSet::new() }
    }

    fn add(&self, at: usize, item: &Item, lay: &Layers) -> Self {
        let mut next = self.clone();
        match &item.region {
            Region::In(codes) => {
                let m = lay.units_with_any(codes);
                next.mask = Some(and(self.mask.as_deref(), &m));
                next.ocean = false;
                next.allowed = Some(match &self.allowed {
                    None => codes.clone(),
                    Some(a) => a.intersection(codes).cloned().collect(),
                });
            }
            Region::Out(codes) => {
                let m: Vec<bool> = lay.units_all_in(codes).iter().map(|x| !x).collect();
                next.mask = Some(and(self.mask.as_deref(), &m));
                next.banned = self.banned.union(codes).cloned().collect();
            }
            _ => next.shaped.push(at),
        }
        next
    }
}

fn and(a: Option<&[bool]>, b: &[bool]) -> Vec<bool> {
    match a {
        None => b.to_vec(),
        Some(a) => a.iter().zip(b).map(|(x, y)| *x && *y).collect(),
    }
}

fn select(units: &[G], mask: &[bool]) -> Soup {
    units.iter().zip(mask).filter(|(_, m)| **m).map(|(g, _)| Arc::clone(g)).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TierName {
    Fine,
    Coarse,
}

/// Materialises spaces, remembering the soups it has already built.
struct Folder<'a> {
    lay: &'a Layers,
    soups: HashMap<(TierName, Vec<String>), Option<Soup>>,
}

impl<'a> Folder<'a> {
    fn new(lay: &'a Layers) -> Self {
        Self { lay, soups: HashMap::new() }
    }

    fn tier(&self, name: TierName) -> &'a Tier {
        match name {
            TierName::Fine => &self.lay.fine,
            TierName::Coarse => &self.lay.coarse,
        }
    }

    /// The intersection of the shaped constraints; `None` for the whole world.
    fn shaped(&mut self, items: &[Item], shaped: &[usize], name: TierName) -> GResult<Option<Soup>> {
        let key = (name, shaped.iter().map(|&i| items[i].key.clone()).collect::<Vec<_>>());
        if let Some(found) = self.soups.get(&key) {
            return Ok(found.clone());
        }
        let value = match shaped.split_last() {
            None => None,
            Some((&last, rest)) => {
                let before = self.shaped(items, rest, name)?;
                match &items[last].region {
                    Region::Negative(neg) => Some(geom::subtract(before.as_ref(), neg)?),
                    Region::Positive(pos) => {
                        Some(geom::intersect(before.as_ref(), &pos.soup(self.tier(name)))?)
                    }
                    _ => return Err(SolverError::Geometry("a shaped constraint without a shape".into())),
                }
            }
        };
        self.soups.insert(key, value.clone());
        Ok(value)
    }

    /// The space as polygons; `None` for the whole world.
    fn materialise(&mut self, items: &[Item], space: &Space, name: TierName) -> GResult<Option<Soup>> {
        let tier = self.tier(name);
        let soup = self.shaped(items, &space.shaped, name)?;
        let Some(mask) = &space.mask else { return Ok(soup) };
        if !space.ocean {
            return Ok(Some(geom::intersect(soup.as_ref(), &select(&tier.units, mask))?));
        }
        // Only exclusions so far: the world without the units that are out. An area laid over an
        // excluded unit that still counts for another country stays in.
        let not_mask: Vec<bool> = mask.iter().map(|m| !m).collect();
        let mut out = geom::subtract(soup.as_ref(), &select(&tier.units, &not_mask))?;
        let kept_mask: Vec<bool> = mask.iter().zip(&self.lay.overlay).map(|(m, o)| *m && *o).collect();
        let kept = select(&tier.units, &kept_mask);
        if !kept.is_empty() {
            let back = geom::intersect(soup.as_ref(), &kept)?;
            out = geom::subtract(Some(&out), &back)?;
            out.extend(back);
        }
        Ok(Some(out))
    }

    /// Nothing left? Decided on the coarse layers, and checked on the full ones before saying yes.
    fn empty(&mut self, items: &[Item], space: &Space) -> GResult<bool> {
        if let Some(mask) = &space.mask
            && !mask.iter().any(|m| *m)
            && !space.ocean
        {
            return Ok(true);
        }
        for name in [TierName::Coarse, TierName::Fine] {
            if !self.empty_at(items, space, name)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn empty_at(&mut self, items: &[Item], space: &Space, name: TierName) -> GResult<bool> {
        let tier = self.tier(name);
        let Some(soup) = self.shaped(items, &space.shaped, name)? else {
            return Ok(false); // some unit is in, or the seas are
        };
        let Some(mask) = &space.mask else { return Ok(!geom::has_area(&soup)?) };
        if !space.ocean {
            let units = select(&tier.units, mask);
            let pairs = geom::Tree::new(&units)?.intersecting_pairs(&units, &soup)?;
            for (a, b) in pairs {
                if soup[a].intersection(units[b].as_ref())?.area()? > 0.0 {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        let not_mask: Vec<bool> = mask.iter().map(|m| !m).collect();
        let out = select(&tier.units, &not_mask);
        if out.is_empty() {
            return Ok(!geom::has_area(&soup)?);
        }
        let pairs = geom::Tree::new(&out)?.intersecting_pairs(&out, &soup)?;
        let kept_mask: Vec<bool> = mask.iter().zip(&self.lay.overlay).map(|(m, o)| *m && *o).collect();
        let kept = select(&tier.units, &kept_mask);
        for (i, piece) in soup.iter().enumerate() {
            let hits: Vec<&Geometry> =
                pairs.iter().filter(|(x, _)| *x == i).map(|(_, j)| out[*j].as_ref()).collect();
            let left = if hits.is_empty() {
                Geom::clone(piece.as_ref())?
            } else {
                piece.difference(&geom::union_all(&hits)?)?
            };
            if left.area()? > 0.0 {
                return Ok(false); // the excluded units don't cover this part
            }
            if !kept.is_empty() {
                // shapely.intersection(soup[i], kept): one piece per kept unit.
                for k in &kept {
                    if piece.intersection(k.as_ref())?.area()? > 0.0 {
                        return Ok(false); // an area laid over an excluded unit still counts for another country
                    }
                }
            }
        }
        Ok(true)
    }
}

// ---------- candidates ----------

/// A candidate's footprint: a point with a radius, or an area.
struct Cand<'a> {
    view: &'a CandidateView,
    lon: f64,
    lat: f64,
    radius: f64,
    area: Option<Geometry>,
    shapes: HashMap<u64, Arc<Geometry>>,
    codes: HashMap<u64, BTreeSet<String>>,
}

impl<'a> Cand<'a> {
    fn new(view: &'a CandidateView) -> GResult<Self> {
        let geom_map = &view.geom;
        if geom_map.get("type").and_then(Value::as_str) == Some("Point") {
            let coord = |i: usize| {
                geom_map.get("coordinates").and_then(|c| c.get(i)).and_then(Value::as_f64).ok_or_else(|| {
                    SolverError::Input(format!("candidate {} has no point coordinates", view.id))
                })
            };
            return Ok(Self {
                view,
                lon: coord(0)?,
                lat: coord(1)?,
                radius: view.radius_m.unwrap_or(0.0),
                area: None,
                shapes: HashMap::new(),
                codes: HashMap::new(),
            });
        }
        let area = geom::area_geometry(geom_map)?;
        let (lon, lat) = if area.is_empty()? {
            (0.0, 0.0)
        } else {
            let centre = area.point_on_surface()?;
            (centre.get_x()?, centre.get_y()?)
        };
        Ok(Self {
            view,
            lon,
            lat,
            radius: 0.0,
            area: Some(area),
            shapes: HashMap::new(),
            codes: HashMap::new(),
        })
    }

    /// The footprint grown by `extra_m`.
    fn shape(&mut self, extra_m: f64) -> GResult<Arc<Geometry>> {
        if let Some(g) = self.shapes.get(&extra_m.to_bits()) {
            return Ok(Arc::clone(g));
        }
        let g = match &self.area {
            None => {
                let r = self.radius + extra_m;
                if r > 0.0 {
                    geom::geodesic_circle(self.lon, self.lat, r)?
                } else {
                    geom::point(self.lon, self.lat)?
                }
            }
            Some(area) if extra_m > 0.0 => {
                let [_, south, _, north] = geom::bounds(area)?;
                let widest = py_max(south.abs(), north.abs());
                let shrink = py_max(py_min(widest, 89.0).to_radians().cos(), 0.01);
                let grown = area.buffer((extra_m / geom::EARTH_RADIUS_M).to_degrees() / shrink, 16)?;
                let clipped = geom::wrap(grown)?.intersection(&geom::world()?)?;
                geom::union_all(&geom::polygons(&[clipped])?)?
            }
            Some(area) => Geom::clone(area)?,
        };
        let g = Arc::new(g);
        self.shapes.insert(extra_m.to_bits(), Arc::clone(&g));
        Ok(g)
    }

    /// ISO codes of every country unit within `extra_m` of the footprint.
    fn codes(&mut self, lay: &Layers, extra_m: f64) -> GResult<BTreeSet<String>> {
        if let Some(c) = self.codes.get(&extra_m.to_bits()) {
            return Ok(c.clone());
        }
        let shape = self.shape(extra_m)?;
        let mut out = BTreeSet::new();
        for i in lay.fine.unit_tree.intersecting(&lay.fine.units, shape.as_ref())? {
            out.extend(lay.codes[i].iter().cloned());
        }
        self.codes.insert(extra_m.to_bits(), out.clone());
        Ok(out)
    }
}

/// Python's `max(a, b)` and `min(a, b)`: the first unless the second compares beyond it.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn biomes_at(g: &Geometry, lay: &Layers) -> GResult<BTreeSet<i64>> {
    Ok(lay
        .fine
        .biome_tree
        .intersecting(&lay.fine.biomes, g)?
        .into_iter()
        .map(|i| lay.fine.biome_of[i])
        .collect())
}

// ---------- the run ----------

/// What judging the candidates gives: scores, eliminations, countries at each candidate, and how
/// many candidates are in play.
pub(crate) type Judged = (Vec<CandidateScore>, Vec<SolverElimination>, BTreeMap<String, Vec<String>>, i64);

/// Everything that depends on the clues alone: roles, conflicts, the time window and the space.
pub(crate) struct Run {
    lay: &'static Layers,
    opt: Options,
    clues: HashMap<String, (String, f64)>,
    hits: BTreeMap<String, Hits>,
    items: Vec<Item>,
    pub conflicts: Vec<SolverConflict>,
    pub time: Option<SolverTime>,
    time_refs: (String, String),
    sun_windows: HashMap<String, (f64, f64)>,
    space: Space,
    emptied: bool,
    pub drawn: Option<Soup>,
    pub space_info: SolverSpace,
    pub constraints: Vec<SolverConstraint>,
}

impl Run {
    pub fn new(
        clues: &[ClueView],
        facts: Option<&SolverFacts>,
        opt: &Options,
        lay: &'static Layers,
    ) -> GResult<Self> {
        let hits = merge_hits(facts)?;
        let items = collect(clues, &hits, lay, opt)?;
        let mut run = Self {
            lay,
            opt: opt.clone(),
            clues: clues.iter().map(|c| (c.id.clone(), (c.status.clone(), c.confidence))).collect(),
            hits,
            items,
            conflicts: Vec::new(),
            time: None,
            time_refs: (String::new(), String::new()),
            sun_windows: HashMap::new(),
            space: Space::new(),
            emptied: false,
            drawn: None,
            space_info: SolverSpace {
                constrained: false,
                empty: false,
                bbox: None,
                area_km2: None,
                country_count: None,
                countries: None,
            },
            constraints: Vec::new(),
        };
        let mut folder = Folder::new(lay);
        run.time = run.fold_time();
        run.resolve_sun();
        run.space = run.fold_space(&mut folder)?;
        (run.drawn, run.space_info) = run.draw(&mut folder)?;
        run.constraints = run.items.iter().map(Item::view).collect();
        Ok(run)
    }

    // --- time ---

    /// The window every enforced `time_range` allows. It narrows `sun`; it rules out no place.
    fn fold_time(&mut self) -> Option<SolverTime> {
        let mut lo: Option<OffsetDateTime> = None;
        let mut hi: Option<OffsetDateTime> = None;
        let (mut lo_ref, mut hi_ref) = (String::new(), String::new());
        let mut seen = false;
        self.time_refs = (String::new(), String::new()); // set even when an accepted clash returns early
        for it in &mut self.items {
            let Some(Constraint::TimeRange(v)) = &it.model else { continue };
            if it.role != ConstraintRole::Enforced {
                continue;
            }
            let (e, latest) = (utc(v.earliest.as_ref()), utc(v.latest.as_ref()));
            let (new_lo, new_lo_ref) = match e {
                Some(e) if lo.is_none_or(|lo| e > lo) => (Some(e), it.reference.clone()),
                _ => (lo, lo_ref.clone()),
            };
            let (new_hi, new_hi_ref) = match latest {
                Some(l) if hi.is_none_or(|hi| l < hi) => (Some(l), it.reference.clone()),
                _ => (hi, hi_ref.clone()),
            };
            if let (Some(a), Some(b)) = (new_lo, new_hi)
                && a > b
            {
                let other = if new_lo_ref == it.reference { new_hi_ref } else { new_lo_ref };
                self.conflicts.push(SolverConflict {
                    a: other.clone(),
                    b: it.reference.clone(),
                    what: ConflictWhat::Time,
                    pairwise: true,
                });
                if it.accepted {
                    return Some(SolverTime {
                        earliest: Some(stamp(a)),
                        latest: Some(stamp(b)),
                        empty: true,
                    });
                }
                it.role = ConstraintRole::SetAside;
                it.note = format!("leaves no time with {other}");
                continue;
            }
            (lo, lo_ref, hi, hi_ref, seen) = (new_lo, new_lo_ref, new_hi, new_hi_ref, true);
        }
        self.time_refs = (lo_ref, hi_ref);
        seen.then(|| SolverTime { earliest: lo.map(stamp), latest: hi.map(stamp), empty: false })
    }

    /// A `sun` constraint can be tested once it has a time window: its own, cut to the time range.
    fn resolve_sun(&mut self) {
        let window = self.time.as_ref().filter(|t| !t.empty).cloned();
        for it in &mut self.items {
            let Some(Constraint::Sun(v)) = &it.model else { continue };
            if !matches!(it.role, ConstraintRole::Enforced | ConstraintRole::Soft) {
                continue;
            }
            let own_from = utc(v.time_from.as_ref());
            let w_from = window.as_ref().and_then(|w| utc(w.earliest.as_ref()));
            let w_to = window.as_ref().and_then(|w| utc(w.latest.as_ref()));
            let starts: Vec<OffsetDateTime> = [own_from, w_from].into_iter().flatten().collect();
            let ends: Vec<OffsetDateTime> = [utc(v.time_to.as_ref()), w_to].into_iter().flatten().collect();
            let (Some(&start), Some(&end)) = (starts.iter().max(), ends.iter().min()) else {
                it.role = ConstraintRole::Unresolved;
                it.note = "waits for a time window (its own, or a time_range)".to_owned();
                continue;
            };
            if start > end {
                let clash = if Some(start) != own_from { &self.time_refs.0 } else { &self.time_refs.1 };
                if !clash.is_empty() {
                    self.conflicts.push(SolverConflict {
                        a: clash.clone(),
                        b: it.reference.clone(),
                        what: ConflictWhat::Time,
                        pairwise: true,
                    });
                }
                it.role = ConstraintRole::SetAside;
                it.note = "its time window lies outside the time range".to_owned();
                continue;
            }
            self.sun_windows
                .insert(it.reference.clone(), (solar::unix_seconds(start), solar::unix_seconds(end)));
        }
    }

    // --- space ---

    fn fold_space(&mut self, folder: &mut Folder<'_>) -> GResult<Space> {
        let mut space = Space::new();
        let mut applied: Vec<usize> = Vec::new();
        let mut emptied = false;
        for i in 0..self.items.len() {
            if self.items[i].role != ConstraintRole::Enforced || !self.items[i].spatial() {
                continue;
            }
            if emptied {
                continue; // nothing is left to narrow; the constraint still tests candidates
            }
            let next = space.add(i, &self.items[i], self.lay);
            if !folder.empty(&self.items, &next)? {
                space = next;
                applied.push(i);
                continue;
            }
            let (partner, pairwise) = self.partner(folder, &applied, i)?;
            let partner_ref = self.items[partner].reference.clone();
            self.conflicts.push(SolverConflict {
                a: partner_ref.clone(),
                b: self.items[i].reference.clone(),
                what: ConflictWhat::Space,
                pairwise,
            });
            if self.items[i].accepted {
                space = next;
                emptied = true;
                applied.push(i);
            } else {
                self.items[i].role = ConstraintRole::SetAside;
                self.items[i].note = format!("leaves nowhere with {partner_ref}");
            }
        }
        self.emptied = emptied;
        Ok(space)
    }

    /// What `item` clashes with: the first applied constraint it excludes on its own, or else the one
    /// at which the constraints before it, taken together, leave it nowhere.
    fn partner(&self, folder: &mut Folder<'_>, applied: &[usize], item: usize) -> GResult<(usize, bool)> {
        let lay = self.lay;
        for &other in applied {
            let pair = Space::new().add(other, &self.items[other], lay).add(item, &self.items[item], lay);
            if folder.empty(&self.items, &pair)? {
                return Ok((other, true));
            }
        }
        let mut space = Space::new();
        for &other in applied {
            space = space.add(other, &self.items[other], lay);
            if folder.empty(&self.items, &space.add(item, &self.items[item], lay))? {
                return Ok((other, false));
            }
        }
        // Not reached: the whole set was just found empty.
        applied
            .last()
            .map(|&a| (a, false))
            .ok_or_else(|| SolverError::Geometry("a conflict with nothing applied".into()))
    }

    // --- candidates ---

    /// Does the candidate break this constraint, on the full-resolution layers and within the kind's
    /// tolerance?
    fn violates(&self, it: &Item, cand: &mut Cand<'_>) -> GResult<bool> {
        let (opt, lay) = (&self.opt, self.lay);
        match &it.region {
            Region::In(codes) => return Ok(cand.codes(lay, opt.country_tolerance_m)?.is_disjoint(codes)),
            Region::Out(codes) => {
                let at = cand.codes(lay, opt.country_tolerance_m)?;
                return Ok(!at.is_empty() && at.is_subset(codes));
            }
            _ => {}
        }
        let Some(model) = &it.model else { return Ok(false) };
        match model {
            Constraint::Within(_) => {
                let Region::Positive(pos) = &it.region else { return Ok(false) };
                let shape = cand.shape(0.0)?;
                for g in pos.soup(&lay.fine) {
                    if g.intersects(shape.as_ref())? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Constraint::NotWithin(_) => {
                let Region::Negative(neg) = &it.region else { return Ok(false) };
                let shape = cand.shape(0.0)?;
                Ok(geom::union_all(neg)?.covers(shape.as_ref())?)
            }
            Constraint::LatBand(band) => {
                let [_, south, _, north] = geom::bounds(cand.shape(0.0)?.as_ref())?;
                Ok(north < band.0[0] || south > band.0[1])
            }
            Constraint::Biome(b) => {
                let at = biomes_at(cand.shape(opt.biome_tolerance_m)?.as_ref(), lay)?;
                Ok(!b.0.iter().any(|x| at.contains(x)))
            }
            Constraint::NearFeature(value) => {
                let Some(found) = self.hits.get(&feature_key(value)) else { return Ok(false) };
                if !found.searched.covers(cand.shape(0.0)?.as_ref())? {
                    return Ok(false); // at least partly outside what was searched: unknown
                }
                if found.points.is_empty() {
                    return Ok(true);
                }
                let reach = cand.shape(value.distance_m)?;
                for &(x, y) in &found.points {
                    if reach.intersects(&geom::point(x, y)?)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Constraint::Viewpoint(v) => {
                let p = geom::point(v.point.lon, v.point.lat)?;
                Ok(!cand.shape(opt.viewpoint_radius_m)?.intersects(&p)?)
            }
            Constraint::Sun(_) => Ok(!self.sun_ok(it, cand)),
            _ => Ok(false),
        }
    }

    /// Is the sun at the constraint's azimuth (and elevation) at the candidate at some moment of the
    /// window? Sampled every 5 minutes (15 over more than two days, a year at most), and a moment
    /// between two samples counts when they straddle the azimuth.
    fn sun_ok(&self, it: &Item, cand: &Cand<'_>) -> bool {
        let Some(Constraint::Sun(v)) = &it.model else { return false };
        let Some(&(start, end)) = self.sun_windows.get(&it.reference) else { return false };
        let end = end.min(start + 366.0 * 86_400.0);
        let step = if end - start <= 2.0 * 86_400.0 { 300.0 } else { 900.0 };
        let times = np_arange(start, end + step, step, end);
        let mut az = Vec::with_capacity(times.len());
        let mut el = Vec::with_capacity(times.len());
        for t in &times {
            let (sub_lat, sub_lon) = solar::subsolar_point(*t);
            let (a, e) = solar::azimuth_elevation(cand.lat, cand.lon, sub_lat, sub_lon);
            az.push(a);
            el.push(e);
        }
        // A wide footprint sees the sun at slightly different angles across it.
        let slack = (cand.radius / geom::EARTH_RADIUS_M).to_degrees();
        let tol = v.tolerance_deg + slack;
        let diff: Vec<f64> =
            az.iter().map(|a| py::modulo(a - v.azimuth_deg + 180.0, 360.0) - 180.0).collect();
        let n = times.len();
        let el_ok = |i: usize| match v.elevation_deg {
            None => el[i] > -0.833, // the sun is up (its upper limb, with refraction)
            Some(want) => (el[i] - want).abs() <= tol,
        };
        if (0..n).any(|i| diff[i].abs() <= tol && el_ok(i)) {
            return true;
        }
        (0..n.saturating_sub(1)).any(|i| {
            let crossing = diff[i] * diff[i + 1] < 0.0 && diff[i].abs() + diff[i + 1].abs() < 180.0;
            let between = match v.elevation_deg {
                None => el[i] > -0.833 || el[i + 1] > -0.833,
                Some(want) => {
                    let lo = el[i].min(el[i + 1]) - tol;
                    let hi = el[i].max(el[i + 1]) + tol;
                    lo <= want && want <= hi
                }
            };
            crossing && between
        })
    }

    fn weight(&self, clue_id: &str) -> f64 {
        match self.clues.get(clue_id) {
            None => 0.0,
            Some((status, _)) if status == "rejected" => 0.0,
            Some((status, _)) if status == "accepted" => 1.0,
            Some((_, confidence)) => self.opt.proposed_weight * confidence,
        }
    }

    /// What a candidate's newest challenge takes off its score (GEO-024). A contradiction that rests
    /// on clues counts while one of them is neither rejected nor already held against the candidate
    /// (`counted`).
    fn challenged(&self, id: &str, challenges: &[Challenge], counted: &BTreeSet<&str>) -> f64 {
        let Some(challenge) = challenges.iter().rev().find(|c| c.candidate_id == id) else { return 0.0 };
        let stands = |c: &&Contradiction| {
            let open = |id: &String| {
                self.clues.get(id.as_str()).is_some_and(|(status, _)| status != "rejected")
                    && !counted.contains(id.as_str())
            };
            c.clue_ids.is_empty() || c.clue_ids.iter().any(open)
        };
        let sum: f64 = challenge.contradictions.iter().filter(stands).map(|c| c.weight).sum();
        sum.min(self.opt.max_challenge)
    }

    /// Scores for every candidate, the eliminations, the countries at each candidate, and how many
    /// candidates are in play (not rejected or confirmed by the operator).
    pub fn judge(
        &self,
        candidates: &[CandidateView],
        prior: &HashMap<String, f64>,
        challenges: &[Challenge],
    ) -> GResult<Judged> {
        let opt = &self.opt;
        let mut sorted: Vec<&CandidateView> = candidates.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let mut cands = sorted.into_iter().map(Cand::new).collect::<GResult<Vec<_>>>()?;
        let enforced: Vec<&Item> = self
            .items
            .iter()
            .filter(|it| it.role == ConstraintRole::Enforced && it.model.is_some())
            .filter(|it| !matches!(it.model, Some(Constraint::TimeRange(_))))
            .collect();
        let soft: Vec<&Item> = self
            .items
            .iter()
            .filter(|it| {
                it.role == ConstraintRole::Soft && !matches!(it.model, Some(Constraint::TimeRange(_)))
            })
            .collect();
        let mut scores: Vec<CandidateScore> = Vec::with_capacity(cands.len());
        let mut gone: Vec<SolverElimination> = Vec::new();
        let mut countries: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for cand in &mut cands {
            let v = cand.view;
            countries
                .insert(v.id.clone(), cand.codes(self.lay, opt.country_tolerance_m)?.into_iter().collect());
            let decided = v.status == "rejected" || v.status == "confirmed"; // the operator's; the solver leaves them be
            let mut by: Option<&Item> = None;
            if !decided {
                for it in &enforced {
                    if self.violates(it, cand)? {
                        by = Some(it);
                        break;
                    }
                }
            }
            let mut broken: BTreeSet<&str> = BTreeSet::new();
            for it in &soft {
                if self.violates(it, cand)? {
                    broken.insert(it.clue_id.as_str());
                }
            }
            for c in &v.contradicts {
                broken.remove(c.as_str());
            }
            let counted: BTreeSet<&str> =
                broken.iter().copied().chain(v.contradicts.iter().map(String::as_str)).collect();
            let challenge = self.challenged(&v.id, challenges, &counted);
            let support = sum_py(unique(&v.supports).iter().map(|c| self.weight(c)));
            let contradict = sum_py(unique(&v.contradicts).iter().map(|c| self.weight(c)));
            let soft_sum = sum_py(broken.iter().map(|c| self.weight(c)));
            let mut parts = vec![
                ("support", opt.w_support * support),
                ("contradict", -opt.w_contradict * contradict),
                ("soft_constraints", -opt.w_soft * soft_sum),
                ("confidence", opt.w_confidence * v.confidence),
                ("prior", opt.w_prior * prior.get(&v.id).copied().unwrap_or(0.0)),
            ];
            if challenge > 0.0 {
                parts.push(("challenge", -challenge)); // only where there is one: the reference had none
            }
            for (_, x) in &mut parts {
                *x = py::round(*x, 6) + 0.0;
            }
            let score = py::round(sum_py(parts.iter().map(|(_, x)| *x)), 6) + 0.0;
            let eliminated_by = by.map(|it| format!("{}:{}", it.reference, it.kind));
            if let Some(it) = by {
                gone.push(SolverElimination {
                    id: v.id.clone(),
                    by: it.reference.clone(),
                    clue_id: it.clue_id.clone(),
                    kind: it.kind.clone(),
                });
            }
            scores.push(CandidateScore {
                id: v.id.clone(),
                rank: None,
                score: Some(score),
                score_parts: parts.iter().map(|(k, x)| ((*k).to_owned(), *x)).collect(),
                eliminated_by,
            });
        }
        // Rank what is still in play: not ruled out, and not already decided by the operator.
        let in_play_status = |c: &Cand<'_>| c.view.status != "rejected" && c.view.status != "confirmed";
        let mut live: Vec<usize> = (0..cands.len())
            .filter(|&i| scores[i].eliminated_by.is_none() && in_play_status(&cands[i]))
            .collect();
        let in_play = cands.iter().filter(|c| in_play_status(c)).count() as i64;
        live.sort_by(|&a, &b| {
            let (sa, sb) = (scores[a].score.unwrap_or(0.0), scores[b].score.unwrap_or(0.0));
            py_float_cmp(sb, sa)
                .then(py_float_cmp(cands[b].view.confidence, cands[a].view.confidence))
                .then_with(|| cands[a].view.id.cmp(&cands[b].view.id))
        });
        if let Some(at) = held_first(&live, &scores, challenges) {
            live[..=at].rotate_right(1);
        }
        for (rank, i) in live.into_iter().enumerate() {
            scores[i].rank = Some(rank as i64 + 1);
        }
        Ok((scores, gone, countries, in_play))
    }

    // --- output ---

    fn draw(&self, folder: &mut Folder<'_>) -> GResult<(Option<Soup>, SolverSpace)> {
        let space = &self.space;
        if space.mask.is_none() && space.shaped.is_empty() {
            return Ok((
                None,
                SolverSpace {
                    constrained: false,
                    empty: false,
                    bbox: None,
                    area_km2: None,
                    country_count: None,
                    countries: None,
                },
            ));
        }
        let empty_space = SolverSpace {
            constrained: true,
            empty: true,
            bbox: None,
            area_km2: None,
            country_count: Some(0),
            countries: Some(Vec::new()),
        };
        if self.emptied {
            return Ok((Some(Vec::new()), empty_space));
        }
        let mut soup = folder.materialise(&self.items, space, TierName::Coarse)?;
        let coarse_lost = match &soup {
            None => true,
            Some(s) => s.is_empty() || py::np_sum(&geom::areas(s)?) == 0.0,
        };
        if coarse_lost {
            // The coarse layers lost a sliver the full ones still have: draw that.
            soup = folder.materialise(&self.items, space, TierName::Fine)?;
        }
        let soup = match soup {
            Some(s) if !s.is_empty() => s,
            _ => return Ok((Some(Vec::new()), empty_space)),
        };
        let countries = self.countries(space, &soup)?;
        let info = SolverSpace {
            constrained: true,
            empty: false,
            bbox: geom::lon_lat_bbox(&soup)?.map(|b| b.to_vec()),
            area_km2: Some(py::round(geom::area_km2(&soup)?, 1)),
            country_count: Some(countries.len() as i64),
            countries: (countries.len() <= MAX_COUNTRIES_LISTED).then_some(countries),
        };
        Ok((Some(generalise(&soup, self.opt.max_space_vertices)?), info))
    }

    /// ISO codes the space touches and no country constraint has ruled out.
    fn countries(&self, space: &Space, soup: &Soup) -> GResult<Vec<String>> {
        let lay = self.lay;
        let mask: Vec<bool> = if space.shaped.is_empty() {
            space.mask.clone().unwrap_or_else(|| vec![false; lay.codes.len()])
        } else {
            let mut m = vec![false; lay.codes.len()];
            for (_, j) in lay.fine.unit_tree.intersecting_pairs(&lay.fine.units, soup)? {
                m[j] = true;
            }
            if let Some(sm) = &space.mask {
                m = and(Some(sm), &m);
            }
            m
        };
        let mut codes: BTreeSet<String> = BTreeSet::new();
        for (i, on) in mask.iter().enumerate() {
            if *on {
                codes.extend(lay.codes[i].iter().cloned());
            }
        }
        if let Some(allowed) = &space.allowed {
            codes = codes.intersection(allowed).cloned().collect();
        }
        Ok(codes.difference(&space.banned).cloned().collect())
    }
}

/// Where in `live`, best score first, the candidate stands that goes to first place although another
/// scores more (GEO-024). A challenge can only take points off, so a leader that was questioned would
/// lose to one that nobody questioned. When the best score is such a one's, and a questioned candidate
/// led before its challenge, the best of the questioned stays ahead.
fn held_first(live: &[usize], scores: &[CandidateScore], challenges: &[Challenge]) -> Option<usize> {
    let questioned = |i: usize| challenges.iter().any(|c| c.candidate_id == scores[i].id);
    let first = *live.first()?;
    if questioned(first) {
        return None;
    }
    let before = |i: usize| {
        scores[i].score.unwrap_or(0.0) - scores[i].score_parts.get("challenge").copied().unwrap_or(0.0)
    };
    let led = live.iter().any(|&i| questioned(i) && before(i) > before(first));
    if led { live.iter().position(|&i| questioned(i)) } else { None }
}

fn stamp(t: OffsetDateTime) -> PyDateTime {
    PyDateTime::from_offset(t)
}

/// `dict.fromkeys(ids)`: unique, in first-seen order.
fn unique(ids: &[String]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    ids.iter().filter(|c| seen.insert(c.as_str())).map(String::as_str).collect()
}

/// Python's `sum()`: from the integer 0, left to right.
fn sum_py(values: impl Iterator<Item = f64>) -> f64 {
    let mut total: Option<f64> = None;
    for v in values {
        total = Some(match total {
            None => 0.0 + v,
            Some(t) => t + v,
        });
    }
    total.unwrap_or(0.0)
}

/// Floats compared as Python compares them (no NaN here): -0.0 equals 0.0.
fn py_float_cmp(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// `np.arange(start, stop, step)` with its last value set to `last`, as numpy fills a float range:
/// the first two values, then `start + i * delta` with `delta` the difference of those two.
fn np_arange(start: f64, stop: f64, step: f64, last: f64) -> Vec<f64> {
    let len = ((stop - start) / step).ceil();
    let len = if len.is_finite() && len > 0.0 { len as usize } else { 0 };
    let mut out = Vec::with_capacity(len);
    if len > 0 {
        out.push(start);
    }
    if len > 1 {
        let second = start + step;
        out.push(second);
        let delta = second - start;
        for i in 2..len {
            out.push(start + i as f64 * delta);
        }
    }
    if let Some(l) = out.last_mut() {
        *l = last;
    }
    out
}

/// The soup with at most `max_vertices` vertices: outlines are simplified step by step, and polygons
/// that vanish at a step are dropped. Small spaces come back untouched.
fn generalise(soup: &Soup, max_vertices: usize) -> GResult<Soup> {
    let mut out = soup.clone();
    for tolerance in [0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0] {
        if geom::num_coordinates(&out)? <= max_vertices {
            break;
        }
        let simplified = soup
            .iter()
            .map(|p| Ok(p.simplify(tolerance)?.make_valid()?))
            .collect::<GResult<Vec<Geometry>>>()?;
        out = geom::polygons(&simplified)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arange_fills_like_numpy() {
        assert_eq!(np_arange(0.0, 1200.0, 300.0, 1000.0), vec![0.0, 300.0, 600.0, 1000.0]);
        assert_eq!(np_arange(5.0, 305.0, 300.0, 5.0), vec![5.0]);
    }

    #[test]
    fn python_sum_starts_from_zero() {
        assert_eq!(sum_py([].into_iter()), 0.0);
        assert_eq!(sum_py([-0.0].into_iter()).to_bits(), 0.0_f64.to_bits());
    }
}
