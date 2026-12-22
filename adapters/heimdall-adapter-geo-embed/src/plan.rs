//! Where each cell of the search grid lies in which file: the grid, the cells' places in the files'
//! tiles, and how many tiles that takes.

use std::collections::BTreeMap;

use crate::cog::{Cog, Level, NO_DATA};
use crate::fetch::Version;
use crate::index::{Bounds, Scene};
use crate::utm::Utm;

/// A file with its head read.
#[derive(Debug, Clone)]
pub struct File {
    pub scene: Scene,
    pub cog: Cog,
    pub version: Version,
}

impl File {
    /// The copy of the file with cells of `resolution` metres.
    pub fn level(&self, resolution: f64) -> Option<&Level> {
        self.cog.levels.iter().find(|l| (l.resolution - resolution).abs() < 1e-6)
    }

    /// Whether the file is the one to read a place from. Neighbouring zones' files overlap; the index
    /// cuts them at the zone's edge, so exactly one zone claims each place.
    pub fn holds(&self, lon: f64, lat: f64) -> bool {
        if !self.scene.bounds.contains(lon, lat) {
            return false;
        }
        let (e, n) = self.scene.utm.forward(lon, lat);
        self.within(e, n)
    }

    fn within(&self, e: f64, n: f64) -> bool {
        let s = &self.scene;
        (s.west..s.east).contains(&e) && (s.south..s.north).contains(&n)
    }
}

/// A grid of square cells in a UTM zone, first row northernmost.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub utm: Utm,
    /// Easting of the first column's edge.
    pub west: f64,
    /// Northing of the first row's edge.
    pub north: f64,
    pub resolution: f64,
    pub cols: usize,
    pub rows: usize,
}

/// `value` down to a cell edge, counted from `anchor`.
fn snap(value: f64, anchor: f64, resolution: f64) -> f64 {
    anchor + ((value - anchor) / resolution).floor() * resolution
}

impl Grid {
    /// The grid over an area, its cells those of `anchor`'s pixels.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // both are small and positive
    pub fn over(area: &Bounds, anchor: &Scene, resolution: f64) -> Self {
        let (mut w, mut s, mut e, mut n) =
            (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        // The edges of the area are curves in UTM; 64 points along each find how far they bulge.
        for i in 0..=64 {
            let t = f64::from(i) / 64.0;
            let lon = area.west + t * (area.east - area.west);
            let lat = area.south + t * (area.north - area.south);
            for (lon, lat) in [(lon, area.south), (lon, area.north), (area.west, lat), (area.east, lat)] {
                let (x, y) = anchor.utm.forward(lon, lat);
                (w, s, e, n) = (w.min(x), s.min(y), e.max(x), n.max(y));
            }
        }
        let west = snap(w, anchor.west, resolution);
        let north = snap(n, anchor.south, resolution) + resolution;
        Self {
            utm: anchor.utm,
            west,
            north,
            resolution,
            cols: ((e - west) / resolution).ceil() as usize,
            rows: ((north - s) / resolution).ceil() as usize,
        }
    }

    /// The square of `window` × `window` cells around the cell that holds a place.
    #[allow(clippy::cast_precision_loss)]
    pub fn around(lon: f64, lat: f64, anchor: &Scene, resolution: f64, window: usize) -> Self {
        let (e, n) = anchor.utm.forward(lon, lat);
        let half = (window / 2) as f64 * resolution;
        Self {
            utm: anchor.utm,
            west: snap(e, anchor.west, resolution) - half,
            north: snap(n, anchor.south, resolution) + resolution + half,
            resolution,
            cols: window,
            rows: window,
        }
    }

    pub fn cells(&self) -> usize {
        self.cols * self.rows
    }

    /// The middle of a cell, metres.
    #[allow(clippy::cast_precision_loss)]
    fn middle(&self, col: usize, row: usize) -> (f64, f64) {
        (self.west + (col as f64 + 0.5) * self.resolution, self.north - (row as f64 + 0.5) * self.resolution)
    }

    /// Longitude and latitude of a cell's middle.
    pub fn place(&self, cell: usize) -> (f64, f64) {
        let (e, n) = self.middle(cell % self.cols, cell / self.cols);
        self.utm.inverse(e, n)
    }

    /// Column and row of a place, in cells and parts of cells from the first cell's middle.
    pub fn position(&self, lon: f64, lat: f64) -> (f64, f64) {
        let (e, n) = self.utm.forward(lon, lat);
        ((e - self.west) / self.resolution - 0.5, (self.north - n) / self.resolution - 0.5)
    }
}

/// A tile of one of the run's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TileRef {
    /// Position in the run's list of files.
    pub file: usize,
    pub tile: usize,
}

const NOWHERE: u16 = u16::MAX;

/// For every cell of a grid, the tile and the pixel in it.
#[derive(Debug, Clone)]
pub struct Sampling {
    pub tiles: Vec<TileRef>,
    slots: Vec<u16>,
    pixels: Vec<u32>,
}

/// The files a grid may lie in: those of one year that touch `area`, with their place in the run's list
/// and the copy to read.
struct Files<'f> {
    files: Vec<(usize, &'f File, &'f Level)>,
    /// Whether all are in the grid's zone. Only where zones meet does it take a cell's longitude to
    /// say which file it belongs to.
    one_zone: bool,
}

impl<'f> Files<'f> {
    fn new(grid: &Grid, files: &'f [File], year: i64, area: &Bounds) -> Self {
        let near =
            files.iter().enumerate().filter(|(_, f)| f.scene.year == year && f.scene.bounds.touches(area));
        let files: Vec<_> = near.filter_map(|(i, f)| Some((i, f, f.level(grid.resolution)?))).collect();
        let one_zone = files.iter().all(|(_, f, _)| f.scene.utm == grid.utm);
        Self { files, one_zone }
    }
}

/// The file and the place in it for a cell: file, tile, pixel in the tile.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked against the file's size
fn locate(grid: &Grid, files: &Files, col: usize, row: usize) -> Option<(TileRef, u32)> {
    let (e, n) = grid.middle(col, row);
    let lonlat = (!files.one_zone).then(|| grid.utm.inverse(e, n));
    files.files.iter().find_map(|(index, file, level)| {
        let (e, n) = match lonlat {
            None => (e, n),
            Some((lon, lat)) if file.scene.bounds.contains(lon, lat) => {
                if file.scene.utm == grid.utm {
                    (e, n)
                } else {
                    file.scene.utm.forward(lon, lat)
                }
            }
            Some(_) => return None,
        };
        if !file.within(e, n) {
            return None;
        }
        let (x0, y0) = file.cog.origin;
        let down = if file.cog.south_up { n - y0 } else { y0 - n };
        let (x, y) = (((e - x0) / level.resolution).floor(), (down / level.resolution).floor());
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        if x >= level.width || y >= level.height {
            return None;
        }
        let tile = (y / level.tile) * level.tiles_across() + x / level.tile;
        let pixel = (y % level.tile) * level.tile + x % level.tile;
        Some((TileRef { file: *index, tile }, u32::try_from(pixel).ok()?))
    })
}

/// How many tiles of a year's files a grid takes, found from every 32nd cell and the edges.
pub fn count_tiles(grid: &Grid, files: &[File], year: i64, area: &Bounds) -> usize {
    let files = Files::new(grid, files, year, area);
    let mut tiles = std::collections::BTreeSet::new();
    for row in (0..grid.rows).step_by(32).chain([grid.rows - 1]) {
        for col in (0..grid.cols).step_by(32).chain([grid.cols - 1]) {
            tiles.extend(locate(grid, &files, col, row).map(|(t, _)| t));
        }
    }
    tiles.len()
}

impl Sampling {
    pub fn new(grid: &Grid, files: &[File], year: i64, area: &Bounds) -> Self {
        let files = Files::new(grid, files, year, area);
        let mut slots = vec![NOWHERE; grid.cells()];
        let mut pixels = vec![0; grid.cells()];
        let mut seen: BTreeMap<TileRef, u16> = BTreeMap::new();
        for (i, (slot, pixel)) in slots.iter_mut().zip(&mut pixels).enumerate() {
            if let Some((tile, at)) = locate(grid, &files, i % grid.cols, i / grid.cols) {
                let next = u16::try_from(seen.len()).unwrap_or(NOWHERE);
                *slot = *seen.entry(tile).or_insert(next);
                *pixel = at;
            }
        }
        let mut tiles: Vec<(u16, TileRef)> = seen.into_iter().map(|(t, s)| (s, t)).collect();
        tiles.sort_unstable();
        Self { tiles: tiles.into_iter().map(|(_, t)| t).collect(), slots, pixels }
    }

    /// One band over the grid. `tiles` gives each of the run's tiles unpacked, None without data.
    pub fn band<'t>(&self, tiles: impl Fn(TileRef) -> Option<&'t [i8]>) -> impl Iterator<Item = i8> {
        let tiles: Vec<Option<&[i8]>> = self.tiles.iter().map(|t| tiles(*t)).collect();
        self.slots.iter().zip(&self.pixels).map(move |(slot, pixel)| {
            tiles.get(usize::from(*slot)).copied().flatten().map_or(NO_DATA, |t| t[*pixel as usize])
        })
    }
}
