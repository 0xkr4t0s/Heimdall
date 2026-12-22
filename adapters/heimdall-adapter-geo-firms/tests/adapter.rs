//! `geo_firms` against a scripted FIRMS (GEO-030, 08 §2). The server is the run's proxy, because the
//! adapter refuses loopback addresses. The tables are written by hand (`fixtures/README.md`).
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::time::Duration;

use heimdall_adapter_geo_firms::{Confidence, FireDetection, FirmsInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled, reqwest,
};
use heimdall_core::timeutil::utcnow;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const KEY: &str = "0123456789abcdef0123456789abcdef";
const HOST: &str = "http://firms.example.com";
const HELD: &str = include_str!("fixtures/availability.csv");
const NOAA20: &str = include_str!("fixtures/noaa20_nrt.csv");
const MODIS: &str = include_str!("fixtures/modis_nrt.csv");
const MODIS_SP: &str = include_str!("fixtures/modis_sp.csv");

/// FIRMS with fires for NOAA-20 and MODIS, and NOAA-21's header without rows.
fn firms(request: &SeenRequest) -> Reply {
    let target = request.target.as_str();
    if target == format!("{HOST}/api/data_availability/csv/{KEY}/ALL") {
        return Reply::ok(HELD);
    }
    let path = target.strip_prefix(&format!("{HOST}/api/area/csv/{KEY}/")).unwrap();
    match path.split('/').next().unwrap() {
        "VIIRS_NOAA20_NRT" => Reply::ok(NOAA20),
        "VIIRS_NOAA21_NRT" => Reply::ok(NOAA20.lines().next().unwrap()),
        "MODIS_NRT" => Reply::ok(MODIS),
        "MODIS_SP" => Reply::ok(MODIS_SP),
        _ => Reply::ok(""),
    }
}

fn context(server: &ScriptedServer) -> FakeContext {
    let mut config = Adapter::meta(&adapter()).config.clone();
    config.insert("endpoint".to_owned(), json!(HOST));
    config.insert("map_key".to_owned(), json!(KEY));
    FakeContext::new(&adapter()).with_config(config).with_proxy_http(&server.url())
}

fn input(extra: Value) -> FirmsInput {
    let mut raw = json!({"point": {"lat": 38.72, "lon": -9.14}, "from": "2026-12-19", "to": "2026-12-20"});
    for (key, value) in extra.as_object().unwrap() {
        raw[key] = value.clone();
    }
    FirmsInput::validate(&raw).unwrap()
}

async fn run(
    answers: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static,
    extra: Value,
) -> (FakeContext, Vec<String>, Result<RunSummary, AdapterError>) {
    let server = ScriptedServer::start(answers).await.unwrap();
    let ctx = context(&server);
    let result = adapter().run(&ctx, input(extra)).await;
    (ctx, server.targets(), result)
}

fn fires(ctx: &FakeContext) -> Vec<FireDetection> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

fn times(ctx: &FakeContext) -> Vec<String> {
    fires(ctx).into_iter().map(|f| f.seen_at).collect()
}

#[tokio::test]
async fn geo030_lists_the_fires_around_a_point_and_how_exact_they_are() {
    let (ctx, targets, result) = run(firms, json!({})).await;
    let summary = result.unwrap();
    assert_eq!(
        summary.message,
        "5 hot spots seen by 3 satellites; no data from Suomi NPP on 2 days from 2026-12-19 to 2026-12-20"
    );
    assert_eq!((summary.results, summary.evidence), (5, 1));
    let found = fires(&ctx);
    let evidence = ctx.captures()[0].sha256.as_str().to_owned();
    assert_eq!(
        found[0],
        FireDetection {
            rank: 1,
            lat: 38.7211,
            lon: -9.1385,
            position_error_m: 273.0,
            pixel_m: [400.0, 370.0],
            distance_m: Some(179.0),
            seen_at: "2026-12-19T00:01:00Z".to_owned(),
            seen_at_error_s: 360,
            satellite: "NOAA-20".to_owned(),
            instrument: "VIIRS".to_owned(),
            product: "VIIRS_NOAA20_NRT".to_owned(),
            confidence: Some(Confidence::Nominal),
            confidence_pct: None,
            power_mw: Some(2.24),
            brightness_k: Some(330.44),
            daytime: Some(false),
            kind: None,
            evidence_sha256: Some(evidence),
        }
    );
    let terra = found.iter().find(|f| f.satellite == "Terra").unwrap();
    assert_eq!((terra.confidence, terra.confidence_pct), (Some(Confidence::High), Some(83.0)));
    assert_eq!((terra.seen_at_error_s, terra.brightness_k), (300, Some(311.65)));
    // The last is 5.4 km away, but its pixel is so big that the fire may be within the 5 km.
    let last = &found[4];
    assert_eq!((last.rank, last.satellite.as_str(), last.confidence), (5, "Aqua", Some(Confidence::Low)));
    assert!(last.distance_m.unwrap() > 5000.0 && last.distance_m.unwrap() - last.position_error_m < 5000.0);
    assert!(found.is_sorted_by(|a, b| a.distance_m <= b.distance_m));

    assert_eq!(targets.len(), 4, "{targets:?}");
    assert!(targets[1].contains("/VIIRS_NOAA20_NRT/-9.2"), "{targets:?}");
    assert!(targets.iter().skip(1).all(|t| t.ends_with("/2/2026-12-19")), "{targets:?}");
}

#[tokio::test]
async fn geo030_the_evidence_holds_every_answer_and_never_the_key() {
    let (ctx, _, result) = run(firms, json!({})).await;
    let message = result.unwrap().message;
    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    let evidence = String::from_utf8(ctx.blob(&captures[0].sha256).unwrap().to_vec()).unwrap();
    let everything = format!("{evidence}{message}{:?}{captures:?}", ctx.results());
    assert!(!everything.contains(KEY));
    let evidence: Value = serde_json::from_str(&evidence).unwrap();
    let answers = evidence["answers"].as_array().unwrap();
    assert_eq!(answers.len(), 3);
    assert_eq!(answers[0]["table"], NOAA20);
    assert_eq!(answers[0]["sha256"].as_str().unwrap().len(), 64);
    assert!(answers[0]["url"].as_str().unwrap().contains("/csv/MAP_KEY/VIIRS_NOAA20_NRT/"));
    assert_eq!(evidence["no_data"], json!(["Suomi NPP on 2 days from 2026-12-19 to 2026-12-20"]));
}

#[tokio::test]
async fn geo030_the_window_confidence_and_number_narrow_the_list() {
    // The pass that began at 13:31 can have reached the place up to six minutes later.
    let window = json!({"from": "2026-12-19T13:37:00Z", "to": "2026-12-20T02:31:00Z"});
    let (ctx, _, _) = run(firms, window).await;
    assert_eq!(times(&ctx), ["2026-12-19T13:31:00Z", "2026-12-20T02:31:00Z"]);

    let window = json!({"from": "2026-12-19T13:37:01Z", "to": "2026-12-20T02:30:59Z"});
    assert!(times(&run(firms, window).await.0).is_empty());

    let (ctx, _, _) = run(firms, json!({"min_confidence": "high"})).await;
    assert_eq!(times(&ctx), ["2026-12-19T11:36:00Z", "2026-12-19T13:31:00Z"]);

    let (ctx, _, result) = run(firms, json!({"max_results": 1})).await;
    assert!(result.unwrap().message.contains("5 hot spots seen by 3 satellites, the 1 nearest listed"));
    assert_eq!(times(&ctx), ["2026-12-19T00:01:00Z"]);
}

#[tokio::test]
async fn geo030_an_area_lists_the_strongest_first() {
    let bbox = json!({"point": null, "bbox": [-9.2, 38.7, -9.1, 39.0]});
    let (ctx, targets, _) = run(firms, bbox).await;
    let power: Vec<_> = fires(&ctx).iter().map(|f| f.power_mw.unwrap()).collect();
    assert_eq!(power, [48.7, 10.58, 7.2, 5.1, 2.24, 0.61]);
    assert!(fires(&ctx).iter().all(|f| f.distance_m.is_none()));
    assert!(targets[1].contains("/-9.2,38.7,-9.1,39/"), "{targets:?}");

    // A triangle over the west half.
    let ring = json!([[-9.21, 38.6], [-9.139, 38.6], [-9.21, 39.5], [-9.21, 38.6]]);
    let polygon = json!({"point": null, "polygon": {"type": "Polygon", "coordinates": [ring]}});
    let (ctx, _, _) = run(firms, polygon).await;
    assert_eq!(times(&ctx), ["2026-12-19T11:36:00Z", "2026-12-20T02:31:00Z"]);
}

#[tokio::test]
async fn geo030_old_days_come_from_the_final_data_which_names_the_kind() {
    let (ctx, targets, result) = run(firms, json!({"from": "2026-08-20", "to": "2026-08-20"})).await;
    assert_eq!(result.unwrap().message, "1 hot spot seen by 1 satellite");
    let found = fires(&ctx);
    assert_eq!(
        (found[0].product.as_str(), found[0].kind.as_deref()),
        ("MODIS_SP", Some("other_static_source"))
    );
    assert!(targets.iter().any(|t| t.contains("/VIIRS_SNPP_SP/")));
}

#[tokio::test]
async fn geo030_no_fire_and_no_data_are_not_the_same() {
    let nothing = |r: &SeenRequest| {
        if r.target.contains("data_availability") { Reply::ok(HELD) } else { Reply::ok("") }
    };
    let (ctx, _, result) = run(nothing, json!({"from": "2026-12-19", "to": "2026-12-19"})).await;
    let summary = result.unwrap();
    assert!(summary.message.starts_with("no fire seen, which doesn't rule one out"), "{}", summary.message);
    assert!(summary.message.ends_with("no data from Suomi NPP on 2026-12-19"), "{}", summary.message);
    assert_eq!((summary.results, summary.evidence, ctx.captures().len()), (0, 1, 1));

    let (ctx, targets, result) = run(nothing, json!({"from": "1999-01-01", "to": "1999-01-02"})).await;
    let summary = result.unwrap();
    assert!(summary.message.starts_with("nothing known: FIRMS has no data from Suomi NPP"));
    assert_eq!((summary.results, summary.evidence, ctx.captures().len(), targets.len()), (0, 0, 0, 1));

    let (_, targets, result) = run(nothing, json!({"from": "2999-01-01", "to": "2999-01-02"})).await;
    assert_eq!((result.unwrap_err().class, targets.len()), (ErrorClass::InvalidInput, 0));
}

#[tokio::test]
async fn geo030_a_window_that_ends_now_says_that_passes_may_be_missing() {
    let today = utcnow().date();
    let held = HELD.replace("2026-12-20", &today.to_string());
    let answers = move |r: &SeenRequest| {
        if r.target.contains("data_availability") { Reply::ok(held.clone()) } else { Reply::ok("") }
    };
    let day = today.to_string();
    let (_, _, result) = run(answers, json!({"from": day, "to": day})).await;
    let message = result.unwrap().message;
    assert!(message.ends_with("the last passes may not be in yet"), "{message}");
}

#[tokio::test]
async fn geo030_a_refusal_is_told_without_the_key() {
    let whole = |status: u16, text: &'static str| {
        move |r: &SeenRequest| {
            if r.target.contains("data_availability") {
                return Reply::ok(HELD);
            }
            let reply = Reply::ok(format!("{text} {KEY}"));
            if status == 200 { reply } else { Reply::status(status) }
        }
    };
    let cases = [
        (200, "Invalid MAP_KEY.", ErrorClass::NotConfigured, None),
        (200, "Exceeding allowed transaction limit.", ErrorClass::RateLimited, Some(600)),
        (429, "", ErrorClass::RateLimited, Some(600)),
        (503, "", ErrorClass::SourceUnavailable, None),
        (200, "<html>an error page", ErrorClass::ParseError, None),
        (200, "a,b,c", ErrorClass::ParseError, None),
    ];
    for (status, text, class, wait) in cases {
        let (ctx, _, result) = run(whole(status, text), json!({})).await;
        let error = result.unwrap_err();
        assert_eq!((error.class, error.retry_after), (class, wait.map(Duration::from_secs)), "{text}");
        assert!(!error.message.contains(KEY), "{error}");
        assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    }
}

#[tokio::test]
async fn geo030_a_failure_on_the_way_gives_nothing_twice() {
    let failing = |status: u16| {
        move |r: &SeenRequest| if r.target.contains("MODIS") { Reply::status(status) } else { firms(r) }
    };
    // Tried again by the queue, which asks for everything again.
    let (ctx, _, result) = run(failing(503), json!({})).await;
    assert!(result.unwrap_err().retryable());
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    // Not tried again: what NOAA-20 saw is kept.
    let (ctx, _, result) = run(failing(403), json!({})).await;
    assert_eq!(result.unwrap_err().class, ErrorClass::Blocked);
    assert_eq!((ctx.results().len(), ctx.captures().len()), (3, 1));
}

#[tokio::test]
async fn geo030_rows_that_cannot_be_read_are_counted() {
    let mangled = |r: &SeenRequest| {
        if r.target.contains("VIIRS_NOAA20") {
            return Reply::ok(
                NOAA20.replace(",1331,", ",2561,").replace("0.39,0.36", ",").replace(",n,", ",?,"),
            );
        }
        firms(r)
    };
    let (ctx, _, result) = run(mangled, json!({"min_confidence": "high"})).await;
    let message = result.unwrap().message;
    assert!(message.contains("; 2 rows can't be read"), "{message}");
    // A confidence of another kind is listed without one.
    assert_eq!(fires(&ctx)[0].confidence, None);
    assert_eq!(times(&ctx), ["2026-12-19T00:01:00Z", "2026-12-19T11:36:00Z"]);
}

#[tokio::test]
async fn geo030_too_many_rows_ask_for_a_smaller_search() {
    let row = NOAA20.lines().nth(1).unwrap();
    let many = format!("{}\n{}", NOAA20.lines().next().unwrap(), format!("{row}\n").repeat(50_001));
    let answers = move |r: &SeenRequest| {
        if r.target.contains("VIIRS_NOAA21") { Reply::ok(many.clone()) } else { firms(r) }
    };
    let (ctx, _, result) = run(answers, json!({})).await;
    assert_eq!(result.unwrap_err().class, ErrorClass::InvalidInput);
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn geo030_without_a_key_nobody_is_asked_and_a_cancelled_run_stops() {
    let server = ScriptedServer::start(firms).await.unwrap();
    for key in [" ", "../x"] {
        let mut ctx = context(&server);
        ctx.config.insert("map_key".to_owned(), json!(key));
        let error = adapter().run(&ctx, input(json!({}))).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::NotConfigured);
        assert!(error.message.contains("HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY"));
    }
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(is_cancelled(&adapter().run(&ctx, input(json!({}))).await.unwrap_err()));
    assert_eq!(server.targets(), [""; 0]);
}

#[test]
fn adapter_toml_agrees_with_doc_11() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.egress.default_route.as_str()), ("geo_firms", "direct"));
    assert_eq!(meta.requires, ["HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY"]);
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (1.0, 2.0, 5, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("| `geo_firms`")).unwrap();
    assert!(row.contains("one request every 2 s (burst 5), one run at a time"), "{row}");
}

/// Central Africa burns somewhere every day; its flares and savanna fires fill a box.
#[tokio::test]
#[ignore = "live: firms.modaps.eosdis.nasa.gov; needs HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY"]
async fn canary_a_day_of_fires_in_africa() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let mut ctx = FakeContext::new(&adapter()).with_http(client.clone(), client);
    let key = std::env::var("HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY").unwrap();
    ctx.config.insert("map_key".to_owned(), json!(key));
    let now = utcnow().date();
    // Three days ago for the quick data, two years ago for the final data.
    for (ago, kinds) in [(3, false), (730, true)] {
        let day = (now - time::Duration::days(ago)).to_string();
        let raw = json!({"bbox": [10, -15, 35, 12], "from": day, "to": day});
        let already = ctx.results().len();
        let summary = adapter().run(&ctx, FirmsInput::validate(&raw).unwrap()).await.unwrap();
        println!("{day}: {}", summary.message);
        let found = &fires(&ctx)[already..];
        assert!(found.len() > 20, "{} detections", found.len());
        assert!(found.iter().all(|f| f.seen_at.starts_with(&day) && f.confidence.is_some()));
        assert_eq!(found.iter().any(|f| f.kind.is_some()), kinds);
        println!("{:?}", found[0]);
    }
}
