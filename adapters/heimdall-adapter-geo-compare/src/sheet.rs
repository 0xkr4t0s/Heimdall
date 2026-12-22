//! The saved picture: the two pictures next to each other, each under its date. Pure.

use std::io::Cursor;

use image::imageops::{self, FilterType};
use image::{ImageFormat, ImageReader, Limits, Rgb, RgbImage, RgbaImage};
use serde::Serialize;

use crate::caption;

/// The longest side of a picture this adapter reads, pixels; Sentinel Hub draws at most 2,500.
const MAX_PX: u32 = 2500;
/// A small picture is enlarged by whole steps, up to this side.
const ENLARGE_TO: u32 = 1024;
/// Between the columns, pixels.
const GAP: u32 = 8;
/// Letters in the longest caption, `BEFORE 2026-06-14 10:05 UTC`, with room at both ends.
const CAPTION_LETTERS: u32 = 28;

const PAPER: Rgb<u8> = Rgb([255, 255, 255]);
const INK: Rgb<u8> = Rgb([20, 24, 28]);
/// Where a picture has no data.
const EMPTY: [u8; 3] = [128, 128, 128];

/// Where things are on the saved picture, pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    /// The size each picture is shown at.
    pub picture_width: u32,
    pub picture_height: u32,
    /// The left edge of each picture.
    pub before_x: u32,
    pub after_x: u32,
    /// The top edge of both.
    pub picture_y: u32,
}

/// Reads a PNG picture.
pub fn open(png: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PX);
    limits.max_image_height = Some(MAX_PX);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

/// The layout for pictures of this size.
fn layout(width: u32, height: u32) -> (Layout, u32) {
    let steps = (ENLARGE_TO / width.max(height)).max(1);
    let (picture_width, picture_height) = (width * steps, height * steps);
    let column = picture_width.max(CAPTION_LETTERS * caption::ADVANCE * 2);
    let scale = (column / (CAPTION_LETTERS * caption::ADVANCE)).clamp(2, 5);
    let picture_y = (caption::HEIGHT + 6) * scale;
    let inset = (column - picture_width) / 2;
    let layout = Layout {
        width: column * 2 + GAP,
        height: picture_y + picture_height,
        picture_width,
        picture_height,
        before_x: inset,
        after_x: column + GAP + inset,
        picture_y,
    };
    (layout, scale)
}

/// `before` and `after` next to each other under their captions, as PNG. Both are shown at the size of
/// the finer one, pixels kept square and unblurred.
pub fn draw(before: &RgbaImage, after: &RgbaImage, captions: [&str; 2]) -> Result<(Vec<u8>, Layout), String> {
    let finer = if before.width() >= after.width() { before } else { after };
    let (layout, scale) = layout(finer.width(), finer.height());
    let mut sheet = RgbImage::from_pixel(layout.width, layout.height, PAPER);
    for (picture, text, x) in [(before, captions[0], layout.before_x), (after, captions[1], layout.after_x)] {
        let shown =
            imageops::resize(picture, layout.picture_width, layout.picture_height, FilterType::Nearest);
        for (px, py, pixel) in shown.enumerate_pixels() {
            let [r, g, b, a] = pixel.0;
            let on_grey = |c: u8, grey: u8| {
                let (a, c, grey) = (u32::from(a), u32::from(c), u32::from(grey));
                u8::try_from((c * a + grey * (255 - a) + 127) / 255).unwrap_or(u8::MAX)
            };
            let flat = Rgb([on_grey(r, EMPTY[0]), on_grey(g, EMPTY[1]), on_grey(b, EMPTY[2])]);
            sheet.put_pixel(x + px, layout.picture_y + py, flat);
        }
        let left = if x == layout.before_x { 0 } else { x - layout.before_x };
        caption::write(&mut sheet, left + 3 * scale, 3 * scale, scale, text, INK);
    }
    let mut out = Cursor::new(Vec::new());
    sheet.write_to(&mut out, ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok((out.into_inner(), layout))
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    fn flat(width: u32, height: u32, colour: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(colour))
    }

    fn read(png: &[u8]) -> RgbImage {
        image::load_from_memory(png).unwrap().into_rgb8()
    }

    #[test]
    fn the_pictures_stand_side_by_side_under_their_captions() {
        let captions = ["BEFORE 2024-05-12 10:05 UTC", "AFTER 2026-06-14 10:05 UTC"];
        let (png, at) =
            draw(&flat(600, 400, [200, 0, 0, 255]), &flat(300, 200, [0, 0, 200, 255]), captions).unwrap();
        let sheet = read(&png);
        assert_eq!((sheet.width(), sheet.height()), (at.width, at.height));
        // Not enlarged: twice 600 would pass 1,024. The coarser one is shown at the finer one's size.
        assert_eq!((at.picture_width, at.picture_height, at.before_x, at.after_x), (600, 400, 0, 608));
        for (x, colour) in [(at.before_x, [200, 0, 0]), (at.after_x, [0, 0, 200])] {
            for (dx, dy) in [(0, 0), (599, 399)] {
                assert_eq!(sheet.get_pixel(x + dx, at.picture_y + dy).0, colour);
            }
        }
        // Both captions have ink, and it stays above the pictures and inside its own column.
        let ink = |from: u32, to: u32| {
            (from..to)
                .flat_map(|x| (0..at.picture_y).map(move |y| (x, y)))
                .filter(|(x, y)| *sheet.get_pixel(*x, *y) == INK)
                .count()
        };
        assert!(ink(0, 600) > 200 && ink(608, 1208) > 200);
        assert_eq!((ink(590, 612), ink(1198, 1208)), (0, 0));
        let again = draw(&flat(600, 400, [200, 0, 0, 255]), &flat(300, 200, [0, 0, 200, 255]), captions);
        assert_eq!(again.unwrap().0, png);
    }

    #[test]
    fn a_small_picture_is_enlarged_and_one_too_narrow_for_its_caption_is_centred() {
        let (_, at) = draw(&flat(50, 50, [1, 2, 3, 255]), &flat(50, 50, [1, 2, 3, 255]), ["", ""]).unwrap();
        assert_eq!((at.picture_width, at.picture_height), (1000, 1000));
        let tall = flat(20, 1000, [1, 2, 3, 255]);
        let (png, at) = draw(&tall, &tall, ["", ""]).unwrap();
        assert_eq!((at.picture_width, at.before_x), (20, (28 * 6 * 2 - 20) / 2));
        let sheet = read(&png);
        assert_eq!(sheet.get_pixel(at.before_x, at.picture_y).0, [1, 2, 3]);
        assert_eq!(sheet.get_pixel(at.before_x - 1, at.picture_y).0, PAPER.0);
        assert_eq!(sheet.get_pixel(at.after_x + 19, at.height - 1).0, [1, 2, 3]);
    }

    #[test]
    fn pixels_without_data_are_grey() {
        let (png, at) = draw(&flat(600, 600, [0; 4]), &flat(600, 600, [0, 0, 0, 255]), ["", ""]).unwrap();
        let sheet = read(&png);
        assert_eq!(sheet.get_pixel(at.before_x, at.picture_y).0, EMPTY);
        assert_eq!(sheet.get_pixel(at.after_x, at.picture_y).0, [0, 0, 0]);
    }

    #[test]
    fn only_a_png_within_the_limit_is_read() {
        let png = |w: u32| {
            let mut out = Cursor::new(Vec::new());
            flat(w, 1, [1, 1, 1, 255]).write_to(&mut out, ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert!(open(&png(MAX_PX)).is_some());
        assert!(open(&png(MAX_PX + 1)).is_none());
        assert!(open(b"GIF89a").is_none());
    }
}
