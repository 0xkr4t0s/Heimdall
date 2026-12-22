//! The reference's tests (`geo_overpass/test_adapter.py`), redone on the Rust test kit.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::{REAL_ENDPOINT, context, form, real, serve};
use heimdall_adapter_geo_overpass::{
    Area, OverpassInput, ParseFail, adapter, bbox_ring, build_query, parse_answer, ring_area_km2,
};
use heimdall_adapter_sdk::testing::Reply;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, is_cancelled, pyjson};
use heimdall_geoint_types::NearFeatureValue;
use serde_json::{Value, json};

const BBOX: [f64; 4] = [19.80, 49.95, 20.10, 50.12]; // ~400 km²

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/reference/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn church_river_rail() -> Value {
    json!({
        "kind": "near_feature",
        "value": {
            "tags": {"religion": "christian", "amenity": "place_of_worship"},
            "distance_m": 300,
            "co_occurs": [
                {"tags": {"waterway": "river"}, "distance_m": 200},
                {"tags": {"railway": "rail"}, "distance_m": 150},
            ],
        },
    })
}

fn feature(value: Option<Value>) -> NearFeatureValue {
    serde_json::from_value(value.unwrap_or_else(|| church_river_rail()["value"].clone())).unwrap()
}

fn input(value: Value) -> OverpassInput {
    OverpassInput::validate(&value).unwrap()
}

fn ok(name: &str) -> Reply {
    Reply::ok(fixture(name)).header("Content-Type", "application/json")
}

fn answer(raw: &[u8], radius: f64) -> Result<heimdall_adapter_geo_overpass::OverpassAnswer, ParseFail> {
    parse_answer(&pyjson::loads(raw).unwrap(), radius)
}

// ---------- query ----------

#[test]
fn golden_query_for_three_features() {
    let ql = build_query(&feature(None), Area::Bbox(BBOX), 500, 90, 268_435_456).unwrap();
    assert_eq!(ql.as_bytes(), fixture("golden_three_features.overpassql"));
}

#[test]
fn polygon_query_filters_every_set_and_puts_latitude_first() {
    let ring = vec![vec![19.9, 50.0], vec![20.0, 50.0], vec![20.0, 50.1], vec![19.9, 50.0]];
    let f = feature(Some(json!({"tags": {"natural": "peak", "name": null}})));
    let ql = build_query(&f, Area::Ring(&ring), 10, 30, 1000).unwrap();
    let poly = r#"(poly:"50.000000 19.900000 50.000000 20.000000 50.100000 20.000000 50.000000 19.900000")"#;
    assert_eq!(
        ql,
        format!(
            "[out:json][timeout:30][maxsize:1000];\nnwr[\"name\"][\"natural\"=\"peak\"]{poly}->.f0;\n.f0 out tags center 11;\n"
        )
    );
}

#[test]
fn tags_are_escaped_and_control_characters_refused() {
    let f = feature(Some(json!({"tags": {"name": "St. \"Mary\\s\""}})));
    let ql = build_query(&f, Area::Bbox(BBOX), 1, 1, 1).unwrap();
    assert!(ql.contains(r#"nwr["name"="St. \"Mary\\s\""]->.f0;"#), "{ql}");
    for bad in [json!({"name": "a\nb"}), json!({"name": ""}), json!({"x".repeat(256): null})] {
        let err = build_query(&feature(Some(json!({"tags": bad}))), Area::Bbox(BBOX), 1, 1, 1).unwrap_err();
        assert_eq!(err.class, ErrorClass::InvalidInput);
    }
}

#[test]
fn area_on_the_sphere() {
    // One degree square at the equator is ~12,364 km²; at 60° N it is about half.
    let near = |got: f64, want: f64, rel: f64| assert!((got - want).abs() <= want * rel, "{got} vs {want}");
    near(ring_area_km2(&bbox_ring([0.0, 0.0, 1.0, 1.0])), 12364.0, 0.002);
    near(ring_area_km2(&bbox_ring([10.0, 60.0, 11.0, 61.0])), 6128.0, 0.01);
    let mut reversed = bbox_ring([0.0, 0.0, 1.0, 1.0]);
    reversed.reverse();
    near(ring_area_km2(&reversed), 12364.0, 0.002);
}

#[test]
fn input_needs_exactly_one_area() {
    let c = church_river_rail();
    assert!(OverpassInput::validate(&json!({"constraint": c})).is_err());
    let ring = bbox_ring(BBOX);
    assert!(
        OverpassInput::validate(
            &json!({"constraint": c, "bbox": BBOX, "polygon": {"type": "Polygon", "coordinates": [ring]}})
        )
        .is_err()
    );
    // Crosses the antimeridian.
    assert!(OverpassInput::validate(&json!({"constraint": c, "bbox": [179, 0, -179, 1]})).is_err());
    // Not a near_feature.
    assert!(
        OverpassInput::validate(
            &json!({"constraint": {"kind": "driving_side", "value": "left"}, "bbox": BBOX})
        )
        .is_err()
    );
}

// ---------- parse ----------

#[test]
fn parse_nodes_and_way_centres_and_skip_elements_without_position() {
    let parsed = answer(&fixture("three_features.json"), 300.0).unwrap();
    let ids: Vec<(&str, i64)> = parsed.hits.iter().map(|h| (h.osm_type.as_str(), h.osm_id)).collect();
    assert_eq!(ids, [("node", 1_000_001), ("way", 2_000_002)]);
    let (node, way) = (&parsed.hits[0], &parsed.hits[1]);
    assert_eq!((node.lat, node.lon), (50.054_120_3, 19.935_246_1));
    assert_eq!(node.tags["name"], "Example Church");
    assert_eq!((way.lat, way.lon), (50.047_301_2, 19.944_610_7));
    assert_eq!(way.url, "https://www.openstreetmap.org/way/2000002");
    assert!((way.radius_m - 300.0).abs() < f64::EPSILON);
    assert_eq!(parsed.osm_timestamp.as_deref(), Some("2026-12-18T09:41:12Z"));
    assert_eq!(parsed.remark, None);
}

#[test]
fn parse_empty_and_refuse_non_answers() {
    assert!(answer(&fixture("empty.json"), 1.0).unwrap().hits.is_empty());
    assert!(answer(&fixture("timed_out.json"), 1.0).unwrap().remark.is_some());
    assert!(matches!(answer(br#"{"nope": 1}"#, 1.0), Err(ParseFail::NotAnAnswer(_))));
    assert!(matches!(answer(b"[]", 1.0), Err(ParseFail::NotAnAnswer(_))));
}

#[test]
fn ids_past_64_bits_are_skipped() {
    // A difference from the reference (README): Python keeps the element.
    let doc = br#"{"elements": [{"type": "node", "id": 18446744073709551617, "lat": 1, "lon": 2}]}"#;
    assert!(answer(doc, 1.0).unwrap().hits.is_empty());
}

// ---------- contract ----------

#[tokio::test]
async fn geo015_hits_are_results_with_query_and_answer_as_evidence() {
    let server = serve(ok("three_features.json")).await;
    let ctx = context(&server, None);
    let summary =
        adapter().run(&ctx, input(json!({"constraint": church_river_rail(), "bbox": BBOX}))).await.unwrap();

    let [req] = &server.requests()[..] else { panic!("one request") };
    assert_eq!((req.method.as_str(), real(&req.target).as_str()), ("POST", REAL_ENDPOINT));
    assert_eq!(req.header("user-agent"), Some("Heimdall-geolocation/1.0")); // a browser's gets HTTP 406
    let golden = String::from_utf8(fixture("golden_three_features.overpassql")).unwrap();
    assert_eq!(form(req)["data"], json!([golden]));

    let [query_cap, answer_cap] = &ctx.captures()[..] else { panic!("two captures") };
    assert_eq!(ctx.blob(&query_cap.sha256.to_string()).unwrap(), golden.as_bytes());
    assert_eq!(answer_cap.options.source_url.as_deref().map(real).as_deref(), Some(REAL_ENDPOINT));
    assert_eq!(answer_cap.options.mime.as_deref(), Some("application/json"));
    assert_eq!(
        answer_cap.options.transform.as_ref().unwrap()["query_sha256"],
        json!(query_cap.sha256.to_string())
    );
    assert_eq!(ctx.blob(&answer_cap.sha256.to_string()).unwrap(), fixture("three_features.json"));

    assert_eq!(ctx.results().len(), 2);
    assert!(ctx.emits().is_empty() && ctx.entities().is_empty()); // run results only, no graph writes
    assert_eq!((summary.results, summary.evidence), (2, 2));
    assert!(summary.message.starts_with("2 hits over 405 km²"), "{}", summary.message);
    assert!(summary.message.contains("2026-12-18T09:41:12Z"));
}

#[tokio::test]
async fn polygon_area_reaches_overpass_as_a_poly_filter() {
    let server = serve(ok("empty.json")).await;
    let ctx = context(&server, None);
    let ring = json!([[19.9, 50.0], [20.0, 50.0], [20.0, 50.1], [19.9, 50.0]]);
    let summary = adapter()
        .run(
            &ctx,
            input(json!({"constraint": church_river_rail(), "polygon": {"type": "Polygon", "coordinates": [ring]}})),
        )
        .await
        .unwrap();
    let sent = form(&server.requests()[0])["data"][0].as_str().unwrap().to_owned();
    assert_eq!(sent.matches("(poly:").count(), 3);
    assert!(!sent.contains("[bbox:"));
    assert_eq!(summary.results, 0);
    assert!(summary.message.starts_with("0 hits"));
}

#[tokio::test]
async fn an_area_over_the_cap_is_refused_before_any_request() {
    let server = serve(ok("empty.json")).await;
    let ctx = context(&server, None);
    let err = adapter()
        .run(&ctx, input(json!({"constraint": church_river_rail(), "bbox": [19, 49, 21, 51]})))
        .await
        .unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("over the 2,500 km² cap"), "{}", err.message);
    assert!(server.requests().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn results_are_cut_at_the_cap_and_the_summary_says_so() {
    let server = serve(ok("three_features.json")).await;
    let config = json!({"max_results": 1});
    let ctx = context(&server, config.as_object());
    let summary =
        adapter().run(&ctx, input(json!({"constraint": church_river_rail(), "bbox": BBOX}))).await.unwrap();
    assert_eq!((ctx.results().len(), summary.results), (1, 1));
    assert!(summary.message.contains("cut at 1"));
}

#[tokio::test]
async fn a_query_overpass_gave_up_on_is_not_retried() {
    let server = serve(ok("timed_out.json")).await;
    let ctx = context(&server, None);
    let err = adapter()
        .run(&ctx, input(json!({"constraint": church_river_rail(), "bbox": BBOX})))
        .await
        .unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("Query timed out"));
    assert_eq!(ctx.captures().len(), 2); // the answer that says so is kept
    assert!(ctx.results().is_empty());
}

#[tokio::test]
async fn http_errors_are_typed() {
    for (status, class) in [
        (429, ErrorClass::RateLimited),
        (504, ErrorClass::SourceUnavailable),
        (502, ErrorClass::SourceUnavailable),
        (400, ErrorClass::ParseError),
    ] {
        let reply =
            Reply::status(status).body(&b"<p>Error: line 2: parse error</p>"[..]).header("Retry-After", "7");
        let server = serve(reply).await;
        let ctx = context(&server, None);
        let err = adapter()
            .run(&ctx, input(json!({"constraint": church_river_rail(), "bbox": BBOX})))
            .await
            .unwrap_err();
        assert_eq!(err.class, class, "{status}");
        if class == ErrorClass::RateLimited {
            assert_eq!(err.retry_after, Some(Duration::from_secs(7)));
        }
        if status == 400 {
            assert_eq!(err.message, "Overpass refused the query: Error: line 2: parse error");
        }
        assert_eq!(ctx.captures().len(), 1, "{status}"); // the query only
    }
}

#[tokio::test]
async fn cancelling_the_run_stops_waiting_for_a_slow_query() {
    let server = serve(ok("empty.json").delay(Duration::from_secs(30))).await;
    let ctx = std::sync::Arc::new(context(&server, None));
    let cancel = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancelled.set();
    });
    let geo = adapter();
    let run = geo.run(&*ctx, input(json!({"constraint": church_river_rail(), "bbox": BBOX})));
    let err = tokio::time::timeout(Duration::from_secs(5), run).await.unwrap().unwrap_err();
    assert!(is_cancelled(&err), "{err}");
}

#[test]
fn adapter_toml_rate_limit_matches_doc_11() {
    let meta = adapter().meta().clone();
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.concurrency), (1.0, 5.0, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("`geo_overpass`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("1 query per 5 s") && row.contains("one at a time"), "{row}");
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries overpass-api.de"]
async fn canary_finds_churches_near_a_river_in_krakow() {
    use heimdall_adapter_sdk::testing::FakeContext;
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client =
        heimdall_adapter_sdk::reqwest::Client::builder().timeout(Duration::from_secs(120)).build().unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(client.clone(), client);
    adapter()
        .run(
            &ctx,
            input(json!({
                "constraint": {
                    "kind": "near_feature",
                    "value": {
                        "tags": {"amenity": "place_of_worship"},
                        "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 300}],
                    },
                },
                "bbox": [19.90, 50.03, 19.97, 50.07],
            })),
        )
        .await
        .unwrap();
    assert!(!ctx.results().is_empty());
}
