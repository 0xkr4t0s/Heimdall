//! The Python tests of `geo_tiles/test_adapter.py`, redone (MG.4, GEO-003): a mosaic of imagery
//! tiles around a point, captured with the provenance of every tile.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use heimdall_adapter_geo_tiles::{TileMosaic, TilesInput, adapter};
use heimdall_adapter_sdk::context::{CaptureData, MapTile};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, RunContext};
use heimdall_imaging::tilemath::lonlat_to_tile;
use image::{ImageFormat, Rgb, RgbImage};
use pretty_assertions::assert_eq;
use serde_json::json;
use time::macros::datetime;

fn png(colour: [u8; 3], size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    RgbImage::from_pixel(size, size, Rgb(colour))
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

fn colour(x: i64, y: i64) -> [u8; 3] {
    [((x * 40) % 256) as u8, ((y * 40) % 256) as u8, 90]
}

/// The tile service of the Python tests: a flat tile per (x, y), none for `missing`.
fn tiles(missing: Vec<(i64, i64)>, size: u32) -> impl Fn(Option<&str>, i64, i64, i64) -> Option<MapTile> {
    move |source, z, x, y| {
        if missing.contains(&(x, y)) {
            return None;
        }
        Some(MapTile {
            source: source.unwrap_or("sat").to_owned(),
            z,
            x,
            y,
            data: png(colour(x, y), size),
            mime: "image/png".to_owned(),
            encoding: "image".to_owned(),
            url: format!("https://t.example.org/{z}/{x}/{y}.png"),
            fetched_at: datetime!(2026-12-18 0:00 UTC),
        })
    }
}

fn input(raw: serde_json::Value) -> TilesInput {
    TilesInput::validate(&raw).unwrap()
}

fn blob(ctx: &FakeContext) -> image::RgbImage {
    let [capture] = ctx.captures().try_into().ok().unwrap();
    let CaptureData::Bytes(png) = capture.data else { panic!("captured a path") };
    image::load_from_memory(&png).unwrap().to_rgb8()
}

#[tokio::test]
async fn geo003_mosaic_is_captured_with_tile_provenance() {
    let ctx = FakeContext::new(&adapter()).with_tiles(tiles(Vec::new(), 256));
    let (lat, lon) = (52.5163, 13.3777);
    let summary = adapter()
        .run(&ctx, input(json!({"latitude": lat, "longitude": lon, "zoom": 17, "span": 3})))
        .await
        .unwrap();
    let (cx, cy) = lonlat_to_tile(lon, lat, 17);
    let (cx, cy) = (cx as i64, cy as i64);
    let requests = ctx.tile_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 9);
    assert!(requests.contains(&(None, 17, cx, cy)));
    assert_eq!(summary.evidence, 1);
    assert!(summary.message.contains("3x3 tiles at z17 from sat"));
    let captures = ctx.captures();
    let t = captures[0].options.transform.clone().unwrap();
    assert_eq!(
        (t["op"].clone(), t["source"].clone(), t["zoom"].clone()),
        (json!("tile_mosaic"), json!("sat"), json!(17))
    );
    assert_eq!(t["tiles"].as_array().unwrap().len(), 9);
    assert_eq!(
        captures[0].options.source_url.as_deref(),
        Some(format!("https://t.example.org/17/{cx}/{cy}.png").as_str())
    );
    let [result] = ctx.results().try_into().ok().unwrap();
    let res: TileMosaic = serde_json::from_value(result).unwrap();
    assert_eq!((res.width, res.height, res.missing), (768, 768, 0));
    let [west, south, east, north] = res.bbox[..] else { panic!() };
    assert!(west < lon && lon < east && south < lat && lat < north);
    assert!((256.0..512.0).contains(&res.point_px[0]) && (256.0..512.0).contains(&res.point_px[1]));
    let img = blob(&ctx);
    assert_eq!(img.dimensions(), (768, 768));
    assert_eq!(img.get_pixel(384, 384).0, colour(cx, cy));
}

#[tokio::test]
async fn geo003_missing_tiles_stay_grey_and_are_counted() {
    let (lat, lon) = (10.0, 10.0);
    let (cx, cy) = lonlat_to_tile(lon, lat, 12);
    let (cx, cy) = (cx as i64, cy as i64);
    // And 512 px tiles.
    let ctx = FakeContext::new(&adapter()).with_tiles(tiles(vec![(cx - 1, cy - 1)], 512));
    let raw = json!({"latitude": lat, "longitude": lon, "zoom": 12, "span": 3, "source": "sat"});
    adapter().run(&ctx, input(raw)).await.unwrap();
    let res: TileMosaic = serde_json::from_value(ctx.results()[0].clone()).unwrap();
    assert_eq!((res.missing, res.tiles), (1, 8));
    assert_eq!(blob(&ctx).get_pixel(10, 10).0, [128, 128, 128]);
    assert_eq!(ctx.tile_requests.lock().unwrap()[0].0.as_deref(), Some("sat"));
}

#[tokio::test]
async fn geo003_mosaic_wraps_the_antimeridian() {
    let ctx = FakeContext::new(&adapter()).with_tiles(tiles(Vec::new(), 256));
    adapter()
        .run(&ctx, input(json!({"latitude": 0.0, "longitude": 179.99, "zoom": 3, "span": 3})))
        .await
        .unwrap();
    let mut xs: Vec<i64> = ctx.tile_requests.lock().unwrap().iter().map(|r| r.2).collect();
    xs.sort_unstable();
    xs.dedup();
    assert_eq!(xs, vec![0, 6, 7]);
}

#[tokio::test]
async fn geo003_refuses_even_or_too_wide_span_and_no_tiles() {
    let ctx = FakeContext::new(&adapter()).with_tiles(tiles(Vec::new(), 256));
    let err =
        adapter().run(&ctx, input(json!({"latitude": 0, "longitude": 0, "span": 2}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("odd"));
    let err =
        adapter().run(&ctx, input(json!({"latitude": 0, "longitude": 0, "span": 7}))).await.unwrap_err();
    assert!(err.message.contains("at most"));
    let empty = FakeContext::new(&adapter()).with_tiles(|_, _, _, _| None);
    let err =
        adapter().run(&empty, input(json!({"latitude": 0, "longitude": 0, "span": 1}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("no tiles"));
}

#[tokio::test]
async fn geo003_a_tile_over_4096_pixels_a_side_refuses_the_run() {
    // A PNG header that claims 5000x4000 pixels, then IEND: Pillow opens it, and the run stops
    // before any pixel is decoded.
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let mut out = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend(zlib_rs::crc32::crc32(zlib_rs::crc32::crc32(0, kind), data).to_be_bytes());
        out
    };
    let mut ihdr = 5000_u32.to_be_bytes().to_vec();
    ihdr.extend(4000_u32.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    let mut header = b"\x89PNG\r\n\x1a\n".to_vec();
    header.extend(chunk(b"IHDR", &ihdr));
    header.extend(chunk(b"IEND", b""));
    let huge = Arc::new(header);
    let ctx = FakeContext::new(&adapter()).with_tiles(move |_, z, x, y| {
        Some(MapTile {
            source: "sat".to_owned(),
            z,
            x,
            y,
            data: huge.to_vec(),
            mime: "image/png".to_owned(),
            encoding: "image".to_owned(),
            url: String::new(),
            fetched_at: datetime!(2026-12-18 0:00 UTC),
        })
    });
    let err =
        adapter().run(&ctx, input(json!({"latitude": 0, "longitude": 0, "span": 1}))).await.unwrap_err();
    assert_eq!((err.class, err.message.as_str()), (ErrorClass::InvalidInput, "imagery tile too large"));
}

#[tokio::test]
async fn geo003_a_cancelled_run_stops_between_tiles() {
    let ctx = FakeContext::new(&adapter());
    let cancel = ctx.cancelled().clone();
    let seen = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&seen);
    let inner = tiles(Vec::new(), 256);
    let ctx = ctx.with_tiles(move |s, z, x, y| {
        flag.store(true, Ordering::SeqCst);
        cancel.set();
        inner(s, z, x, y)
    });
    let err =
        adapter().run(&ctx, input(json!({"latitude": 0, "longitude": 0, "span": 3}))).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
    assert!(seen.load(Ordering::SeqCst));
    assert_eq!(ctx.tile_requests.lock().unwrap().len(), 1);
    assert!(ctx.captures().is_empty());
}
