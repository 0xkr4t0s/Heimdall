//! `geo_opensky` against a scripted OpenSky (GEO-008, 08 §2), whose answers follow its REST
//! documentation. No network. The server is the proxy of `ctx.http`, because the adapter refuses
//! loopback URLs, so the config names the real hosts over plain HTTP.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use heimdall_adapter_geo_opensky::{OpenskyInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use heimdall_core::timeutil::utcnow;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const SECRET: &str = "s3cret+/=&value";
const HEX: &str = "3c66b0";
const DAY: i64 = 86_400;

/// Midnight today, UTC, in Unix seconds.
fn today() -> i64 {
    utcnow().unix_timestamp().div_euclid(DAY) * DAY
}

fn iso(at: i64) -> String {
    heimdall_adapter_geo_opensky::flight::iso(at).unwrap()
}

fn query(request: &SeenRequest, name: &str) -> i64 {
    request.query_pairs().iter().find(|(k, _)| k == name).unwrap().1.parse().unwrap()
}

/// Flights as `(departure, arrival)` in Unix seconds, listed in the windows that hold them whole, and
/// a track for each. 0 is the one under way, if any.
fn opensky(flights: Vec<(i64, i64)>, live: Option<(i64, i64)>) -> impl Fn(&SeenRequest) -> Reply {
    move |request| {
        let target = request.target.as_str();
        if target.starts_with("http://auth.opensky-network.org/") {
            return Reply::ok(r#"{"access_token": "fixture.access.token", "expires_in": 1800}"#);
        }
        if request.header("authorization") != Some("Bearer fixture.access.token") {
            return Reply::status(401);
        }
        if target.contains("/api/flights/aircraft?") {
            let (begin, end) = (query(request, "begin"), query(request, "end"));
            assert!(end - begin <= 2 * DAY, "{target}");
            let listed: Vec<Value> = flights
                .iter()
                .filter(|(first, last)| begin <= *first && *last <= end)
                .map(|(first, last)| {
                    json!({"icao24": HEX, "firstSeen": first, "estDepartureAirport": "EDDF", "lastSeen": last,
                           "estArrivalAirport": null, "callsign": "DLH7YA  "})
                })
                .collect();
            return if listed.is_empty() { Reply::status(404) } else { Reply::ok(json!(listed).to_string()) };
        }
        let at = query(request, "time");
        let flight = if at == 0 { live } else { flights.iter().copied().find(|(a, b)| *a <= at && at <= *b) };
        let Some((start, end)) = flight else { return Reply::status(404) };
        let path = json!([
            [start, 50.03, 8.57, 0, 249.0, true],
            [start + 60, null, null, 300.0, 250.0, false],
            [end, 50.9, 9.1, 9144, 70.5, false]
        ]);
        let track = json!({"icao24": HEX, "startTime": start as f64, "endTime": end as f64,
                           "callsign": "DLH7YA  ", "path": path});
        Reply::ok(track.to_string())
    }
}

fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    for key in ["api_url", "token_url"] {
        let url = config[key].as_str().unwrap().replacen("https://", "http://", 1);
        config.insert(key.to_owned(), json!(url));
    }
    config.insert("client_id".to_owned(), json!("fixture-api-client"));
    config.insert("client_secret".to_owned(), json!(SECRET));
    ctx.with_config(config).with_proxy_http(&server.url())
}

fn input(from: i64, to: Option<i64>, max_tracks: i64) -> OpenskyInput {
    let value = json!({"icao24": "3C66B0", "from": iso(from), "to": to.map(iso), "max_tracks": max_tracks});
    OpenskyInput::validate(&value).unwrap()
}

async fn run(ctx: &FakeContext, input: OpenskyInput) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input).await
}

fn paths(server: &ScriptedServer) -> Vec<String> {
    let path = |t: String| t.split('?').next().unwrap().rsplit('/').next().unwrap().to_owned();
    server.targets().into_iter().map(path).collect()
}

#[tokio::test]
async fn geo008_flights_are_listed_and_the_newest_get_their_track() {
    let day = today() - 10 * DAY;
    // The first is over before the window; the second was under way when it began; the third runs over
    // midnight.
    let flights = vec![
        (day - 9 * 3600, day - 7 * 3600),
        (day - 3600, day + 3600),
        (day + 23 * 3600, day + 25 * 3600),
        (day + 26 * 3600, day + 27 * 3600),
    ];
    let server = ScriptedServer::start(opensky(flights.clone(), None)).await.unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, input(day, Some(day + 2 * DAY), 2)).await.unwrap();
    assert_eq!(summary.message, "3 flights of 3c66b0, 2 with a track; not asked for the track of 1 older");
    assert_eq!(
        paths(&server),
        ["token", "aircraft", "aircraft", "aircraft", "aircraft", "all", "all"],
        "one login, a window for each day and the one before, two tracks"
    );
    let results = ctx.results();
    let spans: Vec<&Value> = results.iter().map(|r| &r["first_seen"]).collect();
    assert_eq!(spans, [&json!(iso(flights[3].0)), &json!(iso(flights[2].0)), &json!(iso(flights[1].0))]);
    let newest = &results[0];
    assert_eq!(
        (&newest["callsign"], &newest["departure"], &newest["arrival"]),
        (&json!("DLH7YA"), &json!("EDDF"), &Value::Null)
    );
    // The point without a place is left out, and metres become feet.
    assert_eq!(
        newest["points"],
        json!([
            {"ts": iso(flights[3].0), "lat": 50.03, "lon": 8.57, "alt_baro_ft": 0, "track_deg": 249.0, "on_ground": true},
            {"ts": iso(flights[3].1), "lat": 50.9, "lon": 9.1, "alt_baro_ft": 30000, "track_deg": 70.5, "on_ground": false},
        ])
    );
    assert_eq!((&results[2]["points"], &results[2]["track_sha256"]), (&json!([]), &Value::Null));

    // Each answer is evidence, and no secret is in it or in its record.
    assert_eq!(summary.evidence, i64::try_from(ctx.captures().len()).unwrap());
    assert!(ctx.captures().iter().any(|c| json!(c.sha256.to_string()) == newest["track_sha256"]));
    let kept = format!("{:?}", ctx.captures());
    assert!(!kept.contains("fixture.access.token") && !kept.contains(SECRET));
    assert!(ctx.emits().is_empty(), "nothing goes to the graph");
}

#[tokio::test]
async fn geo008_todays_flight_is_asked_for_by_its_track() {
    let now = utcnow().unix_timestamp();
    let under_way = (now - 1800, now - 5);
    let server = ScriptedServer::start(opensky(vec![], Some(under_way))).await.unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, input(now - 3600, None, 5)).await.unwrap();
    assert_eq!((summary.message.as_str(), summary.results), ("1 flight of 3c66b0, 1 with a track", 1));
    assert!(server.targets().last().unwrap().ends_with("/tracks/all?icao24=3c66b0&time=0"));
    let flight = &ctx.results()[0];
    assert_eq!((&flight["departure"], &flight["flights_sha256"]), (&Value::Null, &Value::Null));
    assert_eq!(flight["last_seen"], iso(under_way.1));

    // Nothing in the air and nothing listed is an answer, not an error.
    let server = ScriptedServer::start(opensky(vec![], None)).await.unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, input(now - 3600, None, 5)).await.unwrap();
    assert_eq!(summary.message, "OpenSky has no flight of 3c66b0 in this window");
    assert_eq!((summary.results, summary.evidence), (0, 0));
}

#[tokio::test]
async fn geo008_a_refused_token_is_replaced_once() {
    let day = today() - 5 * DAY;
    let answers = opensky(vec![(day + 3600, day + 7200)], None);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let server = ScriptedServer::start(move |request| {
        if request.target.contains("/api/") && count.fetch_add(1, Ordering::Relaxed) == 1 {
            return Reply::status(401);
        }
        answers(request)
    })
    .await
    .unwrap();
    run(&context(&server), input(day, Some(day + 10_000), 1)).await.unwrap();
    assert_eq!(paths(&server), ["token", "aircraft", "aircraft", "token", "aircraft", "all"]);

    let server = ScriptedServer::start(|request| {
        if request.target.contains("/token") { Reply::status(401).body(SECRET) } else { Reply::status(500) }
    })
    .await
    .unwrap();
    let error = run(&context(&server), input(day, Some(day + 10_000), 1)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::NotConfigured);
    assert!(error.message.contains("CLIENT_SECRET") && !error.message.contains(SECRET), "{error}");
}

#[tokio::test]
async fn geo008_what_was_found_is_kept_when_the_days_credits_end() {
    let day = today() - 5 * DAY;
    let limited = |wait: &'static str| {
        let answers = opensky(vec![(day + 3600, day + 7200)], None);
        move |request: &SeenRequest| {
            if request.target.contains("/tracks/") {
                return Reply::status(429).header("X-Rate-Limit-Retry-After-Seconds", wait);
            }
            answers(request)
        }
    };
    let server = ScriptedServer::start(limited("7201")).await.unwrap();
    let ctx = context(&server);
    let error = run(&ctx, input(day, Some(day + 10_000), 1)).await.unwrap_err();
    assert_eq!((error.class, error.retryable()), (ErrorClass::Blocked, false));
    assert!(error.message.contains("121 minutes"), "{error}");
    assert_eq!(ctx.results().len(), 1);

    // A short wait is retried by the queue, which asks for everything again: nothing is given yet.
    let server = ScriptedServer::start(limited("5")).await.unwrap();
    let ctx = context(&server);
    let error = run(&ctx, input(day, Some(day + 10_000), 1)).await.unwrap_err();
    assert_eq!((error.class, error.retry_after), (ErrorClass::RateLimited, Some(Duration::from_secs(5))));
    assert_eq!(ctx.results(), Vec::<Value>::new());
}

#[tokio::test]
async fn geo008_an_answer_that_is_something_else_is_an_error() {
    let day = today() - 5 * DAY;
    for (body, what) in [
        ("<html>", "not JSON"),
        (r#"{"a": 1}"#, "not a list of flights"),
        (r#"[{"firstSeen": null}]"#, "not a list of flights"),
    ] {
        let server = ScriptedServer::start(move |request| {
            if request.target.contains("/token") {
                return Reply::ok(r#"{"access_token": "t", "expires_in": 1800}"#);
            }
            Reply::ok(body)
        })
        .await
        .unwrap();
        let error = run(&context(&server), input(day, Some(day + 10_000), 1)).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::ParseError);
        assert!(error.message.contains(what), "{error}");
    }
}

#[tokio::test]
async fn geo008_without_an_account_nobody_is_asked() {
    let server = ScriptedServer::start(|_| Reply::status(500)).await.unwrap();
    let mut ctx = context(&server);
    ctx.config.insert("client_secret".to_owned(), json!(" "));
    let day = today() - 5 * DAY;
    let error = run(&ctx, input(day, None, 1)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::NotConfigured);
    assert_eq!(server.requests(), []);
}

#[test]
fn geo008_the_input_is_checked_field_by_field() {
    let now = utcnow().unix_timestamp();
    let wrong = |value: Value| -> Vec<String> {
        let errors = OpenskyInput::validate(&value).unwrap_err();
        errors.iter().map(|e| format!("{:?}: {}", e.loc, e.msg)).collect()
    };
    assert_eq!(wrong(json!({})).len(), 2);
    for (field, value) in [
        ("icao24", json!("D-AIUP")),
        ("icao24", json!("3c66b0&time=0")),
        ("from", json!(iso(now - 31 * DAY))),
        ("from", json!("2026-12-20")),
        ("from", json!(iso(now + DAY))),
        ("to", json!(iso(now - 2 * DAY))),
        ("max_tracks", json!(0)),
        ("max_tracks", json!(41)),
    ] {
        let mut body = json!({"icao24": HEX, "from": iso(now - DAY)});
        body[field] = value.clone();
        let errors = wrong(body);
        assert_eq!(errors.len(), 1, "{field} {value}: {errors:?}");
    }
    let read = input(now - DAY, None, 7);
    assert_eq!(read.icao24, HEX);
    let dumped = read.dump().unwrap();
    assert_eq!(OpenskyInput::validate(&dumped).unwrap(), read);
    let schema = OpenskyInput::json_schema();
    assert!(dumped.as_object().unwrap().keys().all(|k| schema["properties"].get(k).is_some()));
}

#[test]
fn adapter_toml_agrees_with_doc_11() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.egress.default_route.as_str()), ("geo_opensky", "direct"));
    assert_eq!(meta.requires.len(), 2);
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (1.0, 1.0, 2, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("| `geo_opensky`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("1 request/s (burst 2), one run at a time"), "{row}");
}

/// The aircraft with the most flights is picked by whoever runs this: airliners fly every day.
#[tokio::test]
#[ignore = "live: opensky-network.org; needs HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_ID and __CLIENT_SECRET, about 130 credits"]
async fn canary_finds_the_flights_of_an_airliner() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let http = heimdall_adapter_sdk::reqwest::Client::builder()
        .redirect(heimdall_adapter_sdk::reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut ctx = FakeContext::new(&adapter()).with_http(http.clone(), http);
    for key in ["client_id", "client_secret"] {
        let name = format!("HEIMDALL_ADAPTER__GEO_OPENSKY__{}", key.to_uppercase());
        ctx.config.insert(key.to_owned(), json!(std::env::var(name).unwrap()));
    }
    let hex = std::env::var("CANARY_ICAO24").unwrap_or("3c675a".to_owned()); // the documentation's D-AIZZ
    let (from, to) = (today() - 4 * DAY, today() - 2 * DAY);
    let value = json!({"icao24": hex, "from": iso(from), "to": iso(to), "max_tracks": 1});
    let summary = run(&ctx, OpenskyInput::validate(&value).unwrap()).await.unwrap();
    println!("{}", summary.message);
    let flights = ctx.results();
    assert!(!flights.is_empty(), "not one flight in two days: try another CANARY_ICAO24");
    assert!(flights[0]["points"].as_array().unwrap().len() > 2);
}
