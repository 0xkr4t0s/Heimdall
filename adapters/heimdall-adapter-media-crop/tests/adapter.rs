//! The Python tests of `media_crop/test_adapter.py`, redone (08 §3 Media, MV-001): a drawn box
//! becomes derived PNG evidence.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use heimdall_adapter_media_crop::{Crop, CropBox, CropError, CropInput, adapter, crop_png};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use image::{ImageFormat, Rgb, RgbImage};
use pretty_assertions::assert_eq;
use serde_json::json;

/// A 200x100 image: red left half, blue right half.
fn quadrants() -> RgbImage {
    RgbImage::from_fn(200, 100, |x, _| if x < 100 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) })
}

fn png_file(dir: &Path) -> PathBuf {
    let path = dir.join("frame.png");
    quadrants().save_with_format(&path, ImageFormat::Png).unwrap();
    path
}

/// The quadrants as a JPEG whose EXIF says "shown rotated 90° clockwise" (100x200 on screen).
fn rotated_jpeg() -> Vec<u8> {
    let mut jpeg = Vec::new();
    quadrants().write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg).unwrap();
    // A big-endian TIFF block with one entry: Orientation (0x0112), SHORT, 1, value 6.
    let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    tiff.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff);
    let mut segment = vec![0xFF, 0xE1];
    segment.extend(u16::try_from(app1.len() + 2).unwrap().to_be_bytes());
    segment.extend(app1);
    jpeg.splice(2..2, segment);
    jpeg
}

fn cut(x: i64, y: i64, width: i64, height: i64) -> CropBox {
    CropBox { x, y, width, height }
}

fn input(sha: &str, x: i64, y: i64, width: i64, height: i64) -> CropInput {
    CropInput { image_sha256: sha.to_owned(), x, y, width, height }
}

fn decode(png: &[u8]) -> image::DynamicImage {
    image::load_from_memory_with_format(png, ImageFormat::Png).unwrap()
}

#[tokio::test]
async fn mv001_crop_is_derived_png_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter());
    let src = ctx.add_evidence(&png_file(dir.path()), "image/png", "upload").unwrap();
    let sha = src.reference.sha256.to_string();
    let summary = adapter().run(&ctx, input(&sha, 100, 10, 60, 40)).await.unwrap();

    assert_eq!(summary.evidence, 1);
    assert!(summary.tool_version.unwrap().starts_with("image "));
    let captures = ctx.captures();
    let [capture] = captures.as_slice() else { panic!("one capture") };
    assert_eq!(capture.options.derived_from.as_deref(), Some(sha.as_str()));
    let transform = capture.options.transform.clone().unwrap();
    assert_eq!(transform["op"], "crop");
    assert_eq!(transform["box"], json!({"x": 100, "y": 10, "width": 60, "height": 40}));
    let CaptureData::Bytes(png) = &capture.data else { panic!("captured bytes") };
    assert_eq!(ctx.blob(&capture.sha256).as_ref(), Some(png));
    let out = decode(png).to_rgb8();
    assert_eq!(out.dimensions(), (60, 40));
    assert_eq!(out.get_pixel(30, 20), &Rgb([0, 0, 255]), "from the blue half");
    let results: Vec<Crop> = ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    assert_eq!(
        results,
        [Crop { sha256: capture.sha256.clone(), source_sha256: sha, x: 100, y: 10, width: 60, height: 40 }]
    );
    assert_eq!(ctx.tokens(), 1, "took a rate-limit token before working");
}

#[test]
fn mv001_box_is_in_displayed_pixels_after_exif_orientation() {
    let raw = rotated_jpeg();
    // Shown upright the image is 100x200: red on top, blue below.
    let png = crop_png(&raw, &cut(0, 150, 100, 50), 16, 100_000_000).unwrap();
    let out = decode(&png).to_rgb8();
    assert_eq!(out.dimensions(), (100, 50));
    let [r, _, b] = out.get_pixel(50, 25).0;
    assert!(b > 200 && r < 60, "{r} {b}");
    let err = crop_png(&raw, &cut(0, 0, 150, 50), 16, 100_000_000).unwrap_err();
    assert!(matches!(&err, CropError::Invalid(m) if m.contains("doesn't fit")), "{err:?}");
}

#[tokio::test]
async fn mv001_boxes_that_dont_fit_are_rejected() {
    for (x, y, w, h, expected) in [(150, 0, 60, 40, "doesn't fit"), (0, 0, 10, 40, "smaller than 16 px")] {
        let dir = tempfile::tempdir().unwrap();
        let ctx = FakeContext::new(&adapter());
        let src = ctx.add_evidence(&png_file(dir.path()), "image/png", "upload").unwrap();
        let err =
            adapter().run(&ctx, input(&src.reference.sha256.to_string(), x, y, w, h)).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::InvalidInput);
        assert!(err.message.contains(expected), "{}", err.message);
        assert!(ctx.captures().is_empty());
    }
}

#[tokio::test]
async fn mv001_only_images_of_the_case() {
    let ctx = FakeContext::new(&adapter());
    let err = adapter().run(&ctx, input(&"a".repeat(64), 0, 0, 20, 20)).await.unwrap_err();
    assert_eq!(err.message, "no evidence aaaaaaaaaaaa… in this case");

    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("note.txt");
    std::fs::write(&text, "not an image").unwrap();
    let item = ctx.add_evidence(&text, "text/plain", "upload").unwrap();
    let err = adapter().run(&ctx, input(&item.reference.sha256.to_string(), 0, 0, 20, 20)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.ends_with("is text/plain, not an image"), "{}", err.message);
}

#[test]
fn mv001_oversized_images_are_refused_before_decoding() {
    let mut raw = Vec::new();
    quadrants().write_to(&mut Cursor::new(&mut raw), ImageFormat::Png).unwrap();
    let err = crop_png(&raw, &cut(0, 0, 20, 20), 16, 1000).unwrap_err();
    assert_eq!(err, CropError::Invalid("the image is 200x100, too big to crop".to_owned()));
}

#[tokio::test]
async fn mv001_a_crash_of_the_reference_is_a_panic() {
    // `int(ctx.config["min_side"])` on a value int() refuses: the reference's run crashes, which
    // the runner records as an InternalError with this message.
    let dir = tempfile::tempdir().unwrap();
    let mut config = adapter().meta().config.clone();
    config.insert("min_side".to_owned(), json!("2.5"));
    let ctx = FakeContext::new(&adapter()).with_config(config);
    let src = ctx.add_evidence(&png_file(dir.path()), "image/png", "upload").unwrap();
    let sha = src.reference.sha256.to_string();
    let task = tokio::spawn(async move { adapter().run(&ctx, input(&sha, 0, 0, 20, 20)).await });
    let panic = task.await.unwrap_err().into_panic();
    assert_eq!(
        panic.downcast_ref::<String>().map(String::as_str),
        Some("ValueError: invalid literal for int() with base 10: '2.5'")
    );
}

// ---- canary (08 §5): the decoders and encoder; run with the live canaries ----

#[tokio::test]
#[ignore = "live: the canary of an adapter with no external source"]
async fn canary() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter());
    let src = ctx.add_evidence(&png_file(dir.path()), "image/png", "upload").unwrap();
    let summary =
        adapter().run(&ctx, input(&src.reference.sha256.to_string(), 100, 10, 60, 40)).await.unwrap();
    assert_eq!(summary.evidence, 1);
    let CaptureData::Bytes(png) = &ctx.captures()[0].data else { panic!("captured bytes") };
    assert_eq!(decode(png).to_rgb8().dimensions(), (60, 40));
    assert!(Adapter::healthcheck(&adapter(), &ctx).await.ok);
}
