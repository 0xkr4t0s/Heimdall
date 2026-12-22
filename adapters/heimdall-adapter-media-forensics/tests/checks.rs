//! Each check on made-up photos whose past is known (08 §3 Media, MV-011).
#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use heimdall_adapter_media_forensics::picture::{OVERLAY_MAX_EDGE, Picture, Rect};
use heimdall_adapter_media_forensics::{clones, ela, ghost, jpeg as jpeg_tables, noise};
use image::metadata::Orientation;
use image::{DynamicImage, Rgb, RgbImage};
use pretty_assertions::assert_eq;

/// The share of the two boxes' joint area that they have in common.
fn overlap(a: Rect, b: Rect) -> f32 {
    let along = |a0: u32, a1: u32, b0: u32, b1: u32| a1.min(b1).saturating_sub(a0.max(b0));
    let common =
        along(a.x, a.x + a.width, b.x, b.x + b.width) * along(a.y, a.y + a.height, b.y, b.y + b.height);
    common as f32 / (a.width * a.height + b.width * b.height - common) as f32
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect { x, y, width, height }
}

// ---- the picture ----

#[test]
fn mv011_boxes_turn_with_the_image() {
    for value in 1..=8 {
        let mut stored = RgbImage::new(200, 120);
        let area = rect(20, 30, 50, 24);
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                stored.put_pixel(x, y, Rgb([255; 3]));
            }
        }
        let orientation = Orientation::from_exif(value).unwrap();
        let picture = Picture { orientation, ..picture(stored.clone()) };
        let mut shown = DynamicImage::ImageRgb8(stored);
        shown.apply_orientation(orientation);
        let shown = shown.into_rgb8();
        assert_eq!(picture.displayed_size(), shown.dimensions(), "orientation {value}");
        let white: Vec<(u32, u32)> =
            shown.enumerate_pixels().filter(|(_, _, p)| p[0] == 255).map(|(x, y, _)| (x, y)).collect();
        let box_of = |v: Vec<u32>| (*v.iter().min().unwrap(), v.iter().max().unwrap() + 1);
        let (x0, x1) = box_of(white.iter().map(|p| p.0).collect());
        let (y0, y1) = box_of(white.iter().map(|p| p.1).collect());
        assert_eq!(picture.displayed(area), rect(x0, y0, x1 - x0, y1 - y0), "orientation {value}");
    }
}

#[test]
fn mv011_overlays_of_very_large_images_are_smaller() {
    let picture = picture(RgbImage::new(2 * OVERLAY_MAX_EDGE + 1, 64));
    assert_eq!(picture.overlay_reduction(), 3);
    let png = picture.overlay_png(picture.rgb.clone()).unwrap();
    assert_eq!(decoded(&png).dimensions(), (2731, 22));
}

// ---- what a JPEG says about itself ----

#[test]
fn mv011_the_quality_scale_is_libjpegs() {
    // libjpeg's luminance tables at 50, 75 and 95 start so.
    assert_eq!(jpeg_tables::scaled(&jpeg_tables::LUMINANCE, 50)[..4], [16, 11, 10, 16]);
    assert_eq!(jpeg_tables::scaled(&jpeg_tables::LUMINANCE, 75)[..4], [8, 6, 5, 8]);
    assert_eq!(jpeg_tables::scaled(&jpeg_tables::LUMINANCE, 95)[..4], [2, 1, 1, 2]);
    for quality in 1..=100 {
        let table = jpeg_tables::scaled(&jpeg_tables::LUMINANCE, quality);
        let (found, exact) = jpeg_tables::quality_of(&table, &jpeg_tables::LUMINANCE);
        assert!(exact);
        assert_eq!(jpeg_tables::scaled(&jpeg_tables::LUMINANCE, found), table, "quality {quality}");
    }
}

#[test]
fn mv011_the_headers_name_quality_and_subsampling() {
    let raw = jpeg(&photo(96, 64, 1, 2.0), 83);
    let found = jpeg_tables::quantisation(&raw).unwrap();
    assert_eq!((found.quality, found.standard_tables, found.progressive), (83, true, false));
    assert_eq!(found.luminance_table, jpeg_tables::scaled(&jpeg_tables::LUMINANCE, 83));
    assert_eq!(
        found.chrominance_table.as_deref(),
        Some(&jpeg_tables::scaled(&jpeg_tables::CHROMINANCE, 83)[..])
    );

    // The same file with one step changed uses tables of its own.
    let mut own = raw.clone();
    let table = own.windows(2).position(|w| w == [0xFF, 0xDB]).unwrap() + 5;
    own[table] += 1;
    let found = jpeg_tables::quantisation(&own).unwrap();
    assert_eq!((found.quality, found.standard_tables), (83, false));
}

#[test]
fn mv011_a_header_written_by_hand() {
    let mut raw = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xDB, 0, 131, 0x10]; // a fill byte, a 16-bit table 0
    raw.extend((1..=64u16).flat_map(u16::to_be_bytes));
    raw.extend([0xFF, 0xC2, 0, 17, 8, 0, 64, 0, 64, 3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0]);
    raw.extend([0xFF, 0xDA, 0, 2]);
    let found = jpeg_tables::quantisation(&raw).unwrap();
    assert!(found.progressive && !found.standard_tables);
    assert_eq!(found.subsampling.as_deref(), Some("4:2:0"));
    // Zigzag order: the third value is the first of the second row.
    assert_eq!(found.luminance_table[..3], [1, 2, 6]);
    assert_eq!(found.luminance_table[8], 3);

    for cut in 0..raw.len() {
        assert_eq!(jpeg_tables::quantisation(&raw[..cut]), None, "cut at {cut}");
    }
    assert_eq!(jpeg_tables::quantisation(b"\x89PNG"), None);
}

#[test]
fn mv011_the_dct_undoes_itself() {
    let mut random = Random(3);
    let block: jpeg_tables::Block = std::array::from_fn(|_| random.unit() * 255.0 - 128.0);
    let coefficients = jpeg_tables::dct(&block);
    let back = jpeg_tables::inverse_dct(&coefficients);
    assert!(block.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-3));
    let energy = |b: &jpeg_tables::Block| b.iter().map(|v| v * v).sum::<f32>();
    assert!((energy(&block) / energy(&coefficients) - 1.0).abs() < 1e-4);
    assert!((jpeg_tables::dct(&[10.0; 64])[0] - 80.0).abs() < 1e-3);
}

// ---- error levels ----

/// The mean brightness of an overlay inside a box.
fn brightness(overlay: &RgbImage, r: Rect) -> f64 {
    let area = cut(overlay, r.x, r.y, r.width, r.height);
    area.iter().map(|&v| f64::from(v)).sum::<f64>() / area.len() as f64
}

#[test]
fn mv011_error_levels_show_what_was_added_to_a_resaved_photo() {
    // The photo was saved at 90; a piece of the same texture that wasn't goes in; quality 90 again.
    let mut image = resaved(&photo(320, 240, 5, 3.0), 90);
    paste(&mut image, &photo(96, 80, 6, 3.0), 120, 80);
    let levels = ela::error_levels(&picture(image), 90);
    let inside = brightness(&levels.overlay, rect(128, 88, 80, 64));
    let outside = brightness(&levels.overlay, rect(8, 8, 96, 200));
    assert!(inside > 3.0 * outside, "inside {inside:.1}, outside {outside:.1}");
    assert!(levels.amplification > 1.0 && levels.mean > 0.0);
    assert!(levels.percentile_99 <= levels.max);
}

#[test]
fn mv011_a_flat_image_has_no_error_levels() {
    let levels = ela::error_levels(&picture(RgbImage::from_pixel(70, 65, Rgb([128; 3]))), 90);
    assert_eq!((levels.max, levels.mean), (0, 0.0));
    assert!(levels.overlay.iter().all(|&v| v == 0));
}

#[test]
fn mv011_the_resave_is_a_jpeg_encoders() {
    // Against a real encoder and decoder at 4:4:4, the overlay's levels are the same but for rounding.
    let image = photo(160, 120, 8, 4.0);
    let real = resaved(&image, 80);
    let total: u64 = image
        .pixels()
        .zip(real.pixels())
        .map(|(a, b)| u64::from((0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap()))
        .sum();
    let real_mean = total as f32 / (160 * 120) as f32;
    let mean = ela::error_levels(&picture(image), 80).mean;
    assert!((mean / real_mean - 1.0).abs() < 0.05, "{mean} against {real_mean}");
}

// ---- noise ----

#[test]
fn mv011_the_noise_map_measures_noise_and_shows_a_quieter_area() {
    let mut random = Random(11);
    let base = |x: u32, y: u32| 90.0 + 0.2 * x as f32 + 0.1 * y as f32;
    let image = RgbImage::from_fn(320, 320, |x, y| {
        let deviation = if (160..256).contains(&x) && (64..160).contains(&y) { 1.0 } else { 6.0 };
        Rgb([(base(x, y) + deviation * random.normal()).round() as u8; 3])
    });
    let map = noise::noise_map(&picture(image)).unwrap();
    assert!((map.typical / 6.0 - 1.0).abs() < 0.1, "{}", map.typical);
    let expected = 36.0 / 400.0; // 6 by 6 of 20 by 20 areas, less a border blurred by its neighbours
    assert!((expected * 0.4..=expected * 1.1).contains(&map.share_quiet), "{}", map.share_quiet);
    assert_eq!(map.share_loud, 0.0);
    let [r, _, b] = map.overlay.get_pixel(208, 112).0;
    assert!(b > 150 && r < 60, "the quiet area is blue: {r} {b}");
    let [r, _, b] = map.overlay.get_pixel(60, 250).0;
    assert!(r.abs_diff(b) < 40, "the usual level has no colour: {r} {b}");
}

#[test]
fn mv011_clipped_areas_have_no_noise_reading() {
    assert!(noise::noise_map(&picture(RgbImage::from_pixel(64, 64, Rgb([255; 3])))).is_none());
    let mut image = photo(128, 128, 4, 3.0);
    paste(&mut image, &RgbImage::new(64, 64), 0, 0);
    let overlay = noise::noise_map(&picture(image)).unwrap().overlay;
    let [r, g, b] = overlay.get_pixel(20, 20).0;
    assert_eq!((r, g), (g, b), "grey where it was clipped");
}

// ---- copied areas ----

#[test]
fn mv011_a_copied_area_is_found_with_its_copy() {
    for quality in [None, Some(85)] {
        let mut image = photo(480, 360, 21, 2.0);
        let piece = cut(&image, 51, 60, 97, 83);
        paste(&mut image, &piece, 303, 201);
        let image = quality.map_or(image.clone(), |q| resaved(&image, q));
        let found = clones::find(&picture(image), 1600);
        let [pair] = found.pairs.as_slice() else { panic!("one pair: {:?}", found.pairs) };
        assert!(overlap(pair.first, rect(51, 60, 97, 83)) > 0.85, "{quality:?} {pair:?}");
        assert!(overlap(pair.second, rect(303, 201, 97, 83)) > 0.85, "{quality:?} {pair:?}");
        let overlay = found.overlay.unwrap();
        let coloured = |x, y| {
            let p = overlay.get_pixel(x, y).0;
            p.iter().max().unwrap() - p.iter().min().unwrap() > 40
        };
        assert!(coloured(100, 100) && coloured(352, 241) && !coloured(240, 30));
    }
}

#[test]
fn mv011_a_large_image_is_searched_on_a_smaller_copy() {
    let mut image = photo(1400, 900, 22, 2.0);
    let piece = cut(&image, 101, 203, 301, 260);
    paste(&mut image, &piece, 804, 405);
    let found = clones::find(&picture(image), 700);
    assert_eq!(found.reduction, 2);
    assert_eq!(found.pairs.len(), 1);
    assert!(overlap(found.pairs[0].first, rect(101, 203, 301, 260)) > 0.85, "{:?}", found.pairs);
}

#[test]
fn mv011_photos_edges_gradients_and_patterns_are_not_copies() {
    let edge = RgbImage::from_fn(400, 300, |x, y| {
        // a slanted edge, softened over a few pixels, and a gradient
        let d = (y as f32 - 0.31 * x as f32 - 60.0) / 2.0;
        Rgb([(60.0 + 120.0 / (1.0 + (-d).exp()) + 0.05 * x as f32) as u8; 3])
    });
    let stripes = RgbImage::from_fn(400, 300, |x, _| Rgb([if x / 10 % 2 == 0 { 60 } else { 180 }; 3]));
    let checks =
        RgbImage::from_fn(400, 300, |x, y| Rgb([if (x / 9 + y / 9) % 2 == 0 { 60 } else { 180 }; 3]));
    let photo = photo(480, 360, 23, 2.0);
    for (name, image) in [("edge", edge), ("stripes", stripes), ("checks", checks), ("photo", photo)] {
        let found = clones::find(&picture(image), 1600);
        assert_eq!(found.pairs, [], "{name}");
        assert!(found.overlay.is_none());
    }
}

// ---- JPEG history ----

fn history(raw: &[u8]) -> Option<ghost::Ghost> {
    let quality = jpeg_tables::quantisation(raw).map(|q| q.quality);
    ghost::find(&Picture::open(raw, 100_000_000).unwrap(), quality)
}

#[test]
fn mv011_a_photo_saved_once_has_no_ghost() {
    for quality in [60, 70, 80, 90, 95] {
        assert_eq!(history(&jpeg(&photo(320, 240, 31, 3.0), quality)), None, "quality {quality}");
    }
}

#[test]
fn mv011_an_earlier_save_at_a_lower_quality_is_named() {
    for (before, now) in [(65, 85), (70, 90), (75, 95), (80, 90), (85, 95)] {
        let ghost = history(&jpeg(&resaved(&photo(320, 240, 32, 3.0), before), now)).unwrap();
        assert!(ghost.quality.abs_diff(before) <= 1, "{before} then {now}: found {}", ghost.quality);
        assert!(!ghost.mixed() && ghost.share > 0.95, "{before} then {now}: {}", ghost.share);
        assert!(ghost.odd_areas().is_empty());
    }
}

#[test]
fn mv011_an_area_with_another_past_stands_out() {
    let area = rect(120, 80, 112, 96);
    // Pasted into a photo that had been saved before: the area lacks the ghost.
    let mut image = resaved(&photo(400, 320, 33, 3.0), 75);
    paste(&mut image, &photo(area.width, area.height, 34, 3.0), area.x, area.y);
    let ghost = history(&jpeg(&image, 92)).unwrap();
    assert!(ghost.quality.abs_diff(75) <= 1 && ghost.mixed());
    let [odd] = ghost.odd_areas() else { panic!("one area: {:?}", ghost.odd_areas().len()) };
    // The box may stop up to two blocks inside the area's edge, where squares of blocks hold both pasts.
    assert!(overlap(ghost::in_pixels(odd.bounds), area) > 0.45, "{:?}", odd.bounds);

    // The other way round: only the area was saved before.
    let mut image = photo(400, 320, 35, 3.0);
    paste(&mut image, &resaved(&photo(area.width, area.height, 36, 3.0), 75), area.x, area.y);
    let ghost = history(&jpeg(&image, 92)).unwrap();
    assert!(ghost.quality.abs_diff(75) <= 1 && ghost.mixed() && ghost.share < 0.2);
    let [odd] = ghost.odd_areas() else { panic!("one area") };
    assert!(overlap(ghost::in_pixels(odd.bounds), area) > 0.45, "{:?}", odd.bounds);
}
