//! The canary: the real files on Cloud Storage. About 400 MB the first time.
//! `cargo test -p heimdall-adapter-geo-embed --test live -- --ignored --nocapture`
//!
//! Set `GEO_EMBED_DIR` to keep the cache between runs and to get the heat layers as files, and
//! `GEO_EMBED_INPUT` (a job input as JSON) to try a search of your own with `canary_own_input`.
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::path::PathBuf;

use heimdall_adapter_geo_embed::{EmbedInput, OverheadLayer, OverheadMatch, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, reqwest};
use serde_json::{Value, json};

async fn run(name: &str, raw: Value) -> (OverheadLayer, Vec<OverheadMatch>) {
    let temporary = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("GEO_EMBED_DIR").map_or(temporary.path().to_owned(), PathBuf::from);
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = reqwest::Client::builder().build().unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(client.clone(), client).with_cache(dir.join("cache"));
    let started = std::time::Instant::now();
    let summary = adapter().run(&ctx, EmbedInput::validate(&raw).unwrap()).await.unwrap();
    println!(
        "{name}: {} ({:.1} s, {} requests)",
        summary.message,
        started.elapsed().as_secs_f64(),
        ctx.tokens()
    );
    let results = ctx.results();
    let layer: OverheadLayer = serde_json::from_value(results[0].clone()).unwrap();
    println!("{layer:?}");
    let places: Vec<OverheadMatch> =
        results[1..].iter().map(|r| serde_json::from_value(r.clone()).unwrap()).collect();
    for p in &places {
        println!(
            "{:>3} {:.5}, {:.5}  {:.4}  {}%  {} km²",
            p.rank, p.latitude, p.longitude, p.score, p.percentile, p.area_km2
        );
    }
    std::fs::write(dir.join(format!("{name}.png")), ctx.blob(&layer.heat_sha256).unwrap()).unwrap();
    (layer, places)
}

#[tokio::test]
#[ignore = "live: storage.googleapis.com (AlphaEarth Foundations)"]
async fn canary_a_solar_farm_finds_the_other_one_in_the_valley() {
    // Topaz Solar Farm, and the California Valley Solar Ranch about 14 km to its south-east.
    let (_, places) = run(
        "solar",
        json!({"west": -120.12, "south": 35.27, "east": -119.85, "north": 35.44, "year": 2024,
               "patch_latitude": 35.3753, "patch_longitude": -120.0506, "size_m": 200, "resolution_m": 20}),
    )
    .await;
    let ranch = places.iter().filter(|p| p.longitude > -119.95 && p.latitude < 35.36);
    assert!(ranch.count() > 0, "no match at the other farm");
}

#[tokio::test]
#[ignore = "live: storage.googleapis.com (AlphaEarth Foundations)"]
async fn canary_a_new_factory_is_the_biggest_change() {
    // The Tesla factory in Grünheide was forest in 2019.
    let (_, places) = run(
        "factory",
        json!({"mode": "change", "west": 13.72, "south": 52.35, "east": 13.88, "north": 52.43, "year": 2023,
               "compare_year": 2019, "size_m": 200, "resolution_m": 20}),
    )
    .await;
    let best = &places[0];
    assert!((best.latitude - 52.395).abs() < 0.015 && (best.longitude - 13.795).abs() < 0.025, "{best:?}");
}

#[tokio::test]
#[ignore = "live: storage.googleapis.com (AlphaEarth Foundations), needs GEO_EMBED_INPUT"]
async fn canary_own_input() {
    if let Ok(raw) = std::env::var("GEO_EMBED_INPUT") {
        run("own", serde_json::from_str(&raw).unwrap()).await;
    }
}
