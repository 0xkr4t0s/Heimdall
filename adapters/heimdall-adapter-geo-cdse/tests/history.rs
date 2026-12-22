//! `geo_satellite_history` against a scripted Copernicus (GEO-005, 08 §2). No network.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{PROCESS, S1, S2, SEARCH, SECRET, TOKEN, body, fixture, picture, serve, well, with_account};
use heimdall_adapter_geo_cdse::GeoSatelliteHistory;
use heimdall_adapter_geo_cdse::history::{HistoryInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The older of the two Sentinel-2 passes the tests draw by name.
const OLDER: &str = "S2C_MSIL2A_20261109T221731_N0513_R115_T04VDL_20261109T232403";
/// A place both passes cover, and what the recorded search asked for.
const AREA: [f64; 4] = [-160.6, 59.0, -160.2, 59.1];

fn input(value: &Value) -> HistoryInput {
    HistoryInput::validate(value).unwrap()
}

/// Three pictures of 2026's autumn: one part a month.
fn autumn(extra: &Value) -> HistoryInput {
    let mut value = json!({"bbox": AREA, "date_from": "2026-09-01", "date_to": "2026-11-29", "pictures": 3});
    value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    input(&value)
}

async fn run(ctx: &FakeContext, input: HistoryInput) -> Result<RunSummary, AdapterError> {
    GeoSatelliteHistory::default().run(ctx, input).await
}

/// The first day a search asks for.
fn first_day(request: &SeenRequest) -> String {
    body(request)["datetime"].as_str().unwrap()[..10].to_owned()
}

/// The recorded search, with its newest pass moved to the first day of the range asked for.
fn dated(request: &SeenRequest) -> Reply {
    if request.target != SEARCH {
        return well(request);
    }
    let day = first_day(request);
    let text = String::from_utf8(fixture("search_sentinel2.json")).unwrap();
    let moved = text.replace("2026-11-14", &day).replace("20261114", &day.replace('-', ""));
    Reply::ok(moved).header("Content-Type", "application/geo+json")
}

fn drawings(requests: &[SeenRequest]) -> Vec<Value> {
    requests.iter().filter(|r| r.target == PROCESS).map(body).collect()
}

// ---------- picking by date ----------

#[tokio::test]
async fn geo005_each_part_of_the_range_gives_its_clearest_picture_on_one_frame() {
    let server = serve(dated).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, autumn(&json!({}))).await.unwrap();

    let requests = server.requests();
    let searches: Vec<Value> = requests.iter().filter(|r| r.target == SEARCH).map(body).collect();
    let ranges: Vec<&str> = searches.iter().map(|s| s["datetime"].as_str().unwrap()).collect();
    assert_eq!(
        ranges,
        [
            "2026-09-01T00:00:00Z/2026-09-30T23:59:59.999999Z",
            "2026-10-01T00:00:00Z/2026-10-30T23:59:59.999999Z",
            "2026-10-31T00:00:00Z/2026-11-29T23:59:59.999999Z",
        ]
    );
    for search in &searches {
        assert_eq!(search["collections"], json!(["sentinel-2-l2a"]));
        assert_eq!(search["sortby"], json!([{"field": "properties.eo:cloud_cover", "direction": "asc"}]));
        assert_eq!(search["filter"]["args"][1], 30.0);
        assert_eq!((&search["bbox"], &search["limit"]), (&json!(AREA), &json!(40)));
    }

    // One login, and every picture on the same grid, so that any two can be laid over each other.
    assert_eq!(requests.iter().filter(|r| r.target == TOKEN).count(), 1);
    let drawn = drawings(&requests);
    assert_eq!(drawn.len(), 3);
    for other in &drawn[1..] {
        assert_eq!(other["input"]["bounds"], drawn[0]["input"]["bounds"]);
        assert_eq!(other["output"], drawn[0]["output"]);
    }

    let results = ctx.results();
    let days: Vec<&str> = results.iter().map(|r| &r["acquired_at"].as_str().unwrap()[..10]).collect();
    assert_eq!(days, ["2026-09-01", "2026-10-01", "2026-10-31"]);
    assert!(results.iter().all(|r| r["corners"] == results[0]["corners"] && r["bbox"] == json!(AREA)));
    // Three answers and three pictures, and what geo_compare reads later is on the picture.
    let captures = ctx.captures();
    assert_eq!((captures.len(), summary.results, summary.evidence), (6, 3, 6));
    let transform = captures[5].options.transform.as_ref().unwrap();
    assert_eq!(transform["op"], "sentinel_render");
    assert_eq!(transform["acquired_at"], results[2]["acquired_at"]);
    assert_eq!(transform["scene_sha256"], captures[2].sha256);
    assert!(summary.message.starts_with("3 pictures from 2026-09-01 to 2026-10-31, "), "{}", summary.message);
    assert!(summary.message.contains("3.75 processing units"), "{}", summary.message);
    assert!(ctx.emits().is_empty());
}

#[tokio::test]
async fn a_part_without_a_scene_is_named_and_the_others_are_drawn() {
    let server = serve(|r| match r.target.as_str() {
        SEARCH if first_day(r) == "2026-10-01" => {
            Reply::ok(&br#"{"type":"FeatureCollection","features":[]}"#[..])
        }
        _ => dated(r),
    })
    .await;
    let ctx = with_account(&server);
    let summary = run(&ctx, autumn(&json!({}))).await.unwrap();
    assert_eq!((ctx.results().len(), summary.results, summary.evidence), (2, 2, 5));
    let missing = "no scene with at most 30% cloud from 2026-10-01 to 2026-10-30";
    assert!(summary.message.ends_with(missing), "{}", summary.message);
}

#[tokio::test]
async fn a_range_without_scenes_is_an_answer_and_asks_for_no_token() {
    let server = serve(|_| Reply::ok(&br#"{"type":"FeatureCollection","features":[]}"#[..])).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, autumn(&json!({"pictures": 1}))).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (0, 1));
    assert!(summary.message.starts_with("no picture; no scene with"), "{}", summary.message);
    assert_eq!(server.targets(), [SEARCH]);
}

#[tokio::test]
async fn a_range_that_has_not_begun_is_refused() {
    let server = serve(dated).await;
    let ctx = with_account(&server);
    let future = json!({"bbox": AREA, "date_from": "2199-01-01"});
    let err = run(&ctx, input(&future)).await.unwrap_err();
    assert_eq!((err.class, server.requests().len()), (ErrorClass::InvalidInput, 0));
}

// ---------- named scenes ----------

/// `well`, which also knows `OLDER`.
fn both(request: &SeenRequest) -> Reply {
    if request.target.ends_with(OLDER) {
        let text = String::from_utf8(fixture("item_sentinel2.json")).unwrap();
        return Reply::ok(text.replace(S2, OLDER).replace("2026-11-14T22:17:59", "2026-11-09T22:17:31"));
    }
    well(request)
}

#[tokio::test]
async fn geo005_named_scenes_are_drawn_oldest_first_and_once() {
    let server = serve(both).await;
    let ctx = with_account(&server);
    let named = json!({"bbox": AREA, "scene_ids": [S2, OLDER, S2], "style": "false_color"});
    let summary = run(&ctx, input(&named)).await.unwrap();
    let ids: Vec<Value> = ctx.results().iter().map(|r| r["scene_id"].clone()).collect();
    assert_eq!(ids, [OLDER, S2]);
    assert!(ctx.results().iter().all(|r| r["style"] == "false_color"));
    assert_eq!((summary.results, summary.evidence), (2, 4));
    assert!(!server.targets().iter().any(|t| t == SEARCH));
}

#[tokio::test]
async fn an_unknown_scene_is_refused_before_any_picture_is_paid_for() {
    let server = serve(well).await;
    let ctx = with_account(&server);
    let err = run(&ctx, input(&json!({"bbox": AREA, "scene_ids": [S2, OLDER]}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains(OLDER), "{err}");
    assert!(!server.targets().iter().any(|t| t == PROCESS));
}

// ---------- when drawing fails ----------

/// `dated`, with `reply` in place of the `nth` picture (from 0).
async fn failing(nth: usize, reply: Reply) -> (heimdall_adapter_sdk::testing::ScriptedServer, FakeContext) {
    let asked = AtomicUsize::new(0);
    let server = serve(move |r| {
        if r.target == PROCESS && asked.fetch_add(1, Ordering::SeqCst) == nth {
            reply.clone()
        } else {
            dated(r)
        }
    })
    .await;
    let ctx = with_account(&server);
    (server, ctx)
}

#[tokio::test]
async fn a_failure_after_a_picture_keeps_what_there_is_so_no_retry_pays_twice() {
    let (server, ctx) = failing(1, Reply::status(500)).await;
    let summary = run(&ctx, autumn(&json!({}))).await.unwrap();
    assert_eq!((ctx.results().len(), summary.results), (1, 1));
    assert!(summary.message.starts_with("1 picture, of 2026-09-01"), "{}", summary.message);
    assert!(summary.message.contains("stopped at 2026-10-01: Sentinel Hub: HTTP 500"), "{}", summary.message);
    assert_eq!(drawings(&server.requests()).len(), 2); // the third was not asked for
}

#[tokio::test]
async fn a_failure_before_the_first_picture_is_the_runs() {
    let (_server, ctx) = failing(0, Reply::status(500)).await;
    let err = run(&ctx, autumn(&json!({}))).await.unwrap_err();
    assert_eq!((err.class, ctx.results().len()), (ErrorClass::SourceUnavailable, 0));
}

#[tokio::test]
async fn a_scene_without_data_is_left_out_and_named() {
    let asked = AtomicUsize::new(0);
    let server = serve(move |r| {
        if r.target != PROCESS || asked.fetch_add(1, Ordering::SeqCst) != 0 {
            return dated(r);
        }
        let side = |name: &str| u32::try_from(body(r)["output"][name].as_u64().unwrap()).unwrap();
        Reply::ok(picture(side("width"), side("height"), side("width")))
    })
    .await;
    let ctx = with_account(&server);
    let summary = run(&ctx, autumn(&json!({}))).await.unwrap();
    assert_eq!(summary.results, 2);
    assert!(summary.message.contains("; 2026-09-01: Sentinel Hub has no data"), "{}", summary.message);
}

#[tokio::test]
async fn core005_a_cancelled_run_stops() {
    let server = serve(dated).await;
    let ctx = with_account(&server);
    ctx.cancelled.set();
    let err = run(&ctx, autumn(&json!({}))).await.unwrap_err();
    assert!(is_cancelled(&err), "{err}");
    assert!(ctx.results().is_empty());
}

// ---------- the account ----------

#[tokio::test]
async fn without_an_account_nothing_is_sent() {
    let server = serve(dated).await;
    let err = run(&common::context(&server, &json!({})), autumn(&json!({}))).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert!(err.message.contains("HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET"), "{err}");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn nfr008_the_secret_and_the_token_stay_out_of_everything_kept() {
    let server = serve(dated).await;
    let ctx = with_account(&server);
    let summary = run(&ctx, autumn(&json!({}))).await.unwrap();
    let mut kept = format!("{summary:?}{:?}{:?}{:?}", ctx.results(), ctx.log_lines(), ctx.progress_calls);
    for capture in ctx.captures() {
        kept += &format!("{:?}", capture.options);
        kept += &String::from_utf8_lossy(&ctx.blob(&capture.sha256).unwrap());
    }
    for secret in [SECRET, "fixture.access.token"] {
        assert!(!kept.contains(secret));
    }
}

// ---------- the input ----------

#[test]
fn inputs_are_checked_field_by_field() {
    let refused = |value: Value| -> Vec<String> {
        let errors = HistoryInput::validate(&value).unwrap_err();
        errors.iter().map(|e| format!("{:?}", e.loc)).collect()
    };
    let place = json!({"latitude": 52.5, "longitude": 13.4, "date_from": "2026-01-01"});
    let with = |extra: Value| {
        let mut value = place.clone();
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        value
    };
    assert!(HistoryInput::validate(&place).is_ok());
    for (value, field) in [
        (with(json!({"latitude": 89})), "latitude"),
        (with(json!({"longitude": null})), "longitude"),
        (with(json!({"size_m": 50_000})), "size_m"),
        (with(json!({"longitude": 179.999})), "size_m"),
        (with(json!({"bbox": [13, 86, 14, 87]})), "bbox"),
        (with(json!({"date_from": null})), "date_from"),
        (with(json!({"date_to": "2025-12-31"})), "date_to"),
        (with(json!({"pictures": 7})), "pictures"),
        (with(json!({"max_cloud": 101})), "max_cloud"),
        (with(json!({"style": "radar"})), "style"),
        (with(json!({"scene_ids": []})), "scene_ids"),
        (with(json!({"scene_ids": ["../../token"]})), "scene_ids"),
        (with(json!({"scene_ids": [S1], "style": "true_color"})), "style"),
    ] {
        let found = refused(value.clone());
        assert!(found.len() == 1 && found[0].contains(field), "{value}: {found:?}");
    }
    assert!(!refused(json!([])).is_empty());
}

#[test]
fn an_input_dumps_to_what_reads_back_the_same() {
    for value in [
        json!({"latitude": 52.5, "longitude": 13.4, "date_from": "2026-01-01"}),
        json!({"bbox": AREA, "date_from": "2026-01-01", "date_to": "2026-02-01", "pictures": 2, "style": "swir"}),
        json!({"bbox": AREA, "scene_ids": [S2, OLDER]}),
        json!({"latitude": 81.1, "longitude": -25.5, "size_m": 9000, "scene_ids": [S1], "style": "radar"}),
    ] {
        let read = input(&value);
        assert_eq!(input(&read.dump().unwrap()), read);
    }
    let schema = HistoryInput::json_schema();
    let dump = input(&json!({"bbox": AREA, "date_from": "2026-01-01"})).dump().unwrap();
    assert!(dump.as_object().unwrap().keys().all(|k| schema["properties"].get(k).is_some()), "{dump}");
}

// ---------- manifest ----------

#[test]
fn it_shares_geo_cdses_account_source_and_limit() {
    let (meta, cdse) = (adapter().meta().clone(), heimdall_adapter_geo_cdse::adapter().meta().clone());
    assert_eq!(
        (meta.name.as_str(), meta.config_from.as_deref()),
        ("geo_satellite_history", Some("geo_cdse"))
    );
    assert_eq!((&meta.source_key, &meta.config), (&cdse.source_key, &cdse.config));
    assert_eq!(meta.egress.default_route, cdse.egress.default_route);
    assert_eq!(format!("{:?}", meta.rate_limit), format!("{:?}", cdse.rate_limit));
    assert_eq!(
        meta.requires,
        ["HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID", "HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET"]
    );
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: draws through sh.dataspace.copernicus.eu; needs HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID and __CLIENT_SECRET, about 1 processing unit"]
async fn canary_draws_a_building_site_near_berlin_over_two_years() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .redirect(heimdall_adapter_sdk::reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut ctx = FakeContext::new(&adapter()).with_http(client.clone(), client);
    for key in ["client_id", "client_secret"] {
        let name = format!("HEIMDALL_ADAPTER__GEO_CDSE__{}", key.to_uppercase());
        ctx.config.insert(key.to_owned(), json!(std::env::var(name).unwrap()));
    }
    let site =
        json!({"latitude": 52.395, "longitude": 13.795, "date_from": "2019-06-01", "date_to": "2021-05-31"});
    let summary = run(&ctx, input(&site)).await.unwrap();
    println!("{}", summary.message);
    assert_eq!(ctx.results().len(), 4);
}
