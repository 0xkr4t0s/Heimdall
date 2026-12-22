//! Copied areas: parts of the image that appear a second time elsewhere in it.
//!
//! Cloning hides things (grass over a car) or multiplies them (smoke, people). Every 16×16 window
//! is described by the averages of its sixteen 4×4 cells, less its own average; sorting the windows
//! by that puts near-identical ones next to each other, and the distances between them that come up
//! often are the candidates. Each candidate is then checked in full: the image is compared with
//! itself moved by that distance, and what matches in one piece, and only at that distance, is a
//! copied area.
//!
//! Copies that were turned, mirrored or resized are not found, and neither are copied smooth areas
//! (sky, a blank wall). Things that truly repeat to the pixel, such as print, logos and screen
//! graphics, are.

use image::RgbImage;

use crate::draw::{PAIR_COLOURS, tinted};
use crate::grid::{areas, bounds};
use crate::picture::{Picture, Rect};

/// The window compared, in pixels of the working copy.
const WINDOW: usize = 16;
const CELL: usize = 4;
/// The least contrast (variance of luma) a window needs to take part.
const MIN_VARIANCE: f32 = 25.0;
/// How far apart two copies must be: less is the same thing twice.
const MIN_DISTANCE: i32 = 24;
/// Each window is compared with this many after it in the sorted order.
const NEIGHBOURS: usize = 4;
/// Two windows are alike when their cells differ by less than this on average.
const ALIKE: f32 = 2.0;
/// How many distances are checked in full, and how many windows must agree on one.
const CANDIDATES: usize = 32;
const MIN_VOTES: u32 = 24;
/// A window matches when what is left after moving and subtracting has at most this share of the
/// two windows' own variance (a correlation of about 0.96).
const MAX_RESIDUE: f32 = 0.04;
/// The least size of a matching area: windows that touch, and a share of the image.
const MIN_WINDOWS: usize = 300;
const MIN_SHARE: usize = 2000;
/// Moved on by this many pixels in any direction, a true copy matches this many times worse. An edge
/// or a gradient, which matches itself all along, doesn't.
const NUDGE: f64 = 3.0;
const UNIQUE: f64 = 4.0;
/// At most this many pairs are reported.
pub const MAX_PAIRS: usize = 12;

/// An area and its copy; which was first can't be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub first: Rect,
    pub second: Rect,
    /// The pixels of each that match.
    pub pixels: u64,
}

/// The outcome of the check.
#[derive(Debug, Clone)]
pub struct Clones {
    /// Largest first, in pixels of the picture.
    pub pairs: Vec<Pair>,
    /// Both areas of a pair in one colour, on the image in grey. None without pairs.
    pub overlay: Option<RgbImage>,
    /// The working copy was this many times smaller.
    pub reduction: usize,
}

/// A luma image.
struct Grey {
    width: usize,
    height: usize,
    luma: Vec<f32>,
}

/// What matches at one distance.
struct Match {
    distance: (i32, i32),
    /// The distance in cells of the image, row by row.
    step: isize,
    /// The pixels that match, in order.
    cells: Vec<usize>,
    /// A third or more of them are also copies of others of them.
    repeats: bool,
}

impl Match {
    /// `windows` are the top left corners of the windows that match.
    fn new(distance: (i32, i32), windows: &[u32], grey: &Grey) -> Self {
        let mut mask = vec![false; grey.luma.len()];
        for &w in windows {
            for row in 0..WINDOW {
                mask[w as usize + row * grey.width..][..WINDOW].fill(true);
            }
        }
        let step = distance.1 as isize * grey.width as isize + distance.0 as isize;
        let cells: Vec<usize> = (0..mask.len()).filter(|&i| mask[i]).collect();
        let repeats = cells.iter().filter(|&&i| mask[i.wrapping_add_signed(step)]).count() * 3 > cells.len();
        Self { distance, step, cells, repeats }
    }

    /// Where a pixel's copy is.
    fn moved(&self, i: usize) -> usize {
        i.wrapping_add_signed(self.step)
    }
}

/// Looks for copied areas on a copy of the image no larger than `max_edge`.
pub fn find(picture: &Picture, max_edge: usize) -> Clones {
    let reduction = picture.width().max(picture.height()).div_ceil(max_edge.max(1));
    let grey = reduced(picture, reduction);
    let none = Clones { pairs: Vec::new(), overlay: None, reduction };
    if grey.width <= WINDOW || grey.height <= WINDOW {
        return none;
    }
    // The pixels each pair covers, by pair number; a later (smaller) pair keeps off an earlier one.
    let mut owner = vec![u8::MAX; grey.luma.len()];
    let mut pairs = Vec::new();
    let mut found: Vec<Match> = copied(&grey).into_iter().map(|(d, w)| Match::new(d, &w, &grey)).collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.cells.len()));
    // What matches itself a short way on is a pattern (tiles, a fence) and matches further on too.
    let mut pattern = vec![false; grey.luma.len()];
    for m in found.iter().filter(|m| m.repeats) {
        for &i in &m.cells {
            pattern[i] = true;
            pattern[m.moved(i)] = true;
        }
    }
    for m in found.iter().filter(|m| !m.repeats) {
        if pairs.len() == MAX_PAIRS {
            break;
        }
        let Match { cells, .. } = m;
        if cells.iter().filter(|&&i| pattern[i]).count() * 2 > cells.len() {
            continue;
        }
        // The same pair again, at a distance a pixel or two off, or as part of a larger one.
        let known = cells.iter().filter(|&&i| owner[i] != u8::MAX && owner[m.moved(i)] != u8::MAX).count();
        if known * 2 > cells.len() {
            continue;
        }
        let number = pairs.len() as u8;
        for &i in cells {
            for at in [i, m.moved(i)] {
                if owner[at] == u8::MAX {
                    owner[at] = number;
                }
            }
        }
        let bounds = bounds(cells.iter().copied(), grey.width);
        let scale = |r: Rect| {
            let k = reduction as u32;
            Rect { x: r.x * k, y: r.y * k, width: r.width * k, height: r.height * k }
        };
        let moved = Rect {
            x: bounds.x.saturating_add_signed(m.distance.0),
            y: bounds.y.saturating_add_signed(m.distance.1),
            ..bounds
        };
        pairs.push(Pair {
            first: scale(bounds),
            second: scale(moved),
            pixels: (cells.len() * reduction * reduction) as u64,
        });
    }
    if pairs.is_empty() {
        return none;
    }
    let overlay = tinted(picture, 0.55, |x, y| {
        let (x, y) = ((x / reduction).min(grey.width - 1), (y / reduction).min(grey.height - 1));
        match owner[y * grey.width + x] {
            u8::MAX => None,
            pair => Some(PAIR_COLOURS[usize::from(pair) % PAIR_COLOURS.len()]),
        }
    });
    Clones { pairs, overlay: Some(overlay), reduction }
}

/// The luma averaged over squares of `k` pixels; what is left at the right and bottom is dropped.
fn reduced(picture: &Picture, k: usize) -> Grey {
    let full = picture.luma();
    let (width, height) = (picture.width() / k, picture.height() / k);
    if k == 1 {
        return Grey { width, height, luma: full };
    }
    let mut luma = vec![0f32; width * height];
    for (y, row) in full.chunks_exact(picture.width()).take(height * k).enumerate() {
        for (out, square) in luma[y / k * width..][..width].iter_mut().zip(row.chunks_exact(k)) {
            *out += square.iter().sum::<f32>();
        }
    }
    let n = (k * k) as f32;
    luma.iter_mut().for_each(|v| *v /= n);
    Grey { width, height, luma }
}

/// Sums over windows of `side` pixels, by their top left corner; the last `side - 1` rows and
/// columns are 0. Sums are kept in f64 so they don't drift.
fn window_sums(values: impl Fn(usize) -> f32, width: usize, height: usize, side: usize) -> Vec<f32> {
    let mut columns = vec![0f64; width];
    let mut out = vec![0f32; width * height];
    for y in 0..height {
        for (x, column) in columns.iter_mut().enumerate() {
            *column += f64::from(values(y * width + x));
            if y >= side {
                *column -= f64::from(values((y - side) * width + x));
            }
        }
        if y + 1 < side {
            continue;
        }
        let row = &mut out[(y + 1 - side) * width..][..width];
        let mut sum: f64 = columns[..side].iter().sum();
        for x in 0..=width - side {
            row[x] = sum as f32;
            if x + side < width {
                sum += columns[x + side] - columns[x];
            }
        }
    }
    out
}

/// Each distance at which areas repeat, with the windows (top left corners) that do.
fn copied(grey: &Grey) -> Vec<((i32, i32), Vec<u32>)> {
    let Grey { width, height, luma } = grey;
    let (width, height) = (*width, *height);
    let area = (WINDOW * WINDOW) as f32;
    let sums = window_sums(|i| luma[i], width, height, WINDOW);
    let squares = window_sums(|i| luma[i] * luma[i], width, height, WINDOW);
    let variance: Vec<f32> =
        sums.iter().zip(&squares).map(|(s, q)| (q / area - (s / area) * (s / area)).max(0.0)).collect();
    let least = MIN_WINDOWS.max(width * height / MIN_SHARE);
    let mut out = Vec::new();
    for (dx, dy) in candidates(grey, &sums, &variance) {
        // The windows whose copy also lies in the image.
        let (xs, ys) = (
            (-dx).max(0) as usize..(width as i32 - WINDOW as i32 + 1 - dx.max(0)).max(0) as usize,
            0..(height as i32 - WINDOW as i32 + 1 - dy).max(0) as usize,
        );
        let step = dy as isize * width as isize + dx as isize;
        let moved = |i: usize| i.checked_add_signed(step).and_then(|j| luma.get(j)).copied().unwrap_or(0.0);
        // Past the sides this reads the wrong row, but no window looked at below reaches there.
        let difference = |i: usize| luma[i] - moved(i);
        let d_sums = window_sums(difference, width, height, WINDOW);
        let d_squares = window_sums(|i| difference(i) * difference(i), width, height, WINDOW);
        let mut matches = vec![false; luma.len()];
        for y in ys {
            for x in xs.clone() {
                let i = y * width + x;
                let j = i.wrapping_add_signed(step);
                if variance[i] < MIN_VARIANCE || variance[j] < MIN_VARIANCE {
                    continue;
                }
                let residue = d_squares[i] / area - (d_sums[i] / area) * (d_sums[i] / area);
                matches[i] = residue <= MAX_RESIDUE * (variance[i] + variance[j]);
            }
        }
        // Smooth spots split a copy into several areas; the distance they share holds them together.
        let windows: Vec<u32> = areas(&matches, width, least)
            .into_iter()
            .filter(|found| unique(grey, &found.cells, (dx, dy)))
            .flat_map(|found| found.cells)
            .collect();
        if !windows.is_empty() {
            out.push(((dx, dy), windows));
        }
    }
    out
}

/// Whether the area would match clearly worse a little further on, in every direction.
///
/// Moving it by a small `e` leaves about `eᵀ·T·e`, where `T` is the mean outer product of its
/// gradient; the direction that changes it least gives `T`'s smaller eigenvalue.
fn unique(grey: &Grey, windows: &[u32], (dx, dy): (i32, i32)) -> bool {
    let (mut sum, mut squares) = (0f64, 0f64);
    let (mut xx, mut xy, mut yy) = (0f64, 0f64, 0f64);
    let step = dy as isize * grey.width as isize + dx as isize;
    let at = |i: usize| f64::from(grey.luma[i]);
    for &w in windows {
        // The middle pixel of each window stands for it; its neighbours are in the window too.
        let i = w as usize + WINDOW / 2 * grey.width + WINDOW / 2;
        let difference = at(i) - at(i.wrapping_add_signed(step));
        sum += difference;
        squares += difference * difference;
        let gx = (at(i + 1) - at(i - 1)) / 2.0;
        let gy = (at(i + grey.width) - at(i - grey.width)) / 2.0;
        (xx, xy, yy) = (xx + gx * gx, xy + gx * gy, yy + gy * gy);
    }
    let n = windows.len() as f64;
    let left = squares / n - (sum / n) * (sum / n);
    let least = (xx + yy - ((xx - yy) * (xx - yy) + 4.0 * xy * xy).sqrt()) / 2.0 / n;
    // Below half a grey value the match is as good as exact, whatever the ratio.
    NUDGE * NUDGE * least >= UNIQUE * left.max(0.25)
}

/// The distances that similar windows lie apart most often, the most frequent first. Each is given
/// downwards (or rightwards on one line), so a pair counts once.
fn candidates(grey: &Grey, sums: &[f32], variance: &[f32]) -> Vec<(i32, i32)> {
    let Grey { width, height, luma } = grey;
    let (width, height) = (*width, *height);
    let cells = window_sums(|i| luma[i], width, height, CELL);
    let describe = |w: usize| -> [f32; 16] {
        let mean = sums[w] / (WINDOW * WINDOW) as f32;
        std::array::from_fn(|c| cells[w + c / 4 * CELL * width + c % 4 * CELL] / (CELL * CELL) as f32 - mean)
    };
    // One count a distance: dx from -width to width, dy from 0 to height.
    let span = 2 * width + 1;
    let mut votes = vec![0u32; span * height];
    // Sorting puts like windows together unless a value falls either side of a rounding step, so
    // it is done twice, with the steps moved by half and the cells taken from the other end.
    for pass in 0..2 {
        let mut order: Vec<(u128, u32)> = Vec::new();
        for y in 0..=height - WINDOW {
            for x in 0..=width - WINDOW {
                let w = y * width + x;
                if variance[w] < MIN_VARIANCE {
                    continue;
                }
                let mut cells = describe(w);
                if pass == 1 {
                    cells.reverse();
                }
                let key = cells.iter().fold(0u128, |key, v| {
                    let level = ((v + 256.0) / 8.0 + 0.5 * pass as f32) as u8;
                    key << 8 | u128::from(level)
                });
                order.push((key, w as u32));
            }
        }
        order.sort_unstable();
        for (i, &(_, a)) in order.iter().enumerate() {
            let own = describe(a as usize);
            for &(_, b) in order[i + 1..].iter().take(NEIGHBOURS) {
                let (first, second) = (a.min(b) as usize, a.max(b) as usize);
                let dx = (second % width) as i32 - (first % width) as i32;
                let dy = (second / width) as i32 - (first / width) as i32;
                if dx * dx + dy * dy < MIN_DISTANCE * MIN_DISTANCE {
                    continue;
                }
                let other = describe(b as usize);
                let apart: f32 = own.iter().zip(&other).map(|(p, q)| (p - q).abs()).sum();
                if apart < 16.0 * ALIKE {
                    votes[dy as usize * span + (dx + width as i32) as usize] += 1;
                }
            }
        }
    }
    // A copy that doesn't lie on whole pixels of the working copy splits its votes.
    let count = |i: Option<usize>| i.and_then(|i| votes.get(i)).copied().unwrap_or(0);
    let mut ranked: Vec<(u32, (i32, i32))> = votes
        .iter()
        .enumerate()
        .filter(|(_, own)| **own > 0)
        .map(|(i, own)| {
            let near = [i.checked_sub(1), Some(i + 1), i.checked_sub(span), Some(i + span)];
            let score = 2 * own + near.into_iter().map(count).sum::<u32>();
            (score, ((i % span) as i32 - width as i32, (i / span) as i32))
        })
        .filter(|(score, _)| *score >= 2 * MIN_VOTES)
        .collect();
    ranked.sort_by_key(|&(score, (dx, dy))| (std::cmp::Reverse(score), dy, dx));
    let mut kept: Vec<(i32, i32)> = Vec::new();
    for (_, (dx, dy)) in ranked {
        if kept.len() == CANDIDATES {
            break;
        }
        if kept.iter().all(|(x, y)| (x - dx).abs().max((y - dy).abs()) > 1) {
            kept.push((dx, dy));
        }
    }
    kept
}
