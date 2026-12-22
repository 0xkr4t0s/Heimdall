//! The pictures of a verification bundle (05 §2 rule 9, 13 §7.1): a region of the subject, and the subject
//! and the reference side by side. Pure functions from the files' bytes to PNG bytes; the same input
//! gives the same bytes.

use std::io::Cursor;

use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits, Rgba, RgbaImage};

use heimdall_imaging::PILLOW_MAX_IMAGE_PIXELS;

/// A side of the side-by-side picture fits in this many pixels.
pub const PANEL: (u32, u32) = (1600, 1200);
/// A small region is enlarged at most this much, so it can be compared without being invented.
pub const MAX_ENLARGE: f64 = 4.0;
/// Pixels between the two sides.
pub const GAP: u32 = 16;
const BACKGROUND: Rgba<u8> = Rgba([128, 128, 128, 255]);

/// A region of a picture as shares of its size, `[x0, y0, x1, y1]`, x0 < x1 and y0 < y1.
pub type Region = [f64; 4];

/// A region in the pixels of the picture as shown (upright).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelBox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A picture as shown: its first frame, turned upright by its EXIF orientation.
pub struct Picture {
    image: DynamicImage,
    icc: Option<Vec<u8>>,
}

impl Picture {
    /// Decodes `raw`; the error says why it can't be used.
    pub fn open(raw: &[u8]) -> Result<Self, String> {
        let unreadable = |e: image::ImageError| format!("it can't be decoded: {e}");
        let mut reader =
            ImageReader::new(Cursor::new(raw)).with_guessed_format().map_err(|e| unreadable(e.into()))?;
        // The pixel count is checked below, before anything is decoded.
        reader.limits(Limits::no_limits());
        let mut decoder = reader.into_decoder().map_err(unreadable)?;
        let (w, h) = decoder.dimensions();
        if u64::from(w) * u64::from(h) > PILLOW_MAX_IMAGE_PIXELS {
            return Err(format!("it is too large to decode ({w}x{h})"));
        }
        let orientation = decoder.orientation().map_err(unreadable)?;
        let icc = decoder.icc_profile().ok().flatten();
        let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
        image.apply_orientation(orientation);
        // The decoder turns CMYK into RGB, whose pixels the file's own profile no longer describes.
        let space: &[u8] = if image.color().has_color() { b"RGB " } else { b"GRAY" };
        let icc = icc.filter(|profile| profile.get(16..20) == Some(space));
        Ok(Self { image, icc })
    }

    /// The region in whole pixels: every pixel it touches, at least one.
    pub fn pixels(&self, region: &Region) -> PixelBox {
        let axis = |from: f64, to: f64, size: u32| {
            let n = f64::from(size);
            let start = ((from * n).floor().max(0.0) as u32).min(size.saturating_sub(1));
            let end = ((to * n).ceil() as u32).clamp(start + 1, size.max(start + 1));
            (start, end - start)
        };
        let (x, width) = axis(region[0], region[2], self.image.width());
        let (y, height) = axis(region[1], region[3], self.image.height());
        PixelBox { x, y, width, height }
    }

    /// The region alone, at the picture's own resolution and in its own colour profile.
    pub fn crop(&self, b: PixelBox) -> Self {
        Self { image: self.image.crop_imm(b.x, b.y, b.width, b.height), icc: self.icc.clone() }
    }

    /// Width and height.
    pub fn size(&self) -> (u32, u32) {
        (self.image.width(), self.image.height())
    }

    /// A small picture enlarged until its long edge is `edge` pixels or it is [`MAX_ENLARGE`] times its
    /// size; a larger one as it is.
    pub fn enlarged(self, edge: u32) -> Self {
        let (w, h) = self.size();
        let scale = (f64::from(edge) / f64::from(w.max(h))).min(MAX_ENLARGE);
        if scale <= 1.0 {
            return self;
        }
        let size = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
        Self { image: self.image.resize_exact(size(w), size(h), FilterType::Lanczos3), icc: self.icc }
    }

    /// Lossless PNG, with the colour profile and nothing else of the source's metadata.
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut encoder = PngEncoder::new(&mut out);
        if let Some(icc) = &self.icc {
            // A PNG can always hold a profile; the error is for formats that can't.
            encoder.set_icc_profile(icc.clone()).map_err(|e| e.to_string())?;
        }
        self.image.write_with_encoder(encoder).map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn panel(&self) -> RgbaImage {
        let (w, h) = (f64::from(self.image.width()), f64::from(self.image.height()));
        let scale = (f64::from(PANEL.0) / w).min(f64::from(PANEL.1) / h).min(MAX_ENLARGE);
        let size = |n: f64, max: u32| ((n * scale).round() as u32).clamp(1, max);
        let (w, h) = (size(w, PANEL.0), size(h, PANEL.1));
        imageops::resize(&self.image.to_rgba8(), w, h, FilterType::Lanczos3)
    }
}

/// `left` and `right` next to each other on grey, each as large as [`PANEL`] and [`MAX_ENLARGE`]
/// allow, centred on one line.
pub fn side_by_side(left: &Picture, right: &Picture) -> Result<Vec<u8>, String> {
    let (l, r) = (left.panel(), right.panel());
    let height = l.height().max(r.height());
    let mut canvas = RgbaImage::from_pixel(l.width() + GAP + r.width(), height, BACKGROUND);
    let middle = |p: &RgbaImage| i64::from((height - p.height()) / 2);
    imageops::overlay(&mut canvas, &l, 0, middle(&l));
    imageops::overlay(&mut canvas, &r, i64::from(l.width() + GAP), middle(&r));
    Picture { image: DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(canvas).to_rgb8()), icc: None }.png()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use image::{GenericImageView, ImageFormat, RgbImage};

    fn png(w: u32, h: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbImage::from_fn(w, h, |x, y| image::Rgb(at(x, y))).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_region_covers_every_pixel_it_touches_and_stays_inside() {
        let p = Picture::open(&png(10, 4, |_, _| [0; 3])).unwrap();
        let px = |r| {
            let b = p.pixels(&r);
            (b.x, b.y, b.width, b.height)
        };
        assert_eq!(px([0.0, 0.0, 1.0, 1.0]), (0, 0, 10, 4));
        assert_eq!(px([0.25, 0.5, 0.55, 0.75]), (2, 2, 4, 1));
        assert_eq!(px([0.999, 0.999, 1.0, 1.0]), (9, 3, 1, 1));
        assert_eq!(px([0.5, 0.5, 0.500_01, 0.500_01]), (5, 2, 1, 1));
    }

    #[test]
    fn a_crop_keeps_the_pixels_as_they_are() {
        let p = Picture::open(&png(10, 4, |x, y| [x as u8 * 20, y as u8 * 50, 7])).unwrap();
        let cut = p.crop(PixelBox { x: 3, y: 1, width: 4, height: 2 }).png().unwrap();
        let cut = image::load_from_memory(&cut).unwrap();
        assert_eq!(cut.dimensions(), (4, 2));
        assert_eq!(cut.get_pixel(0, 0).0, [60, 50, 7, 255]);
        assert_eq!(cut.get_pixel(3, 1).0, [120, 100, 7, 255]);
    }

    #[test]
    fn a_small_picture_is_enlarged_up_to_a_limit() {
        let size = |w, h| Picture::open(&png(w, h, |_, _| [9; 3])).unwrap().enlarged(1000).size();
        assert_eq!(size(100, 50), (400, 200));
        assert_eq!(size(500, 250), (1000, 500));
        assert_eq!(size(1200, 3), (1200, 3));
    }

    #[test]
    fn a_profile_is_kept_only_when_it_fits_the_pixels() {
        let kept = |space: &[u8; 4]| {
            let mut profile = vec![0; 128];
            profile[16..20].copy_from_slice(space);
            let mut raw = Vec::new();
            let mut encoder = PngEncoder::new(&mut raw);
            encoder.set_icc_profile(profile.clone()).unwrap();
            RgbImage::new(4, 4).write_with_encoder(encoder).unwrap();
            let out = Picture::open(&raw).unwrap().png().unwrap();
            let icc = ImageReader::with_format(Cursor::new(out), ImageFormat::Png)
                .into_decoder()
                .unwrap()
                .icc_profile()
                .unwrap();
            icc == Some(profile)
        };
        assert!(kept(b"RGB "));
        assert!(!kept(b"CMYK"));
        assert!(!kept(b"GRAY"));
    }

    #[test]
    fn the_sides_are_scaled_to_compare_and_centred() {
        let left = Picture::open(&png(100, 50, |_, _| [255, 0, 0])).unwrap(); // enlarged 4 times
        let right = Picture::open(&png(3200, 1600, |_, _| [0, 0, 255])).unwrap(); // halved
        let out = side_by_side(&left, &right).unwrap();
        assert_eq!(out, side_by_side(&left, &right).unwrap());
        let out = image::load_from_memory(&out).unwrap();
        assert_eq!(out.dimensions(), (400 + 16 + 1600, 800));
        assert_eq!(out.get_pixel(200, 400).0, [255, 0, 0, 255]);
        assert_eq!(out.get_pixel(200, 10).0, [128, 128, 128, 255]);
        assert_eq!(out.get_pixel(408, 400).0, [128, 128, 128, 255]);
        assert_eq!(out.get_pixel(1000, 10).0, [0, 0, 255, 255]);
    }

    #[test]
    fn what_is_not_a_picture_says_why() {
        assert!(Picture::open(b"{}").err().unwrap().starts_with("it can't be decoded"));
        let mut cut = png(64, 64, |x, y| [x as u8, y as u8, (x * y) as u8]);
        cut.truncate(cut.len() / 2);
        assert!(Picture::open(&cut).is_err());
    }
}
