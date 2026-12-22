//! Small helpers over a grid of values held row by row: box sums and connected areas.

use crate::picture::Rect;

/// The sum over the `(2r+1)`-sided square around each cell; a square that reaches past the edge
/// repeats the edge cell, so every sum has the same number of terms.
pub fn box_sum(values: &[f32], width: usize, r: usize) -> Vec<f32> {
    let height = values.len() / width;
    let side = 2 * r + 1;
    let clamp = |i: usize, n: usize| i.saturating_sub(r).min(n - 1);
    let mut rows = vec![0f32; values.len()];
    for (row, out) in values.chunks_exact(width).zip(rows.chunks_exact_mut(width)) {
        for (x, o) in out.iter_mut().enumerate() {
            *o = (0..side).map(|k| row[clamp(x + k, width)]).sum();
        }
    }
    let mut out = vec![0f32; values.len()];
    for (y, line) in out.chunks_exact_mut(width).enumerate() {
        for k in 0..side {
            let from = clamp(y + k, height) * width;
            for (o, v) in line.iter_mut().zip(&rows[from..from + width]) {
                *o += v;
            }
        }
    }
    out
}

/// The bounding box of some cells (at least one).
pub fn bounds(cells: impl IntoIterator<Item = usize>, width: usize) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for i in cells {
        let (x, y) = (i % width, i / width);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    Rect { x: x0 as u32, y: y0 as u32, width: (x1 + 1 - x0) as u32, height: (y1 + 1 - y0) as u32 }
}

/// A 4-connected area of set cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub cells: Vec<u32>,
    /// Its bounding box, in cells.
    pub bounds: Rect,
}

/// The areas of at least `min` cells, largest first (ties: topmost, then leftmost).
pub fn areas(mask: &[bool], width: usize, min: usize) -> Vec<Area> {
    let mut left = mask.to_vec();
    let mut found = Vec::new();
    let mut stack = Vec::new();
    for start in 0..mask.len() {
        if !left[start] {
            continue;
        }
        left[start] = false;
        stack.push(start);
        let mut cells = Vec::new();
        while let Some(i) = stack.pop() {
            let (x, y) = (i % width, i / width);
            cells.push(i as u32);
            let mut visit = |j: usize| {
                if left[j] {
                    left[j] = false;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < width {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - width);
            }
            if i + width < mask.len() {
                visit(i + width);
            }
        }
        if cells.len() >= min {
            let bounds = bounds(cells.iter().map(|&i| i as usize), width);
            found.push(Area { cells, bounds });
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.cells.len())); // stable: ties stay in scan order
    found
}
