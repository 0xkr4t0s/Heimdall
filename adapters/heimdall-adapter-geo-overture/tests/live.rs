//! The canary: the real files on Overture's public bucket.
//! `cargo test --release -p heimdall-adapter-geo-overture --test live -- --ignored --nocapture`
//!
//! Set `GEO_OVERTURE_DIR` to keep the cache between runs and to get the evidence as a file, and
//! `GEO_OVERTURE_INPUT` (a job input as JSON) to try a search of your own with `canary_own_input`;
//! `GEO_OVERTURE_MAX_MB` is its `max_read_mb`.
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::path::PathBuf;

use heimdall_adapter_geo_overture::{OvertureHit, OvertureInput, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, reqwest};
use serde_json::{Value, json};

async fn run(name: &str, raw: Value) -> (Value, Vec<OvertureHit>) {
    let temporary = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("GEO_OVERTURE_DIR").map_or(temporary.path().to_owned(), PathBuf::from);
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = reqwest::Client::builder().build().unwrap();
    let mut config = Adapter::meta(&adapter()).config.clone();
    if let Ok(most) = std::env::var("GEO_OVERTURE_MAX_MB") {
        config.insert("max_read_mb".to_owned(), json!(most.parse::<u64>().unwrap()));
    }
    let ctx = FakeContext::new(&adapter())
        .with_config(config)
        .with_http(client.clone(), client)
        .with_cache(dir.join("cache"));
    let started = std::time::Instant::now();
    let outcome = adapter().run(&ctx, OvertureInput::validate(&raw).unwrap()).await;
    let (seconds, requests) = (started.elapsed().as_secs_f64(), ctx.tokens());
    for (step, at) in ctx.progress_calls.lock().unwrap().iter() {
        println!("{step:>5}% {at}");
    }
    println!("{name}: {seconds:.1} s, {requests} requests");
    let summary = outcome.unwrap();
    println!("{}", summary.message);
    let hits: Vec<OvertureHit> =
        ctx.results().iter().map(|r| serde_json::from_value(r.clone()).unwrap()).collect();
    for h in hits.iter().take(15) {
        println!(
            "{:>3} {:.5}, {:.5}  {:?} m  {}  near {:?}  +{}  {}",
            h.rank,
            h.lat,
            h.lon,
            h.length_m,
            h.name.as_deref().unwrap_or(&h.feature),
            h.near.iter().map(|n| (n.name.as_deref().unwrap_or("?"), n.distance_m)).collect::<Vec<_>>(),
            h.also,
            h.url.as_deref().unwrap_or("-"),
        );
    }
    let evidence = ctx.captures().last().unwrap().sha256.clone();
    let bytes = ctx.blob(&evidence).unwrap();
    std::fs::write(dir.join(format!("{name}.geojson")), &bytes).unwrap();
    (serde_json::from_slice(&bytes).unwrap(), hits)
}

#[tokio::test]
#[ignore = "live: overturemaps-us-west-2.s3.us-west-2.amazonaws.com (Overture Maps)"]
async fn canary_rail_bridges_over_rivers_in_luxembourg() {
    let (evidence, hits) = run(
        "luxembourg",
        json!({
            "constraint": {"kind": "near_feature", "value": {
                "tags": {"railway": "rail", "bridge": "yes"},
                "distance_m": 200,
                "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 30}],
            }},
            "country": "LU",
            "min_length_m": 100,
        }),
    )
    .await;
    assert_eq!(evidence["search"]["country"], "LU");
    // The Passerelle's neighbour: the Pfaffenthal viaduct over the Alzette in the city of Luxembourg.
    let viaduct = hits.iter().any(|h| (h.lat - 49.62).abs() < 0.02 && (h.lon - 6.135).abs() < 0.02);
    assert!(viaduct, "the viaducts over the Alzette are missing");
}

#[tokio::test]
#[ignore = "live: overturemaps-us-west-2.s3.us-west-2.amazonaws.com (Overture Maps), needs GEO_OVERTURE_INPUT"]
async fn canary_own_input() {
    if let Ok(raw) = std::env::var("GEO_OVERTURE_INPUT") {
        run("own", serde_json::from_str(&raw).unwrap()).await;
    }
}
