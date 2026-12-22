//! The noise map: how much fine noise each area carries, against the image's usual level.
//!
//! One camera at one setting leaves much the same noise all over; a pasted, blurred or generated
//! area may not. Noise is read off the diagonal detail of 2×2 pixels (the HH band of a Haar
//! wavelet), where real edges weigh least. Fine texture still reads as noise.

use image::RgbImage;

use crate::draw::{NO_READING, diverging, tinted};
use crate::grid::box_sum;
use crate::picture::Picture;

/// The side of the areas compared, in pixels.
pub const CELL: usize = 16;

/// Levels below this (in grey values) are rounding, and compare as this.
const FLOOR: f32 = 0.2;

/// The outcome of the check.
#[derive(Debug, Clone)]
pub struct NoiseMap {
    /// Blue where an area is quieter than usual, red where it is noisier, full colour at 4 times;
    /// grey where nothing could be measured.
    pub overlay: RgbImage,
    /// The median level over the areas: the standard deviation of the noise, in grey values.
    pub typical: f32,
    /// The levels a tenth of the areas are under, and over.
    pub quiet: f32,
    pub loud: f32,
    /// The share of the measured areas at under half the usual level, and at over twice it.
    pub share_quiet: f32,
    pub share_loud: f32,
}

/// Measures the noise. None when every area is clipped to black or white.
pub fn noise_map(picture: &Picture) -> Option<NoiseMap> {
    let (width, height) = (picture.width(), picture.height());
    let luma = picture.luma();
    // Whole cells only: the strip past the last one is shown as part of it.
    let (across, down) = (width / CELL, height / CELL);
    let mut levels = vec![0f32; across * down];
    let mut measured = vec![0f32; across * down];
    let mut detail = Vec::with_capacity(CELL * CELL / 4);
    for cell in 0..levels.len() {
        let (left, top) = (cell % across * CELL, cell / across * CELL);
        detail.clear();
        let mut sum = 0.0;
        for y in (top..top + CELL).step_by(2) {
            for x in (left..left + CELL).step_by(2) {
                let i = y * width + x;
                let [a, b, c, d] = [luma[i], luma[i + 1], luma[i + width], luma[i + width + 1]];
                detail.push(((a - b - c + d) / 2.0).abs());
                sum += a + b + c + d;
            }
        }
        let mean = sum / (CELL * CELL) as f32;
        if !(4.0..=251.0).contains(&mean) {
            continue; // clipped: the noise was cut off
        }
        levels[cell] = robust_deviation(&mut detail);
        measured[cell] = 1.0;
    }
    // Averaged with the neighbours, which steadies the map.
    let counts = box_sum(&measured, across, 1);
    let levels: Vec<Option<f32>> = box_sum(&levels, across, 1)
        .iter()
        .zip(&counts)
        .zip(&measured)
        .map(|((sum, n), own)| (*own > 0.0).then(|| (sum / n).max(FLOOR)))
        .collect();
    let mut sorted: Vec<f32> = levels.iter().flatten().copied().collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f32::total_cmp);
    let at = |share: f32| sorted[((sorted.len() - 1) as f32 * share) as usize];
    let typical = at(0.5);
    let share = |n: usize| n as f32 / sorted.len() as f32;
    let overlay = tinted(picture, 0.6, |x, y| {
        let cell = (y / CELL).min(down - 1) * across + (x / CELL).min(across - 1);
        Some(levels[cell].map_or(NO_READING, |level| diverging((level / typical).log2() / 2.0)))
    });
    Some(NoiseMap {
        overlay,
        typical,
        quiet: at(0.1),
        loud: at(0.9),
        share_quiet: share(sorted.iter().filter(|&&v| v < typical / 2.0).count()),
        share_loud: share(sorted.iter().filter(|&&v| v > typical * 2.0).count()),
    })
}

/// The standard deviation of normally distributed values from the mean of the smaller three
/// quarters of their magnitudes, which leaves out what edges add.
fn robust_deviation(magnitudes: &mut [f32]) -> f32 {
    /// That mean for a standard deviation of 1.
    const UNIT: f32 = 0.514_9;
    magnitudes.sort_by(f32::total_cmp);
    let kept = magnitudes.len() * 3 / 4;
    magnitudes[..kept].iter().sum::<f32>() / kept as f32 / UNIT
}
