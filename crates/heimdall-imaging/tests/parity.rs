//! Parity with the Python reference (ADR-0043): the fixtures in `tests/fixtures/` were written by
//! `scripts/rust_parity/imaging_fixtures.py` from the Python backend's own code (Pillow 12.3, numpy
//! 2.5), and this crate must agree with them.

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use heimdall_imaging::phash::grey32;
use heimdall_imaging::solar::{
    azimuth_elevation, subsolar_point, sun_position, unix_seconds, unix_seconds_naive,
};
use heimdall_imaging::tilemath::{self, BBox};
use heimdall_imaging::vision::{pixels_before_encoding, thumbnail_size};
use heimdall_imaging::{ImageLimits, assert_metadata_free, distance, phash, phash_or_none, prepare_image};
use pretty_assertions::assert_eq;
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Iso8601;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join(name)).unwrap()).unwrap()
}

fn image(name: &str) -> Vec<u8> {
    std::fs::read(fixtures().join("images").join(name)).unwrap()
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

/// Decode, Pillow's grey conversion and its Lanczos resize give the 32x32 picture Python's DCT
/// read, pixel for pixel, for every format and mode in the fixtures.
#[test]
fn grey32_matches_pillow_pixel_for_pixel() {
    let fx = fixture("phash.json");
    let mut wrong = Vec::new();
    for (name, expected) in fx["grey32"].as_object().unwrap() {
        let expected: Vec<u8> = expected.as_array().unwrap().iter().map(|v| u(v) as u8).collect();
        let got = grey32(&image(name)).unwrap();
        let differ = got.iter().zip(&expected).filter(|(a, b)| a != b).count();
        if differ > 0 {
            let worst = got.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            wrong.push(format!("{name}: {differ} pixels differ, by at most {worst}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// 03 §4, MV-002: the hash stored at capture equals the one Python stored, and what Pillow can't
/// read (SVG, text, truncated files) has none.
#[test]
fn phash_matches_python() {
    let fx = fixture("phash.json");
    let mut wrong = Vec::new();
    for (name, expected) in fx["phash"].as_object().unwrap() {
        let got = phash_or_none(&image(name));
        if got.as_deref() != expected.as_str() {
            wrong.push(format!("{name}: {got:?}, Python {expected}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(phash(b"not an image").is_err());
}

#[test]
fn distance_matches_python() {
    for pair in fixture("phash.json")["distance"].as_array().unwrap() {
        let (a, b) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
        assert_eq!(u64::from(distance(a, b).unwrap()), u(&pair[2]), "{a} {b}");
    }
}

fn parse_time(text: &str) -> OffsetDateTime {
    OffsetDateTime::parse(text, &Iso8601::DEFAULT).unwrap()
}

/// GEO-012: the subsolar point, azimuth and elevation equal Python's on 407 times and places. The
/// same libm functions run on both sides, so the values agree to the last bit or nearly.
#[test]
fn geo012_sun_matches_python() {
    let fx = fixture("solar.json");
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * b.abs().max(1.0);
    for case in fx["cases"].as_array().unwrap() {
        let t = parse_time(case["time"].as_str().unwrap());
        assert_eq!(unix_seconds(t), f(&case["unix"]), "{case}");
        let (sub_lat, sub_lon) = subsolar_point(f(&case["unix"]));
        assert!(close(sub_lat, f(&case["sub_lat"])) && close(sub_lon, f(&case["sub_lon"])), "{case}");
        let (az, el) = sun_position(f(&case["lat"]), f(&case["lon"]), t);
        assert!(close(az, f(&case["azimuth"])) && close(el, f(&case["elevation"])), "{case}: {az} {el}");
        assert_eq!(azimuth_elevation(f(&case["lat"]), f(&case["lon"]), sub_lat, sub_lon), (az, el));
    }
    let naive =
        time::PrimitiveDateTime::parse(fx["naive"]["time"].as_str().unwrap(), &Iso8601::DEFAULT).unwrap();
    assert_eq!(unix_seconds_naive(naive), f(&fx["naive"]["unix"]));
}

#[test]
fn tilemath_matches_python() {
    let fx = fixture("tilemath.json");
    assert_eq!(tilemath::MAX_LAT, f(&fx["max_lat"]));
    for p in fx["points"].as_array().unwrap() {
        let (lon, lat, z) = (f(&p["lon"]), f(&p["lat"]), u(&p["z"]) as u32);
        let (x, y) = tilemath::lonlat_to_tile(lon, lat, z);
        assert_eq!([x, y], [u(&p["tile"][0]), u(&p["tile"][1])], "{p}");
        let (px, py) = tilemath::lonlat_to_pixel(lon, lat, z, 256);
        assert_eq!([px, py], [f(&p["pixel"][0]), f(&p["pixel"][1])], "{p}");
        let (px, py) = tilemath::lonlat_to_pixel(lon, lat, z, 512);
        assert_eq!([px, py], [f(&p["pixel512"][0]), f(&p["pixel512"][1])], "{p}");
    }
    for b in fx["bounds"].as_array().unwrap() {
        let got = tilemath::tile_bounds(u(&b["z"]) as u32, u(&b["x"]), u(&b["y"]));
        let want: Vec<f64> = b["bounds"].as_array().unwrap().iter().map(f).collect();
        assert_eq!(vec![got.west, got.south, got.east, got.north], want, "{b}");
    }
    for case in fx["boxes"].as_array().unwrap() {
        let bbox = BBox::parse(case["bbox"].as_str().unwrap()).unwrap();
        let z = u(&case["z"]) as u32;
        assert_eq!(tilemath::tile_count(&bbox, z), u(&case["count"]));
        let tiles: Vec<[u64; 2]> = tilemath::tiles_in_bbox(&bbox, z).map(|(x, y)| [x, y]).collect();
        let want: Vec<[u64; 2]> =
            case["tiles"].as_array().unwrap().iter().map(|t| [u(&t[0]), u(&t[1])]).collect();
        assert_eq!(tiles, want, "{case}");
    }
    for case in fx["parse"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        match BBox::parse(text) {
            Ok(b) => {
                let want: Vec<f64> = case["ok"].as_array().unwrap().iter().map(f).collect();
                assert_eq!(vec![b.west, b.south, b.east, b.north], want, "{text:?}");
            }
            Err(err) => assert_eq!(Some(err.to_string().as_str()), case["error"].as_str(), "{text:?}"),
        }
    }
    for v in fx["valid"].as_array().unwrap() {
        let [z, x, y] = [0, 1, 2].map(|i| v[i].as_i64().unwrap());
        assert_eq!(tilemath::valid_tile(z, x, y), v[3].as_bool().unwrap(), "{v}");
    }
}

/// The downscaled size equals Pillow's `thumbnail` on 305 sizes.
#[test]
fn ai008_thumbnail_size_matches_pillow() {
    for s in fixture("prepare.json")["sizes"].as_array().unwrap() {
        let [w, h, edge, tw, th] = [0, 1, 2, 3, 4].map(|i| u(&s[i]) as u32);
        assert_eq!(thumbnail_size(w, h, edge).unwrap_or((w, h)), (tw, th), "{s}");
    }
}

/// How far a band's mean over a grid cell of the encoded picture may be from the picture that went
/// into the encoder. The JPEG encoder is another one than Pillow's, so the bytes differ; a cell of a
/// picture two or three pixels across holds few pixels, hence the margin.
const GRID_TOLERANCE: i64 = 8;

/// The mean of each band over an up-to-8x8 grid, as the generator's `grid` computes it.
fn grid(data: &[u8]) -> Vec<i64> {
    let img = image::load_from_memory(data).unwrap();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (bands, raw): (usize, Vec<u8>) =
        if img.color().has_alpha() { (4, img.to_rgba8().into_raw()) } else { (3, img.to_rgb8().into_raw()) };
    let (nx, ny) = (w.min(8), h.min(8));
    let mut out = Vec::new();
    for gy in 0..ny {
        for gx in 0..nx {
            let (y0, y1, x0, x1) = (gy * h / ny, (gy + 1) * h / ny, gx * w / nx, (gx + 1) * w / nx);
            for band in 0..bands {
                let mut sum = 0.0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        sum += f64::from(raw[(y * w + x) * bands + band]);
                    }
                }
                out.push((sum / ((y1 - y0) * (x1 - x0)) as f64).round() as i64);
            }
        }
    }
    out
}

/// AI-008: the same images are accepted or refused with the same message, come out with the same
/// media type and size, carry no metadata, and show the same picture: the pixels that go into the
/// encoder (decoded, turned upright, reduced and Lanczos-resized as Pillow's `thumbnail` does) are
/// Python's byte for byte, and the encoded picture stays within a few levels of them.
#[test]
fn ai008_prepare_image_matches_python() {
    let fx = fixture("prepare.json");
    let mut far = Vec::new();
    for case in fx["images"].as_array().unwrap() {
        let name = case["file"].as_str().unwrap();
        let max_edge = u(&case["max_edge"]) as u32;
        let got = prepare_image(&image(name), "  crop \n C3 ", ImageLimits::edge(max_edge));
        if let Some(message) = case["error"].as_str() {
            let err = got.expect_err(name);
            assert_eq!(err.error_class(), "InvalidInput");
            assert_eq!(err.to_string(), message, "{name}");
            continue;
        }
        let part = got.unwrap_or_else(|err| panic!("{name} @ {max_edge}: {err}"));
        assert_eq!(part.label(), case["label"].as_str().unwrap());
        assert_eq!(part.media_type().as_str(), case["media_type"].as_str().unwrap(), "{name} @ {max_edge}");
        assert_eq!(
            [part.width(), part.height()],
            [u(&case["width"]) as u32, u(&case["height"]) as u32],
            "{name}"
        );
        assert_metadata_free(part.data()).unwrap();
        let (pixels, _, _, alpha) = pixels_before_encoding(&image(name), max_edge).unwrap();
        assert_eq!(if alpha { "RGBA" } else { "RGB" }, case["pixels_mode"].as_str().unwrap(), "{name}");
        assert_eq!(
            hex::encode(Sha256::digest(&pixels)),
            case["pixels_sha256"].as_str().unwrap(),
            "{name} @ {max_edge}"
        );
        let want: Vec<i64> = case["grid"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
        let got = grid(part.data());
        assert_eq!(got.len(), want.len(), "{name} @ {max_edge}");
        let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).max().unwrap_or(0);
        if worst > GRID_TOLERANCE {
            far.push(format!("{name} @ {max_edge}: a grid cell is {worst} levels from Python's"));
        }
    }
    assert!(far.is_empty(), "{far:#?}");
}

#[test]
fn ai008_labels_match_python() {
    let raw = image("rgb_32x32_exact.png");
    for case in fixture("prepare.json")["labels"].as_array().unwrap() {
        let label = case[0].as_str().unwrap();
        match prepare_image(&raw, label, ImageLimits::default()) {
            Ok(part) => assert_eq!(Some(part.label()), case[1].as_str(), "{label:?}"),
            Err(err) => assert_eq!(Some(err.to_string().as_str()), case[2].as_str(), "{label:?}"),
        }
    }
}
