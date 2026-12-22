//! Made-up photos for the tests: texture at several scales, with noise, the same every time.
#![allow(dead_code, clippy::unwrap_used)] // each test file uses its own part

use heimdall_adapter_media_forensics::picture::Picture;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{ImageFormat, Rgb, RgbImage};

/// A small random generator (splitmix64), so that the images don't change with a crate's version.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Between 0 and 1.
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Normally distributed, near enough: twelve uniform values added up.
    pub fn normal(&mut self) -> f32 {
        (0..12).map(|_| self.unit()).sum::<f32>() - 6.0
    }
}

/// Texture at scales from 2 to 64 pixels, plus noise of the given standard deviation.
pub fn photo(width: u32, height: u32, seed: u64, noise: f32) -> RgbImage {
    let mut random = Random(seed);
    let (w, h) = (width as usize, height as usize);
    let mut luma = vec![128f32; w * h];
    for scale in [64usize, 32, 16, 8, 4, 2] {
        // Values on a coarse grid, smoothly interpolated.
        let (gw, gh) = (w / scale + 2, h / scale + 2);
        let grid: Vec<f32> = (0..gw * gh).map(|_| random.unit() - 0.5).collect();
        let strength = 30.0 + 0.5 * scale as f32;
        for y in 0..h {
            for x in 0..w {
                let (gx, gy) = (x / scale, y / scale);
                let ease = |t: f32| t * t * (3.0 - 2.0 * t);
                let fx = ease((x % scale) as f32 / scale as f32);
                let fy = ease((y % scale) as f32 / scale as f32);
                let at = |dx: usize, dy: usize| grid[(gy + dy) * gw + gx + dx];
                let top = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
                let bottom = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
                luma[y * w + x] += strength * (top * (1.0 - fy) + bottom * fy);
            }
        }
    }
    RgbImage::from_fn(width, height, |x, y| {
        let v = luma[y as usize * w + x as usize] + noise * random.normal();
        Rgb([v + 6.0, v, v - 9.0].map(|c| c.round().clamp(0.0, 255.0) as u8))
    })
}

pub fn jpeg(image: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    image.write_with_encoder(JpegEncoder::new_with_quality(&mut out, quality)).unwrap();
    out
}

pub fn decoded(raw: &[u8]) -> RgbImage {
    image::load_from_memory(raw).unwrap().into_rgb8()
}

/// The image after a JPEG save.
pub fn resaved(image: &RgbImage, quality: u8) -> RgbImage {
    decoded(&jpeg(image, quality))
}

pub fn paste(onto: &mut RgbImage, from: &RgbImage, x: u32, y: u32) {
    image::imageops::replace(onto, from, i64::from(x), i64::from(y));
}

pub fn cut(from: &RgbImage, x: u32, y: u32, width: u32, height: u32) -> RgbImage {
    image::imageops::crop_imm(from, x, y, width, height).to_image()
}

pub fn picture(rgb: RgbImage) -> Picture {
    Picture { rgb, orientation: Orientation::NoTransforms, format: ImageFormat::Png }
}

/// A JPEG with an EXIF orientation written into it.
pub fn with_orientation(mut jpeg: Vec<u8>, value: u8) -> Vec<u8> {
    // A big-endian TIFF block with one entry: Orientation (0x0112), SHORT, 1.
    let mut app1 = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    app1.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, value, 0, 0, 0, 0, 0, 0]);
    let mut segment = vec![0xFF, 0xE1];
    segment.extend(u16::try_from(app1.len() + 2).unwrap().to_be_bytes());
    segment.extend(app1);
    jpeg.splice(2..2, segment);
    jpeg
}
