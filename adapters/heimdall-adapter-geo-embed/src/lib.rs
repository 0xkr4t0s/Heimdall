//! `geo_embed` (W1.11, GEO-027, 13 §6.6, ADR-0037): places in an area that look like a picked patch
//! from above, or that changed between two years.
//!
//! The AlphaEarth Foundations dataset gives every 10 m of land 64 numbers a year that sum up what a
//! year of satellite passes saw there; two places that look alike from above have numbers that point
//! the same way. A run finds the files that cover the area in the source's index ([`index`]), reads
//! the tiles it needs by range request ([`fetch`], [`cog`]), lays them on one grid ([`plan`], [`utm`]),
//! scores every cell ([`score`]) and captures the scores as a see-through heat layer ([`render`]). The
//! best places are results. No model runs here, no account is needed, and all the source sees is which
//! files and parts are read. Nothing is written to the graph.

pub mod cog;
pub mod fetch;
pub mod index;
pub mod input;
pub mod plan;
pub mod render;
pub mod score;
pub mod utm;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, RunContext, RunSummary, cancelled, emit_result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use cog::BANDS;
use fetch::{Part, Source, blocking};
use index::{Bounds, Found, Scene};
pub use input::{EmbedInput, Mode};
use plan::{File, Grid, Sampling, TileRef};
use score::{Cosine, Place, Spread};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// The words the dataset's licence (CC BY 4.0) asks for wherever its data is shown.
pub const ATTRIBUTION: &str =
    "The AlphaEarth Foundations Satellite Embedding dataset is produced by Google and Google DeepMind.";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_embed's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoEmbed {
    GeoEmbed
}

/// The index's footer is 21 KB; the files' heads are 88 KB.
const FOOTER_BYTES: usize = 64 << 10;
const HEAD_BYTES: usize = 128 << 10;
/// Requests under way at once.
const PARALLEL: usize = 8;
/// Parts of a file closer than this are fetched as one.
const GAP: u64 = 4096;
/// Half the side of the box around the patch in which its files are looked for, degrees of latitude:
/// more than the largest patch.
const PATCH_REACH: f64 = 0.02;
/// The most cells a grid may have, about twice what the default nine tiles hold. A long thin area can
/// be small in square kilometres and still need a grid over half a zone.
const MAX_CELLS: usize = 20_000_000;

/// The heat layer: the adapter's first result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverheadLayer {
    pub mode: Mode,
    pub year: i64,
    pub compare_year: Option<i64>,
    /// The patch, for `similar`.
    pub patch_latitude: Option<f64>,
    pub patch_longitude: Option<f64>,
    /// Side of the squares compared: the size asked for, in whole cells.
    pub size_m: f64,
    pub resolution_m: f64,
    /// The heat layer (PNG evidence), to be laid on a map by its corners.
    pub heat_sha256: String,
    /// Longitude and latitude of the picture's top left, top right, bottom right and bottom left.
    pub corners: [[f64; 2]; 4],
    /// The score at which the colour starts, and the one at which it is darkest.
    pub scale: [f64; 2],
    /// Half of the area scores below this: what is ordinary here.
    pub median: f64,
    pub best: f64,
    /// Share of the area with data, percent.
    pub covered_pct: f64,
    pub places: i64,
    /// To be shown with the layer.
    pub attribution: String,
}

/// One of the best places.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverheadMatch {
    pub rank: i64,
    pub mode: Mode,
    pub latitude: f64,
    pub longitude: f64,
    /// `similar`: 1 looks the same, 0 unrelated. `change`: 0 looks the same in both years, higher is
    /// more changed.
    pub score: f64,
    /// Share of the area that scores lower, percent.
    pub percentile: f64,
    /// How much ground around it scores nearly as high (at least half way from the ordinary).
    pub area_km2: f64,
    pub size_m: f64,
    pub heat_sha256: String,
}

/// A config value as a whole number (an environment override arrives as text).
fn config_int(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .ok_or_else(|| AdapterError::not_configured(format!("geo_embed: {key} is not a whole number")))
}

fn config_text<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

/// Square kilometres between two meridians and two parallels.
pub fn area_km2(b: &Bounds) -> f64 {
    let band = b.north.to_radians().sin() - b.south.to_radians().sin();
    6371.0 * 6371.0 * band * (b.east - b.west).to_radians()
}

fn round(value: f64, digits: i32) -> f64 {
    let k = 10_f64.powi(digits);
    (value * k).round() / k
}

/// The box in which the patch's files are looked for.
fn patch_box(lon: f64, lat: f64) -> Bounds {
    let wide = PATCH_REACH / lat.to_radians().cos().max(0.05);
    Bounds { west: lon - wide, south: lat - PATCH_REACH, east: lon + wide, north: lat + PATCH_REACH }
}

// ---------- which files ----------

/// The files of `years` that touch one of `areas`, from the source's index.
async fn find(
    ctx: &dyn RunContext,
    source: &Source<'_>,
    years: &[i64],
    areas: &[Bounds],
) -> Result<Found, AdapterError> {
    let object = config_text(ctx, "index");
    let (mut tail, version) = source.part(object, Part::Tail(FOOTER_BYTES)).await?;
    let meta = loop {
        match index::footer(&tail)? {
            Ok(meta) => break meta,
            Err(length) => tail = source.part(object, Part::Tail(length)).await?.0,
        }
    };
    let mut found = Found::default();
    for group in index::groups(&meta, areas)? {
        let ranges = index::ranges(&meta, group)?;
        let columns = futures::stream::iter(ranges)
            .map(|range| source.range(object, &version, range))
            .buffered(PARALLEL)
            .try_collect()
            .await?;
        index::read(&meta, group, columns, years, areas, &mut found)?;
    }
    // In a fixed order, whatever the index's, so that a rerun reads and records alike.
    found.scenes.sort_by(|a, b| (a.year, &a.object).cmp(&(b.year, &b.object)));
    Ok(found)
}

async fn open(source: &Source<'_>, scene: Scene) -> Result<File, AdapterError> {
    let mut length = HEAD_BYTES;
    loop {
        let (head, version) = source.part(&scene.object, Part::Head(length)).await?;
        match cog::parse(&head) {
            Ok(cog) => return Ok(File { scene, cog, version }),
            Err(cog::HeadError::Short(n)) if n > length && head.len() == length => length = n,
            Err(cog::HeadError::Short(_)) => {
                return Err(AdapterError::parse_error("satellite embedding file: it ends within its head"));
            }
            Err(cog::HeadError::Bad(e)) => return Err(e),
        }
    }
}

// ---------- the grids ----------

/// What a run compares: grids and where their cells lie in the files.
struct Plan {
    grid: Grid,
    /// The area in `year`, and in `compare_year`.
    here: Sampling,
    then: Option<Sampling>,
    /// The patch's own cells.
    patch: Option<Sampling>,
    /// Cells within the area asked for (the grid is a little wider).
    inside: Vec<bool>,
    window: usize,
}

struct Search<'i> {
    input: &'i EmbedInput,
    area: Bounds,
    patch: Option<(f64, f64)>,
    max_tiles: usize,
}

impl Search<'_> {
    fn years(&self) -> Vec<i64> {
        std::iter::once(self.input.year).chain(self.input.compare_year).collect()
    }

    /// The grid at the cell size asked for, or at the finest whose tiles fit the budget.
    fn grid(&self, files: &[File]) -> Result<Grid, AdapterError> {
        let (lon, lat) =
            (f64::midpoint(self.area.west, self.area.east), f64::midpoint(self.area.south, self.area.north));
        let here = || files.iter().filter(|f| f.scene.year == self.input.year);
        let anchor = here()
            .find(|f| f.holds(lon, lat))
            .or_else(|| here().find(|f| f.scene.bounds.touches(&self.area)))
            .ok_or_else(|| AdapterError::parse_error("satellite embeddings: no file for the area"))?;
        let mut too_many = 0;
        for resolution in input::RESOLUTIONS {
            #[allow(clippy::cast_precision_loss)] // 10 to 320
            let cell = resolution as f64;
            if self.input.resolution_m.is_some_and(|asked| asked != resolution) {
                continue;
            }
            if !files.iter().all(|f| f.level(cell).is_some()) {
                continue;
            }
            let grid = Grid::over(&self.area, &anchor.scene, cell);
            // No cells at all: so far from the anchor's zone that its metres mean nothing.
            if !(1..=MAX_CELLS).contains(&grid.cols.saturating_mul(grid.rows)) {
                continue;
            }
            let tiles =
                self.years().into_iter().map(|y| plan::count_tiles(&grid, files, y, &self.area)).max();
            too_many = tiles.unwrap_or(0);
            if too_many <= self.max_tiles {
                return Ok(grid);
            }
        }
        Err(match self.input.resolution_m {
            Some(asked) if too_many > 0 => AdapterError::invalid_input(format!(
                "at {asked} m cells this area takes {too_many} tiles a year, more than {}: choose bigger cells or a smaller area",
                self.max_tiles
            )),
            Some(asked) => AdapterError::invalid_input(format!(
                "the area is too big or too long for {asked} m cells: choose bigger cells or a smaller area"
            )),
            None => AdapterError::invalid_input(
                "the area is too big or too long to be read, even at the coarsest cells",
            ),
        })
    }

    fn plan(&self, files: &[File]) -> Result<Plan, AdapterError> {
        let grid = self.grid(files)?;
        let input = self.input;
        let window = score::window(input.size_m, grid.resolution);
        let patch = match self.patch {
            None => None,
            Some((lon, lat)) => {
                let nowhere = || {
                    AdapterError::invalid_input(format!("there is no data at the patch in {}", input.year))
                };
                let home = files
                    .iter()
                    .find(|f| f.scene.year == input.year && f.holds(lon, lat))
                    .ok_or_else(nowhere)?;
                let square = Grid::around(lon, lat, &home.scene, grid.resolution, window);
                Some(Sampling::new(&square, files, input.year, &patch_box(lon, lat)))
            }
        };
        Ok(Plan {
            here: Sampling::new(&grid, files, input.year, &self.area),
            then: input.compare_year.map(|year| Sampling::new(&grid, files, year, &self.area)),
            patch,
            inside: (0..grid.cells())
                .map(|i| {
                    let (lon, lat) = grid.place(i);
                    self.area.contains(lon, lat)
                })
                .collect(),
            window,
            grid,
        })
    }
}

// ---------- reading and scoring ----------

/// One band of every tile, packed; None where a file has nothing there.
async fn read_band(
    source: &Source<'_>,
    files: &[File],
    tiles: &[TileRef],
    resolution: f64,
    band: usize,
) -> Result<Vec<Option<Bytes>>, AdapterError> {
    let mut wanted = Vec::new();
    for (i, t) in tiles.iter().enumerate() {
        if let Some(range) = files[t.file].level(resolution).and_then(|l| l.range(t.tile, band)) {
            wanted.push((t.file, range, i));
        }
    }
    wanted.sort_by_key(|(file, range, _)| (*file, range.start));
    let mut out = vec![None; tiles.len()];
    let mut rest = wanted.as_slice();
    while let Some((file, first, _)) = rest.first() {
        // Tiles side by side lie one behind the other in the file.
        let mut end = first.end;
        let near = rest.iter().take_while(|(f, r, _)| {
            let joins = f == file && r.start <= end + GAP;
            if joins {
                end = end.max(r.end);
            }
            joins
        });
        let (run, later) = rest.split_at(near.count());
        let File { scene, version, .. } = &files[*file];
        let bytes = source.range(&scene.object, version, first.start..end).await?;
        for (_, range, i) in run {
            let at = |n: u64| usize::try_from(n - first.start).unwrap_or(usize::MAX);
            out[*i] = Some(bytes.slice(at(range.start)..at(range.end)));
        }
        rest = later;
    }
    Ok(out)
}

/// The sums a run builds up, band by band.
struct Tally {
    plan: Plan,
    files: Vec<File>,
    tiles: Vec<TileRef>,
    cosine: Cosine,
    /// Cells with enough data around them to be scored; known after the first band.
    scored: Vec<bool>,
    /// A digest of everything read of each file, in reading order.
    digests: Vec<Sha256>,
}

impl Tally {
    fn new(plan: Plan, files: Vec<File>) -> Self {
        let mut tiles: Vec<TileRef> = [Some(&plan.here), plan.then.as_ref(), plan.patch.as_ref()]
            .into_iter()
            .flatten()
            .flat_map(|s| s.tiles.iter().copied())
            .collect();
        tiles.sort_unstable();
        tiles.dedup();
        let cells = plan.grid.cells();
        Self {
            cosine: if plan.then.is_some() { Cosine::to_grid(cells) } else { Cosine::to_patch(cells) },
            scored: Vec::new(),
            digests: vec![Sha256::new(); files.len()],
            plan,
            files,
            tiles,
        }
    }

    fn add(&mut self, band: usize, packed: &[Option<Bytes>]) -> Result<(), AdapterError> {
        let resolution = self.plan.grid.resolution;
        let mut unpacked: BTreeMap<TileRef, Vec<i8>> = BTreeMap::new();
        for (tile, raw) in self.tiles.iter().zip(packed) {
            let (Some(raw), Some(level)) = (raw, self.files[tile.file].level(resolution)) else { continue };
            self.digests[tile.file].update(raw);
            unpacked.insert(*tile, level.decode(raw)?);
        }
        let look = |t: TileRef| unpacked.get(&t).map(Vec::as_slice);
        let (cols, window) = (self.plan.grid.cols, self.plan.window);
        let Plan { here, then, patch, .. } = &self.plan;
        if band == 0 {
            // A pixel lacks all bands or none.
            let has = |s: &Sampling| -> Vec<bool> { s.band(look).map(|v| v != cog::NO_DATA).collect() };
            self.scored = score::covered(&has(here), cols, window);
            if let Some(then) = then {
                let other = score::covered(&has(then), cols, window);
                self.scored.iter_mut().zip(other).for_each(|(a, b)| *a &= b);
            }
            if patch.as_ref().is_some_and(|p| !has(p).contains(&true)) {
                return Err(AdapterError::invalid_input("there is no data at the patch (water or a gap)"));
            }
        }
        let sums = |s: &Sampling| {
            let mut out: Vec<i32> = s.band(look).map(score::weight).collect();
            score::box_sum(&mut out, cols, window);
            out
        };
        let one = sums(here);
        match (then, patch) {
            (Some(then), _) => self.cosine.add_grid(&one, &sums(then)),
            (None, Some(patch)) => {
                let sum = patch.band(look).map(|v| i64::from(score::weight(v))).sum();
                self.cosine.add_patch(sum, &one);
            }
            (None, None) => {}
        }
        Ok(())
    }

    /// What was read, for the evidence record.
    fn sources(&self, url: impl Fn(&str) -> String) -> Vec<Value> {
        let mut out = Vec::new();
        for (i, (file, digest)) in self.files.iter().zip(&self.digests).enumerate() {
            let tiles: Vec<usize> = self.tiles.iter().filter(|t| t.file == i).map(|t| t.tile).collect();
            if tiles.is_empty() {
                continue;
            }
            out.push(json!({
                "url": url(&file.scene.object),
                "year": file.scene.year,
                "etag": file.version.etag,
                "generation": file.version.generation,
                "md5": file.version.md5,
                "size": file.version.size,
                "tiles": tiles,
                "read_sha256": hex::encode(digest.clone().finalize()),
            }));
        }
        out
    }
}

// ---------- the run ----------

/// Everything up to the scores: the part of a run that waits on the source.
async fn score_area(
    ctx: &dyn RunContext,
    source: &Source<'_>,
    search: &Search<'_>,
) -> Result<Option<Tally>, AdapterError> {
    ctx.progress(1.0, "looking up the files").await?;
    let years = search.years();
    let mut areas = vec![search.area];
    areas.extend(search.patch.map(|(lon, lat)| patch_box(lon, lat)));
    let found = find(ctx, source, &years, &areas).await?;
    if let Some(year) = years.iter().find(|y| !found.years.is_empty() && !found.years.contains(y)) {
        let last = found.years.last().copied().unwrap_or(input::FIRST_YEAR);
        return Err(AdapterError::invalid_input(format!(
            "there are no embeddings for {year} yet; the last year is {last}"
        )));
    }
    let covers = |y: i64| found.scenes.iter().any(|s| s.year == y && s.bounds.touches(&search.area));
    if !years.iter().all(|y| covers(*y)) {
        return Ok(None);
    }
    let files: Vec<File> = futures::stream::iter(found.scenes)
        .map(|scene| open(source, scene))
        .buffered(PARALLEL)
        .try_collect()
        .await?;

    ctx.progress(4.0, "laying out the grid").await?;
    let (input, area, patch, max_tiles) = (search.input.clone(), search.area, search.patch, search.max_tiles);
    let (plan, files) = blocking(move || {
        let search = Search { input: &input, area, patch, max_tiles };
        search.plan(&files).map(|plan| (plan, files))
    })
    .await?;
    let mut tally = Tally::new(plan, files);
    let (files, tiles) = (tally.files.clone(), tally.tiles.clone());
    let resolution = tally.plan.grid.resolution;
    ctx.log().info("embed.plan", &[("tiles", json!(tiles.len())), ("resolution_m", json!(resolution))]);

    // Bands arrive in order: the sums are of rounded numbers, so another order would change the last digit.
    let mut bands = futures::stream::iter(0..BANDS)
        .map(|band| read_band(source, &files, &tiles, resolution, band))
        .buffered(PARALLEL);
    let mut band = 0;
    while let Some(packed) = bands.next().await {
        let packed = packed?;
        tally = blocking(move || tally.add(band, &packed).map(|()| tally)).await?;
        band += 1;
        if band % 8 == 0 {
            #[allow(clippy::cast_precision_loss)] // 64
            let done = 5.0 + 85.0 * band as f64 / BANDS as f64;
            ctx.progress(done, &format!("read {band} of {BANDS} bands at {resolution} m")).await?;
        }
    }
    Ok(Some(tally))
}

/// What is left once everything is read: the scores, the picture and the best places.
struct Outcome {
    grid: Grid,
    spread: Spread,
    best: Vec<Place>,
    heat: render::Heat,
    scale: [f64; 2],
    size_m: f64,
    covered_pct: f64,
}

#[allow(clippy::cast_precision_loss)] // cell counts
fn conclude(
    plan: Plan,
    cosine: Cosine,
    scored: &[bool],
    search: &Search<'_>,
) -> Result<Option<Outcome>, AdapterError> {
    let Plan { grid, inside, window, .. } = plan;
    let shown: Vec<bool> = scored.iter().zip(&inside).map(|(a, b)| *a && *b).collect();
    let mut scores = cosine.finish(&shown);
    if search.input.mode == Mode::Change {
        scores.iter_mut().for_each(|s| *s = 1.0 - *s);
    }
    let Some(spread) = Spread::new(&scores) else { return Ok(None) };
    let patch = search.patch.map(|(lon, lat)| grid.position(lon, lat));
    let most = usize::try_from(search.input.max_results).unwrap_or(1);
    let apart = (window as f64).max(3.0);
    #[allow(clippy::cast_possible_truncation)] // it was an f32
    let ordinary = spread.quantile(0.5) as f32;
    let best = score::places(&scores, grid.cols, ordinary, apart, patch, most);
    // The patch itself, when it is in the area, would set the scale by its perfect score.
    let top = best.first().map_or(spread.quantile(1.0), |p| f64::from(p.score));
    let low = spread.quantile(0.9).min(top);
    let scale = [round(low, 4), round(top, 4)];
    let heat = render::heat(&grid, &scores, &search.area, low, top)?;
    let cells = inside.iter().filter(|i| **i).count();
    Ok(Some(Outcome {
        best,
        covered_pct: round(100.0 * spread.cells() as f64 / cells as f64, 1),
        size_m: window as f64 * grid.resolution,
        spread,
        heat,
        scale,
        grid,
    }))
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoEmbed;

#[async_trait]
impl Adapter for GeoEmbed {
    type Input = EmbedInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: EmbedInput) -> Result<RunSummary, AdapterError> {
        let area = Bounds { west: input.west, south: input.south, east: input.east, north: input.north };
        let max_area = config_int(ctx, "max_area_km2")?;
        let size = area_km2(&area);
        #[allow(clippy::cast_precision_loss)]
        if size > max_area as f64 {
            return Err(AdapterError::invalid_input(format!(
                "the area is {size:.0} km², more than {max_area} km²: choose a smaller one"
            )));
        }
        let search = Search {
            area,
            patch: input.patch_longitude.zip(input.patch_latitude),
            max_tiles: usize::try_from(config_int(ctx, "max_tiles")?).unwrap_or(usize::MAX),
            input: &input,
        };
        let cache_bytes = config_int(ctx, "cache_mb")?.saturating_mul(1 << 20);
        let cache = if cache_bytes > 0 { Some(ctx.cache_dir()?) } else { None };
        let source = Source::new(ctx, config_text(ctx, "endpoint"), cache.clone());

        let read = tokio::select! {
            read = score_area(ctx, &source, &search) => read,
            () = ctx.cancelled().wait() => Err(cancelled()),
        };
        if let Some(dir) = cache
            && let Err(e) = blocking(move || fetch::trim(&dir, cache_bytes)).await
        {
            ctx.log().info("embed.cache_failed", &[("reason", json!(e.kind().to_string()))]);
        }
        let nothing = || RunSummary {
            message: "no satellite embeddings cover this area".to_owned(),
            results: 0,
            evidence: 0,
            tool_version: None,
        };
        let Some(tally) = read? else { return Ok(nothing()) };

        ctx.progress(92.0, "drawing the heat layer").await?;
        let sources = tally.sources(|object| source.url(object));
        let Tally { plan, cosine, scored, .. } = tally;
        let owned = input.clone();
        let (patch, max_tiles) = (search.patch, search.max_tiles);
        let outcome = blocking(move || {
            conclude(plan, cosine, &scored, &Search { input: &owned, area, patch, max_tiles })
        })
        .await?;
        let Some(outcome) = outcome else { return Ok(nothing()) };
        report(ctx, &input, &area, outcome, sources).await
    }
}

async fn report(
    ctx: &dyn RunContext,
    input: &EmbedInput,
    area: &Bounds,
    outcome: Outcome,
    sources: Vec<Value>,
) -> Result<RunSummary, AdapterError> {
    let Outcome { grid, spread, best, heat, scale, size_m, covered_pct } = outcome;
    let corners =
        [[area.west, area.north], [area.east, area.north], [area.east, area.south], [area.west, area.south]];
    let median = round(spread.quantile(0.5), 4);
    let cell_km2 = (grid.resolution / 1000.0).powi(2);
    #[allow(clippy::cast_precision_loss)] // cell counts
    let mut places: Vec<OverheadMatch> = (1..)
        .zip(&best)
        .map(|(rank, place)| {
            let (lon, lat) = grid.place(place.cell);
            OverheadMatch {
                rank,
                mode: input.mode,
                latitude: round(lat, 6),
                longitude: round(lon, 6),
                score: round(f64::from(place.score), 4),
                percentile: round(spread.percentile(place.score), 3),
                area_km2: round(place.cells as f64 * cell_km2, 4),
                size_m,
                heat_sha256: String::new(),
            }
        })
        .collect();

    let mut transform = Map::new();
    let listed: Vec<Value> =
        places.iter().map(|p| json!([p.rank, p.longitude, p.latitude, p.score])).collect();
    let record = json!({
        "op": "overhead_embedding",
        "tool": env!("CARGO_PKG_NAME"),
        "tool_version": env!("CARGO_PKG_VERSION"),
        "adapter_version": META.version,
        "input": input,
        "resolution_m": grid.resolution,
        "size_m": size_m,
        "scale": scale,
        "corners": corners,
        "projection": "EPSG:3857",
        "size": [heat.width, heat.height],
        "median": median,
        "places": listed,
        "sources": sources,
        "attribution": ATTRIBUTION,
        "license": "CC-BY-4.0",
    });
    if let Value::Object(record) = record {
        transform.extend(record);
    }
    let name = match (input.mode, input.compare_year) {
        (Mode::Change, Some(other)) => format!("overhead_change_{}_{other}.png", input.year),
        _ => format!("overhead_similar_{}.png", input.year),
    };
    let options = CaptureOptions {
        mime: Some("image/png".to_owned()),
        original_name: Some(name),
        transform: Some(transform),
        ..CaptureOptions::default()
    };
    let heat_sha256 = ctx.capture(heat.png.into(), options).await?.sha256.to_string();

    let layer = OverheadLayer {
        mode: input.mode,
        year: input.year,
        compare_year: input.compare_year,
        patch_latitude: input.patch_latitude,
        patch_longitude: input.patch_longitude,
        size_m,
        resolution_m: grid.resolution,
        heat_sha256: heat_sha256.clone(),
        corners,
        scale,
        median,
        best: scale[1],
        covered_pct,
        places: i64::try_from(places.len()).unwrap_or(i64::MAX),
        attribution: ATTRIBUTION.to_owned(),
    };
    emit_result(ctx, &layer).await?;
    for place in &mut places {
        place.heat_sha256.clone_from(&heat_sha256);
        emit_result(ctx, place).await?;
    }
    let what = match input.compare_year {
        Some(other) => format!("places that changed most between {other} and {}", input.year),
        None => format!("places most like the patch in {}", input.year),
    };
    let best = scale[1];
    let mut message = format!(
        "{} {what} (best {best:.2}, half the area below {median:.2}); {} m cells",
        places.len(),
        grid.resolution
    );
    if covered_pct < 99.0 {
        message.push_str(&format!("; {covered_pct}% of the area has data"));
    }
    Ok(RunSummary { message, results: layer.places + 1, evidence: 1, tool_version: None })
}
