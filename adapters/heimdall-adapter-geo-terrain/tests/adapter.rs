//! The Python tests of `geo_terrain/test_adapter.py`, redone (08 §3, GEO-028): skylines from elevation
//! tiles, through `ctx.map_tile` only. The tiles are synthetic: terrarium PNGs cut from a height
//! function of latitude and longitude, so the skyline the adapter renders can be checked against
//! the one geometry gives.
#![allow(clippy::unwrap_used, clippy::cast_precision_loss, clippy::cast_possible_truncation)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use heimdall_adapter_geo_terrain::skyline::{self, FitOptions};
use heimdall_adapter_geo_terrain::{Skyline, TerrainInput, Viewpoint, adapter, npy};
use heimdall_adapter_sdk::context::{CaptureData, MapTile};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunContext, is_cancelled};
use serde_json::{Value, json};

use common::{M_PER_DEG, Spec, TileFn, synthetic};

fn context(tiles: TileFn) -> FakeContext {
    FakeContext::new(&adapter()).with_tiles(move |s, z, x, y| tiles(s, z, x, y))
}

fn massif() -> TileFn {
    synthetic(Spec::Massif, "terrarium", Vec::new())
}

fn input(raw: Value) -> TerrainInput {
    TerrainInput::validate(&raw).unwrap()
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<Vec<Skyline>, AdapterError> {
    adapter().run(ctx, input(raw)).await?;
    Ok(ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect())
}

fn requests(ctx: &FakeContext) -> Vec<(Option<String>, i64, i64, i64)> {
    ctx.tile_requests.lock().unwrap().clone()
}

fn decode(png: &[u8]) -> image::RgbImage {
    image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap().to_rgb8()
}

fn true_vp() -> Value {
    json!({"latitude": 46.3, "longitude": 8.0, "label": "true"})
}

fn with(vp: &Value, key: &str, value: Value) -> Value {
    let mut vp = vp.clone();
    vp[key] = value;
    vp
}

fn decoys() -> Vec<Value> {
    vec![
        json!({"latitude": 46.3, "longitude": 8.12, "label": "9 km east"}),
        json!({"latitude": 46.3, "longitude": 7.88, "label": "9 km west"}),
        json!({"latitude": 46.345, "longitude": 8.0, "label": "5 km north"}),
        json!({"latitude": 46.26, "longitude": 8.03, "label": "5 km south"}),
        json!({"latitude": 46.52, "longitude": 8.06, "label": "behind the range"}),
    ]
}

// ---------- the rendered skyline against the analytic one ----------

/// A 1,000 m plateau whose edge runs east-west 10 km north of the observer: looking `a` degrees off
/// north the edge is 10 km / cos(a) away, and its elevation angle follows from the sphere.
#[tokio::test]
async fn geo028_skyline_of_a_plateau_edge_matches_geometry() {
    let (lat, d_north, height, eye) = (46.0, 10_000.0, 1000.0, 2.0);
    let ctx = context(synthetic(
        Spec::Plateau { edge_lat: lat + d_north / M_PER_DEG, height },
        "terrarium",
        vec![],
    ));
    let res = run(
        &ctx,
        json!({"viewpoints": [{"latitude": lat, "longitude": 8.0, "heading": 0}], "fov": 100,
               "max_distance_km": 40, "eye_height_m": eye}),
    )
    .await
    .unwrap();
    let res = &res[0];
    assert!(res.ground_m == 0.0 && res.eye_m == eye);
    for &(az, elev, dist, top) in &res.profile {
        let off = npy::rem(az + 180.0, 360.0).to_radians() - std::f64::consts::PI;
        let want_dist = d_north / off.cos();
        let want = skyline::elevation_angle(height, eye, want_dist);
        assert!((elev - want).abs() < 0.06, "{az}: {elev} vs {want}"); // the edge is one 26 m pixel wide
        assert!((dist / want_dist - 1.0).abs() < 0.012);
        assert!(top > 0.9 * height && top <= height, "{top}"); // on the edge's upper lip
    }
    assert!(5.55 < res.max_elevation_deg && res.max_elevation_deg < 5.75);
    assert!((npy::rem(res.max_elevation_azimuth + 180.0, 360.0) - 180.0).abs() < 5.0);
}

#[tokio::test]
async fn geo028_curvature_and_refraction_lower_far_terrain_and_hide_it() {
    let far = 46.0 + 100_000.0 / M_PER_DEG;
    let view = json!({"viewpoints": [{"latitude": 46.0, "longitude": 8.0, "heading": 0}], "fov": 10, "max_distance_km": 130});
    let ctx = context(synthetic(Spec::Plateau { edge_lat: far, height: 1000.0 }, "terrarium", vec![]));
    let res = run(&ctx, view.clone()).await.unwrap();
    // 100 km away the sphere drops 683 m below the observer's horizontal (k = 0.13): 0.18°, not 0.57°.
    let drop = 100_000.0_f64.powi(2) / (2.0 * skyline::EFFECTIVE_RADIUS_M);
    let want = (1000.0 - 2.0 - drop).atan2(100_000.0).to_degrees();
    let mid = res[0].profile[res[0].profile.len() / 2];
    assert!((mid.1 - want).abs() < 0.02 && 0.15 < want && want < 0.2);
    assert!((mid.2 / 100_000.0 - 1.0).abs() < 0.02);

    // A 500 m plateau there is under the horizon: the skyline is the flat ground's own horizon, the
    // dip of a 2 m eye (-0.04°) about 5 km out.
    let ctx = context(synthetic(Spec::Plateau { edge_lat: far, height: 500.0 }, "terrarium", vec![]));
    let low = run(&ctx, view).await.unwrap();
    let dip = -(2.0 * 2.0 / skyline::EFFECTIVE_RADIUS_M).sqrt().to_degrees();
    for &(_, elev, dist, top) in &low[0].profile {
        assert!((elev - dip).abs() < 0.01 && top == 0.0 && dist > 2_000.0 && dist < 12_000.0);
    }
}

#[test]
fn geo028_elevation_angle_is_the_spherical_one() {
    // Level with the eye and close by: no angle. Far away: the flat-earth angle less d / 2R'.
    assert!(skyline::elevation_angle(100.0, 100.0, 10.0).abs() < 1e-3);
    let d = 50_000.0;
    let flat = 2000.0_f64.atan2(d).to_degrees();
    let got = skyline::elevation_angle(2000.0, 0.0, d);
    assert!((got - (flat - (d / (2.0 * skyline::EFFECTIVE_RADIUS_M)).to_degrees())).abs() < 0.01);
}

// ---------- a traced skyline: the true viewpoint among decoys ----------

/// The skyline as a level-ish pinhole camera at the result's viewpoint would record it: [x, y] in
/// the picture, with the camera pitched up by `pitch` degrees and a fixed wobble of `noise` degrees.
fn photograph(res: &Skyline, heading: f64, fov: f64, aspect: f64, pitch: f64, noise: f64) -> Value {
    let az: Vec<f64> = res.profile.iter().map(|p| p.0).collect();
    let el: Vec<f64> = res.profile.iter().map(|p| p.1).collect();
    let f = 0.5 / (fov.to_radians() / 2.0).tan();
    let pts: Vec<Value> = npy::linspace(0.04, 0.96, 60)
        .iter()
        .enumerate()
        .map(|(i, &x)| {
            let off = (x - 0.5).atan2(f).to_degrees();
            let wobble = noise * ((i as f64) * 2.3).sin();
            let e = npy::interp(&[npy::rem(heading + off, 360.0)], &az, &el)[0] - pitch + wobble;
            let v = e.to_radians().tan() * (x - 0.5).hypot(f);
            json!([npy::round(x, 4), npy::round(0.5 - v * aspect, 4)])
        })
        .collect();
    json!(pts)
}

async fn panorama() -> Skyline {
    let ctx = context(massif());
    run(&ctx, json!({"viewpoints": [true_vp()], "max_distance_km": 40})).await.unwrap().remove(0)
}

#[tokio::test]
async fn geo028_true_viewpoint_ranks_first_among_decoys() {
    let pano = panorama().await;
    assert!(pano.az_span == 360.0 && pano.heading.is_none());
    // The camera really pointed at 12°, 3° up, 60° wide; the agent guesses a heading of 5°.
    let trace = photograph(&pano, 12.0, 60.0, 1.5, 3.0, 0.05);
    let d = decoys();
    let viewpoints: Vec<Value> = [&d[0], &d[1], &true_vp(), &d[2], &d[3], &d[4]]
        .iter()
        .map(|v| with(v, "heading", json!(5.0)))
        .collect();
    let ctx = context(massif());
    let summary = adapter()
        .run(
            &ctx,
            input(json!({"viewpoints": viewpoints, "fov": 60, "max_distance_km": 40, "trace": trace,
                                 "heading_tolerance": 15})),
        )
        .await
        .unwrap();
    assert!(
        summary.message.contains("the trace fits true best") && summary.evidence == 6,
        "{}",
        summary.message
    );
    let mut results: Vec<Skyline> =
        ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    results.sort_by_key(|r| r.match_.as_ref().map_or(99, |m| m.rank));
    let ranks: Vec<i64> = results.iter().filter_map(|r| r.match_.as_ref().map(|m| m.rank)).collect();
    assert_eq!(ranks, [1, 2, 3, 4, 5, 6]);
    let (best, second) = (&results[0], &results[1]);
    let (bm, sm) = (best.match_.as_ref().unwrap(), second.match_.as_ref().unwrap());
    assert!(best.label.as_deref() == Some("true") && best.index == 2);
    assert!(bm.rmse_deg < 0.15 && bm.score > 0.9, "{bm:?}");
    assert!(sm.rmse_deg > 3.0 * bm.rmse_deg);
    assert!((bm.heading - 12.0).abs() < 0.5 && (bm.vertical_offset_deg + 3.0).abs() < 0.2);
    assert!(best.az_span == 90.0 && best.az_left == 320.0); // 60° widened by the tolerance each side
    // The image shows the trace laid on the skyline, in red.
    let img = decode(&ctx.blob(&best.sha256).unwrap());
    assert!(img.pixels().any(|p| p.0 == [220, 38, 38]));
}

#[tokio::test]
async fn geo028_unknown_heading_is_found_on_the_full_circle() {
    let pano = panorama().await;
    let trace = photograph(&pano, 350.0, 50.0, 1.5, -1.0, 0.03);
    let ctx = context(massif());
    let results = run(
        &ctx,
        json!({"viewpoints": [decoys()[0], true_vp()], "fov": 50, "max_distance_km": 40, "trace": trace}),
    )
    .await
    .unwrap();
    let truth = results.iter().find(|r| r.label.as_deref() == Some("true")).unwrap();
    let m = truth.match_.as_ref().unwrap();
    assert!(m.rank == 1 && (npy::rem(m.heading - 350.0 + 180.0, 360.0) - 180.0).abs() < 0.6, "{m:?}");
}

#[tokio::test]
async fn geo028_field_of_view_tolerance_recovers_a_wrong_guess() {
    let pano = panorama().await;
    let trace = photograph(&pano, 12.0, 66.0, 1.5, 0.0, 0.0);
    let view = json!({"viewpoints": [with(&true_vp(), "heading", json!(12.0))], "fov": 60, "max_distance_km": 40,
                      "trace": trace});
    let stiff = run(&context(massif()), view.clone()).await.unwrap().remove(0);
    let mut loose_view = view;
    loose_view["fov_tolerance"] = json!(0.2);
    let loose = run(&context(massif()), loose_view).await.unwrap().remove(0);
    let (s, l) = (stiff.match_.unwrap(), loose.match_.unwrap());
    assert_eq!(l.fov, 66.0);
    assert!(l.rmse_deg < 0.1 && 0.1 < s.rmse_deg, "{l:?} {s:?}");
}

#[test]
fn geo028_a_flat_trace_scores_nothing() {
    let dist = skyline::ray_distances(20_000.0);
    let az = skyline::azimuth_grid(0.0, 60.0, 600);
    let r = skyline::rays(46.0, 8.0, &az, &dist);
    let (z, need) = skyline::plan_zoom(&r, 12, 7, 64).unwrap();
    let tiles = need
        .iter()
        .map(|&(x, y)| {
            let png = common::tile_png(&Spec::Flat { height: 0.0 }, z, x, y);
            ((x, y), Some(skyline::decode_tile(&png, "terrarium").unwrap()))
        })
        .collect();
    let dem = skyline::Dem::new(z, &tiles, 0, Some(0.0)).unwrap();
    let options = FitOptions {
        step: 0.1,
        full_circle: false,
        fov: 10.0,
        aspect: 1.5,
        heading: Some(30.0),
        tolerance: 5.0,
        fov_tolerance: 0.0,
    };
    let fit =
        skyline::fit_trace(&skyline::horizon(&dem, &r, 2.0), &[[0.1, 0.4], [0.5, 0.4], [0.9, 0.4]], &options)
            .unwrap();
    assert!(fit.score == 0.0 && fit.rmse < 0.05); // it "fits", and says nothing
}

// ---------- the adapter's contract ----------

#[tokio::test]
async fn geo028_view_is_evidence_with_tile_provenance_and_tiles_only_through_the_context() {
    let ctx = context(massif()); // no HTTP client, no browser: any other access fails
    let summary = adapter()
        .run(
            &ctx,
            input(json!({"viewpoints": [{"latitude": 46.3, "longitude": 8.0, "heading": 10}], "fov": 60,
                                 "max_distance_km": 25})),
        )
        .await
        .unwrap();
    assert!(summary.results == 1 && summary.evidence == 1 && summary.message == "1 skyline from terrain");
    let reqs = requests(&ctx);
    assert!(!reqs.is_empty() && reqs.iter().all(|r| r.0.as_deref() == Some("terrain"))); // the configured source
    let distinct: BTreeSet<_> = reqs.iter().cloned().collect();
    assert!(distinct.len() == reqs.len() && reqs.len() <= 64);
    let captures = ctx.captures();
    let [cap] = captures.as_slice() else { panic!("one capture") };
    let t = cap.options.transform.clone().unwrap();
    assert_eq!(cap.options.mime.as_deref(), Some("image/png"));
    assert!(cap.options.source_url.as_deref().unwrap().starts_with("https://dem.example.org/"));
    assert!(t["op"] == "terrain_skyline" && t["source"] == "terrain" && t["encoding"] == "terrarium");
    assert!(
        t["viewpoint"] == json!([8.0, 46.3])
            && t["heading"] == json!(10.0)
            && t["refraction_k"] == json!(0.13)
    );
    let listed: BTreeSet<(i64, i64, i64)> = t["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tile| (tile["z"].as_i64().unwrap(), tile["x"].as_i64().unwrap(), tile["y"].as_i64().unwrap()))
        .collect();
    assert_eq!(listed, reqs.iter().map(|r| (r.1, r.2, r.3)).collect());
    assert!(
        t["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tile| tile["url"].is_string() && tile["fetched_at"].is_string())
    );
    assert_eq!(t["missing_tiles"], 0);
    let results: Vec<Skyline> =
        ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    let res = &results[0];
    assert!(res.sha256 == cap.sha256 && res.match_.is_none());
    assert!(json!(res.zoom) == t["zoom"] && res.tiles as usize == listed.len() && res.resolution_m < 30.0);
    assert!((res.az_left, res.az_span) == (340.0, 60.0) && res.width == 1200);
    let CaptureData::Bytes(png) = &cap.data else { panic!("bytes") };
    let img = decode(png);
    assert_eq!((i64::from(img.width()), i64::from(img.height())), (res.width, res.height));
    let az: Vec<f64> = res.profile.iter().map(|p| p.0).collect();
    assert!(
        az[0] > 340.0 && az[az.len() - 1] < 400.0 && az.windows(2).all(|w| w[1] > w[0]) && az.len() == 360
    );
    let el: Vec<f64> = res.profile.iter().map(|p| p.1).collect();
    assert!(res.el_bottom < el.iter().copied().fold(f64::INFINITY, f64::min));
    assert!(el.iter().copied().fold(f64::NEG_INFINITY, f64::max) < res.el_top);
    // Sky at the top, ground at the bottom of the view.
    assert_eq!(img.get_pixel(600, 2).0, [226, 232, 240]);
    assert_ne!(img.get_pixel(600, (res.height - 30) as u32).0, [226, 232, 240]);
}

#[tokio::test]
async fn geo028_a_longer_view_drops_the_zoom_to_stay_within_the_tile_budget() {
    let (near, far) = (context(massif()), context(massif()));
    let a = run(&near, json!({"viewpoints": [with(&true_vp(), "heading", json!(0))], "max_distance_km": 5}))
        .await
        .unwrap();
    let b = run(&far, json!({"viewpoints": [true_vp()], "max_distance_km": 150})).await.unwrap();
    assert!(a[0].zoom == 14 && b[0].zoom < 11 && requests(&far).len() <= 64);
    let mut config = adapter().meta().config.clone();
    config.insert("max_tiles".into(), json!(4));
    config.insert("min_zoom".into(), json!(11));
    let tight = context(massif()).with_config(config);
    let err = run(&tight, json!({"viewpoints": [true_vp()], "max_distance_km": 150})).await.unwrap_err();
    assert!(err.class == ErrorClass::InvalidInput && err.message.contains("more than 4 elevation tiles"));
    assert!(requests(&tight).is_empty()); // refused before any tile was asked for
}

#[tokio::test]
async fn geo028_missing_tiles_count_as_sea_level_and_none_at_all_is_refused() {
    let whole = context(massif());
    let view = json!({"viewpoints": [with(&true_vp(), "heading", json!(0))], "max_distance_km": 25});
    let res = run(&whole, view.clone()).await.unwrap();
    let reqs = requests(&whole);
    let gone: Vec<(i64, i64, i64)> = reqs[reqs.len() - 3..].iter().map(|r| (r.1, r.2, r.3)).collect();
    let holed = run(&context(synthetic(Spec::Massif, "terrarium", gone)), view.clone()).await.unwrap();
    assert!(holed[0].missing == 3 && holed[0].tiles == res[0].tiles - 3);
    let err = run(&context(Arc::new(|_: Option<&str>, _, _, _| None)), view).await.unwrap_err();
    assert!(err.class == ErrorClass::InvalidInput && err.message.contains("no tiles here"));
}

#[tokio::test]
async fn geo028_a_picture_source_is_refused_as_elevation() {
    let err = run(&context(synthetic(Spec::Massif, "image", vec![])), json!({"viewpoints": [true_vp()]}))
        .await
        .unwrap_err();
    assert!(err.class == ErrorClass::NotConfigured && err.message.contains("not an elevation source"));
    let named = context(massif());
    run(&named, json!({"viewpoints": [with(&true_vp(), "heading", json!(0))], "max_distance_km": 5, "source": "dem2"}))
        .await
        .unwrap();
    assert!(requests(&named).iter().all(|r| r.0.as_deref() == Some("dem2")));
}

#[tokio::test]
async fn geo028_refuses_bad_input_before_any_tile() {
    let ctx = context(massif());
    let cases = [
        (json!({"viewpoints": vec![true_vp(); 9]}), "at most 8 viewpoints"),
        (json!({"viewpoints": [true_vp()], "max_distance_km": 300}), "max_distance_km is at most 200"),
        (
            json!({"viewpoints": [true_vp()], "trace": [[0.5, 0.2], [0.52, 0.3], [0.55, 0.3]]}),
            "tenth of the picture",
        ),
        (
            json!({"viewpoints": [true_vp()], "trace": [[0.1, 0.2], [0.5, 1.3], [0.9, 0.3]]}),
            "between 0 and 1",
        ),
    ];
    for (raw, want) in cases {
        let err = run(&ctx, raw).await.unwrap_err();
        assert!(err.class == ErrorClass::InvalidInput && err.message.contains(want), "{}", err.message);
    }
    assert!(requests(&ctx).is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn geo028_cancellation_stops_between_tiles() {
    let ctx = context(massif());
    RunContext::cancelled(&ctx).set();
    let err = run(&ctx, json!({"viewpoints": [true_vp()]})).await.unwrap_err();
    assert!(is_cancelled(&err));
    assert!(requests(&ctx).is_empty());
}

/// A ridge along 179.9° W seen from 179.9° E: the tiles wrap, the skyline has no seam.
#[tokio::test]
async fn geo028_view_across_the_antimeridian() {
    let ctx = context(synthetic(Spec::Ridge, "terrarium", vec![]));
    let res = run(
        &ctx,
        json!({"viewpoints": [{"latitude": 46.0, "longitude": 179.9, "heading": 90}], "fov": 40, "max_distance_km": 30}),
    )
    .await
    .unwrap()
    .remove(0);
    let xs: BTreeSet<i64> = requests(&ctx).iter().map(|r| r.2).collect();
    let n = 1_i64 << res.zoom;
    assert!(xs.contains(&0) && xs.contains(&(n - 1)));
    let mid = res.profile[res.profile.len() / 2];
    assert!((mid.2 - 15_500.0).abs() < 600.0 && mid.3 > 1400.0 && 5.0 < mid.1 && mid.1 < 5.6, "{mid:?}");
    assert!(res.profile.windows(2).all(|w| (w[1].1 - w[0].1).abs() < 0.1));
}

// ---------- tiles ----------

fn png_rgb(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |x, y| image::Rgb(pixel(x, y)));
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

#[test]
fn geo028_decode_both_encodings_and_refuse_lossy_or_odd_tiles() {
    let heights: Vec<f64> = npy::linspace(-420.5, 8848.25, 256 * 256);
    let back = skyline::decode_tile(&skyline::encode_terrarium(&heights, 256), "terrarium").unwrap();
    let worst = heights.iter().zip(&back.data).map(|(h, b)| (f64::from(*b) - h).abs()).fold(0.0, f64::max);
    assert!(worst < 1.0 / 256.0 + 1e-3, "{worst}");
    // Terrain-RGB: -10000 + (R·65536 + G·256 + B)·0.1; (1, 134, 160) is 0 m, and one more blue is 0.1 m.
    let mapbox_png = png_rgb(256, 256, |x, y| if (x, y) == (0, 0) { [1, 134, 161] } else { [1, 134, 160] });
    let mapbox = skyline::decode_tile(&mapbox_png, "mapbox").unwrap();
    assert!(mapbox.data[5 * 256 + 5].abs() < 1e-3 && (mapbox.data[0] - 0.1).abs() < 1e-3);
    let mut jpeg = Vec::new();
    image::RgbImage::new(256, 256)
        .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .unwrap();
    let refuse = |data: &[u8], encoding: &str, want: &str| {
        let err = skyline::decode_tile(data, encoding).unwrap_err();
        assert!(err.class == ErrorClass::ParseError && err.message.contains(want), "{}", err.message);
    };
    refuse(&jpeg, "terrarium", "lossy");
    refuse(&png_rgb(100, 100, |_, _| [0, 0, 0]), "terrarium", "256 or 512");
    refuse(b"<html>blocked</html>", "terrarium", "unreadable");
    refuse(&mapbox_png, "image", "unknown elevation encoding");
}

#[test]
fn geo028_trace_angles_pinhole_and_panorama() {
    let close =
        |a: &[f64], b: &[f64]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-8);
    let (az, el) = skyline::trace_angles(&[[1.0, 0.5], [0.0, 0.5], [0.5, 0.0]], 90.0, 1.0);
    assert!(close(&az, &[-45.0, 0.0, 45.0]) && close(&el, &[0.0, 45.0, 0.0])); // edges of a 90° square picture
    let (az, el) = skyline::trace_angles(&[[0.0, 0.5], [0.75, 0.25], [1.0, 0.5]], 360.0, 4.0);
    assert!(close(&az, &[-180.0, 90.0, 180.0]) && close(&el, &[0.0, 22.5, 0.0]));
}

#[test]
fn geo028_input_defaults_and_viewpoints() {
    let inp = input(json!({"viewpoints": [{"latitude": 46.3, "longitude": 8}]}));
    assert_eq!(inp.viewpoints, [Viewpoint { latitude: 46.3, longitude: 8.0, heading: None, label: None }]);
    assert!(inp.fov == 60.0 && inp.floor_at_sea_level && inp.trace.is_none());
    assert_eq!(adapter().meta().name, "geo_terrain");
}

// ---------- canary ----------

/// Real AWS Terrain Tiles (11): from Zermatt the Matterhorn stands at about 235°, 8.6 km away and
/// 4,478 m high. The test fetches the tiles itself; in the platform they come from the tile service.
#[tokio::test]
#[ignore = "live: AWS Terrain Tiles (s3.amazonaws.com)"]
async fn canary_live_matterhorn_from_zermatt() {
    let raw = json!({"viewpoints": [{"latitude": 46.0207, "longitude": 7.7491, "heading": 235}], "fov": 30,
                     "max_distance_km": 30});
    let inp = input(raw.clone());
    // The tiles this view needs, fetched before the run (the test's tile function is synchronous).
    let (left, span) = heimdall_adapter_geo_terrain::view_span(Some(235.0), &inp);
    let columns = npy::round_int(span / 0.05).clamp(256, 2048) as usize;
    let r = skyline::rays(
        46.0207,
        7.7491,
        &skyline::azimuth_grid(left, span, columns),
        &skyline::ray_distances(30_000.0),
    );
    let (z, need) = skyline::plan_zoom(&r, 14, 7, 64).unwrap();
    #[allow(clippy::disallowed_methods)] // a test-only client for the live canary, as the reference's test
    let client = reqwest::Client::builder().build().unwrap();
    let mut fetched = std::collections::HashMap::new();
    for (x, y) in need {
        let url = format!("https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png");
        let resp = client.get(&url).send().await.unwrap();
        if resp.status() == 404 {
            continue;
        }
        let data = resp.error_for_status().unwrap().bytes().await.unwrap().to_vec();
        fetched.insert(
            (z, x, y),
            MapTile {
                source: "terrain".into(),
                z,
                x,
                y,
                data,
                mime: "image/png".into(),
                encoding: "terrarium".into(),
                url,
                fetched_at: time::OffsetDateTime::now_utc(),
            },
        );
    }
    let ctx = context(Arc::new(move |_, z, x, y| fetched.get(&(z, x, y)).cloned()));
    let res = run(&ctx, raw).await.unwrap().remove(0);
    assert!(1500.0 < res.ground_m && res.ground_m < 1750.0 && res.missing == 0);
    let peak = res
        .profile
        .iter()
        .filter(|p| (231.0..=239.0).contains(&p.0))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    assert!(
        7_500.0 < peak.2
            && peak.2 < 9_500.0
            && 4_300.0 < peak.3
            && peak.3 < 4_500.0
            && 16.0 < peak.1
            && peak.1 < 20.0
    );
}
