//! `geo_gfw` against a scripted Global Fishing Watch (GEO-030, 08 §2). The answers follow its
//! documentation and the examples of its own Python client; none is a recording. No network. The server
//! is the proxy of `ctx.http`, because the adapter refuses loopback URLs, so the config names the real
//! host over plain HTTP.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use heimdall_adapter_geo_gfw::{Activity, GfwInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use heimdall_core::timeutil::utcnow;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;

const TOKEN: &str = "s3cret.fixture.token";

fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("api_url".to_owned(), json!("http://gateway.api.globalfishingwatch.org/v3/"));
    config.insert("api_token".to_owned(), json!(TOKEN));
    config.insert("wait_s".to_owned(), json!(0));
    ctx.with_config(config).with_proxy_http(&server.url())
}

fn input(extra: Value) -> GfwInput {
    let mut raw = json!({
        "bbox": [32.0, 34.0, 33.0, 35.0], "from": "2026-11-03T06:00:00Z", "to": "2026-11-03T12:00:00Z",
    });
    for (key, value) in extra.as_object().unwrap() {
        raw[key] = value.clone();
    }
    GfwInput::validate(&raw).unwrap()
}

async fn run(ctx: &FakeContext, extra: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(extra)).await
}

fn body(request: &SeenRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

fn query(request: &SeenRequest, name: &str) -> String {
    request.query_pairs().iter().find(|(k, _)| k == name).unwrap().1.clone()
}

fn row(id: &str, name: &str, date: &str) -> Value {
    json!({"callsign": "UBSS9", "dataset": "public-global-vessel-identity:v5.0", "date": date,
           "entryTimestamp": "2026-11-03T05:00:00Z", "exitTimestamp": "2026-11-03T08:00:00Z",
           "flag": "RUS", "hours": 0.996, "imo": "8602866", "mmsi": "273453380", "shipName": name,
           "vesselId": id, "vesselType": "CARGO"})
}

fn report(rows: Vec<Value>) -> String {
    json!({"total": 1, "limit": null, "offset": null, "nextOffset": null, "metadata": {},
           "entries": [{"public-global-presence:v5.0": rows}]})
    .to_string()
}

fn vessel(id: &str, name: &str, mmsi: &str) -> Value {
    json!({"id": id, "name": name, "ssvid": mmsi, "flag": "GBR", "type": "carrier", "publicAuthorizations": []})
}

fn event(id: &str, start: &str, end: &str, extra: Value) -> Value {
    let mut event = json!({
        "start": start, "end": end, "id": id, "position": {"lat": 34.5, "lon": 32.5},
        "boundingBox": [32.51, 34.49, 32.49, 34.51], "vessel": vessel("a", "ALPHA", "235063795"),
    });
    for (key, value) in extra.as_object().unwrap() {
        event[key] = value.clone();
    }
    event
}

fn events(entries: Vec<Value>, next: Option<u64>) -> Reply {
    let total = entries.len();
    let answer = json!({"metadata": {}, "limit": 1000, "offset": 0, "nextOffset": next, "total": total, "entries": entries});
    Reply::ok(answer.to_string()).header("x-datasets", "public-global-events:v5.0")
}

/// What the service holds: one ship for three hours, a meeting listed for both ships, and one each of
/// the rest.
fn everything(request: &SeenRequest) -> Reply {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return Reply::status(401);
    }
    if request.target.contains("/4wings/report?") {
        return Reply::ok(report(vec![
            row("a", "ALPHA", "2026-11-03 05:00"),
            row("a", "ALPHA", "2026-11-03 06:00"),
            row("a", "ALPHA", "2026-11-03 07:00"),
            row("b", "LATE", "2026-11-03 20:00"),
        ]));
    }
    let asked = body(request);
    let (start, end) = ("2026-11-03T05:30:00.000Z", "2026-11-03T08:00:00.000Z");
    match asked["datasets"][0].as_str().unwrap() {
        "public-global-encounters-events:latest" => {
            let side = |id: &str, one: Value, other: Value| {
                let encounter =
                    json!({"vessel": other, "medianDistanceKilometers": 0.034, "medianSpeedKnots": 0.758});
                event(id, start, end, json!({"type": "encounter", "vessel": one, "encounter": encounter}))
            };
            let (a, b) = (vessel("a", "ALPHA", "235063795"), vessel("b", "BRAVO", "888111223"));
            events(vec![side("m.1", a.clone(), b.clone()), side("m.2", b, a)], None)
        }
        "public-global-loitering-events:latest" => {
            // The second is over before the window, on the same day.
            let slow = json!({"loitering": {"averageSpeedKnots": 0.06537}});
            events(
                vec![
                    event("l", start, end, slow),
                    event("early", start, "2026-11-03T05:59:00.000Z", json!({})),
                ],
                None,
            )
        }
        "public-global-port-visits-events:latest" => {
            assert_eq!(asked["confidences"], json!(["2", "3", "4"]));
            let anchorage = json!({"name": "LIMASSOL", "flag": "CYP", "atDock": true, "lat": 34.5, "lon": 32.5,
                                   "distanceFromShoreKm": "1"});
            let visit =
                json!({"confidence": "4", "startAnchorage": anchorage, "intermediateAnchorage": anchorage});
            events(vec![event("p", start, end, json!({"port_visit": visit}))], None)
        }
        "public-global-gaps-events:latest" => {
            let gap = json!({"intentionalDisabling": true, "impliedSpeedKnots": "1.94", "distanceKm": "55.5",
                             "offPosition": {"lat": 34.1, "lon": 32.1}, "onPosition": {"lat": "34.9", "lon": "32.9"}});
            events(vec![event("g", start, "", json!({"gap": gap}))], None)
        }
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn geo030_what_ships_did_in_the_area_and_window() {
    let server = ScriptedServer::start(everything).await.unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, json!({})).await.unwrap();
    assert_eq!(
        summary.message,
        "1 ship in the area, 1 meeting, 1 ship loitering, 1 port call, 1 AIS gap; only ships that send AIS"
    );
    assert_eq!((summary.results, summary.evidence), (5, 5));

    // The service takes whole days, the last one excluded, and the area as GeoJSON.
    let requests = server.requests();
    assert_eq!(requests.len(), 5);
    assert_eq!(query(&requests[0], "date-range"), "2026-11-03,2026-11-04");
    assert_eq!(query(&requests[0], "datasets[0]"), "public-global-presence:latest");
    assert_eq!(query(&requests[0], "spatial-aggregation"), "true");
    assert_eq!(query(&requests[0], "temporal-resolution"), "HOURLY");
    let ring = json!([[32.0, 34.0], [33.0, 34.0], [33.0, 35.0], [32.0, 35.0], [32.0, 34.0]]);
    let area = json!({"type": "Polygon", "coordinates": [ring]});
    assert_eq!(body(&requests[0]), json!({"geojson": area}));
    assert_eq!(
        body(&requests[1]),
        json!({"datasets": ["public-global-encounters-events:latest"], "startDate": "2026-11-03",
               "endDate": "2026-11-04", "geometry": area})
    );

    let results = ctx.results();
    let [present, meeting, loitering, port, gap] = &results[..] else { panic!("{results:?}") };
    // The hour before the window doesn't count, nor does the ship that came later that day.
    let sha256 = &ctx.captures()[0].sha256;
    assert_eq!(
        present,
        &json!({
            "activity": "present", "mmsi": "273453380", "imo": "8602866", "name": "ALPHA", "callsign": "UBSS9",
            "flag": "RUS", "vessel_type": "cargo", "vessel_id": "a",
            "start": "2026-11-03T06:00:00Z", "end": "2026-11-03T08:00:00Z", "time_within_minutes": 60,
            "lat": 34.5, "lon": 32.5, "position_basis": "area", "position_within_km": present["position_within_km"],
            "hours": 1.99, "seen_hours": ["2026-11-03T06:00:00Z", "2026-11-03T07:00:00Z"], "event_id": null,
            "dataset": "public-global-presence:v5.0", "evidence_sha256": sha256.to_string(),
        })
    );
    assert!((71.0..74.0).contains(&present["position_within_km"].as_f64().unwrap()), "{present}");

    assert_eq!((&meeting["name"], &meeting["other_ship"]["name"]), (&json!("ALPHA"), &json!("BRAVO")));
    assert_eq!(
        (&meeting["mmsi"], &meeting["other_ship"]["mmsi"]),
        (&json!("235063795"), &json!("888111223"))
    );
    assert_eq!((&meeting["hours"], &meeting["time_within_minutes"]), (&json!(2.5), &json!(10)));
    assert_eq!((&meeting["distance_apart_km"], &meeting["speed_kt"]), (&json!(0.034), &json!(0.76)));
    assert_eq!(
        (&meeting["position_basis"], &meeting["dataset"]),
        (&json!("mean"), &json!("public-global-events:v5.0"))
    );
    let within = meeting["position_within_km"].as_f64().unwrap();
    assert!((1.4..1.5).contains(&within), "the event's own box, whatever its order: {within}");

    assert_eq!((&loitering["event_id"], &loitering["speed_kt"]), (&json!("l"), &json!(0.07)));
    assert_eq!(port["port"], json!({"name": "LIMASSOL", "flag": "CYP", "at_dock": true, "confidence": "4"}));
    assert_eq!(port["position_basis"], "port");
    // A gap that goes on has no end, and nobody knows where the ship is.
    assert_eq!(
        (&gap["end"], &gap["hours"], &gap["position_within_km"]),
        (&Value::Null, &Value::Null, &Value::Null)
    );
    assert_eq!(gap["last_signal"], json!({"lat": 34.1, "lon": 32.1}));
    assert_eq!(gap["next_signal"], json!({"lat": 34.9, "lon": 32.9}));

    // Every hit names its answer, no answer or record of one holds the token, nothing is in the graph.
    let kept: Vec<Value> = ctx.captures().iter().map(|c| json!(c.sha256.to_string())).collect();
    assert!(results.iter().all(|r| kept.contains(&r["evidence_sha256"])));
    assert!(!format!("{:?}", ctx.captures()).contains(TOKEN));
    assert!(ctx.emits().is_empty());
}

#[tokio::test]
async fn geo030_a_long_window_has_one_row_a_ship() {
    let server =
        ScriptedServer::start(|_| Reply::ok(report(vec![row("a", "ALPHA", "2026-11-01,2026-11-10")])))
            .await
            .unwrap();
    let ctx = context(&server);
    let extra =
        json!({"from": "2026-11-01T00:00:00Z", "to": "2026-11-10T00:00:00Z", "activities": ["present"]});
    run(&ctx, extra).await.unwrap();
    assert_eq!(query(&server.requests()[0], "temporal-resolution"), "ENTIRE");
    assert_eq!(query(&server.requests()[0], "date-range"), "2026-11-01,2026-11-10");
    let ship = &ctx.results()[0];
    assert_eq!(
        (&ship["start"], &ship["end"]),
        (&json!("2026-11-03T05:00:00Z"), &json!("2026-11-03T08:00:00Z"))
    );
    assert_eq!(ship.get("seen_hours"), None);

    // A report by the hour that is too big is asked for again without the hours.
    let server = ScriptedServer::start(|request| {
        let hourly = query(request, "temporal-resolution") == "HOURLY";
        Reply::ok(report(vec![row("a", "ALPHA", "2026-11-03,2026-11-04"); if hourly { 50 } else { 1 }]))
    })
    .await
    .unwrap();
    let mut ctx = context(&server);
    ctx.config.insert("max_bytes".to_owned(), json!(2000));
    let summary = run(&ctx, json!({"activities": ["present"]})).await.unwrap();
    assert_eq!((summary.results, server.requests().len()), (1, 2));
}

#[tokio::test]
async fn geo030_nothing_found_is_an_answer() {
    let server = ScriptedServer::start(|request| {
        if request.target.contains("report") {
            Reply::ok(r#"{"entries": [{"public-global-presence:v5.0": null}]}"#)
        } else {
            events(vec![], None)
        }
    })
    .await
    .unwrap();
    let ctx = context(&server);
    let now = utcnow();
    let from = (now - time::Duration::days(6)).format(&Rfc3339).unwrap();
    let summary =
        run(&ctx, json!({"from": from, "to": null, "activities": ["meeting", "present"]})).await.unwrap();
    assert!(
        summary.message.starts_with("0 ships in the area, 0 meetings; the data is about four days behind")
    );
    assert_eq!((summary.results, summary.evidence), (0, 2));
}

#[tokio::test]
async fn geo030_the_longest_are_listed_and_pages_are_read_on() {
    let server = ScriptedServer::start(|request| {
        let second = query(request, "offset") == "1000";
        let at = |id: &str, hour: u8| {
            event(id, "2026-11-03T05:00:00Z", &format!("2026-11-03T{hour:02}:00:00Z"), json!({}))
        };
        if second {
            events(vec![at("c", 9)], None)
        } else {
            events(vec![at("a", 7), at("b", 11)], Some(1000))
        }
    })
    .await
    .unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, json!({"activities": ["loitering"], "max_results": 2})).await.unwrap();
    assert_eq!(summary.message, "3 ships loitering (the 2 longest listed); only ships that send AIS");
    let ids: Vec<Value> = ctx.results().iter().map(|r| r["event_id"].clone()).collect();
    assert_eq!(ids, ["b", "c"]);
}

#[tokio::test]
async fn geo030_a_part_that_fails_is_named_and_the_rest_is_kept() {
    let server = ScriptedServer::start(|request| {
        if request.target.contains("/4wings/") { Reply::status(503) } else { everything(request) }
    })
    .await
    .unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, json!({"activities": ["present", "port_visit"]})).await.unwrap();
    assert_eq!(
        summary.message,
        "1 port call; ships in the area not read (Global Fishing Watch: HTTP 503); only ships that send AIS"
    );
    assert_eq!(server.requests().len(), 4, "the report three times, the port calls once");

    // Without any answer the run fails, and gives nothing, so the queue can try again.
    let server = ScriptedServer::start(|_| Reply::status(503)).await.unwrap();
    let ctx = context(&server);
    let error = run(&ctx, json!({})).await.unwrap_err();
    assert_eq!((error.class, ctx.results().len()), (ErrorClass::SourceUnavailable, 0));
}

#[tokio::test]
async fn geo030_a_report_that_takes_long_is_fetched_when_it_is_ready() {
    let looks = Arc::new(AtomicUsize::new(0));
    let count = looks.clone();
    let server = ScriptedServer::start(move |request| {
        if request.target.ends_with("/4wings/last-report") {
            assert_eq!(request.method, "GET");
            return match count.fetch_add(1, Ordering::Relaxed) {
                0 => Reply::ok(r#"{"uri": "/v3/4wings/report?…", "status": "running", "lastUpdate": 1}"#),
                _ => Reply::ok(report(vec![row("a", "ALPHA", "2026-11-03 07:00")])),
            };
        }
        Reply::status(524)
    })
    .await
    .unwrap();
    let ctx = context(&server);
    assert_eq!(run(&ctx, json!({"activities": ["present"]})).await.unwrap().results, 1);
    assert_eq!(server.requests().len(), 3, "the report is made once");

    let server = ScriptedServer::start(|request| {
        if request.target.ends_with("/last-report") {
            let messages = json!([{"title": "Unprocessable", "detail": "too large"}]);
            Reply::ok(
                json!({"status": "error", "message": {"statusCode": 422, "messages": messages}}).to_string(),
            )
        } else {
            Reply::status(524)
        }
    })
    .await
    .unwrap();
    let error = run(&context(&server), json!({"activities": ["present"]})).await.unwrap_err();
    assert_eq!(
        (error.class, error.message.as_str()),
        (ErrorClass::ParseError, "Global Fishing Watch: too large")
    );
}

#[tokio::test]
async fn geo030_a_busy_account_is_waited_for_and_a_used_up_one_is_not() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let server = ScriptedServer::start(move |request| {
        if count.fetch_add(1, Ordering::Relaxed) == 0 {
            return Reply::status(429).header("x-ratelimit-daily-remaining-requests", "49000");
        }
        everything(request)
    })
    .await
    .unwrap();
    assert_eq!(run(&context(&server), json!({"activities": ["present"]})).await.unwrap().results, 1);

    let server = ScriptedServer::start(|_| Reply::status(429).header("x-ratelimit-daily-reset-hours", "12"))
        .await
        .unwrap();
    let error = run(&context(&server), json!({"activities": ["present"]})).await.unwrap_err();
    assert_eq!((error.class, error.retryable()), (ErrorClass::Blocked, false));
    assert!(error.message.contains("used up; there are new ones in 12 hours"), "{error}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn geo030_the_token_is_needed_and_never_told() {
    let server =
        ScriptedServer::start(|_| Reply::status(401).body(r#"{"error": "invalid token"}"#)).await.unwrap();
    let mut ctx = context(&server);
    let error = run(&ctx, json!({})).await.unwrap_err();
    assert_eq!((error.class, server.requests().len()), (ErrorClass::NotConfigured, 1));
    assert!(error.message.contains("API_TOKEN") && !error.message.contains(TOKEN), "{error}");
    ctx.config.insert("api_token".to_owned(), json!(" "));
    let error = run(&ctx, json!({})).await.unwrap_err();
    assert_eq!((error.class, server.requests().len()), (ErrorClass::NotConfigured, 1));
}

#[tokio::test]
async fn geo030_an_answer_that_is_something_else_is_an_error() {
    for (activity, answer, what) in [
        ("present", "<html>", "not a report of ships"),
        ("present", r#"{"entries": [{"x": [{"flag": "RUS"}]}]}"#, "a ship without an id"),
        ("meeting", r#"{"entries": null}"#, "not a list of events"),
        (
            "meeting",
            r#"{"entries": [{"start": "2026-11-03T05:00:00Z"}]}"#,
            "an event without a time or a place",
        ),
    ] {
        let server = ScriptedServer::start(move |_| Reply::ok(answer)).await.unwrap();
        let ctx = context(&server);
        let error = run(&ctx, json!({"activities": [activity]})).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::ParseError);
        assert!(error.message.contains(what), "{error}");
        assert_eq!(ctx.captures().len(), 1, "the answer is kept to look at");
    }
}

#[tokio::test]
async fn core005_a_cancelled_run_asks_nobody() {
    let server = ScriptedServer::start(everything).await.unwrap();
    let ctx = context(&server);
    ctx.cancelled.set();
    let error = run(&ctx, json!({})).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&error));
    assert_eq!(ctx.results(), Vec::<Value>::new());
}

#[test]
fn geo030_the_input_is_checked_field_by_field() {
    let now = utcnow();
    let later = (now + time::Duration::days(1)).format(&Rfc3339).unwrap();
    for (field, value, at) in [
        ("bbox", json!(null), "either bbox or polygon"),
        ("bbox", json!([170, 0, -170, 10]), "180th"),
        ("polygon", json!({"type": "Polygon", "coordinates": []}), ""),
        ("from", json!("2026-11-03"), "from: "),
        ("from", json!("2011-12-31T23:00:00Z"), "2012-01-01"),
        ("from", json!(later), "future"),
        ("to", json!("2026-11-03T06:00:00Z"), "after it starts"),
        ("to", json!("2026-12-04T06:00:01Z"), "at most 31 days"),
        ("activities", json!([]), "at least one"),
        ("activities", json!(["fishing"]), "activities"),
        ("max_results", json!(0), "max_results: "),
        ("max_results", json!(1001), "max_results: "),
    ] {
        let mut raw =
            json!({"bbox": [32, 34, 33, 35], "from": "2026-11-03T06:00:00Z", "to": "2026-11-03T12:00:00Z"});
        raw[field] = value.clone();
        let errors = GfwInput::validate(&raw).unwrap_err();
        assert!(errors[0].to_string().contains(at), "{field} {value}: {errors:?}");
    }
    let read =
        input(json!({"from": "2026-11-03T08:00:00+02:00", "activities": ["ais_gap", "meeting", "ais_gap"]}));
    assert_eq!(read.activities, [Activity::Meeting, Activity::AisGap]);
    let dumped = read.dump().unwrap();
    assert_eq!(dumped["from"], "2026-11-03T06:00:00Z");
    assert_eq!(GfwInput::validate(&dumped).unwrap(), read);
    let schema = GfwInput::json_schema();
    assert!(dumped.as_object().unwrap().keys().all(|k| schema["properties"].get(k).is_some()));
}

#[test]
fn adapter_toml_agrees_with_doc_11() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.egress.default_route.as_str()), ("geo_gfw", "direct"));
    assert_eq!(meta.requires, ["HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN"]);
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (2.0, 1.0, 4, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("| `geo_gfw`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("2 requests/s (burst 4), one run at a time"), "{row}");
}

/// Two days of the Strait of Gibraltar, one of the busiest places there is, and a month of meetings off
/// West Africa.
#[tokio::test]
#[ignore = "live: gateway.api.globalfishingwatch.org; needs HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN"]
async fn canary_finds_the_ships_of_a_busy_strait() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let http = heimdall_adapter_sdk::reqwest::Client::builder()
        .redirect(heimdall_adapter_sdk::reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let token = std::env::var("HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN").unwrap();
    let context = || {
        let mut ctx = FakeContext::new(&adapter()).with_http(http.clone(), http.clone());
        ctx.config.insert("api_token".to_owned(), json!(token));
        ctx
    };
    let ctx = context();
    let strait = json!({"bbox": [-5.8, 35.85, -5.2, 36.2], "from": "2026-11-03T00:00:00Z", "to": "2026-11-05T00:00:00Z"});
    let summary = adapter().run(&ctx, GfwInput::validate(&strait).unwrap()).await.unwrap();
    println!("{}", summary.message);
    assert!(!summary.message.contains("not read"));
    let results = ctx.results();
    let of = |activity: &str| results.iter().filter(|r| r["activity"] == activity).collect::<Vec<_>>();
    let present = of("present");
    assert!(
        present.len() > 50
            && present.iter().all(|r| r["seen_hours"].as_array().is_some_and(|h| h.len() <= 48))
    );
    assert!(present.iter().filter(|r| r["mmsi"].is_string()).count() * 10 > present.len() * 9);
    assert!(of("port_visit").iter().any(|r| r["port"]["name"].is_string()));

    let ctx = context();
    let sea = json!({"bbox": [-22, 5, -14, 22], "from": "2026-10-01T00:00:00Z", "to": "2026-11-01T00:00:00Z",
                     "activities": ["meeting", "loitering", "ais_gap"]});
    let summary = adapter().run(&ctx, GfwInput::validate(&sea).unwrap()).await.unwrap();
    println!("{}", summary.message);
    assert!(!summary.message.contains("not read"));
    let meetings: Vec<Value> = ctx.results().into_iter().filter(|r| r["activity"] == "meeting").collect();
    assert!(!meetings.is_empty() && meetings.iter().all(|m| m["other_ship"]["mmsi"].is_string()));
}
