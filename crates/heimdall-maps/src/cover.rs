//! Which area is asked for in place of one tile (13 §8.2, ADR-0076), so that whoever serves the map
//! can't tell the place that is being looked at.
//!
//! - The world is cut into fixed blocks. A tile is never asked for alone: its whole block is. The
//!   blocks don't move with the view, so a block's middle says nothing about the place.
//! - A block always comes with three others, its decoys: the same block moved by whole zoom-
//!   [`AREA_ZOOM`] squares, by the three [`Moves`] of the region ([`crate::decoys`]). They are the
//!   same at every zoom and for every block of the region, so a whole view, and everything done with
//!   it, happens four times over in four places, and nothing in the pattern says which is the one.
//! - Zooms below [`AREA_ZOOM`] show too much for that: a picture source is asked for the whole world
//!   at that zoom, and the street map has them installed.

/// Decoys are whole squares of this zoom away (some 310 km at the equator, 190 km at 52° north).
pub const AREA_ZOOM: i64 = 7;
/// Street tiles below this come in blocks of this zoom (about 39 km at the equator, 24 km at 52°).
pub const STREET_BLOCK_ZOOM: i64 = 10;
/// Below zoom 10, a block of picture tiles is 8 by 8 of them.
const PICTURE_BLOCK_LEVELS: i64 = 3;

/// How far the three decoys are from the place, in [`AREA_ZOOM`] squares to the east and south.
pub type Moves = [(i64, i64); 3];

/// A square of the map, named as the tile that covers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Block {
    pub z: i64,
    pub x: i64,
    pub y: i64,
}

impl Block {
    /// The block of zoom `block_zoom` around a tile (the tile itself, when that isn't above it).
    pub fn around(z: i64, x: i64, y: i64, block_zoom: i64) -> Self {
        let up = (z - block_zoom).max(0);
        Self { z: z - up, x: x >> up, y: y >> up }
    }

    /// Its tiles at zoom `z`.
    pub fn tiles(self, z: i64) -> impl Iterator<Item = (i64, i64, i64)> {
        let down = (z - self.z).max(0);
        let side = 1i64 << down;
        (0..side)
            .flat_map(move |dy| (0..side).map(move |dx| (z, (self.x << down) + dx, (self.y << down) + dy)))
    }

    /// The [`AREA_ZOOM`] square it lies in; none for a larger block, which needs no decoys.
    pub fn square(self) -> Option<(i64, i64)> {
        (self.z >= AREA_ZOOM).then(|| {
            let square = Self::around(self.z, self.x, self.y, AREA_ZOOM);
            (square.x, square.y)
        })
    }

    /// The block moved by whole squares. The world is taken as round both ways, so that a move is
    /// possible, and the same, everywhere.
    pub fn moved(self, (dx, dy): (i64, i64)) -> Self {
        let (scale, side) = (1i64 << (self.z - AREA_ZOOM).max(0), 1i64 << self.z);
        Self {
            z: self.z,
            x: (self.x + dx * scale).rem_euclid(side),
            y: (self.y + dy * scale).rem_euclid(side),
        }
    }

    /// The block and its decoys.
    pub fn with_decoys(self, moves: &Moves) -> Vec<Self> {
        std::iter::once(self).chain(moves.iter().map(|m| self.moved(*m))).collect()
    }
}

/// The block of a street map tile of [`AREA_ZOOM`] or below.
pub fn street_block(z: i64, x: i64, y: i64) -> Block {
    Block::around(z, x, y, if z <= STREET_BLOCK_ZOOM { AREA_ZOOM } else { STREET_BLOCK_ZOOM })
}

/// The block of a picture tile. A picture source is asked tile by tile, so the block is a number of
/// tiles and gets smaller with the zoom.
pub fn picture_block(z: i64, x: i64, y: i64) -> Block {
    let block_zoom = if z < AREA_ZOOM { 0 } else { (z - PICTURE_BLOCK_LEVELS).max(AREA_ZOOM) };
    Block::around(z, x, y, block_zoom)
}

/// `items` in an order nobody can predict: what is wanted is not asked for first.
pub fn shuffled<T>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut keyed: Vec<(u64, T)> = items.into_iter().map(|item| (rand::random(), item)).collect();
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const MOVES: Moves = [(3, -2), (-4, 1), (5, 5)];

    /// The moves as they are when the decoy `i` is the place and the place its decoy.
    fn seen_from(i: usize) -> Moves {
        let mut points = vec![(0, 0), MOVES[0], MOVES[1], MOVES[2]];
        let (x, y) = points.remove(i);
        [0, 1, 2].map(|k| (points[k].0 - x, points[k].1 - y))
    }

    /// The blocks a view of 1400 by 900 pixels needs, in the order the map asks for them: from the
    /// middle. `x`, `y` are its middle in squares; tiles are `size` pixels.
    fn view(x: f64, y: f64, z: i64, size: f64, block: fn(i64, i64, i64) -> Block) -> Vec<Block> {
        let scale = (1i64 << (z - AREA_ZOOM)) as f64;
        let (cx, cy) = (x * scale, y * scale);
        let (w, h) = (700.0 / size, 450.0 / size);
        let mut tiles = Vec::new();
        for ty in (cy - h).floor() as i64..=(cy + h).floor() as i64 {
            for tx in (cx - w).floor() as i64..=(cx + w).floor() as i64 {
                let away = (tx as f64 + 0.5 - cx).hypot(ty as f64 + 0.5 - cy);
                tiles.push(((away * 1e6) as i64, block(z, tx, ty)));
            }
        }
        tiles.sort();
        tiles.into_iter().map(|(_, b)| b).collect()
    }

    #[test]
    fn whole_journeys_look_the_same_from_all_four_places() {
        // Zoom in from 7 to 15, pan across squares, and come back out; streets and pictures. What was
        // already fetched is not asked for again.
        let journey = |x: f64, y: f64, moves: Moves, size: f64, block: fn(i64, i64, i64) -> Block| {
            let mut have = BTreeSet::new();
            let mut steps = Vec::new();
            let zoom_in = (7..=15).map(|z| (x, y, z));
            let pan = (1..=12).map(|i| (x + 0.13 * f64::from(i), y - 0.09 * f64::from(i), 12));
            let out = (7..=11).rev().map(|z| (x + 1.6, y - 1.1, z));
            for (x, y, z) in zoom_in.chain(pan).chain(out) {
                for wanted in view(x, y, z, size, block) {
                    if have.insert((z, wanted)) {
                        steps.push((z, wanted.with_decoys(&moves).into_iter().collect::<BTreeSet<_>>()));
                    }
                }
            }
            steps
        };
        for n in 0..40 {
            // Places all over a square, also right at its edges.
            let (x, y) = (68.0 + f64::from(n % 8) / 8.0 + 0.001, 41.0 + f64::from(n / 8) / 5.0 + 0.002);
            for (size, block) in [(512.0, street_block as fn(i64, i64, i64) -> Block), (256.0, picture_block)]
            {
                let real = journey(x, y, MOVES, size, block);
                assert!(real.len() > 20);
                for (i, (dx, dy)) in MOVES.into_iter().enumerate() {
                    let other = journey(x + dx as f64, y + dy as f64, seen_from(i + 1), size, block);
                    assert_eq!(real, other, "place {n}, decoy {i}");
                }
            }
        }
    }

    #[test]
    fn a_place_keeps_its_four_candidates_at_every_zoom() {
        let (x, y) = (17604, 10749);
        for block_of in [street_block, picture_block] {
            let mut above: Vec<Block> = Vec::new();
            for z in 7..=15 {
                let group = block_of(z, x >> (15 - z), y >> (15 - z)).with_decoys(&MOVES);
                for (a, b) in above.iter().zip(&group) {
                    assert_eq!(Block::around(b.z, b.x, b.y, a.z), *a, "z{z}");
                }
                above = group;
            }
        }
    }

    #[test]
    fn the_world_is_round_for_a_move() {
        let corner = Block { z: 10, x: 1, y: 1020 };
        assert_eq!(corner.moved((-1, 1)), Block { z: 10, x: 1017, y: 4 });
        assert_eq!(corner.moved((-1, 1)).moved((1, -1)), corner);
    }

    #[test]
    fn blocks_hold_the_tiles_they_are_named_for() {
        let block = street_block(15, 17604, 10749);
        assert_eq!(block, Block { z: 10, x: 550, y: 335 });
        assert_eq!(block.square(), Some((68, 41)));
        let tiles: Vec<_> = block.tiles(15).collect();
        assert_eq!(tiles.len(), 1024);
        assert!(tiles.contains(&(15, 17604, 10749)));
        assert_eq!(street_block(10, 550, 335), Block { z: 7, x: 68, y: 41 });
        assert_eq!(picture_block(14, 8802, 5374), Block { z: 11, x: 1100, y: 671 });
        assert_eq!(picture_block(8, 137, 83), Block { z: 7, x: 68, y: 41 });
        // The whole world, without decoys.
        assert_eq!(picture_block(4, 8, 5), Block { z: 0, x: 0, y: 0 });
        assert_eq!(picture_block(4, 8, 5).square(), None);
    }
}
