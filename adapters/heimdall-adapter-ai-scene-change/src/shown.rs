//! The two pictures as the model sees them, and the way back from its pixels to the place. Pure.
//!
//! Both are shown at one size with one tone curve, so a difference between them is one on the ground
//! or in the light, never one of the drawing. A small picture is enlarged: a model reads a
//! 300-pixel picture poorly. Sentinel-2 pictures are dark (a forest is about 19 of 255), so the curve
//! lifts the darker one to a middle grey.

use std::io::Cursor;

use heimdall_adapter_sdk::AdapterError;
use heimdall_imaging::ImageLimits;
use image::imageops::{self, FilterType};
use image::{ImageFormat, Rgb, RgbImage, RgbaImage};

use crate::picture::Picture;

/// A small picture is enlarged by whole steps, up to this side.
const ENLARGE_TO: u32 = 1280;
/// Where a picture has no data.
const EMPTY: Rgb<u8> = Rgb([128, 128, 128]);
/// What the darker picture's middle brightness is lifted to, 0 to 1.
const MIDDLE: f64 = 0.42;
/// The strongest lift.
const MIN_GAMMA: f64 = 0.4;
/// Cells on a side of the grid that hidden ground is counted on.
const GRID: u32 = 64;

/// The size of what the satellite itself can tell apart, ground metres: the picture may be drawn
/// finer than that, which adds no detail.
fn native_m(style: &str) -> f64 {
    if style == "swir" { 20.0 } else { 10.0 }
}

/// The pair as shown.
#[derive(Debug, Clone)]
pub struct Shown {
    pub before_png: Vec<u8>,
    pub after_png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Ground metres per pixel shown.
    pub shown_m: f64,
    /// Ground metres of the finest detail either picture holds.
    pub detail_m: f64,
    /// The brightness curve both were drawn with; 1 leaves them as they are.
    pub gamma: f64,
    /// The share of each picture without data, before and after.
    pub empty: [f64; 2],
    bbox: [f64; 4],
    /// Both at one size, with no curve on them.
    plain: [RgbaImage; 2],
}

fn has_data(pixel: &image::Rgba<u8>) -> bool {
    pixel.0[3] > 127
}

/// The middle brightness of the pixels that hold data, 0 to 1.
fn middle(picture: &RgbaImage) -> Option<f64> {
    let mut counts = [0u64; 256];
    for p in picture.pixels().filter(|p| has_data(p)) {
        let [r, g, b, _] = p.0.map(u32::from);
        counts[((299 * r + 587 * g + 114 * b) / 1000).min(255) as usize] += 1;
    }
    let half = counts.iter().sum::<u64>().div_ceil(2);
    let mut seen = 0;
    for (value, count) in (0u32..).zip(counts) {
        seen += count;
        if seen >= half && half > 0 {
            return Some(f64::from(value) / 255.0);
        }
    }
    None
}

/// The curve that lifts the darker picture's middle to [`MIDDLE`]. Never darkens: a cloudy picture
/// must not hide the clear one. Radar brightness is a measurement, so it is left alone.
fn gamma(pictures: &[RgbaImage; 2], style: &str) -> f64 {
    let darker = pictures.iter().filter_map(middle).fold(1.0, f64::min);
    if style.starts_with("radar") || darker >= MIDDLE {
        return 1.0;
    }
    (MIDDLE.ln() / darker.max(1.0 / 255.0).ln()).clamp(MIN_GAMMA, 1.0)
}

fn png(picture: &RgbaImage, curve: &[u8]) -> Result<Vec<u8>, AdapterError> {
    let flat = RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let pixel = picture.get_pixel(x, y);
        let [r, g, b, _] = pixel.0;
        if has_data(pixel) { Rgb([r, g, b].map(|c| curve[usize::from(c)])) } else { EMPTY }
    });
    let mut out = Cursor::new(Vec::new());
    flat.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| AdapterError::parse_error(format!("a picture could not be drawn: {e}")))?;
    Ok(out.into_inner())
}

/// The pair prepared for a model that takes pictures up to `limits`.
pub fn prepare(before: &Picture, after: &Picture, limits: ImageLimits) -> Result<Shown, AdapterError> {
    let finer = if before.pixels.width() >= after.pixels.width() { before } else { after };
    let (width, height) = finer.pixels.dimensions();
    let ground_m = f64::from(width) * finer.side.resolution_m;
    let steps = (1..=(ENLARGE_TO / width.max(height)).max(1))
        .rev()
        .find(|n| limits.fit(width * n, height * n).is_none())
        .unwrap_or(1);
    let (width, height) = (width * steps, height * steps);
    let (width, height) = limits.fit(width, height).unwrap_or((width, height));
    let size = |p: &Picture| {
        if p.pixels.dimensions() == (width, height) {
            return p.pixels.clone();
        }
        let filter = if p.pixels.width() > width { FilterType::Triangle } else { FilterType::CatmullRom };
        imageops::resize(&p.pixels, width, height, filter)
    };
    let plain = [size(before), size(after)];
    let gamma = gamma(&plain, &before.side.style);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 255
    let curve: Vec<u8> =
        (0..=255u32).map(|v| (255.0 * (f64::from(v) / 255.0).powf(gamma)).round() as u8).collect();
    let empty = [0, 1].map(|i: usize| {
        #[allow(clippy::cast_precision_loss)] // a pixel count, exact
        let bare = plain[i].pixels().filter(|p| !has_data(p)).count() as f64;
        bare / f64::from(width) / f64::from(height)
    });
    let shown_m = ground_m / f64::from(width);
    Ok(Shown {
        before_png: png(&plain[0], &curve)?,
        after_png: png(&plain[1], &curve)?,
        width,
        height,
        shown_m,
        detail_m: shown_m
            .max(before.side.resolution_m)
            .max(after.side.resolution_m)
            .max(native_m(&before.side.style)),
        gamma,
        empty,
        bbox: before.bbox,
        plain,
    })
}

/// A box as fractions of the picture: left, top, right, bottom, 0 to 1.
pub type Fractions = [f64; 4];

impl Shown {
    /// A box in shown pixels as fractions, cut to the picture. `None` unless it is a box with some of it
    /// inside.
    pub fn fractions(&self, shown: &[f64]) -> Option<Fractions> {
        let [x0, y0, x1, y1] = *shown else { return None };
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let b = [x0 / w, y0 / h, x1 / w, y1 / h];
        if b.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let b = b.map(|v| v.clamp(0.0, 1.0));
        (b[0] < b[2] && b[1] < b[3]).then_some(b)
    }

    /// The box on the map: west, south, east, north. The pictures are drawn in web Mercator, so rows
    /// are even in its y and not in latitude.
    pub fn on_map(&self, b: Fractions) -> [f64; 4] {
        let [west, south, east, north] = self.bbox;
        let y = |lat: f64| lat.to_radians().tan().asinh();
        let lon = |v: f64| west + v * (east - west);
        let lat = |v: f64| (y(north) + v * (y(south) - y(north))).sinh().atan().to_degrees();
        [lon(b[0]), lat(b[3]), lon(b[2]), lat(b[1])]
    }

    /// Width and height of the box on the ground, metres.
    pub fn size_m(&self, b: Fractions) -> [f64; 2] {
        let across = (b[2] - b[0]) * f64::from(self.width) * self.shown_m;
        let down = (b[3] - b[1]) * f64::from(self.height) * self.shown_m;
        [across.round(), down.round()]
    }

    /// The box's pixels in both pictures, before and after.
    fn pixels(&self, b: Fractions) -> impl Iterator<Item = (&image::Rgba<u8>, &image::Rgba<u8>)> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // inside the picture
        let edge = |v: f64, size: u32, up: bool| {
            let at = v * f64::from(size);
            (if up { at.ceil() } else { at.floor() } as u32).min(size)
        };
        let (left, right) = (edge(b[0], self.width, false), edge(b[2], self.width, true));
        let (top, bottom) = (edge(b[1], self.height, false), edge(b[3], self.height, true));
        (top..bottom)
            .flat_map(move |y| (left..right).map(move |x| (x, y)))
            .map(|(x, y)| (self.plain[0].get_pixel(x, y), self.plain[1].get_pixel(x, y)))
    }

    /// True when some of the box has data in both pictures; a change can't be seen in one alone.
    pub fn both_have_data(&self, b: Fractions) -> bool {
        self.pixels(b).any(|(p, q)| has_data(p) && has_data(q))
    }

    /// True when the box holds the very same pixels in both pictures.
    pub fn identical(&self, b: Fractions) -> bool {
        self.pixels(b).all(|(p, q)| p == q)
    }

    /// The share of the place that can't be compared: without data in either picture, or in one of
    /// `hidden`.
    pub fn hidden_share(&self, hidden: &[Fractions]) -> f64 {
        let cells = (0..GRID).flat_map(|y| (0..GRID).map(move |x| (x, y)));
        let covered = cells
            .filter(|(x, y)| {
                let at = [x, y].map(|c| (f64::from(*c) + 0.5) / f64::from(GRID));
                let px = (x * self.width / GRID, y * self.height / GRID);
                self.plain.iter().any(|p| !has_data(p.get_pixel(px.0, px.1)))
                    || hidden.iter().any(|b| b[0] <= at[0] && at[0] <= b[2] && b[1] <= at[1] && at[1] <= b[3])
            })
            .count();
        #[allow(clippy::cast_precision_loss)] // at most 4,096
        let share = covered as f64 / f64::from(GRID * GRID);
        share
    }
}

#[cfg(test)]
mod tests {
    use image::Rgba;
    use time::macros::datetime;

    use super::*;
    use crate::picture::Side;

    fn picture(width: u32, resolution_m: f64, style: &str, f: impl Fn(u32, u32) -> [u8; 4]) -> Picture {
        Picture {
            side: Side {
                sha256: String::new(),
                scene_id: String::new(),
                acquired_at: String::new(),
                style: style.to_owned(),
                resolution_m,
                credit: String::new(),
            },
            at: datetime!(2024-05-12 10:00 UTC),
            bbox: [10.0, 50.0, 11.0, 60.0],
            pixels: RgbaImage::from_fn(width, width, |x, y| Rgba(f(x, y))),
        }
    }

    fn grey(width: u32, value: u8) -> Picture {
        picture(width, 10.0, "true_color", |_, _| [value, value, value, 255])
    }

    fn first(png: &[u8]) -> [u8; 3] {
        image::load_from_memory(png).unwrap().into_rgb8().get_pixel(0, 0).0
    }

    #[test]
    fn both_are_shown_at_one_size_the_model_takes() {
        let limits = ImageLimits::default();
        let s = prepare(&grey(300, 120), &grey(150, 120), limits).unwrap();
        assert_eq!((s.width, s.height), (1200, 1200));
        assert!((s.shown_m - 2.5).abs() < 1e-9 && (s.detail_m - 10.0).abs() < 1e-9);
        for png in [&s.before_png, &s.after_png] {
            let part = heimdall_imaging::prepare_image(png, "x", limits).unwrap();
            assert_eq!((part.width(), part.height()), (1200, 1200));
        }
        // Shrunk: a pixel shown covers more ground, and so does the finest detail.
        let s = prepare(&grey(2000, 120), &grey(2000, 120), ImageLimits::edge(500)).unwrap();
        assert_eq!((s.width, s.height), (500, 500));
        assert!((s.detail_m - 40.0).abs() < 1e-9);
        // A limit below the enlarged size enlarges less.
        let s = prepare(&grey(300, 120), &grey(300, 120), ImageLimits::edge(700)).unwrap();
        assert_eq!(s.width, 600);
    }

    #[test]
    fn detail_is_never_finer_than_the_satellite_sees() {
        let two = |style| picture(300, 2.0, style, |_, _| [90, 90, 90, 255]);
        let detail = |style| prepare(&two(style), &two(style), ImageLimits::edge(300)).unwrap().detail_m;
        assert_eq!([detail("true_color"), detail("swir")], [10.0, 20.0]);
    }

    #[test]
    fn one_curve_lifts_both_and_a_cloudy_picture_does_not_stop_it() {
        let s = prepare(&grey(300, 19), &grey(300, 255), ImageLimits::edge(300)).unwrap();
        assert!(s.gamma < 0.5);
        assert!(first(&s.before_png)[0] > 80);
        assert_eq!(first(&s.after_png), [255; 3]);
        let bright = prepare(&grey(300, 130), &grey(300, 200), ImageLimits::edge(300)).unwrap();
        assert!((bright.gamma - 1.0).abs() < f64::EPSILON);
        let radar = picture(300, 10.0, "radar", |_, _| [19, 19, 19, 255]);
        assert_eq!(first(&prepare(&radar, &radar, ImageLimits::edge(300)).unwrap().before_png), [19; 3]);
    }

    #[test]
    fn a_box_is_cut_to_the_picture_and_lies_on_the_map() {
        let s = prepare(&grey(300, 120), &grey(300, 120), ImageLimits::edge(300)).unwrap();
        assert_eq!(s.fractions(&[-5.0, 0.0, 150.0, 75.0]), Some([0.0, 0.0, 0.5, 0.25]));
        for bad in [
            &[150.0, 0.0, 10.0, 10.0][..],
            &[310.0, 0.0, 320.0, 10.0],
            &[0.0, 0.0, 10.0],
            &[0.0, f64::NAN, 10.0, 10.0],
        ] {
            assert_eq!(s.fractions(bad), None);
        }
        assert_eq!(s.size_m([0.0, 0.0, 0.5, 0.25]), [1500.0, 750.0]);
        let whole = s.on_map([0.0, 0.0, 1.0, 1.0]);
        assert!(whole.iter().zip([10.0, 50.0, 11.0, 60.0]).all(|(a, b)| (a - b).abs() < 1e-9));
        // Half way down in web Mercator between 50° and 60° north is north of 55°.
        let half = s.on_map([0.0, 0.0, 1.0, 0.5])[1];
        assert!((55.2..55.5).contains(&half), "{half}");
    }

    #[test]
    fn ground_without_data_can_not_be_compared() {
        let left_empty = picture(300, 10.0, "true_color", |x, _| [90, 90, 90, if x < 150 { 0 } else { 255 }]);
        let s = prepare(&left_empty, &grey(300, 90), ImageLimits::edge(300)).unwrap();
        assert!((s.empty[0] - 0.5).abs() < 0.01 && s.empty[1] == 0.0);
        assert_eq!(first(&s.before_png), EMPTY.0);
        assert!(!s.both_have_data([0.1, 0.1, 0.4, 0.4]) && s.both_have_data([0.4, 0.1, 0.6, 0.4]));
        assert!(s.identical([0.6, 0.6, 0.9, 0.9]) && !s.identical([0.1, 0.1, 0.4, 0.4]));
        assert!((s.hidden_share(&[]) - 0.5).abs() < 0.02);
        // Overlapping boxes count once.
        assert!((s.hidden_share(&[[0.25, 0.0, 0.75, 1.0], [0.5, 0.0, 0.75, 1.0]]) - 0.75).abs() < 0.02);
    }
}
