//! Boxes in degrees, and a packed tree over many of them.

/// West, south, east, north in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

/// Metres per degree of latitude, a little under the smallest there is, so a grown box is never too
/// small.
const METRES_PER_DEGREE: f64 = 110_500.0;

impl Rect {
    pub const EMPTY: Self =
        Self { west: f64::INFINITY, south: f64::INFINITY, east: f64::NEG_INFINITY, north: f64::NEG_INFINITY };

    pub fn of(points: &[[f64; 2]]) -> Self {
        points
            .iter()
            .fold(Self::EMPTY, |r, p| r.with(&Self { west: p[0], south: p[1], east: p[0], north: p[1] }))
    }

    pub fn with(&self, other: &Self) -> Self {
        Self {
            west: self.west.min(other.west),
            south: self.south.min(other.south),
            east: self.east.max(other.east),
            north: self.north.max(other.north),
        }
    }

    pub fn touches(&self, other: &Self) -> bool {
        self.west <= other.east
            && other.west <= self.east
            && self.south <= other.north
            && other.south <= self.north
    }

    pub fn contains(&self, p: [f64; 2]) -> bool {
        (self.west..=self.east).contains(&p[0]) && (self.south..=self.north).contains(&p[1])
    }

    /// A box that holds everything within `metres` of this one. It doesn't reach across the 180th
    /// meridian.
    pub fn grown(&self, metres: f64) -> Self {
        let lat = metres / METRES_PER_DEGREE;
        let furthest = (self.south.abs().max(self.north.abs()) + lat).min(89.9);
        let lon = lat / furthest.to_radians().cos();
        Self {
            west: self.west - lon,
            south: self.south - lat,
            east: self.east + lon,
            north: self.north + lat,
        }
    }

    fn middle(&self) -> [f64; 2] {
        [f64::midpoint(self.west, self.east), f64::midpoint(self.south, self.north)]
    }
}

const FANOUT: usize = 16;

/// A static R-tree, packed by sorting into tiles (sort-tile-recursive).
pub struct Tree {
    /// The boxes in packed order, with their place in the list given.
    items: Vec<(Rect, u32)>,
    /// Boxes over [`FANOUT`] entries of the level below, finest first.
    levels: Vec<Vec<Rect>>,
}

impl Tree {
    pub fn new(rects: impl IntoIterator<Item = Rect>) -> Self {
        let mut items: Vec<(Rect, u32)> = rects.into_iter().zip(0..).collect();
        items.sort_unstable_by(|a, b| a.0.middle()[0].total_cmp(&b.0.middle()[0]));
        let leaves = items.len().div_ceil(FANOUT);
        // As many columns as rows of leaves.
        let column = leaves.isqrt().max(1);
        let column = leaves.div_ceil(column).max(1) * FANOUT;
        for part in items.chunks_mut(column) {
            part.sort_unstable_by(|a, b| a.0.middle()[1].total_cmp(&b.0.middle()[1]));
        }
        let cover = |r: &mut dyn Iterator<Item = &Rect>| r.fold(Rect::EMPTY, |a, b| a.with(b));
        let mut levels: Vec<Vec<Rect>> = Vec::new();
        let mut level: Vec<Rect> =
            items.chunks(FANOUT).map(|c| cover(&mut c.iter().map(|(r, _)| r))).collect();
        while level.len() > 1 {
            let next = level.chunks(FANOUT).map(|c| cover(&mut c.iter())).collect();
            levels.push(std::mem::replace(&mut level, next));
        }
        levels.push(level);
        Self { items, levels }
    }

    /// Calls `found` with every box that touches `area`, until it returns false.
    pub fn each(&self, area: &Rect, mut found: impl FnMut(u32) -> bool) {
        let mut open: Vec<(usize, usize)> = Vec::new();
        let top = self.levels.len() - 1;
        open.extend((0..self.levels[top].len()).map(|i| (top, i)));
        while let Some((level, i)) = open.pop() {
            if !self.levels[level][i].touches(area) {
                continue;
            }
            let below = i * FANOUT..(i + 1) * FANOUT;
            if level == 0 {
                for (rect, item) in &self.items[below.start..below.end.min(self.items.len())] {
                    if rect.touches(area) && !found(*item) {
                        return;
                    }
                }
            } else {
                open.extend(
                    (below.start..below.end.min(self.levels[level - 1].len())).map(|i| (level - 1, i)),
                );
            }
        }
    }

    pub fn any(&self, area: &Rect) -> bool {
        let mut any = false;
        self.each(area, |_| {
            any = true;
            false
        });
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo029_the_tree_finds_what_a_full_scan_finds() {
        let mut state = 7_u32;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            f64::from(state >> 16) / 65_536.0
        };
        let rects: Vec<Rect> = (0..3000)
            .map(|_| {
                let (west, south) = (next() * 20.0, next() * 10.0);
                Rect { west, south, east: west + next() * 0.3, north: south + next() * 0.3 }
            })
            .collect();
        for n in [0, 1, 16, 17, 3000] {
            let tree = Tree::new(rects[..n].iter().copied());
            for area in &rects[..50] {
                let mut found = Vec::new();
                tree.each(area, |i| {
                    found.push(i);
                    true
                });
                found.sort_unstable();
                let want: Vec<u32> =
                    (0..).zip(&rects[..n]).filter(|(_, r)| r.touches(area)).map(|(i, _)| i).collect();
                assert_eq!(found, want);
                assert_eq!(tree.any(area), !want.is_empty());
            }
        }
    }

    #[test]
    fn geo029_a_grown_box_reaches_far_enough_in_the_north() {
        let r = Rect { west: 25.0, south: 70.0, east: 25.0, north: 70.0 }.grown(1000.0);
        let metres = (r.east - 25.0) * 111_195.0 * 70_f64.to_radians().cos();
        assert!((1000.0..1050.0).contains(&metres), "{metres}");
    }
}
