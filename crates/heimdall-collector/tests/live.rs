//! The three ADS-B services as they are. Not run by CI (docs/08 §8).
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use heimdall_collector::area::Circle;
use heimdall_collector::{Endpoint, IdType, Query};
use heimdall_core::Secret;
use heimdall_core::config::FlightSource;
use heimdall_egress::{ResolvedRoute, build_sdk_http_client};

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
