//! The comparison. Each cell of a grid stands for the square of `window` × `window` cells around it,
//! and that square for the mean of its cells' embeddings; two squares are alike as their means point
//! the same way (cosine). It is the mean the dataset itself uses for its coarser copies.
//!
//! The 64 bands are added up one after another, so no more than one is held at a time. A stored
//! value `v` stands for `sign(v) · (v / 127.5)²`; the constant falls out of a cosine, so the squares
//! are summed as whole numbers and the sums are exact.

use std::cmp::Ordering;

use crate::cog::NO_DATA;

/// How much of a square must have data for its cell to be scored.
const MIN_COVER: f64 = 0.5;

/// `sign(v) · v²`; 0 for a cell without data.
pub fn weight(v: i8) -> i32 {
    if v == NO_DATA { 0 } else { i32::from(v) * i32::from(v).abs() }
}

/// Cells on a side of the square that is `size` metres wide: an odd number, so that it has a middle.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // at most 201
pub fn window(size: f64, resolution: f64) -> usize {
    2 * ((size / resolution - 1.0) / 2.0).round().max(0.0) as usize + 1
}

/// Replaces each value by the sum over the square around it, as far as the grid reaches.
pub fn box_sum(values: &mut [i32], cols: usize, window: usize) {
    let half = window / 2;
    if half == 0 || cols == 0 {
        return;
    }
    let mut line = vec![0; cols];
    for row in values.chunks_exact_mut(cols) {
        line.copy_from_slice(row);
        let mut sum: i32 = line[..half.min(cols)].iter().sum();
        for c in 0..cols {
            if c + half < cols {
                sum += line[c + half];
            }
            if c > half {
                sum -= line[c - half - 1];
            }
            row[c] = sum;
        }
    }
    // The columns, a whole row at a time: the rows that leave the square must still be the old ones.
    let rows = values.len() / cols;
    let mut sums = vec![0; cols];
    let add = |sums: &mut [i32], row: &[i32]| sums.iter_mut().zip(row).for_each(|(s, v)| *s += v);
    for r in 0..half.min(rows) {
        add(&mut sums, &values[r * cols..(r + 1) * cols]);
    }
    let mut old: Vec<Vec<i32>> = vec![vec![0; cols]; half + 1];
    for r in 0..rows {
        if r + half < rows {
            add(&mut sums, &values[(r + half) * cols..(r + half + 1) * cols]);
        }
        let slot = &mut old[r % (half + 1)];
        if r > half {
            sums.iter_mut().zip(slot.iter()).for_each(|(s, v)| *s -= v);
        }
        let row = &mut values[r * cols..(r + 1) * cols];
        slot.copy_from_slice(row);
        row.copy_from_slice(&sums);
    }
}

/// Which cells can be scored: they have data themselves, and so does half of the square around them.
#[allow(clippy::cast_precision_loss)]
pub fn covered(has_data: &[bool], cols: usize, window: usize) -> Vec<bool> {
    let mut counts: Vec<i32> = has_data.iter().map(|d| i32::from(*d)).collect();
    box_sum(&mut counts, cols, window);
    let least = MIN_COVER * (window * window) as f64;
    counts.iter().zip(has_data).map(|(n, d)| *d && f64::from(*n) >= least).collect()
}

/// A cosine per cell, added up band by band.
pub struct Cosine {
    dot: Vec<f32>,
    first: Vec<f32>,
    /// The other side's squares: one per cell, or one for all of them.
    second: Vec<f32>,
}

impl Cosine {
    /// Each cell against one patch.
    pub fn to_patch(cells: usize) -> Self {
        Self { dot: vec![0.0; cells], first: vec![0.0; cells], second: vec![0.0] }
    }

    /// Each cell against the same cell of another grid.
    pub fn to_grid(cells: usize) -> Self {
        Self { dot: vec![0.0; cells], first: vec![0.0; cells], second: vec![0.0; cells] }
    }

    #[allow(clippy::cast_precision_loss)] // 24 bits are plenty for a cosine shown to four digits
    pub fn add_patch(&mut self, patch: i64, band: &[i32]) {
        let q = patch as f32;
        self.second[0] += q * q;
        for ((dot, first), v) in self.dot.iter_mut().zip(&mut self.first).zip(band) {
            let v = *v as f32;
            *dot += q * v;
            *first += v * v;
        }
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn add_grid(&mut self, one: &[i32], other: &[i32]) {
        let sums = self.dot.iter_mut().zip(&mut self.first).zip(&mut self.second);
        for (((dot, first), second), (a, b)) in sums.zip(one.iter().zip(other)) {
            let (a, b) = (*a as f32, *b as f32);
            *dot += a * b;
            *first += a * a;
            *second += b * b;
        }
    }

    /// The cosines; NaN where `scored` is false or a side is all zeros.
    pub fn finish(self, scored: &[bool]) -> Vec<f32> {
        let second = self.second.iter().cycle();
        let sums = self.dot.iter().zip(&self.first).zip(second).zip(scored);
        sums.map(|(((dot, a), b), scored)| {
            let length = a.sqrt() * b.sqrt();
            if *scored && length > 0.0 { (dot / length).clamp(-1.0, 1.0) } else { f32::NAN }
        })
        .collect()
    }
}

/// How the scores of the area are spread.
#[derive(Debug, Clone, PartialEq)]
pub struct Spread {
    /// Ascending.
    sorted: Vec<f32>,
}

impl Spread {
    /// None when no cell has a score.
    pub fn new(scores: &[f32]) -> Option<Self> {
        let mut sorted: Vec<f32> = scores.iter().copied().filter(|s| !s.is_nan()).collect();
        sorted.sort_unstable_by(f32::total_cmp);
        (!sorted.is_empty()).then_some(Self { sorted })
    }

    pub fn cells(&self) -> usize {
        self.sorted.len()
    }

    /// The score that `share` (0 to 1) of the area doesn't exceed.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn quantile(&self, share: f64) -> f64 {
        let last = self.sorted.len() - 1;
        f64::from(self.sorted[((share * last as f64).round() as usize).min(last)])
    }

    /// Share of the area, in percent, that scores below `score`.
    #[allow(clippy::cast_precision_loss)]
    pub fn percentile(&self, score: f32) -> f64 {
        100.0 * self.sorted.partition_point(|s| *s < score) as f64 / self.sorted.len() as f64
    }
}

/// One of the best places: a peak and the patch of high scores around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The cell with the best score.
    pub cell: usize,
    pub score: f32,
    /// Cells that belong to it.
    pub cells: usize,
}

/// Marks the cells joined to `start` that score at least `least`, and counts them. Cells marked before
/// stay as they are and are not crossed.
fn spread_out(scores: &[f32], cols: usize, start: usize, least: f32, marked: &mut [bool]) -> usize {
    let mut open = vec![start];
    let mut count = 0;
    while let Some(i) = open.pop() {
        if marked[i] || scores[i].is_nan() || scores[i] < least {
            continue;
        }
        marked[i] = true;
        count += 1;
        let c = i % cols;
        open.extend((c > 0).then(|| i - 1));
        open.extend((c + 1 < cols).then_some(i + 1));
        open.extend(i.checked_sub(cols));
        open.extend(Some(i + cols).filter(|n| *n < scores.len()));
    }
    count
}

/// How far above the ordinary score a place is: results have four decimals, so less can't be seen.
const STANDS_OUT: f32 = 0.0001;

/// The best places, best first. A place is a peak and the cells joined to it that score at least half
/// way from `ordinary` (the area's median) to the peak, so that one big site is one place, not twenty.
/// None is within `apart` cells of a better one. `patch` is where the patch lies in the grid, in cells:
/// the place it belongs to isn't listed. Equal scores go by position, so a rerun picks alike.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn places(
    scores: &[f32],
    cols: usize,
    ordinary: f32,
    apart: f64,
    patch: Option<(f64, f64)>,
    most: usize,
) -> Vec<Place> {
    let rows = scores.len().checked_div(cols).unwrap_or(0);
    let half = |peak: f32| f32::midpoint(ordinary, peak);
    let mut marked = vec![false; scores.len()];
    let mut kept: Vec<(f64, f64)> = Vec::new();
    if let Some((x, y)) = patch {
        kept.push((x, y));
        let (c, r) = (x.round(), y.round());
        if (0.0..cols as f64).contains(&c) && (0.0..rows as f64).contains(&r) {
            let cell = r as usize * cols + c as usize;
            spread_out(scores, cols, cell, half(scores[cell]), &mut marked);
        }
    }
    let is_top = |i: usize| {
        let (r, c) = (i / cols, i % cols);
        (r.saturating_sub(1)..=(r + 1).min(rows - 1)).all(|y| {
            // A NaN neighbour is no rival.
            let higher = |x: usize| scores[y * cols + x].partial_cmp(&scores[i]) == Some(Ordering::Greater);
            !(c.saturating_sub(1)..=(c + 1).min(cols - 1)).any(higher)
        })
    };
    let mut tops: Vec<usize> =
        (0..scores.len()).filter(|i| scores[*i] > ordinary + STANDS_OUT && is_top(*i)).collect();
    tops.sort_unstable_by(|a, b| scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
    let mut out = Vec::new();
    for cell in tops {
        let (x, y) = ((cell % cols) as f64, (cell / cols) as f64);
        if marked[cell] || kept.iter().any(|(kx, ky)| (x - kx).hypot(y - ky) <= apart) {
            continue;
        }
        kept.push((x, y));
        let cells = spread_out(scores, cols, cell, half(scores[cell]), &mut marked);
        out.push(Place { cell, score: scores[cell], cells });
        if out.len() == most {
            break;
        }
    }
    out
}
