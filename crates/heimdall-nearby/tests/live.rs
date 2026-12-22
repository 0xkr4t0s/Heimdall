//! The outside sources that need no key, asked for real and read back. The answers change, so it checks
//! what always holds. Run it with
//! `cargo test -p heimdall-nearby --test live -- --ignored --nocapture`.
#![allow(clippy::unwrap_used, clippy::print_stdout)]

mod common;

use std::sync::Arc;

use common::{env, hits, source};
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::queue::claim_next;
use heimdall_jobs::{Deps, PgEnqueuer, execute_run};
use serde_json::json;
use time::{Duration, OffsetDateTime};

#[tokio::test]
#[ignore = "live: github.com, storage.googleapis.com and stac.dataspace.copernicus.eu"]
async fn canary_nearby() {
    let Some(env) = env().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut vars: Vec<(String, String)> =
        std::env::vars().filter(|(name, _)| name.starts_with("HEIMDALL_EGRESS")).collect();
    vars.push(("HEIMDALL_EVIDENCE_DIR".to_owned(), dir.path().to_string_lossy().into_owned()));
    let deps = Deps {
        db: env.db.clone(),
        redis: env.redis.clone(),
        store: FilesystemBlobStore::new(dir.path()).unwrap(),
        registry: env.registry.clone(),
        settings: Arc::new(Settings::from_vars(vars).unwrap()),
        enqueuer: Arc::new(PgEnqueuer::new(env.db.clone())),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(heimdall_jobs::agent::NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };

    // An hour at noon three days ago, around the airport of Frankfurt.
    let noon = (OffsetDateTime::now_utc() - Duration::days(3)).replace_time(time::Time::MIDNIGHT)
        + Duration::hours(12);
    let text = heimdall_graph::routes::output::pydantic_time;
    let question = json!({"point": {"lat": 50.03, "lon": 8.57}, "radius_m": 5000, "from": text(noon),
                          "to": text(noon + Duration::HOUR),
                          "sources": ["geo_adsb_archive", "geo_gdelt", "geo_cdse"]});
    let (status, started) = env.call("POST", "/api/cases/A/nearby", Some(&question)).await;
    assert_eq!(status, 202, "{started}");
    loop {
        let queues = ["default", "media", "ai", "browser"].map(str::to_owned);
        let claim = {
            let mut conn = env.db.acquire().await.unwrap();
            claim_next(&mut conn, &queues, "tests").await.unwrap()
        };
        let Some(claim) = claim else { break };
        execute_run(&deps, &claim.run_id).await.unwrap();
    }
    let job = started["job"]["id"].as_str().unwrap();
    let (_, answer) = env.call("GET", &format!("/api/nearby/{job}"), None).await;
    for s in answer["sources"].as_array().unwrap() {
        println!("{}: {} with {} hits: {}", s["source"], s["state"], s["hits"], s["message"]);
    }
    for name in ["geo_adsb_archive", "geo_gdelt", "geo_cdse"] {
        let state = source(&answer, name)["state"].as_str().unwrap();
        assert!(["found", "empty", "incomplete"].contains(&state), "{name}: {}", source(&answer, name));
        println!("{}", hits(&answer, name).first().map_or_else(|| "none".to_owned(), ToString::to_string));
    }
    let planes = hits(&answer, "geo_adsb_archive");
    assert!(planes.len() > 5, "an airport at noon: {}", planes.len());
    assert!(planes.iter().all(|h| h["distance_m"].as_f64().unwrap() <= 6_000.0));
    println!("{} pairs: {}", answer["meetings"].as_array().unwrap().len(), answer["meetings"][0]);
}
