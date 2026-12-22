//! The three ADS-B services and the AIS network as they are. Not run by CI (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::{Env, conforms, square};
use heimdall_collector::area::Circle;
use heimdall_collector::{Endpoint, IdType, Query, Ships};
use heimdall_core::Secret;
use heimdall_core::config::FlightSource;
use heimdall_egress::{ResolvedRoute, build_sdk_http_client};
use serde_json::json;

/// A circle around Frankfurt has aircraft at any hour, and one of them can then be asked for by its
/// address, registration and callsign.
async fn answers(source: FlightSource, key: Option<Secret>) {
    let route = ResolvedRoute::new("direct", None);
    let client = build_sdk_http_client(&route, Duration::from_secs(20)).unwrap();
    let endpoint = Endpoint::public(source);
    let circle = Query::Circle(Circle { lat: 50.03, lon: 8.57, radius_nm: 100 });
    let seen = endpoint.ask(&client, key.as_ref(), &circle).await.unwrap();
    let one = seen.iter().find(|s| s.registration.is_some() && s.callsign.is_some());
    let one = one.unwrap_or_else(|| panic!("no named aircraft among {}", seen.len()));
    for (id_type, id) in [
        (IdType::Icao24, one.icao24.clone()),
        (IdType::Registration, one.registration.clone().unwrap()),
        (IdType::Callsign, one.callsign.clone().unwrap()),
    ] {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let found = endpoint.ask(&client, key.as_ref(), &Query::Aircraft(id_type, vec![id])).await.unwrap();
        assert!(found.iter().any(|s| s.icao24 == one.icao24), "by {}", id_type.as_str());
    }
}

#[tokio::test]
#[ignore = "live: api.adsb.lol"]
async fn canary_adsb_lol_answers() {
    answers(FlightSource::AdsbLol, None).await;
}

#[tokio::test]
#[ignore = "live: api.airplanes.live; needs HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY"]
async fn canary_airplanes_live_answers() {
    let key = std::env::var("HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY").expect("a paid plan's key");
    answers(FlightSource::AirplanesLive, Some(Secret::new(key))).await;
}

#[tokio::test]
#[ignore = "live: opendata.adsb.fi"]
async fn canary_adsb_fi_answers() {
    answers(FlightSource::AdsbFi, None).await;
}

/// The coast at Bergen has ships at any hour, and the Norwegian coastal authority's receivers hear them.
/// `HEIMDALL_COLLECTOR__*` and `HEIMDALL_EGRESS__*` in the environment add a token or another route.
#[tokio::test]
#[ignore = "live: ais.openwaters.io; needs the test Postgres and Redis"]
async fn canary_openwaters_brings_ships() {
    let vars: Vec<(String, String)> = std::env::vars()
        .filter(|(name, _)| name.starts_with("HEIMDALL_COLLECTOR__") || name.starts_with("HEIMDALL_EGRESS__"))
        .collect();
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let env = Env::new(2, &vars).await.expect("the test Postgres");
    let area = json!({"name": "Bergen", "geometry": square(4.5, 60.0, 1.0)});
    assert_eq!(env.send("POST", "/api/aois", Some(area)).await.0, 201);

    let mut ships = Ships::new(env.db.clone(), env.redis.clone(), env.settings.clone());
    let _ = tokio::time::timeout(Duration::from_secs(60), ships.run()).await;
    let state = env.get("/api/geo/collector").await;
    conforms("CollectorOut", &state);
    assert_eq!(state["ships"]["source"]["connected"], true, "{}", state["ships"]);
    assert!(!state["ships"]["credits"].as_array().unwrap().is_empty());
    let placed = env.get("/api/geo/vessel-positions?bbox=4.5,60,5.5,61").await;
    conforms("VesselPositionsOut", &placed);
    let placed = placed["items"].as_array().unwrap();
    assert!(placed.iter().any(|ship| ship["name"].is_string()), "no named ship among {}", placed.len());
    env.test_db.drop().await;
}
