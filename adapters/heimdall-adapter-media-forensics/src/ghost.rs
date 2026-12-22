//! JPEG ghosts: whether the image, or part of it, was saved as a JPEG at a lower quality before.
//!
//! (H. Farid, "Exposing digital forgeries from JPEG ghosts", 2009.) Coefficients that were once
//! rounded to the steps of quality q barely change when they are rounded to those steps again. So
//! for each quality the error of doing so is compared with the error a few steps of quality either
//! side: an area saved at q before shows a sharp dip there, any other area none.
//!
//! The 8×8 grid of the earlier save must be the grid of this file, which holds for a photo that was
//! opened, edited and saved again, and not after it was cropped or resized. What was pasted into
//! such a photo then stands out as the area without the ghost.

use crate::grid::{Area, areas, box_sum};
use crate::jpeg::{self, Block};
use crate::picture::{Picture, Rect};

/// The qualities tried. Below these the steps are so coarse that few coefficients are left to go by.
const LOWEST: u8 = 57;
const HIGHEST: u8 = 95;
/// A quality is compared with those this far either side.
const APART: u8 = 4;
/// How far below the file's own quality an earlier one must lie to be told apart.
const BELOW_FILE: u8 = 4;
/// Errors are summed over squares of 5 by 5 blocks.
const RADIUS: usize = 2;
/// The dip at which an area counts as having the ghost, and under which it counts as not having it.
/// Between them it is left open.
const GHOST: f32 = 0.3;
const NO_GHOST: f32 = 0.12;
/// An area counts from this many blocks, or 1% of the image.
const MIN_BLOCKS: usize = 40;
/// The least squared error a block must have a few qualities up, or it is too smooth to go by.
const LEAST_ERROR: f32 = 20.0;

/// The outcome of the check.
#[derive(Debug, Clone, PartialEq)]
pub struct Ghost {
    /// The earlier quality, on libjpeg's scale, give or take one.
    pub quality: u8,
    /// Blocks across; the maps below hold one value a block of 8×8 pixels.
    pub across: usize,
    /// The depth of the dip, 0 to 1; none where the image is too smooth to tell.
    pub depth: Vec<Option<f32>>,
    /// The share of the readable image that has the ghost.
    pub share: f32,
    /// Areas that have it, and areas that clearly don't, largest first.
    pub with: Vec<Area>,
    pub without: Vec<Area>,
}

impl Ghost {
    /// True when some areas have the ghost and others clearly don't: they have different pasts.
    pub fn mixed(&self) -> bool {
        !self.without.is_empty()
    }

    /// The areas that differ from most of the image.
    pub fn odd_areas(&self) -> &[Area] {
        let blocks = |areas: &[Area]| areas.iter().map(|a| a.cells.len()).sum::<usize>();
        if !self.mixed() {
            &[]
        } else if blocks(&self.with) < blocks(&self.without) {
            &self.with
        } else {
            &self.without
        }
    }
}

/// A box in blocks, in pixels.
pub fn in_pixels(r: Rect) -> Rect {
    Rect { x: r.x * 8, y: r.y * 8, width: r.width * 8, height: r.height * 8 }
}

/// Looks for the clearest ghost. `file_quality` is the quality of the file itself when it is a JPEG:
/// only lower ones can show.
pub fn find(picture: &Picture, file_quality: Option<u8>) -> Option<Ghost> {
    let last = file_quality.map_or(HIGHEST, |q| HIGHEST.min(q.saturating_sub(BELOW_FILE)));
    if last < LOWEST {
        return None;
    }
    let across = picture.width() / 8;
    // The errors for LOWEST - APART up to last + APART.
    let errors: Vec<Vec<f32>> = resaving_errors(picture, LOWEST - APART, last + APART)
        .iter()
        .map(|values| box_sum(values, across, RADIUS))
        .collect();
    let blocks = across * (picture.height() / 8);
    let least = MIN_BLOCKS.max(blocks / 100);
    let apart = usize::from(APART);
    let mut best: Option<(f32, Ghost)> = None;
    for quality in LOWEST..=last {
        let i = usize::from(quality - LOWEST) + apart;
        let (coarser, own, finer) = (&errors[i - apart], &errors[i], &errors[i + apart]);
        let depth: Vec<Option<f32>> = (0..blocks).map(|b| dip(coarser[b], own[b], finer[b])).collect();
        let is_ghost: Vec<bool> = depth.iter().map(|d| d.is_some_and(|d| d > GHOST)).collect();
        let with = areas(&is_ghost, across, least);
        let weight: f32 = with.iter().flat_map(|a| &a.cells).filter_map(|&b| depth[b as usize]).sum();
        if with.is_empty() || best.as_ref().is_some_and(|(w, _)| *w >= weight) {
            continue;
        }
        let is_not: Vec<bool> = (0..blocks)
            .map(|b| depth[b].is_some_and(|d| d < NO_GHOST) && would_show(coarser[b], finer[b], quality))
            .collect();
        let without = areas(&is_not, across, least);
        let readable = depth.iter().flatten().count();
        let share = is_ghost.iter().filter(|g| **g).count() as f32 / readable as f32;
        best = Some((weight, Ghost { quality, across, depth, share, with, without }));
    }
    best.map(|(_, ghost)| ghost)
}

/// The number of blocks an error is summed over.
const BLOCKS: f32 = ((2 * RADIUS + 1) * (2 * RADIUS + 1)) as f32;

/// How far the error at a quality lies below what the qualities either side lead one to expect,
/// as a share of it. None when the errors are too small, or too alike, to say.
fn dip(coarser: f32, own: f32, finer: f32) -> Option<f32> {
    (finer > LEAST_ERROR * BLOCKS && coarser > 1.15 * finer).then(|| 1.0 - own / (coarser * finer).sqrt())
}

/// Whether an area would show a ghost if it had one, so that not showing it means something: the
/// errors either side differ by at least a quarter of what the two qualities' steps can make them.
fn would_show(coarser: f32, finer: f32, quality: u8) -> bool {
    let scale = |q: u8| 200.0 - 2.0 * f32::from(q); // libjpeg's, from quality 50; close enough below
    let most = (scale(quality - APART) / scale(quality + APART)).powi(2);
    coarser > (1.0 + (most - 1.0) / 4.0).min(1.5) * finer
}

/// For each quality from `first` to `last`: each whole block's squared error after its luma is
/// rounded to that quality's steps.
fn resaving_errors(picture: &Picture, first: u8, last: u8) -> Vec<Vec<f32>> {
    // Dividing is slow, so each step is held with its inverse.
    let tables: Vec<([f32; 64], [f32; 64])> = (first..=last)
        .map(|q| {
            let steps = jpeg::steps(&jpeg::scaled(&jpeg::LUMINANCE, q));
            (steps, steps.map(|s| 1.0 / s))
        })
        .collect();
    let width = picture.width();
    let (across, down) = (width / 8, picture.height() / 8);
    let luma = picture.luma();
    let mut errors = vec![vec![0f32; across * down]; tables.len()];
    for b in 0..across * down {
        let from = b / across * 8 * width + b % across * 8;
        let block: Block = std::array::from_fn(|i| luma[from + i / 8 * width + i % 8] - 128.0);
        let coefficients = jpeg::dct(&block);
        for ((steps, inverse), out) in tables.iter().zip(&mut errors) {
            let mut lanes = [0f32; 8];
            for row in 0..8 {
                for (lane, sum) in lanes.iter_mut().enumerate() {
                    let i = row * 8 + lane;
                    let error = coefficients[i] - jpeg::round(coefficients[i] * inverse[i]) * steps[i];
                    *sum += error * error;
                }
            }
            out[b] = lanes.iter().sum();
        }
    }
    errors
}
