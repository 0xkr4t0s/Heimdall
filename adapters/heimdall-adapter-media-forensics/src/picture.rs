//! The image under examination: its pixels as the file stores them, and the way it is displayed.
//!
//! The checks run on the pixels as stored, because the JPEG block grid lies on those. What they
//! return (overlays, boxes) is turned the way the image is displayed, so an overlay lines up with
//! the image in the browser and a box can be handed to `media_crop`.

use std::io::Cursor;

use image::codecs::png::PngEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage};
use serde::{Deserialize, Serialize};

/// The smallest side the checks accept: below this there are too few 8×8 blocks to compare.
pub const MIN_SIDE: u32 = 64;

/// Overlays of an image with a longer side than this are drawn a whole number of times smaller, so
/// that four of them on a 50-megapixel photo don't take up hundreds of megabytes.
pub const OVERLAY_MAX_EDGE: u32 = 4096;

/// A box in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A decoded image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// The first frame as stored, 8 bits a channel; alpha is dropped.
    pub rgb: RgbImage,
    pub orientation: Orientation,
    pub format: ImageFormat,
}

impl Picture {
    /// Decodes `raw`. The error is a message for the operator.
    pub fn open(raw: &[u8], max_pixels: u64) -> Result<Self, String> {
        let unreadable = |err: image::ImageError| format!("can't read the image: {err}");
        let mut reader =
            ImageReader::new(Cursor::new(raw)).with_guessed_format().map_err(|e| unreadable(e.into()))?;
        let format = reader.format().ok_or("can't read the image: unknown format")?;
        reader.limits(Limits::no_limits()); // the size check below bounds the allocation
        let mut decoder = reader.into_decoder().map_err(unreadable)?;
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > max_pixels {
            return Err(format!("the image is {width}x{height}, too big to examine"));
        }
        if width.min(height) < MIN_SIDE {
            return Err(format!(
                "the image is {width}x{height}, too small to examine ({MIN_SIDE} px a side)"
            ));
        }
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let rgb = DynamicImage::from_decoder(decoder).map_err(unreadable)?.into_rgb8();
        Ok(Self { rgb, orientation, format })
    }

    pub fn width(&self) -> usize {
        self.rgb.width() as usize
    }

    pub fn height(&self) -> usize {
        self.rgb.height() as usize
    }

    /// Width and height as displayed.
    pub fn displayed_size(&self) -> (u32, u32) {
        let (w, h) = self.rgb.dimensions();
        if swaps_sides(self.orientation) { (h, w) } else { (w, h) }
    }

    /// Luma (BT.601, as JPEG), 0 to 255, row by row.
    pub fn luma(&self) -> Vec<f32> {
        self.rgb.as_raw().chunks_exact(3).map(|p| luma(p[0], p[1], p[2])).collect()
    }

    /// A box on the stored pixels, as a box on the displayed image.
    pub fn displayed(&self, r: Rect) -> Rect {
        let (w, h) = self.rgb.dimensions();
        let Rect { x, y, width, height } = r;
        let (right, below) = (w - x - width, h - y - height);
        let (x, y) = match self.orientation {
            Orientation::NoTransforms => (x, y),
            Orientation::FlipHorizontal => (right, y),
            Orientation::Rotate180 => (right, below),
            Orientation::FlipVertical => (x, below),
            Orientation::Rotate90FlipH => (y, x),
            Orientation::Rotate90 => (below, x),
            Orientation::Rotate270FlipH => (below, right),
            Orientation::Rotate270 => (y, right),
        };
        if swaps_sides(self.orientation) {
            Rect { x, y, width: height, height: width }
        } else {
            Rect { x, y, width, height }
        }
    }

    /// How many times smaller than the image its overlays are.
    pub fn overlay_reduction(&self) -> u32 {
        self.rgb.width().max(self.rgb.height()).div_ceil(OVERLAY_MAX_EDGE)
    }

    /// An overlay drawn on the stored pixels, as a PNG of the image as displayed.
    pub fn overlay_png(&self, overlay: RgbImage) -> Result<Vec<u8>, String> {
        let reduction = self.overlay_reduction();
        let overlay = if reduction == 1 {
            overlay
        } else {
            let (w, h) = overlay.dimensions();
            image::imageops::thumbnail(&overlay, w.div_ceil(reduction), h.div_ceil(reduction))
        };
        let mut upright = DynamicImage::ImageRgb8(overlay);
        upright.apply_orientation(self.orientation);
        let mut png = Vec::new();
        upright
            .write_with_encoder(PngEncoder::new(&mut png))
            .map_err(|err| format!("can't write the overlay: {err}"))?;
        Ok(png)
    }
}

fn swaps_sides(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

pub fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}
