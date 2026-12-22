//! Error level analysis: the image is saved again as a JPEG and the difference is shown, amplified.
//!
//! An area that has been through JPEG fewer times than its surroundings, or at a higher quality,
//! tends to change more. Edges and fine texture always change more than smooth areas, so only
//! areas of like content compare.

use image::RgbImage;

use crate::draw::to_u8;
use crate::jpeg::{self, Block};
use crate::picture::Picture;

/// The difference is never amplified more than this: past it the overlay shows rounding only.
const MAX_AMPLIFICATION: f32 = 40.0;

/// The outcome of the check.
#[derive(Debug, Clone)]
pub struct ErrorLevels {
    /// The difference in each channel times `amplification`.
    pub overlay: RgbImage,
    pub amplification: f32,
    /// The mean over the image of a pixel's largest channel difference, 0 to 255.
    pub mean: f32,
    /// 99 pixels in 100 change by no more than this.
    pub percentile_99: u8,
    pub max: u8,
}

/// Compares the image with itself saved at `quality` (4:4:4, libjpeg's tables).
pub fn error_levels(picture: &Picture, quality: u8) -> ErrorLevels {
    let mut overlay = resaved(&picture.rgb, quality);
    let mut histogram = [0u64; 256];
    for (after, before) in overlay.pixels_mut().zip(picture.rgb.pixels()) {
        for c in 0..3 {
            after[c] = after[c].abs_diff(before[c]);
        }
        histogram[usize::from(after[0].max(after[1]).max(after[2]))] += 1;
    }
    let pixels: u64 = histogram.iter().sum();
    let percentile = |share: f64| -> u8 {
        let mut seen = 0;
        histogram
            .iter()
            .position(|&n| {
                seen += n;
                seen as f64 >= share * pixels as f64
            })
            .unwrap_or(255) as u8
    };
    // The few largest differences would leave the rest dark, so 1 pixel in 1,000 may clip.
    let amplification = (255.0 / f32::from(percentile(0.999).max(1))).min(MAX_AMPLIFICATION);
    for value in overlay.iter_mut() {
        *value = to_u8(f32::from(*value) * amplification);
    }
    let total: f64 = histogram.iter().enumerate().map(|(v, &n)| v as f64 * n as f64).sum();
    ErrorLevels {
        overlay,
        amplification,
        mean: (total / pixels as f64) as f32,
        percentile_99: percentile(0.99),
        max: histogram.iter().rposition(|&n| n > 0).unwrap_or(0) as u8,
    }
}

/// The image as it looks after a JPEG save at `quality`: colour conversion, DCT, quantisation and
/// back. The entropy coding between them loses nothing, so it is left out.
fn resaved(rgb: &RgbImage, quality: u8) -> RgbImage {
    let tables = [&jpeg::LUMINANCE, &jpeg::CHROMINANCE].map(|t| jpeg::steps(&jpeg::scaled(t, quality)));
    let (width, height) = (rgb.width() as usize, rgb.height() as usize);
    let source = rgb.as_raw();
    let mut out = RgbImage::new(rgb.width(), rgb.height());
    let target: &mut [u8] = &mut out;
    for top in (0..height).step_by(8) {
        for left in (0..width).step_by(8) {
            // Luma and chroma, centred on 0; past the edge the last pixel repeats.
            let mut planes = [[0f32; 64]; 3];
            let [lumas, blues, reds] = &mut planes;
            for (i, ((l, cb), cr)) in lumas.iter_mut().zip(blues).zip(reds).enumerate() {
                let (x, y) = ((left + i % 8).min(width - 1), (top + i / 8).min(height - 1));
                let p = (y * width + x) * 3;
                let [r, g, b] = [source[p], source[p + 1], source[p + 2]].map(f32::from);
                *l = jpeg::round(0.299 * r + 0.587 * g + 0.114 * b) - 128.0;
                *cb = jpeg::round(-0.168_736 * r - 0.331_264 * g + 0.5 * b);
                *cr = jpeg::round(0.5 * r - 0.418_688 * g - 0.081_312 * b);
            }
            let save = |plane: &Block, table: usize| -> Block {
                jpeg::inverse_dct(&jpeg::quantised(&jpeg::dct(plane), &tables[table])).map(jpeg::round)
            };
            let [luma, blue, red] = [save(&planes[0], 0), save(&planes[1], 1), save(&planes[2], 1)];
            for i in 0..64 {
                let (x, y) = (left + i % 8, top + i / 8);
                if x >= width || y >= height {
                    continue;
                }
                let (l, cb, cr) = ((luma[i] + 128.0).clamp(0.0, 255.0), blue[i], red[i]);
                let p = (y * width + x) * 3;
                target[p] = to_u8(l + 1.402 * cr);
                target[p + 1] = to_u8(l - 0.344_136 * cb - 0.714_136 * cr);
                target[p + 2] = to_u8(l + 1.772 * cb);
            }
        }
    }
    out
}
