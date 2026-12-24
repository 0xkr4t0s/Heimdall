//! Which area is asked for in place of one tile (13 §8.2, ADR-0076), so that whoever serves the map
//! can't tell the place that is being looked at.
//!
//! - The world is cut into fixed blocks. A tile is never asked for alone: its whole block is. The
//!   blocks don't move with the view, so a block's middle says nothing about the place.
//! - A block always comes with the same three others, half an [`AREA_ZOOM`] tile away to the side,
//!   below and both. Whichever of the four is wanted, the same four are asked for, so asking again
//!   (another day, another zoom) never narrows them down, as decoys drawn afresh each time would.
//! - The three move with the wanted one: neighbours have neighbouring decoys, so panning across an
//!   edge looks the same at all four places. Only at the edge of an `AREA_ZOOM` tile does it not.
//!
//! Blocks of [`AREA_ZOOM`] or above are large enough to be asked for alone.

/// A block this large (about 310 km at the equator, 190 km at 52° north) needs no decoys, and the
/// decoys of a smaller one stay inside it.
pub const AREA_ZOOM: i64 = 7;
/// Street tiles below this come in blocks of this zoom (about 39 km at the equator, 24 km at 52°).
pub const STREET_BLOCK_ZOOM: i64 = 10;
/// A block of picture tiles is 8 by 8 of them.
const PICTURE_BLOCK_LEVELS: i64 = 3;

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

    /// The blocks asked for together with this one, itself included, in an order that is the same
    /// for each of them.
    pub fn group(self) -> Vec<Self> {
        if self.z <= AREA_ZOOM {
            return vec![self];
        }
        let half = 1i64 << (self.z - AREA_ZOOM - 1);
        // Within its AREA_ZOOM tile, the quarter's bit is the only one that differs.
        let (x, y) = (self.x & !half, self.y & !half);
        [(0, 0), (half, 0), (0, half), (half, half)]
            .map(|(dx, dy)| Self { z: self.z, x: x + dx, y: y + dy })
            .to_vec()
    }

    /// The zoom-[`AREA_ZOOM`] square that holds the whole group.
    pub fn area(self) -> Self {
        Self::around(self.z, self.x, self.y, AREA_ZOOM)
    }
}

/// The block of a street map tile.
pub fn street_block(z: i64, x: i64, y: i64) -> Block {
    Block::around(z, x, y, if z <= STREET_BLOCK_ZOOM { AREA_ZOOM } else { STREET_BLOCK_ZOOM })
}

/// The block of a picture tile. A picture source is asked tile by tile, so the block is a number of
/// tiles and gets smaller with the zoom.
pub fn picture_block(z: i64, x: i64, y: i64) -> Block {
    Block::around(z, x, y, (z - PICTURE_BLOCK_LEVELS).max(0))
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

    fn asked(block: Block) -> BTreeSet<Block> {
        block.group().into_iter().collect()
    }

    #[test]
    fn every_block_of_a_group_asks_for_the_same_group() {
        for block in
            [Block { z: 10, x: 550, y: 335 }, Block { z: 8, x: 137, y: 83 }, Block { z: 16, x: 9, y: 4 }]
        {
            let group = block.group();
            assert_eq!(asked(block).len(), 4);
            assert!(group.contains(&block));
            for other in &group {
                assert_eq!(other.group(), group);
                assert_eq!(other.area(), block.area());
            }
        }
        let large = Block { z: 7, x: 68, y: 41 };
        assert_eq!(large.group(), [large]);
    }

    #[test]
    fn a_place_keeps_its_four_candidates_at_every_zoom() {
        // A tile at zoom 15 and the ones above it: each group lies inside the group of the zoom
        // before, so zooming in leaves four candidates, for streets and for pictures.
        let (x, y) = (17604, 10749);
        for block_of in [street_block, picture_block] {
            let mut above: Option<Vec<Block>> = None;
            for z in 8..=15 {
                let block = block_of(z, x >> (15 - z), y >> (15 - z));
                let group = block.group();
                if let Some(above) = &above {
                    for b in &group {
                        assert!(above.iter().any(|a| Block::around(b.z, b.x, b.y, a.z) == *a), "z{z}");
                    }
                    if above.len() == 4 {
                        let held: BTreeSet<_> =
                            group.iter().map(|b| Block::around(b.z, b.x, b.y, above[0].z)).collect();
                        assert_eq!(held.len(), 4, "z{z}: a candidate dropped out");
                    }
                }
                above = Some(group);
            }
        }
    }

    #[test]
    fn neighbours_have_neighbouring_decoys_inside_an_area() {
        let here = Block { z: 10, x: 8 * 68 + 1, y: 335 };
        let next = Block { x: here.x + 1, ..here };
        for (a, b) in here.group().iter().zip(next.group()) {
            assert_eq!((b.x - a.x, b.y - a.y), (1, 0));
        }
    }

    #[test]
    fn blocks_hold_the_tiles_they_are_named_for() {
        let block = street_block(15, 17604, 10749);
        assert_eq!(block, Block { z: 10, x: 550, y: 335 });
        let tiles: Vec<_> = block.tiles(15).collect();
        assert_eq!(tiles.len(), 1024);
        assert!(tiles.contains(&(15, 17604, 10749)));
        assert_eq!(street_block(10, 550, 335), Block { z: 7, x: 68, y: 41 });
        assert_eq!(street_block(4, 8, 5), Block { z: 4, x: 8, y: 5 });
        assert_eq!(picture_block(14, 8802, 5374), Block { z: 11, x: 1100, y: 671 });
        assert_eq!(picture_block(2, 1, 1), Block { z: 0, x: 0, y: 0 });
    }
}
