//! `geo_cdse` against a scripted Copernicus (GEO-004, 08 §2). No network.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{
    PROCESS, S1, S2, SEARCH, SECRET, TOKEN, body, context, fixture, picture, serve, well, with_account,
};
use heimdall_adapter_geo_cdse::{CdseInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// What the recorded Sentinel-2 search asked for.
const AREA: [f64; 4] = [-160.6, 59.0, -160.2, 59.1];
/// What the recorded Sentinel-1 search asked for.
const ICE: [f64; 4] = [-26.0, 81.0, -25.0, 81.2];

fn input(value: Value) -> CdseInput {
    CdseInput::validate(&value).unwrap()
}

fn search(extra: Value) -> CdseInput {
    let mut value = json!({"bbox": AREA, "date_from": "2026-11-01", "date_to": "2026-11-30"});
    value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    input(value)
}

fn render(extra: Value) -> CdseInput {
    let mut value = json!({"mode": "render", "bbox": AREA, "scene_id": S2, "resolution_m": 100});
    value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    input(value)
}

async fn run(ctx: &FakeContext, input: CdseInput) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input).await
}

// ---------- search ----------

#[tokio::test]
async fn geo004_a_search_lists_scenes_and_keeps_the_answer() {
    let server = serve(well).await;
    let ctx = context(&server, &json!({}));
    let summary = run(&ctx, search(json!({"max_cloud": 25}))).await.unwrap();

    let [request] = &server.requests()[..] else { panic!("one request, and no login") };
    assert_eq!((request.method.as_str(), request.target.as_str()), ("POST", SEARCH));
    assert_eq!(request.header("authorization"), None);
    let sent = json!({
        "collections": ["sentinel-2-l2a"],
        "bbox": AREA,
        "datetime": "2026-11-01T00:00:00Z/2026-11-30T23:59:59.999999Z",
        "filter-lang": "cql2-json",
        "filter": {"op": "<=", "args": [{"property": "eo:cloud_cover"}, 25.0]},
        "sortby": [{"field": "properties.datetime", "direction": "desc"}],
        "fields": {"exclude": ["assets", "links"]},
        "limit": 51,
    });
    assert_eq!(body(request), sent);

    let [capture] = &ctx.captures()[..] else { panic!("one capture") };
    assert_eq!(ctx.blob(&capture.sha256).unwrap(), fixture("search_sentinel2.json"));
    assert_eq!(capture.options.source_url.as_deref(), Some(SEARCH));
    assert_eq!(capture.options.transform.as_ref().unwrap()["request"], sent);

    let results = ctx.results();
    assert_eq!(results.len(), 6);
    let newest = &results[0];
    assert_eq!(newest["id"], S2);
    assert_eq!(newest["collection"], "sentinel-2-l2a");
    assert_eq!(newest["platform"], "sentinel-2b");
    assert_eq!(newest["acquired_at"], "2026-11-14T22:17:59.024000+00:00");
    assert_eq!(newest["cloud_cover"], 0.99);
    assert_eq!((&newest["grid"], &newest["relative_orbit"]), (&json!("04VDL"), &json!(115)));
    assert_eq!(
        newest["url"],
        format!("http://stac.dataspace.copernicus.eu/v1/collections/sentinel-2-l2a/items/{S2}")
    );
    // The exact shares of the recorded footprints are 1, 0.0681, 0.6688, 1, 0.0681 and 0.0681.
    let coverage: Vec<f64> = results.iter().map(|r| r["coverage"].as_f64().unwrap()).collect();
    for (found, exact) in coverage.iter().zip([1.0, 0.0681, 0.6688, 1.0, 0.0681, 0.0681]) {
        assert!((found - exact).abs() <= 0.03, "{coverage:?}");
    }

    assert!(ctx.emits().is_empty()); // nothing goes to the graph
    assert_eq!((summary.results, summary.evidence), (6, 1));
    assert_eq!(
        summary.message,
        "6 Sentinel-2 scenes from 2026-11-01 to 2026-11-30, optical ones with at most 25% cloud"
    );
}

#[tokio::test]
async fn geo004_radar_is_searched_without_a_cloud_filter() {
    let server = serve(well).await;
    let ctx = context(&server, &json!({}));
    let summary = run(&ctx, search(json!({"satellite": "both", "bbox": ICE}))).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let radar = body(&requests[1]);
    assert_eq!(radar["collections"], json!(["sentinel-1-grd"]));
    assert_eq!((radar.get("filter"), radar.get("filter-lang")), (None, None));
    let results = ctx.results();
    assert_eq!(results.len(), 10);
    let scene = &results[6]; // the newest radar scene, after the optical ones
    assert_eq!(scene["id"], S1);
    assert_eq!((&scene["cloud_cover"], &scene["coverage"]), (&Value::Null, &json!(1.0)));
    assert_eq!((&scene["instrument_mode"], &scene["polarizations"]), (&json!("EW"), &json!(["HH", "HV"])));
    assert_eq!((summary.results, summary.evidence), (10, 2));
    assert!(
        summary.message.starts_with("6 Sentinel-2 scenes, 4 Sentinel-1 scenes from"),
        "{}",
        summary.message
    );
}

#[tokio::test]
async fn a_polygon_is_sent_as_intersects() {
    let server = serve(well).await;
    let ctx = context(&server, &json!({}));
    let ring = json!([[-160.6, 59.0], [-160.2, 59.0], [-160.2, 59.1], [-160.6, 59.0]]);
    let shape = json!({"type": "Polygon", "coordinates": [ring]});
    run(&ctx, search(json!({"bbox": null, "polygon": shape}))).await.unwrap();
    let sent = body(&server.requests()[0]);
    assert_eq!(sent["intersects"], shape);
    assert_eq!(sent.get("bbox"), None);
}

#[tokio::test]
async fn a_search_is_cut_at_max_results_and_says_so() {
    let server = serve(well).await;
    let ctx = context(&server, &json!({}));
    let summary = run(&ctx, search(json!({"max_results": 1}))).await.unwrap();
    assert_eq!(body(&server.requests()[0])["limit"], 2);
    assert_eq!(ctx.results().len(), 1);
    assert!(
        summary.message.starts_with("1 Sentinel-2 scene (the newest; there are more)"),
        "{}",
        summary.message
    );
}

#[tokio::test]
async fn catalogue_errors_are_typed() {
    let refused = &br#"{"code":"RequestValidationError","description":"bad datetime"}"#[..];
    for (reply, class, message) in [
        (
            Reply::status(400).body(refused),
            ErrorClass::ParseError,
            "Copernicus catalogue: HTTP 400: bad datetime",
        ),
        (
            Reply::status(400).body(fixture("search_refused.json")), // recorded
            ErrorClass::ParseError,
            "Copernicus catalogue: HTTP 400: Input should be a valid datetime",
        ),
        (Reply::status(503), ErrorClass::SourceUnavailable, "Copernicus catalogue: HTTP 503"),
        (Reply::status(403), ErrorClass::Blocked, "Copernicus catalogue: HTTP 403"),
        (Reply::drop_connection(), ErrorClass::SourceUnavailable, "Copernicus catalogue: "),
        (Reply::ok("<html>"), ErrorClass::ParseError, "Copernicus catalogue: the answer is not JSON"),
        (Reply::ok("{}"), ErrorClass::ParseError, "Copernicus catalogue: not a search answer"),
    ] {
        let server = serve(move |_| reply.clone()).await;
        let err = run(&context(&server, &json!({})), search(json!({}))).await.unwrap_err();
        assert_eq!(err.class, class, "{err}");
        assert!(err.message.starts_with(message), "{err}");
    }
}

#[tokio::test]
async fn an_error_at_the_second_satellite_lists_no_scene_twice() {
    // One that is retried gives no scene yet, because the next attempt searches both again. Any other
    // keeps the scenes of the first satellite.
    for (reply, class, kept) in [
        (Reply::status(429), ErrorClass::RateLimited, 0),
        (Reply::status(503), ErrorClass::SourceUnavailable, 0),
        (Reply::status(403), ErrorClass::Blocked, 6),
    ] {
        let server = serve(move |request| {
            if body(request)["collections"] == json!(["sentinel-1-grd"]) {
                reply.clone()
            } else {
                well(request)
            }
        })
        .await;
        let ctx = context(&server, &json!({}));
        let err = run(&ctx, search(json!({"satellite": "both"}))).await.unwrap_err();
        assert_eq!((err.class, ctx.results().len()), (class, kept), "{err}");
    }
}

// ---------- render ----------

#[tokio::test]
async fn geo004_a_render_is_evidence_with_its_request_and_place() {
    let server = serve(well).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, render(json!({}))).await.unwrap();

    let requests = server.requests();
    let targets: Vec<&str> = requests.iter().map(|r| r.target.as_str()).collect();
    let item = format!("http://stac.dataspace.copernicus.eu/v1/collections/sentinel-2-l2a/items/{S2}");
    assert_eq!(targets, [item.as_str(), TOKEN, PROCESS]);
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&requests[1].body).into_owned().collect();
    let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    assert_eq!(
        form,
        [
            pair("grant_type", "client_credentials"),
            pair("client_id", "sh-fixture"),
            pair("client_secret", SECRET)
        ]
    );
    assert_eq!(requests[2].header("authorization"), Some("Bearer fixture.access.token"));
    assert_eq!(requests[2].header("accept"), Some("image/png"));

    let sent = body(&requests[2]);
    assert_eq!(
        sent["input"]["data"],
        json!([{
            "type": "sentinel-2-l2a",
            "dataFilter": {"timeRange": {"from": "2026-11-14T22:16:59Z", "to": "2026-11-14T22:57:59Z"}},
        }])
    );
    assert_eq!(sent["input"]["bounds"]["properties"]["crs"], "http://www.opengis.net/def/crs/EPSG/0/3857");
    assert_eq!(sent["output"]["responses"][0]["format"]["type"], "image/png");
    assert!(sent["evalscript"].as_str().unwrap().contains("2.5 * s.B04"));
    // 0.4° by 0.1° at 59° north is 22.9 by 11.1 km.
    let (width, height) =
        (sent["output"]["width"].as_u64().unwrap(), sent["output"]["height"].as_u64().unwrap());
    assert!((228..=231).contains(&width) && (111..=112).contains(&height), "{width}x{height}");

    let [entry, png] = &ctx.captures()[..] else { panic!("the scene's entry and the picture") };
    assert_eq!(ctx.blob(&entry.sha256).unwrap(), fixture("item_sentinel2.json"));
    assert_eq!(png.options.mime.as_deref(), Some("image/png"));
    assert_eq!(png.options.source_url.as_deref(), Some(PROCESS));
    assert_eq!(png.options.original_name, Some(format!("{S2}_true_color.png")));
    let transform = png.options.transform.as_ref().unwrap();
    assert_eq!(transform["request"], sent);
    assert_eq!(transform["scene_sha256"], entry.sha256);
    assert_eq!(transform["processing_units"], 1.25);

    let [result] = &ctx.results()[..] else { panic!("one result") };
    assert_eq!((&result["sha256"], &result["scene_id"]), (&json!(png.sha256), &json!(S2)));
    assert_eq!((&result["style"], &result["data_share"]), (&json!("true_color"), &json!(1.0)));
    assert_eq!(result["bbox"], json!(AREA));
    assert_eq!(result["corners"], json!([[-160.6, 59.1], [-160.2, 59.1], [-160.2, 59.0], [-160.6, 59.0]]));
    assert_eq!(
        result["credit"],
        "Contains modified Copernicus Sentinel data 2026, processed by Sentinel Hub"
    );
    let tiles = result["tile_url"].as_str().unwrap();
    for part in ["{z}", "{x}", "{y}", "<INSTANCE_ID>", "TIME=2026-11-14T22:16:59Z/2026-11-14T22:57:59Z"] {
        assert!(tiles.contains(part), "{tiles}");
    }
    assert!(ctx.emits().is_empty());
    assert_eq!((summary.results, summary.evidence), (1, 2));
    assert!(summary.message.ends_with("pixels at 100 m, 1.25 processing units"), "{}", summary.message);
}

#[tokio::test]
async fn geo004_a_radar_render_asks_for_the_scene_s_mode_and_polarisation() {
    let server = serve(well).await;
    let ctx = with_account(&server);
    run(&ctx, render(json!({"scene_id": S1, "bbox": ICE, "resolution_m": null}))).await.unwrap();
    let sent = body(server.requests().last().unwrap());
    assert_eq!(
        sent["input"]["data"],
        json!([{
            "type": "sentinel-1-grd",
            "dataFilter": {
                "timeRange": {"from": "2026-11-29T17:56:51Z", "to": "2026-11-29T17:57:53Z"},
                "acquisitionMode": "EW",
                "polarization": "DH",
                "resolution": "MEDIUM",
            },
            "processing": {
                "orthorectify": "true",
                "backCoeff": "GAMMA0_ELLIPSOID",
                "demInstance": "COPERNICUS_30",
            },
        }])
    );
    let script = sent["evalscript"].as_str().unwrap();
    assert!(script.contains("s.HH") && script.contains("s.HV") && !script.contains("VV"), "{script}");
    let [result] = &ctx.results()[..] else { panic!("one result") };
    assert_eq!((&result["style"], &result["resolution_m"]), (&json!("radar"), &json!(40.0)));
}

#[tokio::test]
async fn nfr008_the_secret_and_the_token_stay_out_of_everything_kept() {
    let server = serve(well).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, render(json!({}))).await.unwrap();
    let mut kept = format!("{summary:?}{:?}{:?}{:?}", ctx.results(), ctx.log_lines(), ctx.progress_calls);
    for capture in ctx.captures() {
        kept += &format!("{:?}", capture.options);
        kept += &String::from_utf8_lossy(&ctx.blob(&capture.sha256).unwrap());
    }
    // And of the errors, whatever the login says back.
    for status in [400, 401, 302, 200] {
        let echo = format!(r#"{{"error":"invalid_client","description":"{SECRET} fixture.access.token"}}"#);
        let server = serve(move |r| match r.target.as_str() {
            TOKEN => Reply::status(status).body(echo.clone()),
            _ => well(r),
        })
        .await;
        kept += &format!("{:?}", run(&with_account(&server), render(json!({}))).await.unwrap_err());
    }
    for secret in [SECRET, "fixture.access.token"] {
        assert!(!kept.contains(secret));
    }
}

#[tokio::test]
async fn a_render_without_an_account_says_what_to_set_and_sends_nothing() {
    let server = serve(well).await;
    for config in
        [json!({}), json!({"client_id": "sh-fixture"}), json!({"client_id": " ", "client_secret": "x"})]
    {
        let err = run(&context(&server, &config), render(json!({}))).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured);
        assert!(err.message.contains("HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET"), "{err}");
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn one_token_serves_many_renders_until_it_runs_out_or_the_client_changes() {
    let server = serve(well).await;
    let logins = |server: &heimdall_adapter_sdk::testing::ScriptedServer| {
        server.targets().iter().filter(|t| *t == TOKEN).count()
    };
    let geo = adapter();
    for _ in 0..3 {
        geo.run(&with_account(&server), render(json!({}))).await.unwrap();
    }
    assert_eq!(logins(&server), 1);
    let other = context(&server, &json!({"client_id": "sh-fixture", "client_secret": "another"}));
    geo.run(&other, render(json!({}))).await.unwrap();
    assert_eq!(logins(&server), 2);

    // A token in its last minute is not used again.
    let server = serve(|r| match r.target.as_str() {
        TOKEN => Reply::ok(r#"{"access_token":"short","expires_in":60}"#),
        _ => well(r),
    })
    .await;
    for _ in 0..2 {
        geo.run(&with_account(&server), render(json!({}))).await.unwrap();
    }
    assert_eq!(logins(&server), 2);
}

#[tokio::test]
async fn a_refused_token_is_replaced_once() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let server = serve(move |r| match r.target.as_str() {
        PROCESS if count.fetch_add(1, Ordering::SeqCst) == 0 => Reply::status(401),
        _ => well(r),
    })
    .await;
    run(&with_account(&server), render(json!({}))).await.unwrap();
    assert_eq!(server.targets()[1..], [TOKEN, PROCESS, TOKEN, PROCESS]);

    let server = serve(|r| if r.target == PROCESS { Reply::status(401) } else { well(r) }).await;
    let err = run(&with_account(&server), render(json!({}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert_eq!(server.targets()[1..], [TOKEN, PROCESS, TOKEN, PROCESS]);
}

#[tokio::test]
async fn nfr005_retry_after_is_milliseconds_at_sentinel_hub_and_seconds_elsewhere() {
    let limited = |target: &'static str| {
        serve(move |r| {
            if r.target == target {
                Reply::status(429).header("Retry-After", "3398").body(fixture("rate_limited.json"))
            } else {
                well(r)
            }
        })
    };
    let err = run(&with_account(&limited(PROCESS).await), render(json!({}))).await.unwrap_err();
    assert_eq!((err.class, err.retry_after), (ErrorClass::RateLimited, Some(Duration::from_millis(3398))));
    let err = run(&with_account(&limited(TOKEN).await), render(json!({}))).await.unwrap_err();
    assert_eq!((err.class, err.retry_after), (ErrorClass::RateLimited, Some(Duration::from_secs(3398))));
    let err = run(&with_account(&limited(SEARCH).await), search(json!({}))).await.unwrap_err();
    assert_eq!((err.class, err.retry_after), (ErrorClass::RateLimited, Some(Duration::from_secs(3398))));
}

#[tokio::test]
async fn render_errors_are_typed_and_keep_no_picture() {
    let spent = &br#"{"error":{"status":403,"message":"Insufficient processing units","code":"ACCESS"}}"#[..];
    let bad = &br#"{"error":{"status":400,"message":"Invalid request","code":"COMMON_BAD_PAYLOAD"}}"#[..];
    for (reply, class, message) in [
        (
            Reply::status(403).body(spent),
            ErrorClass::Blocked,
            "Sentinel Hub: HTTP 403: Insufficient processing units",
        ),
        (Reply::status(400).body(bad), ErrorClass::ParseError, "Sentinel Hub: HTTP 400: Invalid request"),
        (Reply::status(500), ErrorClass::SourceUnavailable, "Sentinel Hub: HTTP 500"),
        // Not followed: the token would go along.
        (
            Reply::status(302).header("Location", "http://elsewhere.example/"),
            ErrorClass::ParseError,
            "Sentinel Hub: HTTP 302",
        ),
        (Reply::ok("not a picture"), ErrorClass::ParseError, "Sentinel Hub: the answer is not a PNG picture"),
        (Reply::ok(picture(10, 10, 0)), ErrorClass::ParseError, "Sentinel Hub: the picture is 10×10 pixels"),
    ] {
        let server = serve(move |r| if r.target == PROCESS { reply.clone() } else { well(r) }).await;
        let ctx = with_account(&server);
        let err = run(&ctx, render(json!({}))).await.unwrap_err();
        assert_eq!(err.class, class, "{err}");
        assert!(err.message.starts_with(message), "{err}");
        assert_eq!((ctx.captures().len(), ctx.results().len()), (1, 0), "{err}"); // the scene's entry
        assert_eq!(server.targets().iter().filter(|t| *t == PROCESS).count(), 1);
    }
}

#[tokio::test]
async fn an_empty_picture_is_an_error_and_a_partly_empty_one_says_so() {
    let drawn = |empty_share: u32| {
        serve(move |r| {
            if r.target != PROCESS {
                return well(r);
            }
            let output = &body(r)["output"];
            let side = |name: &str| u32::try_from(output[name].as_u64().unwrap()).unwrap();
            Reply::ok(picture(side("width"), side("height"), side("width") * empty_share / 4))
        })
    };
    let server = drawn(4).await;
    let ctx = with_account(&server);
    let err = run(&ctx, render(json!({}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("no data of this scene here"), "{err}");
    assert!(ctx.results().is_empty());

    let server = drawn(1).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, render(json!({}))).await.unwrap();
    assert!(summary.message.ends_with("data in 75% of it"), "{}", summary.message);
}

#[tokio::test]
async fn a_scene_that_is_unknown_or_elsewhere_costs_no_quota() {
    let server = serve(well).await;
    let unknown = S2.replace("T04VDL", "T33UUP");
    let err = run(&with_account(&server), render(json!({"scene_id": unknown}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("there is no scene"), "{err}");
    let err =
        run(&with_account(&server), render(json!({"bbox": [13.0, 52.0, 13.1, 52.1]}))).await.unwrap_err();
    assert_eq!(
        (err.class, err.message.as_str()),
        (ErrorClass::InvalidInput, "the scene doesn't cover this area")
    );
    let err = run(&with_account(&server), render(json!({"resolution_m": 1}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("use 12 m or coarser"), "{err}");
    let targets = server.targets();
    assert_eq!(targets.len(), 2);
    assert!(!targets.iter().any(|t| t == TOKEN || t == PROCESS));
}

#[tokio::test]
async fn internal_addresses_are_refused_and_a_cancelled_run_stops_waiting() {
    let server = serve(|r| well(r).delay(Duration::from_secs(30))).await;
    let inside = context(&server, &json!({"stac_url": "http://redis:6379"}));
    let err = run(&inside, search(json!({}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(server.requests().is_empty());

    let ctx = Arc::new(context(&server, &json!({})));
    let cancel = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancelled.set();
    });
    let stopped = tokio::time::timeout(Duration::from_secs(5), run(&ctx, search(json!({})))).await.unwrap();
    assert!(is_cancelled(&stopped.unwrap_err()));
}

// ---------- input ----------

#[test]
fn inputs_are_checked_field_by_field() {
    let days = json!({"date_from": "2026-11-01", "date_to": "2026-11-30"});
    let with = |extra: Value| {
        let mut value = days.clone();
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        value
    };
    let open = json!({"type": "Polygon", "coordinates": [[[1, 1], [2, 1], [2, 2], [1, 2]]]});
    let flat = json!({"type": "Polygon", "coordinates": [[[1, 1], [2, 1], [3, 1], [1, 1]]]});
    for (value, loc) in [
        (json!([]), ""),
        (json!({"mode": "draw"}), "mode"),
        (with(json!({})), ""),
        (with(json!({"bbox": AREA, "polygon": open})), ""),
        (with(json!({"bbox": [1, 2, 3]})), "bbox"),
        (with(json!({"bbox": [179, 0, -179, 1]})), "bbox"),
        (with(json!({"bbox": "1,2,3,4"})), "bbox"),
        (with(json!({"polygon": open})), "polygon"),
        (with(json!({"polygon": flat})), "polygon"),
        (with(json!({"polygon": {"type": "Point", "coordinates": [1, 2]}})), "polygon"),
        (json!({"bbox": AREA, "date_to": "2026-11-30"}), "date_from"),
        (with(json!({"bbox": AREA, "date_to": "2026-10-31"})), "date_to"),
        (with(json!({"bbox": AREA, "date_from": "01.11.2026"})), "date_from"),
        (with(json!({"bbox": AREA, "satellite": "landsat"})), "satellite"),
        (with(json!({"bbox": AREA, "max_cloud": 101})), "max_cloud"),
        (with(json!({"bbox": AREA, "max_results": 0})), "max_results"),
        (with(json!({"bbox": AREA, "max_results": 201})), "max_results"),
        (json!({"mode": "render", "bbox": AREA}), "scene_id"),
        (json!({"mode": "render", "bbox": AREA, "scene_id": "../../collections"}), "scene_id"),
        (json!({"mode": "render", "bbox": AREA, "scene_id": S2, "style": "radar"}), "style"),
        (json!({"mode": "render", "bbox": AREA, "scene_id": S1, "style": "swir"}), "style"),
        (json!({"mode": "render", "bbox": AREA, "scene_id": S2, "style": "pretty"}), "style"),
        (json!({"mode": "render", "bbox": AREA, "scene_id": S2, "resolution_m": 0.5}), "resolution_m"),
        (json!({"mode": "render", "bbox": [0, 80, 1, 89], "scene_id": S2}), ""),
    ] {
        let errors = CdseInput::validate(&value).unwrap_err();
        let [error] = &errors[..] else { panic!("{value}: {errors:?}") };
        let shown = error.to_string();
        assert_eq!(shown.split(": ").next(), Some(loc), "{value}: {shown}");
    }
}

#[test]
fn an_input_dumps_to_what_reads_back_the_same() {
    for value in [
        search(json!({})),
        search(json!({"satellite": "both", "max_cloud": "12.5", "max_results": 7, "unknown": 1})),
        search(json!({"satellite": "sentinel-1", "date_to": "2026-11-01"})),
        render(json!({})),
        render(json!({"style": "swir", "resolution_m": null})),
    ] {
        let dumped = value.dump().unwrap();
        assert_eq!(CdseInput::validate(&dumped).unwrap(), value, "{dumped}");
        let schema = CdseInput::json_schema();
        for key in dumped.as_object().unwrap().keys() {
            assert!(schema["properties"].get(key).is_some(), "{key}");
        }
    }
}

#[test]
fn geo031_a_monitor_s_check_looks_at_the_last_days_whatever_dates_it_has() {
    let before = time::OffsetDateTime::now_utc().date();
    let old = json!({"bbox": AREA, "date_from": "2020-01-01", "date_to": "2020-01-02", "watch": true});
    let read = CdseInput::validate(&old).unwrap();
    let after = time::OffsetDateTime::now_utc().date();
    let CdseInput::Search(check) = &read else { panic!("{read:?}") };
    assert!(check.date_to == before || check.date_to == after, "{}", check.date_to);
    assert_eq!((check.date_to - check.date_from).whole_days(), 30);
    // The run says it was a check, so that its input read again is still one.
    let dumped = read.dump().unwrap();
    assert_eq!(dumped["watch"], true);
    assert!(CdseInput::validate(&json!({"bbox": AREA, "watch": true})).is_ok());
    assert!(CdseInput::json_schema()["properties"].get("watch").is_none());
    assert_eq!(CdseInput::validate(&json!({"bbox": AREA, "watch": false})).unwrap_err().len(), 2);
    let drawn = json!({"mode": "render", "bbox": AREA, "scene_id": S2, "watch": true});
    assert_eq!(CdseInput::validate(&drawn).unwrap_err()[0].loc, ["mode".into()]);
}

// ---------- manifest ----------

#[test]
fn adapter_toml_agrees_with_doc_11_and_needs_no_account_to_search() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.egress.default_route.as_str()), ("geo_cdse", "direct"));
    assert!(meta.requires.is_empty());
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (1.0, 1.0, 4, 2));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("| `geo_cdse`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("1 request/s (burst 4), two runs at a time"), "{row}");
}

// ---------- canaries ----------

fn live() -> FakeContext {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(heimdall_adapter_sdk::reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    FakeContext::new(&adapter()).with_http(client.clone(), client)
}

const BERLIN: [f64; 4] = [13.35, 52.48, 13.45, 52.54];

#[tokio::test]
#[ignore = "live: searches stac.dataspace.copernicus.eu"]
async fn canary_finds_scenes_of_both_satellites_over_berlin() {
    let ctx = live();
    let find = json!({"satellite": "both", "bbox": BERLIN, "date_from": "2026-06-01", "date_to": "2026-06-30", "max_cloud": 60});
    run(&ctx, input(find)).await.unwrap();
    for collection in ["sentinel-2-l2a", "sentinel-1-grd"] {
        let scenes: Vec<Value> =
            ctx.results().into_iter().filter(|r| r["collection"] == collection).collect();
        assert!(!scenes.is_empty(), "{collection}");
        assert!(scenes.iter().all(|s| s["acquired_at"].is_string() && s["coverage"].is_number()));
        assert!(scenes.iter().any(|s| s["tile_url"].is_string()), "{collection}: names changed");
    }
}

#[tokio::test]
#[ignore = "live: renders through sh.dataspace.copernicus.eu; needs HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID and __CLIENT_SECRET, about 1 processing unit"]
async fn canary_renders_the_newest_scene_of_each_satellite_over_berlin() {
    let mut ctx = live();
    for key in ["client_id", "client_secret"] {
        let name = format!("HEIMDALL_ADAPTER__GEO_CDSE__{}", key.to_uppercase());
        ctx.config.insert(key.to_owned(), json!(std::env::var(name).unwrap()));
    }
    let find = json!({"satellite": "both", "bbox": BERLIN, "date_from": "2026-06-01", "date_to": "2026-06-30", "max_cloud": 60});
    run(&ctx, input(find)).await.unwrap();
    let found = ctx.results();
    for collection in ["sentinel-2-l2a", "sentinel-1-grd"] {
        let scene = found.iter().find(|s| s["collection"] == collection && s["coverage"] == 1.0).unwrap();
        let draw = json!({"mode": "render", "bbox": BERLIN, "scene_id": scene["id"], "resolution_m": 20});
        let summary = run(&ctx, input(draw)).await.unwrap();
        println!("{}", summary.message);
        assert!(ctx.results().last().unwrap()["data_share"].as_f64().unwrap() > 0.9);
    }
}
