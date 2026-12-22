//! `geo_streetlevel` on the SDK's `FakeContext` (04 §8, 08 §2). A scripted server stands in for the
//! API and its picture store, reached as the run's proxy because the adapter refuses loopback
//! addresses. The search answer is hand-written after Mapillary's API documentation: no token was at
//! hand to record a real one, which is what the canary at the end is for.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

use heimdall_adapter_geo_streetlevel::parse::{self, Origin, Refusal};
use heimdall_adapter_geo_streetlevel::{StreetLevelImage, StreetLevelInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const TOKEN: &str = "MLY|123|secret";
const SEARCH: &str = include_str!("fixtures/search.json");

fn input(extra: Value) -> StreetLevelInput {
    let mut raw = json!({"latitude": 50.054, "longitude": 19.935});
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    StreetLevelInput::validate(&raw).unwrap()
}

fn jpeg() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 48, image::Rgb([90, 120, 60]))
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

fn query(request: &SeenRequest) -> BTreeMap<String, String> {
    request.query_pairs().into_iter().collect()
}

fn is_search(request: &SeenRequest) -> bool {
    request.target.starts_with("http://graph.example.com/images?")
}

fn error(status: u16, code: i64, message: &str) -> Reply {
    let body = json!({"error": {"message": message, "type": "OAuthException", "code": code}});
    Reply::status(status).body(body.to_string())
}

/// Lookups name a picture on another host, and that host serves `jpeg()`.
fn pictures(request: &SeenRequest) -> Reply {
    if request.target.starts_with("http://pictures.example.net/") {
        return Reply::ok(jpeg());
    }
    let id = request.target.split(['/', '?']).nth(3).unwrap();
    let field = query(request)["fields"].clone();
    Reply::ok(json!({"id": id, field: format!("http://pictures.example.net/{id}.jpg?sig=1")}).to_string())
}

async fn mapillary(handler: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static) -> ScriptedServer {
    ScriptedServer::start(handler).await.unwrap()
}

async fn as_documented() -> ScriptedServer {
    mapillary(|r| if is_search(r) { Reply::ok(SEARCH) } else { pictures(r) }).await
}

fn context(server: &ScriptedServer, config: Value) -> FakeContext {
    let mut all = Adapter::meta(&adapter()).config.clone();
    all.insert("endpoint".to_owned(), json!("http://graph.example.com/"));
    all.insert("access_token".to_owned(), json!(TOKEN));
    all.extend(config.as_object().unwrap().clone());
    FakeContext::new(&adapter()).with_config(all).with_proxy_http(&server.url())
}

async fn run(ctx: &FakeContext, extra: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(extra)).await
}

fn results(ctx: &FakeContext) -> Vec<StreetLevelImage> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

fn ids(ctx: &FakeContext) -> Vec<char> {
    results(ctx).iter().map(|r| r.id.chars().last().unwrap()).collect()
}

// ---------- a run ----------

#[tokio::test]
async fn geo017_the_nearest_photos_are_listed_and_the_first_captured() {
    let server = as_documented().await;
    let ctx = context(&server, json!({}));
    let summary = run(&ctx, json!({"capture": 2})).await.unwrap();
    assert_eq!(summary.message, "4 photos within 50 m, 2 captured");
    assert_eq!((summary.results, summary.evidence), (4, 3));
    // 5 is in the box's corner but outside the circle.
    assert_eq!(ids(&ctx), ['4', '2', '3', '1']);

    let found = results(&ctx);
    let first = &found[0];
    assert_eq!((first.distance_m, first.position_from), (5.6, Origin::Original));
    assert_eq!((first.compass_angle, &first.captured_at), (None, &None), "unknown, not -1 and 1970");
    let last = &found[3];
    assert_eq!((last.lat, last.lon, last.position_from), (50.054, 19.9355, Origin::Computed));
    assert_eq!((last.compass_angle, last.compass_from), (Some(92.25), Some(Origin::Computed)));
    assert_eq!(last.captured_at.as_deref(), Some("2022-06-15T12:00:00+00:00"));
    assert_eq!(last.creator.as_deref(), Some("mapper_one"));
    assert_eq!(last.url, "https://www.mapillary.com/app/?pKey=1000000000000001&focus=photo");
    assert_eq!(last.evidence_sha256, None);

    let captures = ctx.captures();
    assert_eq!(captures.len(), 3);
    let (search, picture) = (&captures[0], &captures[1]);
    assert_eq!(search.options.origin.as_deref(), Some("api"));
    assert_eq!(picture.options.origin.as_deref(), Some("download"));
    assert_eq!(picture.options.mime.as_deref(), Some("image/jpeg"));
    assert_eq!(picture.options.original_name.as_deref(), Some("mapillary_1000000000000004.jpg"));
    assert_eq!(picture.options.source_url.as_ref(), Some(&first.url));
    assert_eq!(ctx.blob(first.evidence_sha256.as_ref().unwrap()), Some(jpeg()));
    let record = picture.options.transform.as_ref().unwrap();
    assert_eq!(record["op"], "street_level_image");
    assert_eq!(record["distance_m"], 5.6);
    assert_eq!(record["requested"], json!({"lat": 50.054, "lon": 19.935}));
    assert_eq!(ctx.blob(record["search_sha256"].as_str().unwrap()), Some(SEARCH.as_bytes().to_vec()));
    assert_eq!(record["picture"]["width"], 64);
    assert!(!record.contains_key("evidence_sha256"));
}

#[tokio::test]
async fn geo017_only_the_position_is_sent_and_the_token_only_to_the_api() {
    let server = as_documented().await;
    let ctx = context(&server, json!({}));
    run(&ctx, json!({"capture": 1})).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(ctx.tokens(), 3, "each request takes a rate-limit token");
    assert!(requests.iter().all(|r| !r.target.contains("MLY") && !r.target.contains("secret")));
    let names: Vec<String> = query(&requests[0]).into_keys().collect();
    assert_eq!(names, ["bbox", "fields", "limit"]);
    let auth: Vec<Option<&str>> = requests.iter().map(|r| r.header("authorization")).collect();
    let api = Some("OAuth MLY|123|secret");
    assert_eq!(auth, [api, api, None], "the picture store never sees the token");
}

#[tokio::test]
async fn geo017_a_token_repeated_in_an_answer_stays_out_of_the_evidence() {
    let answer =
        r#"{"data":[],"paging":{"next":"https://x/?access_token=MLY%7C123%7Csecret","t":"MLY|123|secret"}}"#;
    let server = mapillary(move |_| Reply::ok(answer)).await;
    let ctx = context(&server, json!({}));
    let summary = run(&ctx, json!({})).await.unwrap();
    assert_eq!(summary.message, "0 photos within 50 m, 0 captured");
    let captured = ctx.blob(&ctx.captures()[0].sha256.to_string()).unwrap();
    assert!(!String::from_utf8(captured).unwrap().contains("secret"));
}

#[tokio::test]
async fn geo017_a_heading_keeps_photos_looking_that_way_and_360_photos() {
    let server = as_documented().await;
    let ctx = context(&server, json!({}));
    let summary = run(&ctx, json!({"heading": 60, "capture": 0})).await.unwrap();
    // 4 has no known direction, 2 looks west.
    assert_eq!(ids(&ctx), ['3', '1']);
    assert_eq!(summary.message, "2 photos within 50 m looking that way, 0 captured");
}

#[tokio::test]
async fn geo017_a_360_photo_is_taken_at_its_original_size() {
    let server = as_documented().await;
    let ctx = context(&server, json!({}));
    run(&ctx, json!({"capture": 3})).await.unwrap();
    let fields: Vec<String> = server
        .requests()
        .iter()
        .filter(|r| r.target.starts_with("http://graph") && !is_search(r))
        .map(|r| query(r)["fields"].clone())
        .collect();
    assert_eq!(fields, ["thumb_2048_url", "thumb_2048_url", "thumb_original_url"]);
}

#[tokio::test]
async fn geo017_the_caps_hold() {
    let server = as_documented().await;
    let ctx = context(&server, json!({"max_captures": "1"})); // as an environment override gives it
    let summary = run(&ctx, json!({"capture": 20, "max_results": 2})).await.unwrap();
    assert_eq!(summary.message, "4 photos within 50 m, nearest 2 listed, 1 captured");
    assert_eq!(ids(&ctx), ['4', '2']);
}

// ---------- crowded places ----------

fn box_height(request: &SeenRequest) -> f64 {
    let bbox: Vec<f64> = query(request)["bbox"].split(',').map(|v| v.parse().unwrap()).collect();
    (bbox[3] - bbox[1]) * 111_195.0
}

#[tokio::test]
async fn geo017_a_full_answer_is_searched_again_over_a_smaller_circle() {
    // Two rows a search. The wide circle is full of far photos, the narrow one holds the near one.
    let row =
        |id: &str, lat: f64| json!({"id": id, "geometry": {"type": "Point", "coordinates": [19.935, lat]}});
    let far = json!({"data": [row("71", 50.0543), row("72", 50.05435)]}).to_string();
    let near = json!({"data": [row("73", 50.05401)]}).to_string();
    let server =
        mapillary(move |r| Reply::ok(if box_height(r) > 60.0 { far.clone() } else { near.clone() })).await;
    let ctx = context(&server, json!({"search_limit": 2}));
    let summary = run(&ctx, json!({"capture": 0})).await.unwrap();
    assert_eq!(ids(&ctx), ['3', '1', '2']);
    assert_eq!(server.requests().len(), 2);
    assert_eq!(
        summary.message,
        "3 photos within 50 m, 0 captured; too many photos to list them all beyond 25 m"
    );
}

#[tokio::test]
async fn geo017_a_search_over_too_many_photos_is_narrowed_too() {
    let message = "Please reduce the amount of data you're asking for, then retry your request";
    let server =
        mapillary(move |r| if box_height(r) > 60.0 { error(500, 1, message) } else { Reply::ok(SEARCH) })
            .await;
    let ctx = context(&server, json!({}));
    assert_eq!(run(&ctx, json!({"capture": 0})).await.unwrap().results, 4);

    let server = mapillary(move |_| error(500, 1, message)).await;
    let refused = run(&context(&server, json!({})), json!({})).await.unwrap_err();
    assert_eq!(refused.class, ErrorClass::SourceUnavailable);
    assert_eq!(server.requests().len(), 6);
}

// ---------- failures ----------

#[tokio::test]
async fn geo017_without_a_token_nothing_is_sent() {
    let server = as_documented().await;
    let refused = run(&context(&server, json!({"access_token": " "})), json!({})).await.unwrap_err();
    assert_eq!(refused.class, ErrorClass::NotConfigured);
    assert!(refused.message.contains("HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN"));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn geo017_refusals_become_typed_errors() {
    let cases = [
        (error(400, 190, "Invalid OAuth access token MLY|123|secret"), ErrorClass::NotConfigured),
        (error(400, 4, "Application request limit reached"), ErrorClass::RateLimited),
        (Reply::status(429).header("retry-after", "7"), ErrorClass::RateLimited),
        (Reply::status(403), ErrorClass::Blocked),
        (Reply::status(503), ErrorClass::SourceUnavailable),
        (error(400, 100, "Invalid parameter"), ErrorClass::ParseError),
        (Reply::status(302).header("location", "http://example.com/"), ErrorClass::ParseError),
        (Reply::ok("<html>"), ErrorClass::ParseError),
        (Reply::ok("{}"), ErrorClass::ParseError),
        (Reply::drop_connection(), ErrorClass::SourceUnavailable),
    ];
    for (reply, class) in cases {
        let shown = format!("{reply:?}");
        let server = mapillary(move |_| reply.clone()).await;
        let refused = run(&context(&server, json!({})), json!({})).await.unwrap_err();
        assert_eq!(refused.class, class, "{shown}");
        assert!(!refused.message.contains("secret"), "{}", refused.message);
        assert_eq!(server.requests().len(), 1, "{shown}");
    }
}

#[tokio::test]
async fn geo017_a_photo_that_cannot_be_fetched_is_still_listed() {
    let server = mapillary(|r| {
        if is_search(r) {
            Reply::ok(SEARCH)
        } else if r.target.contains("0004.jpg") {
            Reply::status(404)
        } else if r.target.contains("0002.jpg") {
            Reply::ok("<html>")
        } else if r.target.contains("0003?") {
            Reply::ok(r#"{"id":"1","thumb_original_url":"http://127.0.0.1:6379/x"}"#)
        } else {
            pictures(r)
        }
    })
    .await;
    let ctx = context(&server, json!({}));
    let summary = run(&ctx, json!({})).await.unwrap();
    assert_eq!(summary.message, "4 photos within 50 m, 1 captured, 3 could not be fetched");
    let errors: Vec<Option<String>> = results(&ctx).into_iter().map(|r| r.capture_error).collect();
    assert_eq!(errors[0].as_deref(), Some("Mapillary picture: HTTP 404"));
    assert_eq!(errors[1].as_deref(), Some("Mapillary picture: not a picture"));
    assert!(errors[2].as_ref().unwrap().starts_with("refusing non-public address"));
    assert_eq!(errors[3], None);
}

#[tokio::test]
async fn geo017_a_used_up_quota_stops_the_captures_and_every_photo_is_listed_once() {
    let lookups = AtomicUsize::new(0);
    let server = mapillary(move |r| {
        if is_search(r) {
            Reply::ok(SEARCH)
        } else if r.target.starts_with("http://graph") && lookups.fetch_add(1, Ordering::SeqCst) == 1 {
            error(400, 4, "Application request limit reached")
        } else {
            pictures(r)
        }
    })
    .await;
    let ctx = context(&server, json!({}));
    let summary = run(&ctx, json!({})).await.unwrap();
    assert_eq!(
        summary.message,
        "4 photos within 50 m, 1 captured, 3 could not be fetched (Mapillary: HTTP 400: Application request \
         limit reached)"
    );
    assert_eq!(ids(&ctx), ['4', '2', '3', '1']);
    assert!(results(&ctx)[1..].iter().all(|r| r.capture_error.as_ref().unwrap().contains("limit reached")));
    // The search, two requests for the first photo and the refused one: nothing more is asked.
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn geo017_a_cancelled_run_stops_waiting() {
    let server = mapillary(|_| Reply::ok(SEARCH).delay(std::time::Duration::from_secs(30))).await;
    let ctx = context(&server, json!({}));
    let started = std::time::Instant::now();
    let (outcome, ()) = tokio::join!(run(&ctx, json!({})), async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        ctx.cancelled.set();
    });
    assert!(heimdall_adapter_sdk::is_cancelled(&outcome.unwrap_err()));
    assert!(started.elapsed().as_secs() < 5);
}

// ---------- parsing and geometry ----------

#[test]
fn geo017_rows_without_a_plain_id_or_a_position_are_left_out() {
    let found = parse::parse_search(SEARCH.as_bytes()).unwrap();
    assert_eq!((found.rows, found.photos.len()), (7, 5));
}

#[test]
fn geo017_a_search_across_the_antimeridian_is_two_boxes() {
    assert_eq!(parse::search_boxes(0.0, 0.0, 111.195).len(), 1);
    let boxes = parse::search_boxes(-16.8, 179.9999, 100.0);
    let edges: Vec<Vec<f64>> =
        boxes.iter().map(|b| b.split(',').map(|v| v.parse().unwrap()).collect()).collect();
    assert_eq!(edges.len(), 2);
    assert_eq!((edges[0][2], edges[1][0]), (180.0, -180.0));
    assert!(edges.iter().all(|e| e[0] < e[2] && e[1] < e[3]));
    assert_eq!(parse::search_boxes(-16.8, -179.9999, 100.0).len(), 2);
    assert!((parse::distance_m(0.0, 179.9999, 0.0, -179.9999) - 22.2).abs() < 0.1);
}

#[test]
fn geo017_every_box_holds_its_circle_and_is_under_mapillarys_area_limit() {
    for lat in [-85.0_f64, -50.0, 0.0, 50.054, 85.0] {
        for radius in [1.0, 50.0, 1000.0] {
            let bbox = parse::search_boxes(lat, 10.0, radius);
            let e: Vec<f64> = bbox[0].split(',').map(|v| v.parse().unwrap()).collect();
            assert!((e[2] - e[0]) * (e[3] - e[1]) < 0.01, "{lat} {radius}");
            for edge in [(lat, e[0]), (lat, e[2]), (e[1], 10.0), (e[3], 10.0)] {
                assert!(parse::distance_m(lat, 10.0, edge.0, edge.1) >= radius, "{lat} {radius}");
            }
        }
    }
}

#[test]
fn geo017_angles_wrap_at_north() {
    assert_eq!(parse::angle_between(350.0, 10.0), 20.0);
    assert_eq!(parse::angle_between(0.0, 180.0), 180.0);
}

#[test]
fn geo017_mapillarys_overflow_message_asks_for_a_smaller_search() {
    let body = br#"{"error":{"message":"Use a smaller bbox, fewer filters or a lower limit.","code":100}}"#;
    assert!(matches!(parse::refusal(400, None, body), Refusal::TooMany(_)));
}

// ---------- input, manifest, docs ----------

#[test]
fn geo017_input_is_checked_field_by_field() {
    let inp = input(json!({}));
    assert_eq!((inp.radius_m, inp.max_results, inp.capture, inp.heading), (50.0, 20, 4, None));
    let refused = StreetLevelInput::validate(&json!({
        "latitude": 86, "radius_m": 1001, "max_results": 0, "capture": 21, "heading": "north",
    }))
    .unwrap_err();
    let fields: Vec<_> = refused.iter().map(|e| e.loc.clone()).collect();
    let expected = ["latitude", "longitude", "radius_m", "max_results", "capture", "heading"];
    assert_eq!(fields, expected.map(|name| vec![name.into()]));
    assert!(StreetLevelInput::validate(&json!([])).is_err());
}

#[test]
fn geo017_the_schema_describes_the_input() {
    let schema = StreetLevelInput::json_schema();
    let dumped = input(json!({})).dump().unwrap();
    for (name, value) in dumped.as_object().unwrap() {
        let property = &schema["properties"][name];
        assert!(property.is_object(), "{name}");
        if let Some(default) = property.get("default") {
            assert_eq!(default.as_f64(), value.as_f64(), "{name}");
        }
    }
    assert_eq!(schema["properties"].as_object().unwrap().len(), dumped.as_object().unwrap().len());
}

#[test]
fn geo017_the_adapter_is_off_until_the_token_is_set() {
    let geo = adapter();
    let meta = Adapter::meta(&geo);
    assert_eq!(meta.requires, ["HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN"]);
    assert!(!meta.config.contains_key("access_token"));
}

#[test]
fn geo017_the_rate_is_the_one_docs_11_records() {
    let path = format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(path).unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("| `geo_streetlevel`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    let geo = adapter();
    let rate = &Adapter::meta(&geo).rate_limit;
    assert_eq!((rate.rate, rate.per_seconds), (5.0, 1.0));
    assert!(row.contains("5 requests/s"), "{row}");
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries graph.mapillary.com, needs HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN"]
async fn canary_finds_and_captures_photos_in_a_well_covered_city() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder().build().unwrap();
    let mut config = Adapter::meta(&adapter()).config.clone();
    let token = std::env::var("HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN").unwrap();
    config.insert("access_token".to_owned(), json!(token));
    let ctx = FakeContext::new(&adapter()).with_config(config).with_http(client.clone(), client);
    // Dam Square, Amsterdam.
    let inp = json!({"latitude": 52.3731, "longitude": 4.8926, "radius_m": 100, "capture": 2});
    let summary = adapter().run(&ctx, StreetLevelInput::validate(&inp).unwrap()).await.unwrap();
    println!("{}", summary.message);
    let found = results(&ctx);
    assert!(!found.is_empty());
    assert!(found.iter().take(2).all(|r| r.evidence_sha256.is_some()), "{found:?}");
    assert!(found.iter().any(|r| r.compass_angle.is_some() && r.captured_at.is_some()));
}
