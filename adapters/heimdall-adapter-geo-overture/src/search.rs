//! The search itself: features of one kind with others near them.
//!
//! The geometries of a country's roads or railways are gigabytes, so each step reads the cheapest
//! column that can rule rows out, and the next step reads only the row groups with rows left:
//!
//! 1. bounds of files and row groups against the area (footers);
//! 2. what a row is (tags, class, flags);
//! 3. row groups with matches against each other, then the rows' boxes against each other;
//! 4. geometries, the smallest side first; its true course thins out the others before theirs are read;
//! 5. names and OpenStreetMap ids, only of the hits listed.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use futures::{StreamExt, TryStreamExt};
use heimdall_adapter_sdk::{AdapterError, RunContext};
use parquet::data_type::ByteArray;
use serde_json::json;

use crate::region::Region;
use crate::shape::{self, Index, Kind, Point, Shape};
use crate::source::{Source, blocking, megabytes};
use crate::table::{BOUNDS, Columns, File, PARALLEL, cost, fetch, group_bounds, open};
use crate::tags::{Route, Table, Test, Way};
use crate::tree::{Rect, Tree};

/// The most rows that may match a filter before their places are known, and the most whose places are
/// held in memory.
const MAX_MATCHES: usize = 30_000_000;
const MAX_ROWS: usize = 3_000_000;
/// The most places handed on (what the solver takes).
pub const MAX_SPOTS: usize = 10_000;
/// Hits nearer to each other than this are one place: the two tracks of a railway bridge.
const SAME_M: f64 = 50.0;

const TAG_KEYS: &str = "source_tags.key_value.key";
const TAG_VALUES: &str = "source_tags.key_value.value";
const NAME: &str = "names.primary";
const CATEGORY: &str = "basic_category";
const CATEGORIES: &str = "taxonomy.hierarchy.list.element";
const RECORD: &str = "sources.list.element.record_id";
const DATASET: &str = "sources.list.element.dataset";
const RECORD_BETWEEN: &str = "sources.list.element.between.list.element";

fn flag_columns(subtype: &str) -> Option<[&'static str; 2]> {
    match subtype {
        "road" => Some([
            "road_flags.list.element.values.list.element",
            "road_flags.list.element.between.list.element",
        ]),
        "rail" => Some([
            "rail_flags.list.element.values.list.element",
            "rail_flags.list.element.between.list.element",
        ]),
        _ => None,
    }
}

/// A kind of feature, and how near it must be (the first filter is the feature looked for; its
/// distance is around the place, not used here).
#[derive(Debug, Clone)]
pub struct Filter {
    pub routes: Vec<Route>,
    pub within_m: f64,
}

pub struct Question {
    pub release: String,
    /// The feature looked for, then those that must be near it.
    pub filters: Vec<Filter>,
    pub region: Region,
    pub min_length_m: Option<f64>,
    /// How long a stretch of a line counts as one place.
    pub piece_m: f64,
    pub max_results: usize,
}

/// A feature beside a hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Beside {
    /// Which of the other filters it answers.
    pub filter: usize,
    pub distance_m: f64,
    pub at: Point,
    pub label: Label,
}

/// What is known of a feature.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Label {
    pub table: String,
    pub kind: Option<String>,
    pub name: Option<String>,
    /// `way/123`.
    pub osm: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub at: Point,
    /// Every place along the feature where the others are near, this one included.
    pub spots: Vec<Point>,
    pub length_m: Option<f64>,
    pub beside: Vec<Beside>,
    /// Other matches at the same place.
    pub also: usize,
    pub label: Label,
}

#[derive(Debug, Default)]
pub struct Answer {
    /// The best hits, best first.
    pub hits: Vec<Hit>,
    /// Hits in all, and the places of those not listed.
    pub total: usize,
    pub more: Vec<Point>,
    /// Whether every place where such a feature is has a spot near it.
    pub whole: bool,
    pub notes: Vec<String>,
}

struct Row {
    index: u32,
    rect: Rect,
    /// The stretches that match, as fractions of the length; empty for all of it.
    spans: Vec<[f64; 2]>,
    shape: Option<Shape>,
    /// False for a row that is kept only to measure how far a bridge goes on.
    live: bool,
}

struct Group {
    file: Arc<File>,
    table: Table,
    index: usize,
    bounds: Rect,
    matches: Vec<u32>,
    spans: HashMap<u32, Vec<[f64; 2]>>,
    rows: Vec<Row>,
}

/// The rows that answer one filter.
struct Side {
    within_m: f64,
    /// Rows ruled out are kept aside, to follow a bridge over several segments.
    chain: bool,
    groups: Vec<Group>,
}

impl Side {
    fn rows(&self) -> impl Iterator<Item = &Row> {
        self.groups.iter().flat_map(|g| &g.rows)
    }

    fn live(&self) -> impl Iterator<Item = &Row> {
        self.rows().filter(|r| r.live)
    }

    /// Rules out the rows `keep` refuses, and the row groups left without any.
    fn retain(&mut self, keep: impl Fn(&Row) -> bool) {
        for group in &mut self.groups {
            for row in &mut group.rows {
                row.live = row.live && keep(row);
            }
            if !self.chain {
                group.rows.retain(|r| r.live);
            }
        }
        self.groups.retain(|g| g.rows.iter().any(|r| r.live));
    }
}

// ---------- step 2: what a row is ----------

fn columns_of(routes: &[&Route]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for route in routes {
        if route.name.is_some() {
            out.push(NAME);
        }
        match &route.test {
            Test::Tags(_) => out.extend([TAG_KEYS, TAG_VALUES]),
            Test::Building(None) => {}
            Test::Building(Some(_)) => out.push("class"),
            Test::Category(_) => out.extend([CATEGORY, CATEGORIES]),
            Test::Way(way) => {
                out.push("subtype");
                if !way.classes.is_empty() {
                    out.push("class");
                }
                if way.subclass.is_some() {
                    out.push("subclass");
                }
                if way.flag.is_some() || !way.without.is_empty() {
                    out.extend(way.subtypes.iter().filter_map(|s| flag_columns(s)).flatten());
                }
            }
        }
    }
    if out.is_empty() {
        out.push("class"); // every building: the number of rows is all that's needed
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn is(value: Option<&ByteArray>, text: &str) -> bool {
    value.is_some_and(|v| v.data() == text.as_bytes())
}

/// The rows a route's test takes, each with the stretches it holds for.
fn test(columns: &Columns, test: &Test) -> Result<Vec<Option<Vec<[f64; 2]>>>, AdapterError> {
    let whole = |yes: bool| yes.then(Vec::new);
    Ok(match test {
        Test::Tags(tags) => {
            let (keys, values) = (columns.text_lists(TAG_KEYS)?, columns.text_lists(TAG_VALUES)?);
            let has = |keys: &[Option<ByteArray>], values: &[Option<ByteArray>]| {
                tags.iter().all(|(key, want)| {
                    let at = keys.iter().position(|k| is(k.as_ref(), key));
                    at.is_some_and(|i| {
                        want.as_ref().is_none_or(|v| is(values.get(i).and_then(Option::as_ref), v))
                    })
                })
            };
            keys.iter().zip(&values).map(|(k, v)| whole(has(k, v))).collect()
        }
        Test::Building(None) => vec![Some(Vec::new()); columns.rows()?],
        Test::Building(Some(class)) => {
            columns.texts("class")?.iter().map(|c| whole(is(c.as_ref(), class))).collect()
        }
        Test::Category(wanted) => {
            let one_of = |c: Option<&ByteArray>| wanted.iter().any(|w| is(c, w));
            let basic = columns.texts(CATEGORY)?;
            let all = columns.text_lists(CATEGORIES)?;
            let rows = basic.iter().zip(&all);
            rows.map(|(b, all)| whole(one_of(b.as_ref()) || all.iter().any(|c| one_of(c.as_ref())))).collect()
        }
        Test::Way(way) => ways(columns, way)?,
    })
}

type Flags = (Vec<Vec<Vec<ByteArray>>>, Vec<Vec<Vec<f64>>>);

fn ways(columns: &Columns, way: &Way) -> Result<Vec<Option<Vec<[f64; 2]>>>, AdapterError> {
    let subtypes = columns.texts("subtype")?;
    let classes = if way.classes.is_empty() { None } else { Some(columns.texts("class")?) };
    let subclasses = way.subclass.map(|_| columns.texts("subclass")).transpose()?;
    let mut flags: HashMap<&str, Flags> = HashMap::new();
    if way.flag.is_some() || !way.without.is_empty() {
        for subtype in &way.subtypes {
            if let Some([values, between]) = flag_columns(subtype) {
                flags.insert(subtype, (columns.nested_texts(values)?, columns.nested_numbers(between)?));
            }
        }
    }
    let one = |i: usize| {
        let subtype = way.subtypes.iter().find(|s| is(subtypes[i].as_ref(), s))?;
        if let Some(classes) = &classes
            && !way.classes.iter().any(|c| is(classes[i].as_ref(), c))
        {
            return None;
        }
        if let (Some(subclasses), Some(want)) = (&subclasses, way.subclass)
            && !is(subclasses[i].as_ref(), want)
        {
            return None;
        }
        let Some((values, between)) = flags.get(subtype) else { return Some(Vec::new()) };
        let mut spans = Vec::new();
        for (entry, values) in values[i].iter().enumerate() {
            let span = match between[i].get(entry).map(Vec::as_slice) {
                Some([from, to]) => Some([*from, *to]),
                _ => None,
            };
            let has = |flag: &str| values.iter().any(|v| is(Some(v), flag));
            if span.is_none() && way.without.iter().any(|f| has(f)) {
                return None;
            }
            if way.flag.is_some_and(has) {
                spans.push(span.unwrap_or([0.0, 1.0]));
            }
        }
        (way.flag.is_none() || !spans.is_empty()).then_some(spans)
    };
    Ok((0..subtypes.len()).map(one).collect())
}

type Matches = (Vec<u32>, HashMap<u32, Vec<[f64; 2]>>);

/// The rows of a row group that answer any of the routes.
fn matching(columns: &Columns, routes: &[&Route]) -> Result<Matches, AdapterError> {
    let mut found: BTreeMap<u32, Vec<[f64; 2]>> = BTreeMap::new();
    for route in routes {
        let rows = test(columns, &route.test)?;
        let names = route.name.as_ref().map(|_| columns.texts(NAME)).transpose()?;
        for (i, spans) in (0_u32..).zip(rows) {
            let Some(spans) = spans else { continue };
            if let (Some(names), Some(want)) = (&names, &route.name) {
                let name = names[i as usize].as_ref();
                if name.is_none() || want.as_ref().is_some_and(|w| !is(name, w)) {
                    continue;
                }
            }
            found.insert(i, spans);
        }
    }
    let rows = found.keys().copied().collect();
    Ok((rows, found.into_iter().filter(|(_, s)| !s.is_empty()).collect()))
}

/// Runs jobs side by side, a few at a time, in no particular order.
async fn all<T, F>(jobs: Vec<F>) -> Result<Vec<T>, AdapterError>
where
    F: Future<Output = Result<T, AdapterError>>,
{
    futures::stream::iter(jobs).buffer_unordered(PARALLEL).try_collect().await
}

async fn attributes(source: &Source<'_>, q: &Question) -> Result<Vec<Side>, AdapterError> {
    let mut sides: Vec<Side> = q
        .filters
        .iter()
        .enumerate()
        .map(|(i, f)| Side {
            within_m: if i == 0 { 0.0 } else { f.within_m },
            chain: i == 0
                && q.min_length_m.is_some()
                && f.routes.iter().any(|r| matches!(&r.test, Test::Way(w) if w.flag.is_some())),
            groups: Vec::new(),
        })
        .collect();
    let filters: Arc<[Filter]> = q.filters.clone().into();
    let mut tables: Vec<Table> = q.filters.iter().flat_map(|f| &f.routes).map(|r| r.table).collect();
    tables.sort_unstable();
    tables.dedup();
    let mut jobs = Vec::new();
    let mut parts = Vec::new();
    for table in tables {
        let users: Vec<(usize, f64)> = (0..sides.len())
            .filter(|i| q.filters[*i].routes.iter().any(|r| r.table == table))
            .map(|i| (i, sides[i].within_m))
            .collect();
        let near = |rect: &Rect, m: f64| q.region.touches(&if m > 0.0 { rect.grown(m) } else { *rect });
        let objects = source.files(&q.release, table.path()).await?;
        let files = open(source, objects, |rect| users.iter().any(|(_, m)| near(rect, *m))).await?;
        for file in files {
            for index in 0..file.meta.num_row_groups() {
                let bounds = group_bounds(file.meta.row_group(index))?;
                let users: Vec<usize> =
                    users.iter().filter(|(_, m)| near(&bounds, *m)).map(|(i, _)| *i).collect();
                if !users.is_empty() {
                    let routes: Vec<&Route> =
                        users.iter().flat_map(|i| &filters[*i].routes).filter(|r| r.table == table).collect();
                    let names = columns_of(&routes);
                    for (object, range) in cost(&file, index, &names)? {
                        parts.push((object.clone(), range));
                    }
                    jobs.push((table, file.clone(), index, bounds, users, names));
                }
            }
        }
    }
    source.afford(parts.iter().map(|(o, r)| (o, r.clone())), "what each feature is")?;
    let jobs = jobs.into_iter().map(|(table, file, index, bounds, users, names)| {
        let filters = filters.clone();
        async move {
            let columns = fetch(source, &file, index, &names).await?;
            blocking(move || {
                let mut out = Vec::new();
                for user in users {
                    let routes: Vec<&Route> =
                        filters[user].routes.iter().filter(|r| r.table == table).collect();
                    let (matches, spans) = matching(&columns, &routes)?;
                    if !matches.is_empty() {
                        let (file, rows) = (file.clone(), Vec::new());
                        out.push((user, Group { file, table, index, bounds, matches, spans, rows }));
                    }
                }
                Ok::<_, AdapterError>(out)
            })
            .await
        }
    });
    for (user, group) in all(jobs.collect()).await?.into_iter().flatten() {
        sides[user].groups.push(group);
    }
    let matches: usize = sides.iter().flat_map(|s| &s.groups).map(|g| g.matches.len()).sum();
    if matches > MAX_MATCHES {
        return Err(AdapterError::invalid_input(format!(
            "{matches} features match before their places are compared; search a smaller area, or name a rarer \
             feature"
        )));
    }
    Ok(sides)
}

// ---------- step 3: boxes ----------

/// Drops row groups with nothing of another side near them.
fn thin_groups(sides: &mut [Side]) {
    let Some((main, others)) = sides.split_first_mut() else { return };
    for _ in 0..2 {
        for other in &mut *others {
            let tree = Tree::new(other.groups.iter().map(|g| g.bounds));
            main.groups.retain(|g| tree.any(&g.bounds.grown(other.within_m)));
            let tree = Tree::new(main.groups.iter().map(|g| g.bounds));
            other.groups.retain(|g| tree.any(&g.bounds.grown(other.within_m)));
        }
    }
}

/// Reads the boxes of a side's rows and keeps those near the area and near one of `against`.
async fn boxes(
    source: &Source<'_>,
    side: &mut Side,
    region: &Arc<Region>,
    against: Option<(Arc<Tree>, f64)>,
) -> Result<(), AdapterError> {
    let mut parts = Vec::new();
    for g in &side.groups {
        parts.extend(cost(&g.file, g.index, &BOUNDS)?);
    }
    source.afford(parts, "where each feature is")?;
    let (within_m, chain) = (side.within_m, side.chain);
    let jobs = std::mem::take(&mut side.groups).into_iter().map(|mut group| {
        let (region, against) = (region.clone(), against.clone());
        async move {
            let columns = fetch(source, &group.file, group.index, &BOUNDS).await?;
            blocking(move || {
                let rects = columns.rects()?;
                for index in std::mem::take(&mut group.matches) {
                    let rect = rects[index as usize];
                    let near = if within_m > 0.0 { rect.grown(within_m) } else { rect };
                    let live = region.touches(&near)
                        && against.as_ref().is_none_or(|(tree, m)| tree.any(&rect.grown(*m)));
                    if live || chain {
                        let spans = group.spans.remove(&index).unwrap_or_default();
                        group.rows.push(Row { index, rect, spans, shape: None, live });
                    }
                }
                Ok::<_, AdapterError>(group)
            })
            .await
        }
    });
    side.groups = all(jobs.collect()).await?;
    side.retain(|_| true);
    if side.rows().count() > MAX_ROWS {
        return Err(AdapterError::invalid_input(format!(
            "more than {MAX_ROWS} features may lie near each other here; search a smaller area, name a rarer \
             feature, or ask for a shorter distance"
        )));
    }
    Ok(())
}

fn tree_of(side: &Side) -> Arc<Tree> {
    Arc::new(Tree::new(side.live().map(|r| r.rect)))
}

async fn all_boxes(
    source: &Source<'_>,
    sides: &mut [Side],
    region: &Arc<Region>,
) -> Result<(), AdapterError> {
    let count = |s: &Side| s.groups.iter().map(|g| g.matches.len()).sum::<usize>();
    // The rarest side first, then the feature looked for, then the rest: each only near the last.
    let first = (0..sides.len()).min_by_key(|i| count(&sides[*i])).unwrap_or(0);
    boxes(source, &mut sides[first], region, None).await?;
    if first != 0 {
        let against = (tree_of(&sides[first]), sides[first].within_m);
        boxes(source, &mut sides[0], region, Some(against)).await?;
    }
    for i in (1..sides.len()).filter(|i| *i != first) {
        let against = (tree_of(&sides[0]), sides[i].within_m);
        boxes(source, &mut sides[i], region, Some(against)).await?;
    }
    for i in 1..sides.len() {
        let (tree, m) = (tree_of(&sides[i]), sides[i].within_m);
        sides[0].retain(|r| tree.any(&r.rect.grown(m)));
    }
    for i in 1..sides.len() {
        let (tree, m) = (tree_of(&sides[0]), sides[i].within_m);
        sides[i].retain(|r| tree.any(&r.rect.grown(m)));
    }
    Ok(())
}

// ---------- step 4: geometries ----------

async fn shapes(source: &Source<'_>, side: &mut Side) -> Result<usize, AdapterError> {
    let mut parts = Vec::new();
    for g in &side.groups {
        parts.extend(cost(&g.file, g.index, &["geometry"])?);
    }
    source.afford(parts, "the course of each feature")?;
    let jobs = std::mem::take(&mut side.groups).into_iter().map(|mut group| async move {
        let columns = fetch(source, &group.file, group.index, &["geometry"]).await?;
        blocking(move || {
            let raw = columns.texts("geometry")?;
            let mut unread = 0;
            group.rows.retain_mut(|row| {
                row.shape = raw[row.index as usize].as_ref().and_then(|g| shape::wkb(g.data()));
                unread += usize::from(row.shape.is_none());
                row.shape.is_some()
            });
            Ok::<_, AdapterError>((group, unread))
        })
        .await
    });
    let mut unread = 0;
    for (group, n) in all(jobs.collect()).await? {
        side.groups.push(group);
        unread += n;
    }
    side.retain(|_| true);
    Ok(unread)
}

fn index_of(side: &Side) -> Index<'_> {
    Index::new(side.live().filter_map(|r| r.shape.as_ref()))
}

/// Reads every side's geometries, the smallest first, and thins out the rest by each.
async fn all_shapes(
    ctx: &dyn RunContext,
    source: &Source<'_>,
    mut sides: Vec<Side>,
) -> Result<(Vec<Side>, usize), AdapterError> {
    let bytes = |s: &Side| -> Result<u64, AdapterError> {
        let mut sum = 0;
        for g in &s.groups {
            sum += cost(&g.file, g.index, &["geometry"])?.iter().map(|(_, r)| r.end - r.start).sum::<u64>();
        }
        Ok(sum)
    };
    let mut open: Vec<usize> = (0..sides.len()).collect();
    let mut unread = 0;
    while !open.is_empty() {
        let mut next = None;
        for i in &open {
            // Once one side is read, the feature looked for is next: all others hang on it.
            let rank = (open.len() < sides.len() && *i != 0, bytes(&sides[*i])?);
            if next.is_none_or(|(best, _)| rank < best) {
                next = Some((rank, *i));
            }
        }
        let Some(((_, size), i)) = next else { break };
        open.retain(|o| *o != i);
        let done = sides.len() - open.len();
        #[allow(clippy::cast_precision_loss)] // at most six
        let pct = 35.0 + 45.0 * (done - 1) as f64 / sides.len() as f64;
        let what = format!("reading geometries ({done} of {}, {} MB)", sides.len(), megabytes(size));
        ctx.progress(pct, &what).await?;
        unread += shapes(source, &mut sides[i]).await?;
        let rest = open.clone();
        sides = blocking(move || {
            // The sides that hang on this one, taken out while its index lives.
            let mut read =
                std::mem::replace(&mut sides[i], Side { within_m: 0.0, chain: false, groups: Vec::new() });
            {
                let index = index_of(&read);
                for (o, other) in sides.iter_mut().enumerate() {
                    let linked = if i == 0 { o != 0 && rest.contains(&o) } else { o == 0 };
                    if linked {
                        let m = if i == 0 { other.within_m } else { read.within_m };
                        other.retain(|r| index.may_reach(&r.rect, m));
                    }
                }
            }
            std::mem::swap(&mut sides[i], &mut read);
            sides
        })
        .await;
        if sides.iter().any(|s| s.groups.is_empty()) {
            break;
        }
    }
    Ok((sides, unread))
}

/// A place in `sides`: the side, its group and the row in it.
type At = (usize, usize, usize);

struct Found {
    at: Point,
    spots: Vec<Point>,
    length_m: Option<f64>,
    /// How near the others are, the furthest of them as a share of what is allowed.
    share: f64,
    row: At,
    beside: Vec<(f64, Point, At)>,
    also: usize,
}

/// How far each stretch goes on: bridges and tunnels are cut wherever a segment or a tag ends, so
/// stretches that meet end to end count as one. Where three meet, a junction, they don't.
fn chained(stretches: &[Vec<Point>]) -> Vec<f64> {
    #[allow(clippy::cast_possible_truncation)] // degrees
    let key = |p: &Point| ((p[0] * 1e7).round() as i64, (p[1] * 1e7).round() as i64);
    let mut ends: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, s) in stretches.iter().enumerate() {
        if let (Some(a), Some(b)) = (s.first(), s.last()) {
            ends.entry(key(a)).or_default().push(i);
            ends.entry(key(b)).or_default().push(i);
        }
    }
    let mut leader: Vec<usize> = (0..stretches.len()).collect();
    fn root(leader: &mut [usize], mut i: usize) -> usize {
        while leader[i] != i {
            leader[i] = leader[leader[i]];
            i = leader[i];
        }
        i
    }
    for meet in ends.values() {
        if let [a, b] = meet[..] {
            let (a, b) = (root(&mut leader, a), root(&mut leader, b));
            leader[a] = b;
        }
    }
    let mut sums = vec![0.0; stretches.len()];
    let roots: Vec<usize> = (0..stretches.len()).map(|i| root(&mut leader, i)).collect();
    for (s, r) in stretches.iter().zip(&roots) {
        sums[*r] += shape::length_m(s);
    }
    roots.into_iter().map(|r| sums[r]).collect()
}

/// The stretches of a line that match.
fn stretches(row: &Row) -> Vec<Vec<Point>> {
    let Some(shape) = &row.shape else { return Vec::new() };
    if row.spans.is_empty() {
        return shape.parts.clone();
    }
    let cut = |part: &Vec<Point>| {
        let part = part.clone();
        row.spans.clone().into_iter().map(move |[a, b]| shape::stretch(&part, a, b))
    };
    shape.parts.iter().flat_map(cut).filter(|s| s.len() > 1).collect()
}

/// Every place where a feature looked for has all the others near it, best first; and whether the
/// places cover all of each feature that matches.
fn meet(sides: &[Side], q: &Question) -> (Vec<Found>, bool) {
    let Some((main, others)) = sides.split_first() else { return (Vec::new(), true) };
    let mut indexes = Vec::new();
    for (i, side) in others.iter().enumerate() {
        let rows = side.groups.iter().enumerate().flat_map(|(g, group)| {
            group
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.live && r.shape.is_some())
                .map(move |(r, _)| (g, r))
        });
        indexes.push((index_of(side), side.within_m, rows.map(|(g, r)| (i + 1, g, r)).collect::<Vec<At>>()));
    }
    // One place: near all the others, or nothing.
    let place = |shape: &Shape, middle: Option<Point>| {
        let mut beside = Vec::new();
        let (mut at, mut share) = (None, 0.0_f64);
        for (index, within_m, rows) in &indexes {
            let near = index.nearest(shape, *within_m)?;
            at = at.or(Some(near.here));
            share = share.max(near.distance_m / within_m);
            beside.push((near.distance_m, near.there, rows[near.feature as usize]));
        }
        let at = at.or(middle)?;
        q.region.contains(at).then_some((at, share, beside))
    };

    // Lengths first, with the rows kept aside.
    let mut lines: Vec<(At, bool, Vec<Point>)> = Vec::new();
    let mut found = Vec::new();
    let mut whole = true;
    let long_enough = |m: f64| q.min_length_m.is_none_or(|min| m >= min);
    let reach = q.filters[0].within_m;
    for (g, group) in main.groups.iter().enumerate() {
        for (r, row) in group.rows.iter().enumerate() {
            let (Some(shape), at) = (&row.shape, (0, g, r)) else { continue };
            match shape.kind {
                Kind::Lines => lines.extend(stretches(row).into_iter().map(|s| (at, row.live, s))),
                _ if !row.live => {}
                Kind::Points if q.min_length_m.is_some() => {}
                Kind::Points => {
                    for p in shape.parts.iter().flatten() {
                        let one = Shape { kind: Kind::Points, parts: vec![vec![*p]] };
                        if let Some((_, share, beside)) = place(&one, Some(*p)) {
                            let (at, spots, length_m) = (*p, vec![*p], None);
                            found.push(Found { at, spots, length_m, share, row: (0, g, r), beside, also: 0 });
                        }
                    }
                }
                Kind::Area => {
                    let extent = shape::extent_m(&shape.parts);
                    let middle = shape::inner_point(&shape.parts);
                    if long_enough(extent)
                        && let Some((spot, share, beside)) = place(shape, middle)
                    {
                        whole &= extent / 2.0 <= reach;
                        let (spots, length_m) = (vec![spot], Some(extent));
                        found.push(Found { at: spot, spots, length_m, share, row: at, beside, also: 0 });
                    }
                }
            }
        }
    }
    let lengths: Vec<f64> = if main.chain {
        chained(&lines.iter().map(|(.., s)| s.clone()).collect::<Vec<_>>())
    } else {
        lines.iter().map(|(.., s)| shape::length_m(s)).collect()
    };
    for ((row, live, line), length) in lines.into_iter().zip(lengths) {
        if !live || !long_enough(length) {
            continue;
        }
        let one = |points: Vec<Point>| Shape { kind: Kind::Lines, parts: vec![points] };
        let length_m = Some(length);
        if indexes.is_empty() {
            whole &= shape::length_m(&line) / 2.0 <= reach;
            if let Some((at, share, beside)) = place(&one(line.clone()), shape::middle(&line)) {
                found.push(Found { at, spots: vec![at], length_m, share, row, beside, also: 0 });
            }
            continue;
        }
        // Pieces one after another that all match are one hit, shown at its best place.
        let mut run: Option<Found> = None;
        for piece in shape::pieces(&line, q.piece_m) {
            let Some((at, share, beside)) = place(&one(piece), None) else {
                found.extend(run.take());
                continue;
            };
            match &mut run {
                Some(run) => {
                    run.spots.push(at);
                    if share < run.share {
                        (run.at, run.share, run.beside) = (at, share, beside);
                    }
                }
                None => run = Some(Found { at, spots: vec![at], length_m, share, row, beside, also: 0 }),
            }
        }
        found.extend(run);
    }
    found.sort_by(|a, b| {
        a.share
            .total_cmp(&b.share)
            .then_with(|| b.length_m.unwrap_or(0.0).total_cmp(&a.length_m.unwrap_or(0.0)))
            .then_with(|| a.at[0].total_cmp(&b.at[0]))
            .then_with(|| a.at[1].total_cmp(&b.at[1]))
    });
    (folded(found, SAME_M.min(reach)), whole)
}

/// Hits in order, those within `metres` of a better one folded into it.
fn folded(found: Vec<Found>, metres: f64) -> Vec<Found> {
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut out: Vec<Found> = Vec::new();
    // Cells at least as wide as the distance, whatever the latitude.
    let size = metres / 110_500.0;
    #[allow(clippy::cast_possible_truncation)]
    let row_of = |lat: f64| (lat / size).floor() as i64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let column_of = |lon: f64, row: i64| {
        let furthest = ((row.abs() + 1) as f64 * size).min(89.9).to_radians().cos();
        (lon * furthest / size).floor() as i64
    };
    for hit in found {
        let row = row_of(hit.at[1]);
        let near = (row - 1..=row + 1)
            .flat_map(|r| (-1..=1).map(move |c| (r, column_of(hit.at[0], r) + c)))
            .filter_map(|cell| cells.get(&cell))
            .flatten()
            .find(|i| shape::distance_m(out[**i].at, hit.at) <= metres)
            .copied();
        if let Some(i) = near {
            out[i].also += 1;
            // A stretch of several places may go further than the better hit's.
            if hit.spots.len() > 1 {
                out[i].spots.extend(hit.spots);
            }
        } else {
            cells.entry((row, column_of(hit.at[0], row))).or_default().push(out.len());
            out.push(hit);
        }
    }
    out
}

// ---------- step 5: names ----------

/// `way/123` from a source's record `w123@4`.
fn osm_id(record: &str) -> Option<String> {
    let kind = match record.as_bytes().first()? {
        b'n' => "node",
        b'w' => "way",
        b'r' => "relation",
        _ => return None,
    };
    let id = record[1..].split('@').next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{kind}/{id}"))
}

fn label_columns(table: Table) -> Vec<&'static str> {
    let mut out = vec![NAME, table.kind_column(), RECORD, DATASET];
    if table == Table::Segment {
        out.push(RECORD_BETWEEN);
    }
    out
}

/// Names of the rows wanted from one row group, each with the stretch its hit lies on.
fn labels(
    columns: &Columns,
    table: Table,
    wanted: &[(u32, Vec<[f64; 2]>)],
) -> Result<Vec<Label>, AdapterError> {
    let text = |v: Option<&ByteArray>| v.and_then(|v| v.as_utf8().ok()).map(str::to_owned);
    let (names, kinds) = (columns.texts(NAME)?, columns.texts(table.kind_column())?);
    let (records, datasets) = (columns.text_lists(RECORD)?, columns.text_lists(DATASET)?);
    let between = if table == Table::Segment { Some(columns.nested_numbers(RECORD_BETWEEN)?) } else { None };
    let one = |(row, spans): &(u32, Vec<[f64; 2]>)| {
        let i = *row as usize;
        // A segment may be made of several ways; the one the stretch lies on is meant.
        let middle = spans.first().map_or(0.5, |[a, b]| f64::midpoint(*a, *b));
        let covers = |k: usize| match between.as_ref().and_then(|b| b[i].get(k)).map(Vec::as_slice) {
            Some([a, b]) => (*a..=*b).contains(&middle),
            _ => true,
        };
        let ours: Vec<usize> = (0..records[i].len())
            .filter(|k| is(datasets[i].get(*k).and_then(Option::as_ref), "OpenStreetMap"))
            .collect();
        // Beside its ways a segment names the routes that run over it, which are relations.
        let way = |k: &&usize| {
            table != Table::Segment || records[i][**k].as_ref().is_some_and(|r| r.data().starts_with(b"w"))
        };
        let best = ours.iter().filter(way).find(|k| covers(**k)).or(ours.iter().find(way));
        Label {
            table: table.name().to_owned(),
            kind: text(kinds[i].as_ref()),
            name: text(names[i].as_ref()),
            osm: best.and_then(|k| osm_id(&text(records[i][*k].as_ref())?)),
        }
    };
    Ok(wanted.iter().map(one).collect())
}

async fn all_labels(
    source: &Source<'_>,
    sides: &[Side],
    rows: Vec<At>,
) -> Result<HashMap<At, Label>, AdapterError> {
    let mut groups: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (side, group, row) in rows {
        let rows = groups.entry((side, group)).or_default();
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    let mut parts = Vec::new();
    for (side, group) in groups.keys() {
        let g = &sides[*side].groups[*group];
        parts.extend(cost(&g.file, g.index, &label_columns(g.table))?);
    }
    source.afford(parts, "names")?;
    let jobs = groups.into_iter().map(|((side, group), rows)| {
        let g = &sides[side].groups[group];
        let wanted: Vec<_> = rows.iter().map(|r| (g.rows[*r].index, g.rows[*r].spans.clone())).collect();
        let table = g.table;
        async move {
            let columns = fetch(source, &g.file, g.index, &label_columns(table)).await?;
            let labels = blocking(move || labels(&columns, table, &wanted)).await?;
            Ok::<_, AdapterError>(rows.into_iter().map(|r| (side, group, r)).zip(labels).collect::<Vec<_>>())
        }
    });
    Ok(all(jobs.collect()).await?.into_iter().flatten().collect())
}

// ---------- the whole ----------

/// Answers the question.
pub async fn run(ctx: &dyn RunContext, source: &Source<'_>, q: Question) -> Result<Answer, AdapterError> {
    ctx.progress(5.0, "finding the kinds of feature asked for").await?;
    let mut sides = attributes(source, &q).await?;
    let counts: Vec<usize> = sides.iter().map(|s| s.groups.iter().map(|g| g.matches.len()).sum()).collect();
    ctx.log().info("overture.matches", &[("rows", json!(counts))]);
    let mut notes = Vec::new();
    // Nothing of one kind: no need to look where the others are.
    if let Some(i) = counts.iter().position(|n| *n == 0) {
        notes.push(match i {
            0 => "no such feature in the area".to_owned(),
            i => format!("nothing in the area matches co_occurs[{}]", i - 1),
        });
        return Ok(Answer { whole: true, notes, ..Answer::default() });
    }
    thin_groups(&mut sides);
    ctx.progress(20.0, "comparing where they are").await?;
    let q = Arc::new(q);
    let region = Arc::new(
        Region::new(q.region.polygons.clone())
            .ok_or_else(|| AdapterError::invalid_input("the area to search is empty"))?,
    );
    all_boxes(source, &mut sides, &region).await?;
    let left: Vec<usize> = sides.iter().map(|s| s.live().count()).collect();
    ctx.log().info("overture.near", &[("rows", json!(left))]);
    if left.contains(&0) {
        return Ok(Answer { whole: true, notes, ..Answer::default() });
    }
    let (sides, unread) = all_shapes(ctx, source, sides).await?;
    if unread > 0 {
        notes.push(format!("{unread} features with an unreadable geometry left out"));
    }
    ctx.progress(82.0, "measuring distances").await?;
    let question = q.clone();
    let (sides, found, whole) = blocking(move || {
        let (found, whole) = if sides.iter().any(|s| s.groups.is_empty()) {
            (Vec::new(), true)
        } else {
            meet(&sides, &question)
        };
        (sides, found, whole)
    })
    .await;

    ctx.progress(90.0, "reading names").await?;
    let listed = found.len().min(q.max_results);
    let mut rows: Vec<At> = Vec::new();
    for f in &found[..listed] {
        rows.push(f.row);
        rows.extend(f.beside.iter().map(|(.., row)| *row));
    }
    let names = match all_labels(source, &sides, rows).await {
        Ok(names) => names,
        // The hits are found; a cap reached at the very end costs their names, not the hits.
        Err(e) if e.class == heimdall_adapter_sdk::ErrorClass::InvalidInput => {
            notes.push("names left out: the cap on map files read was reached".to_owned());
            HashMap::new()
        }
        Err(e) => return Err(e),
    };
    let label = |at: &At| {
        let table = sides[at.0].groups[at.1].table.name().to_owned();
        names.get(at).cloned().unwrap_or(Label { table, ..Label::default() })
    };
    let total = found.len();
    let mut answer = Answer { total, whole: whole && unread == 0, notes, ..Answer::default() };
    let mut spots = 0;
    for (i, f) in found.into_iter().enumerate() {
        spots += f.spots.len();
        if i >= listed {
            answer.more.extend(f.spots);
            continue;
        }
        let beside = f.beside.iter().enumerate().map(|(filter, (distance_m, at, row))| Beside {
            filter,
            distance_m: *distance_m,
            at: *at,
            label: label(row),
        });
        answer.hits.push(Hit {
            at: f.at,
            length_m: f.length_m,
            beside: beside.collect(),
            also: f.also,
            label: label(&f.row),
            spots: f.spots,
        });
    }
    answer.whole &= spots <= MAX_SPOTS;
    Ok(answer)
}
