//! Where the decoys of a place are (13 §8.2, ADR-0076).
//!
//! The first time a region is looked at, four points are drawn at random and one of them, also at
//! random, is the place: the other three say how far its decoys are. That is kept, so a place always
//! has the same decoys, and used for everything around it, so a whole view moves as one. Whoever sees
//! the four points can't tell which was the place, as each of them is as likely to have been drawn so.
//!
//! Another region gets a draw of its own: what gives the place away in one (a decoy in the desert, a
//! place known from elsewhere) says nothing about the next.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use heimdall_core::config::Settings;
use serde::{Deserialize, Serialize};

use crate::MapError;
use crate::basemap::MapPaths;
use crate::cover::{AREA_ZOOM, Moves};
use crate::streets::read_tile;

/// Squares along one side of the world.
const SIDE: i64 = 1 << AREA_ZOOM;
/// The four points are drawn from this many squares each way: up to some 1,000 km apart at 52° north.
const SPREAD: i64 = 6;
/// A square this close to one that was looked at belongs to its region.
const NEAR: i64 = 8;
/// How much the world map's tile of zoom 6 holds, in bytes: of a populated land, and of any land. The
/// open sea has about 100.
const POPULATED: usize = 10_000;
const LAND: usize = 2_000;
const DRAWS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Region {
    moves: Moves,
    /// The squares of it that were looked at.
    squares: Vec<(i64, i64)>,
}

/// The regions looked at so far, in `<map_dir>/decoys.json`.
#[derive(Debug, Clone)]
pub struct Decoys {
    dir: PathBuf,
    world: PathBuf,
}

impl Decoys {
    pub fn of(settings: &Settings) -> Self {
        Self { dir: settings.map_dir(), world: MapPaths::of(settings).basemap() }
    }

    /// The decoys of a square. Blocks: files and a lock.
    ///
    /// Fails when what was drawn before can't be read: other decoys for the same place would give it
    /// away.
    pub fn moves(&self, square: (i64, i64)) -> Result<Moves, MapError> {
        std::fs::create_dir_all(&self.dir)?;
        let lock = File::create(self.dir.join("decoys.lock"))?;
        lock.lock()?;
        let path = self.dir.join("decoys.json");
        let mut regions: Vec<Region> = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .map_err(|e| MapError::Other(format!("{} can't be read: {e}", path.display())))?,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let nearest = regions
            .iter_mut()
            .filter_map(|r| Some((r.squares.iter().map(|s| apart(*s, square)).min()?, r)))
            .min_by_key(|(d, _)| *d)
            .filter(|(d, _)| *d <= NEAR);
        let moves = match nearest {
            Some((0, region)) => return Ok(region.moves),
            Some((_, region)) => {
                region.squares.push(square);
                region.moves
            }
            None => {
                let moves = draw(square, |(x, y)| {
                    read_tile(&self.world, AREA_ZOOM - 1, x / 2, y / 2).ok().flatten().map_or(0, |t| t.len())
                });
                regions.push(Region { moves, squares: vec![square] });
                moves
            }
        };
        let mut tmp = tempfile::Builder::new().prefix(".part-").tempfile_in(&self.dir)?;
        tmp.write_all(&serde_json::to_vec(&regions).map_err(|e| MapError::Other(e.to_string()))?)?;
        tmp.persist(path).map_err(|e| MapError::Io(e.error))?;
        Ok(moves)
    }
}

/// How many squares two are apart, the shorter way round.
fn apart(a: (i64, i64), b: (i64, i64)) -> i64 {
    let round = |d: i64| d.rem_euclid(SIDE).min((-d).rem_euclid(SIDE));
    round(a.0 - b.0).max(round(a.1 - b.1))
}

/// What kind of land a square is by what the world map holds there: populated, any land, or sea.
fn kind(held: usize) -> usize {
    [LAND, POPULATED].iter().filter(|least| held >= **least).count()
}

/// Four different points, one of them `square`, all of the same kind of land if that can be had, else
/// as many as can. The kind has to be the same, and not just good enough: a lonely place among towns
/// would be the one that had to make do.
fn draw(square: (i64, i64), holds: impl Fn((i64, i64)) -> usize) -> Moves {
    let at = |(dx, dy): (i64, i64)| ((square.0 + dx).rem_euclid(SIDE), (square.1 + dy).rem_euclid(SIDE));
    let own = kind(holds(square));
    let mut best = (0, points());
    for _ in 0..DRAWS {
        let moves = points();
        let alike = moves.iter().filter(|m| kind(holds(at(**m))) == own).count();
        if alike == moves.len() {
            return moves;
        }
        if alike > best.0 {
            best = (alike, moves);
        }
    }
    best.1
}

/// Four different points drawn alike, as seen from the first.
fn points() -> Moves {
    let one = || (rand::random_range(0..SPREAD), rand::random_range(0..SPREAD));
    loop {
        let all = [one(), one(), one(), one()];
        if (0..4).all(|i| (0..i).all(|j| all[i] != all[j])) {
            let from = all[0];
            return [1, 2, 3].map(|i| (all[i].0 - from.0, all[i].1 - from.1));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn decoys(dir: &tempfile::TempDir) -> Decoys {
        Decoys { dir: dir.path().to_owned(), world: dir.path().join("none.pmtiles") }
    }

    #[test]
    fn a_region_keeps_its_decoys_and_another_gets_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let first = decoys(&dir).moves((68, 41)).unwrap();
        assert!(first.iter().all(|m| *m != (0, 0)));
        // Again, also after a restart, and as far as the region reaches step by step.
        for square in [(68, 41), (72, 45), (80, 45), (86, 40)] {
            assert_eq!(decoys(&dir).moves(square).unwrap(), first);
        }
        let others: Vec<Moves> = (0..5).map(|i| decoys(&dir).moves((20, 10 + 20 * i)).unwrap()).collect();
        assert!(others.iter().any(|m| *m != first));
        std::fs::write(dir.path().join("decoys.json"), "[{").unwrap();
        assert!(decoys(&dir).moves((68, 41)).is_err(), "no new decoys for a place that had some");
    }

    #[test]
    fn regions_reach_across_the_date_line() {
        assert_eq!(apart((127, 40), (1, 42)), 2);
        assert_eq!(apart((10, 40), (30, 42)), 20);
    }

    #[test]
    fn the_place_is_anywhere_among_the_four() {
        // How often the place is the westernmost: a quarter of the time, not never.
        let west = (0..4000).filter(|_| points().iter().all(|(dx, _)| *dx > 0)).count();
        // Ties for the westernmost are common; they are left out on both sides.
        let east = (0..4000).filter(|_| points().iter().all(|(dx, _)| *dx < 0)).count();
        assert!((400..1000).contains(&west) && (400..1000).contains(&east), "{west} {east}");
    }

    #[test]
    fn decoys_lie_on_the_same_kind_of_land_as_the_place() {
        // Land to the east of 70, sea to the west.
        for _ in 0..50 {
            let moves = draw((72, 40), |(x, _)| if x >= 70 { 20_000 } else { 93 });
            assert!(moves.iter().all(|(dx, _)| 72 + dx >= 70));
        }
        // A lonely place with towns to the east gets lonely decoys, and one at sea decoys at sea.
        for own in [5_000, 93] {
            for _ in 0..50 {
                let moves = draw((72, 40), |(x, _)| if x > 73 { 20_000 } else { own });
                assert!(moves.iter().all(|(dx, _)| 72 + dx <= 73), "{own}");
            }
        }
        // An island: any will do.
        draw((72, 40), |s| if s == (72, 40) { 20_000 } else { 93 });
    }
}
