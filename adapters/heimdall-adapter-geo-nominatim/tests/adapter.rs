//! The reference's tests (`geo_nominatim/test_adapter.py`), redone on the Rust test kit.
#![allow(clippy::unwrap_used)]

mod common;

use common::{REAL_ENDPOINT, context, fixture, real, serve};
use heimdall_adapter_geo_nominatim::{
    GeoNominatim, NominatimInput, ParseFail, adapter, parse_reverse, parse_search, request_url,
};
use heimdall_adapter_sdk::testing::Reply;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, pyjson};
use serde_json::{Value, json};

fn input(value: Value) -> NominatimInput {
    NominatimInput::validate(&value).unwrap()
}

fn ok(name: &str) -> Reply {
    Reply::ok(fixture(name)).header("Content-Type", "application/json")
}

fn data(name: &str) -> pyjson::PyJson {
    pyjson::loads(&fixture(name)).unwrap()
}

// ---------- parse ----------

#[test]
fn parse_search_places() {
    let places = parse_search(&data("2026-12-18_search_wawel.json")).unwrap();
    let [castle] = &places[..] else { panic!("one place") };
    assert_eq!((castle.osm_type.as_deref(), castle.osm_id), (Some("relation"), Some(2_270_819)));
    assert_eq!((castle.lat, castle.lon), (50.054_405_1, 19.936_022_3));
    assert_eq!(
        (castle.category.as_deref(), castle.kind.as_deref(), castle.place_rank),
        (Some("building"), Some("castle"), Some(30))
    );
    assert_eq!(castle.name.as_deref(), Some("Zamek Królewski na Wawelu"));
    // west, south, east, north
    assert_eq!(castle.bbox, Some(vec![19.935_634_5, 50.053_820_7, 19.937_493_5, 50.055_004_7]));
    assert_eq!((castle.address["country_code"].as_str(), castle.address["city"].as_str()), ("pl", "Kraków"));
    assert_eq!(castle.url.as_deref(), Some("https://www.openstreetmap.org/relation/2270819"));
    assert!(parse_search(&data("2026-12-18_search_empty.json")).unwrap().is_empty());
    let refused = |doc: &[u8]| parse_search(&pyjson::loads(doc).unwrap());
    assert!(matches!(refused(br#"{"error": "x"}"#), Err(ParseFail::NotAnAnswer(_))));
    assert!(matches!(refused(br#"[{"display_name": "no position"}]"#), Err(ParseFail::NotAnAnswer(_))));
}

#[test]
fn parse_reverse_place_and_nothing_there() {
    let place = parse_reverse(&data("2026-12-18_reverse_wawel.json")).unwrap().unwrap();
    assert_eq!(place.name, None); // Nominatim sends "" for an unnamed feature
    assert_eq!((place.category.as_deref(), place.kind.as_deref()), (Some("amenity"), Some("bench")));
    assert_eq!(
        (place.address["road"].as_str(), place.address["postcode"].as_str()),
        ("Zamek Wawel", "31-003")
    );
    assert_eq!(parse_reverse(&data("2026-12-18_reverse_ocean.json")).unwrap(), None);
}

#[test]
fn request_urls_are_stable() {
    let forward = input(json!({
        "query": "  Example   Central ", "country_codes": ["PL", "de", "pl"], "viewbox": [19, 49, 21, 51], "limit": 5,
    }));
    assert_eq!(
        request_url(&format!("{REAL_ENDPOINT}/"), &forward),
        format!(
            "{REAL_ENDPOINT}/search?format=jsonv2&addressdetails=1&q=Example+Central&limit=5\
             &countrycodes=de%2Cpl&viewbox=19.000000%2C49.000000%2C21.000000%2C51.000000&bounded=1"
        )
    );
    let reverse = input(json!({"latitude": 50.0612, "longitude": 19.9373, "zoom": 17, "language": "pl,en"}));
    assert_eq!(
        request_url(REAL_ENDPOINT, &reverse),
        format!(
            "{REAL_ENDPOINT}/reverse?format=jsonv2&addressdetails=1&lat=50.0612000&lon=19.9373000&zoom=17\
             &accept-language=pl%2Cen"
        )
    );
}

#[test]
fn input_refused() {
    for value in [
        json!({}),
        json!({"query": "x", "latitude": 1, "longitude": 2}),
        json!({"latitude": 1}),
        json!({"query": "   "}),
        json!({"query": "x", "country_codes": ["POL"]}),
        json!({"query": "x", "viewbox": [10, 0, 5, 1]}),
        json!({"query": "x", "language": "en; DROP"}),
        json!({"latitude": 91, "longitude": 0}),
    ] {
        assert!(NominatimInput::validate(&value).is_err(), "{value}");
    }
}

// ---------- contract ----------

#[tokio::test]
async fn geo015_forward_geocoding_returns_places_with_evidence() {
    let server = serve(ok("2026-12-18_search_wawel.json")).await;
    let geo = adapter();
    let ctx = context(&geo, &server, None);
    let summary = geo
        .run(&ctx, input(json!({"query": "Wawel Castle, Kraków", "country_codes": ["pl"]})))
        .await
        .unwrap();

    let [req] = &server.requests()[..] else { panic!("one request") };
    let url = real(&req.target);
    assert!(url.starts_with(&format!("{REAL_ENDPOINT}/search?")), "{url}");
    assert!(url.contains("&q=Wawel+Castle%2C+Krak%C3%B3w&") && url.contains("&countrycodes=pl"), "{url}");
    assert!(url.contains("format=jsonv2"), "{url}");
    assert_eq!(req.header("user-agent"), Some("Heimdall-geolocation/1.0")); // names the application (policy)
    let [cap] = &ctx.captures()[..] else { panic!("one capture") };
    assert_eq!(cap.options.source_url.as_deref().map(real), Some(url));
    assert_eq!(ctx.blob(&cap.sha256.to_string()).unwrap(), fixture("2026-12-18_search_wawel.json"));
    assert_eq!(ctx.results().len(), 1);
    assert!(ctx.entities().is_empty() && ctx.emits().is_empty()); // run results only, no graph writes
    assert_eq!((summary.results, summary.evidence), (1, 1));
    assert!(summary.message.starts_with("1 place; first: Zamek Królewski na Wawelu"), "{}", summary.message);
}

#[tokio::test]
async fn reverse_geocoding_names_the_address() {
    let server = serve(ok("2026-12-18_reverse_wawel.json")).await;
    let geo = adapter();
    let ctx = context(&geo, &server, None);
    let summary = geo.run(&ctx, input(json!({"latitude": 50.054, "longitude": 19.9354}))).await.unwrap();
    let target = &server.requests()[0].target;
    assert!(real(target).starts_with(&format!("{REAL_ENDPOINT}/reverse?")) && target.contains("&zoom=18"));
    assert_eq!(summary.results, 1);
    assert!(summary.message.starts_with("Zamek Wawel, Stare Miasto, Kraków"), "{}", summary.message);
}

#[tokio::test]
async fn nothing_found_is_not_an_error() {
    let geo = adapter();
    let server = serve(ok("2026-12-18_reverse_ocean.json")).await;
    let ctx = context(&geo, &server, None);
    let summary = geo.run(&ctx, input(json!({"latitude": 0.0, "longitude": -30.0}))).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (0, 1));
    assert_eq!(summary.message, "no address at this point");
    let server = serve(ok("2026-12-18_search_empty.json")).await;
    let ctx = context(&geo, &server, None);
    let summary = geo.run(&ctx, input(json!({"query": "Nowhere at all"}))).await.unwrap();
    assert_eq!(summary.results, 0);
    assert_eq!(summary.message, "no place matches 'Nowhere at all'");
}

#[tokio::test]
async fn a_repeated_request_is_answered_from_the_cache() {
    let server = serve(ok("2026-12-18_search_wawel.json")).await;
    let geo = adapter();
    geo.run(&context(&geo, &server, None), input(json!({"query": "Example Central"}))).await.unwrap();
    let again = context(&geo, &server, None);
    // The same after cleaning.
    let summary = geo.run(&again, input(json!({"query": " Example  Central"}))).await.unwrap();
    assert_eq!(server.requests().len(), 1); // the policy blocks clients that repeat a query
    assert_eq!((summary.results, again.captures().len()), (1, 1)); // still evidence of what it relied on
    geo.run(&context(&geo, &server, None), input(json!({"query": "Example Central", "limit": 3})))
        .await
        .unwrap();
    assert_eq!(server.requests().len(), 2);
    // Another adapter value has its own cache.
    let other = GeoNominatim::default();
    other.run(&context(&other, &server, None), input(json!({"query": "Example Central"}))).await.unwrap();
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn http_errors_are_typed() {
    for (status, body, class) in [
        (429, Vec::new(), ErrorClass::RateLimited),
        (403, b"<html>Access blocked</html>".to_vec(), ErrorClass::Blocked),
        (503, Vec::new(), ErrorClass::SourceUnavailable),
        (400, fixture("bad_request.json"), ErrorClass::InvalidInput),
        (404, Vec::new(), ErrorClass::ParseError),
    ] {
        let server = serve(Reply::status(status).body(body)).await;
        let geo = adapter();
        let ctx = context(&geo, &server, None);
        let err = geo.run(&ctx, input(json!({"query": "Example Central"}))).await.unwrap_err();
        assert_eq!(err.class, class, "{status}");
        if status == 400 {
            assert_eq!(err.message, "Nominatim refused the request: Parameter 'lat' must be a number.");
        }
        assert!(ctx.captures().is_empty() && geo.cached() == 0, "{status}");
    }
}

#[test]
fn adapter_toml_rate_limit_matches_doc_11() {
    let meta = adapter().meta().clone();
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (1.0, 1.0, 1, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("`geo_nominatim`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("1 request/s") && row.contains("one at a time"), "{row}");
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries nominatim.openstreetmap.org"]
async fn canary_geocodes_a_well_known_place() {
    use heimdall_adapter_sdk::testing::FakeContext;
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let geo = adapter();
    let ctx = FakeContext::new(&geo).with_http(client.clone(), client);
    geo.run(&ctx, input(json!({"query": "Wawel Castle, Kraków", "limit": 3}))).await.unwrap();
    let first = &ctx.results()[0];
    assert!((first["lat"].as_f64().unwrap() - 50.054).abs() < 0.01);
    assert!((first["lon"].as_f64().unwrap() - 19.935).abs() < 0.01);
}
