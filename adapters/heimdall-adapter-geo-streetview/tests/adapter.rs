//! The reference's tests (`geo_streetview/test_adapter.py`, 04 §8, 08 §2, GEO-022): pure address and
//! geometry helpers, and contract tests against the stand-in viewer (tests/common). The reference
//! drives a real Chromium on a fixture page; an adapter crate can't reach `heimdall-browser`, so the
//! stand-in answers the page calls instead, and the live canary stays with the browser runtime's.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::{Scenario, StandIn, road};
use heimdall_adapter_geo_streetview::parse::{
    bearing_deg, capture_date, destination, distance_m, fov_for_zoom, google_state, sweep_headings, turn_deg,
    view_url,
};
use heimdall_adapter_geo_streetview::{
    GeoStreetView, KEEP_ONLY_PICTURE, Source, StreetViewInput, ViewKind, Viewer, selectors,
};
use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, RunContext, RunSummary};
use serde_json::{Map, Value, json};

const START: (f64, f64) = common::START;

fn google() -> Viewer {
    Viewer::of(selectors().unwrap(), Source::Google).unwrap()
}

// ---- parse ----

const PANO_URL: &str = "https://www.google.com/maps/@48.8583946,2.3400275,33a,53.1y,200h,100t/data=!3m7!1e1!3m5!1s9lllHbMj-DP8Np1lJIEKiA!2e0!6shttps:%2F%2Fstreetviewpixels-pa.clients6.google.com%2Fv1%2Fthumbnail%3Fcb_client%3Dmaps_sv.tactile%26w%3D900%26h%3D600%26pitch%3D-10%26panoid%3D9lllHbMj-DP8Np1lJIEKiA%26yaw%3D200!7i13312!8i6656?hl=en&entry=ttu";
const SPHERE_URL: &str = "https://www.google.com/maps/@48.85755,2.29535,0a,90y,315h,90t/data=!3m7!1e1!3m5!1sCIHM0ogKEICAgIC419qrhgE!2e10!6shttps:%2F%2Flh3.googleusercontent.com%2Fgpms-cs-s%2Fx";
const NO_PANO_URL: &str = "https://www.google.com/maps/@47.5,-35,0a,90y,90h,90t/data=!3m3!1e1!3m1!6shttps:%2F%2Fstreetviewpixels-pa.clients6.google.com%2Fv1%2Fthumbnail%3Fpitch%3D0%26panoid%26yaw%3D90?hl=en&entry=ttu";

#[test]
fn geo022_reads_panorama_id_position_and_camera_from_the_address() {
    let state = google_state(PANO_URL);
    assert_eq!(state.kind, ViewKind::Pano);
    assert_eq!(state.pano_id.as_deref(), Some("9lllHbMj-DP8Np1lJIEKiA"));
    assert!(!state.contributed);
    assert_eq!((state.lat, state.lon), (Some(48.858_394_6), Some(2.340_027_5)));
    assert_eq!((state.heading, state.pitch, state.fov), (Some(200.0), Some(10.0), Some(53.1)));
    let sphere = google_state(SPHERE_URL); // a visitor's photo sphere
    assert_eq!(sphere.kind, ViewKind::Pano);
    assert_eq!(sphere.pano_id.as_deref(), Some("CIHM0ogKEICAgIC419qrhgE"));
    assert!(sphere.contributed);
    // A place page in front of the camera part, and a level, north-facing view without h and t.
    let place = google_state(
        "https://www.google.com/maps/place/X/@-33.1,151.2,3a,90y/data=!3m4!1e1!3m2!1sabcdefgh_-12!2e0",
    );
    assert_eq!(
        (place.kind, place.lat, place.heading, place.pitch),
        (ViewKind::Pano, Some(-33.1), Some(0.0), Some(0.0))
    );
}

#[test]
fn the_plain_map_and_unsettled_addresses_are_not_panoramas() {
    assert_eq!(google_state(NO_PANO_URL).kind, ViewKind::None);
    assert_eq!(google_state("https://www.google.com/maps/@48.85,2.29,17z?entry=ttu").kind, ViewKind::None);
    assert_eq!(
        google_state("https://www.google.com/maps/@48.85,2.29,1500m/data=!3m1!1e3").kind,
        ViewKind::None
    );
    assert_eq!(
        google_state("https://www.google.com/maps/@?api=1&map_action=pano&viewpoint=48.85,2.29").kind,
        ViewKind::Other
    );
    assert_eq!(google_state("https://consent.google.com/m?continue=x").kind, ViewKind::Other);
}

fn query(url: &str) -> Vec<(String, String)> {
    url.split_once('?')
        .unwrap()
        .1
        .split('&')
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap();
            (k.to_owned(), v.to_owned())
        })
        .collect()
}

#[test]
fn addresses_are_built_from_numbers() {
    let g = google();
    let url = view_url(&g.url, (48.858, 2.294, 271.456, -10.0), 53.13, None).unwrap();
    let pairs: Vec<(String, String)> = [
        ("api", "1"),
        ("map_action", "pano"),
        ("viewpoint", "48.8580000,2.2940000"),
        ("heading", "271.46"),
        ("pitch", "-10.00"),
        ("fov", "53.1"),
        ("hl", "en"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    assert_eq!(query(&url), pairs);
    let pinned = view_url(&g.pano_url, (1.0, 2.0, 3.0, 4.0), 90.0, Some("AbCdEfGhIjKlMnOpQrStUv")).unwrap();
    assert!(query(&pinned).contains(&("pano".to_owned(), "AbCdEfGhIjKlMnOpQrStUv".to_owned())));
    let refused = view_url(&g.pano_url, (1.0, 2.0, 3.0, 4.0), 90.0, Some("x&q=secret words")).unwrap_err();
    assert!(refused.message.contains("panorama id"));
}

#[test]
fn capture_dates() {
    let date = |t: &str| capture_date(Some(t), false);
    assert_eq!(date("Image capture: Jul 2014 \u{a9} 2026 Google Global Terms").as_deref(), Some("2014-07"));
    assert_eq!(date("Seine\nGoogle Street View\nJul 2014").as_deref(), Some("2014-07"));
    assert_eq!(date("Street View - Sept. 2022").as_deref(), Some("2022-09"));
    assert_eq!(date("Paris\nNov 2023\nSee more dates").as_deref(), Some("2023-11"));
    assert_eq!(capture_date(Some("Paris\nNov 2023"), true), None);
    assert_eq!(date("\u{a9} 2026 Google"), None);
    assert_eq!(capture_date(None, false), None);
}

#[test]
fn zoom_sweep_and_walk_geometry() {
    assert!((fov_for_zoom(1.0) - 90.0).abs() < 1e-9);
    assert!((fov_for_zoom(2.0) - 53.13).abs() < 0.01);
    assert!((fov_for_zoom(8.0) - 14.25).abs() < 0.01);
    assert_eq!(sweep_headings(350.0, 4), vec![350.0, 80.0, 170.0, 260.0]);
    assert_eq!(sweep_headings(10.0, 1), vec![10.0]);
    let (lat, lon) = destination(START.0, START.1, 90.0, 100.0);
    assert!((distance_m(START.0, START.1, lat, lon) - 100.0).abs() < 0.01);
    assert!((bearing_deg(START.0, START.1, lat, lon) - 90.0).abs() < 0.01);
    assert_eq!(turn_deg(350.0, 10.0), 20.0);
    assert_eq!(turn_deg(90.0, 270.0), 180.0);
}

#[test]
fn geo022_inputs_are_numbers_and_a_closed_choice_only() {
    let schema = StreetViewInput::json_schema();
    for (name, prop) in schema["properties"].as_object().unwrap() {
        let options =
            prop.get("anyOf").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![prop.clone()]);
        if name == "source" {
            assert_eq!(prop["const"], "google");
        } else {
            for option in options {
                assert!(["number", "integer", "null"].contains(&option["type"].as_str().unwrap()), "{name}");
            }
        }
    }
    assert!(StreetViewInput::validate(&json!({"lat": 91, "lon": 0})).is_err());
    assert!(StreetViewInput::validate(&json!({"lat": 0, "lon": 0, "steps": 21})).is_err());
    assert!(
        StreetViewInput::validate(&json!({"lat": 0, "lon": 0, "source": "https://example.org/"})).is_err()
    );
}

// ---- contract: the adapter against the stand-in viewer ----

struct Run {
    ctx: FakeContext,
    page: Arc<StandIn>,
    outcome: Result<RunSummary, heimdall_adapter_sdk::AdapterError>,
}

impl Run {
    fn views(&self) -> Vec<Value> {
        self.ctx.results()
    }
    fn summary(&self) -> &RunSummary {
        self.outcome.as_ref().unwrap()
    }
}

fn input(raw: Value) -> StreetViewInput {
    StreetViewInput::validate(&raw).unwrap()
}

async fn run(sc: Scenario, panos: Vec<common::Pano>, inp: StreetViewInput, config: Option<Value>) -> Run {
    let page = StandIn::new(sc, panos);
    let operator = Arc::clone(&page);
    let mut ctx = FakeContext::new(&heimdall_adapter_geo_streetview::adapter())
        .with_browser(FakeBrowser {
            page: page.clone(),
            profile: "geo_streetview/0".to_owned(),
            browser_version: Some("chromium 140.0.7339.16".to_owned()),
        })
        .with_handoff(move |_| {
            operator.operator();
            Box::pin(async {})
        });
    if let Some(config) = config {
        ctx = ctx.with_config(config.as_object().cloned().unwrap_or_else(Map::new));
    }
    page.cancel.set(ctx.cancelled().clone()).ok();
    let outcome = GeoStreetView::without_pauses().run(&ctx, inp).await;
    Run { ctx, page, outcome }
}

fn at() -> Value {
    json!({"lat": START.0, "lon": START.1})
}

fn with(extra: Value) -> Value {
    let mut base = at();
    base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    base
}

#[tokio::test(start_paused = true)]
async fn geo022_a_view_is_one_evidence_item_with_what_was_asked_and_what_was_shown() {
    let (lat, lon) = destination(START.0, START.1, 0.0, 8.0); // 8 m off the road: the viewer snaps
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(json!({"lat": lat, "lon": lon, "heading": 120, "pitch": -5, "zoom": 2})),
        None,
    )
    .await;
    let views = r.views();
    let captures = r.ctx.captures();
    assert_eq!((views.len(), captures.len()), (1, 1));
    assert_eq!((r.summary().results, r.summary().evidence, r.ctx.tokens()), (1, 1, 1));
    let view = &views[0];
    assert_eq!(view["found"], true);
    assert_eq!(view["pano_id"], "FixturePano00000000000");
    assert_eq!(view["capture_date"], "2019-05");
    assert_eq!(
        (view["requested"]["lat"].as_f64(), view["requested"]["heading"].as_f64()),
        (Some(lat), Some(120.0))
    );
    assert_eq!((view["zoom"].as_f64(), view["contributed"].as_bool()), (Some(2.0), Some(false)));
    assert!((view["actual"]["lat"].as_f64().unwrap() - START.0).abs() < 1e-6);
    assert_eq!(
        (view["actual"]["heading"].as_f64(), view["actual"]["pitch"].as_f64()),
        (Some(120.0), Some(-5.0))
    );
    assert!((view["offset_m"].as_f64().unwrap() - 8.0).abs() < 0.2);
    assert!((view["fov"].as_f64().unwrap() - 53.1).abs() < 1e-9);
    let shot = &captures[0];
    assert_eq!(view["evidence_sha256"], shot.sha256);
    assert_eq!(shot.options.mime.as_deref(), Some("image/jpeg"));
    assert_eq!(shot.options.source_url.as_deref(), view["url"].as_str());
    assert!(shot.options.source_url.as_deref().unwrap().contains("!1sFixturePano00000000000"));
    let record = shot.options.transform.as_ref().unwrap();
    assert_eq!((record["op"].as_str(), record["source"].as_str()), (Some("streetview"), Some("google")));
    assert_eq!((&record["pano_id"], record["capture_date"].as_str()), (&view["pano_id"], Some("2019-05")));
    assert_eq!(
        record["requested"],
        json!({"lat": lat, "lon": lon, "heading": 120.0, "pitch": -5.0, "zoom": 2.0})
    );
    assert_eq!(record["actual"]["lat"], view["actual"]["lat"]);
    assert!(record["browser"].as_str().unwrap().starts_with("chromium "));
}

#[tokio::test(start_paused = true)]
async fn the_interface_is_hidden_before_every_screenshot() {
    let r = run(Scenario::default(), road(40, 10.0, 90.0), input(at()), None).await;
    let trace = r.page.trace();
    let shots: Vec<usize> =
        trace.iter().enumerate().filter(|(_, t)| t.starts_with("screenshot")).map(|(i, _)| i).collect();
    assert!(!shots.is_empty());
    let script = &heimdall_core::canonical::sha256_hex(KEEP_ONLY_PICTURE)[..16];
    for i in shots {
        assert_eq!(trace[i - 1], format!("evaluate {script} [\"canvas\", []]"));
    }
}

#[tokio::test(start_paused = true)]
async fn geo022_a_walk_follows_the_road_and_sweeps_at_each_stop() {
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(with(json!({"heading": 80, "steps": 3, "step_m": 20, "sweep": 2}))),
        None,
    )
    .await;
    let got = r.views();
    let stops: Vec<(i64, f64)> = got
        .iter()
        .map(|v| (v["stop"].as_i64().unwrap(), v["requested"]["heading"].as_f64().unwrap()))
        .collect();
    let want: Vec<(i64, f64)> = (0..4).flat_map(|s| [(s, 80.0), (s, 260.0)]).collect();
    assert_eq!(stops, want);
    let firsts: Vec<&str> = got.iter().step_by(2).map(|v| v["pano_id"].as_str().unwrap()).collect();
    assert_eq!(
        firsts,
        [
            "FixturePano00000000000",
            "FixturePano00000000002",
            "FixturePano00000000004",
            "FixturePano00000000006"
        ]
    );
    for pair in got.chunks(2) {
        assert_eq!(pair[0]["pano_id"], pair[1]["pano_id"]); // sweeps stay put
    }
    let captures = r.ctx.captures();
    let unique: std::collections::HashSet<_> = captures.iter().map(|c| c.sha256.clone()).collect();
    assert_eq!((captures.len(), unique.len()), (8, 8));
    assert_eq!((r.ctx.tokens(), r.page.requests().len()), (8, 8)); // one token per page loaded
    assert_eq!(r.summary().message, "8 views at 4 stops");
    assert_eq!(r.summary().evidence, 8);
}

#[tokio::test(start_paused = true)]
async fn a_walk_never_passes_its_step_cap() {
    let inp = with(json!({"heading": 90, "steps": 20, "step_m": 10}));
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(inp.clone()),
        Some(json!({"max_steps": 2, "max_loads": 40})),
    )
    .await;
    let stops: Vec<i64> = r.views().iter().map(|v| v["stop"].as_i64().unwrap()).collect();
    assert_eq!(stops, [0, 1, 2]); // the adapter's cap wins over the input

    let mut swept = inp;
    swept["sweep"] = json!(4);
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(swept),
        Some(json!({"max_steps": 12, "max_loads": 6})),
    )
    .await;
    assert_eq!((r.page.requests().len(), r.ctx.tokens()), (6, 6)); // the run's page budget holds too
    assert!(r.summary().message.contains("limit of 6 views"));
}

#[tokio::test(start_paused = true)]
async fn a_walk_stops_where_the_road_ends() {
    let r = run(
        Scenario::default(),
        road(3, 10.0, 90.0),
        input(with(json!({"heading": 90, "steps": 10, "step_m": 10}))),
        None,
    )
    .await;
    let got = r.views();
    let early: Vec<&str> = got
        .iter()
        .filter(|v| v["stop"].as_i64() <= Some(2))
        .take(3)
        .map(|v| v["pano_id"].as_str().unwrap())
        .collect();
    assert_eq!(early, ["FixturePano00000000000", "FixturePano00000000001", "FixturePano00000000002"]);
    assert_eq!(got.iter().map(|v| v["stop"].as_i64().unwrap()).max(), Some(3));
    assert_eq!(r.page.requests().len(), 5); // two tries past the end, then stop
    assert!(r.summary().message.contains("the road ended after 2 steps"));
    let unique: std::collections::HashSet<_> = r.ctx.captures().iter().map(|c| c.sha256.clone()).collect();
    assert_eq!(unique.len(), 3); // looking at the last place again adds nothing new
}

#[tokio::test(start_paused = true)]
async fn geo022_a_spot_without_a_panorama_is_a_result_without_evidence() {
    let (lat, lon) = destination(START.0, START.1, 0.0, 500.0);
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(json!({"lat": lat, "lon": lon, "steps": 3, "sweep": 4})),
        None,
    )
    .await;
    let views = r.views();
    assert_eq!(views.len(), 1);
    assert_eq!(
        (views[0]["found"].as_bool(), &views[0]["pano_id"], &views[0]["evidence_sha256"]),
        (Some(false), &Value::Null, &Value::Null)
    );
    assert!(r.ctx.captures().is_empty());
    assert_eq!((r.summary().evidence, r.ctx.tokens()), (0, 1)); // no walk, no sweep
    assert_eq!(r.summary().message, "no panorama here; no panorama to walk from");
}

#[tokio::test(start_paused = true)]
async fn geo022_a_consent_page_is_dismissed_and_the_view_goes_on() {
    let sc = Scenario { consent_at: Some(1), ..Scenario::default() };
    let r = run(sc, road(40, 10.0, 90.0), input(at()), None).await;
    assert_eq!(r.summary().evidence, 1);
    assert_eq!(r.views()[0]["found"], true);
    assert!(r.ctx.handoffs().is_empty());
    assert!(r.ctx.log_lines().iter().any(|(_, event, _)| event == "browser.consent_dismissed"));
}

#[tokio::test(start_paused = true)]
async fn ui003_a_challenge_is_handed_to_the_operator() {
    let sc = Scenario { challenge_at: Some(1), ..Scenario::default() };
    let r = run(sc, road(40, 10.0, 90.0), input(at()), None).await;
    let handoffs = r.ctx.handoffs();
    assert_eq!(handoffs.len(), 1);
    assert!(handoffs[0].contains("Challenge on"));
    assert_eq!(r.summary().evidence, 1);
    assert_eq!(r.views()[0]["found"], true);
}

#[tokio::test(start_paused = true)]
async fn a_challenge_that_stays_fails_the_run() {
    let sc = Scenario { challenge_at: Some(1), operator: "nothing".to_owned(), ..Scenario::default() };
    let r = run(sc, road(40, 10.0, 90.0), input(at()), None).await;
    assert_eq!(r.outcome.unwrap_err().class, ErrorClass::ChallengeRequired);
}

#[tokio::test(start_paused = true)]
async fn geo022_every_request_carries_numbers_only() {
    let r = run(
        Scenario::default(),
        road(40, 10.0, 90.0),
        input(with(json!({"heading": 45, "pitch": 10, "zoom": 3, "steps": 1, "sweep": 3}))),
        None,
    )
    .await;
    let numbers_only = regex::Regex::new(
        r"^https://www\.google\.com/maps/@\?api=1&map_action=pano(&pano=FixturePano\d{11})?&viewpoint=-?\d+\.\d+,-?\d+\.\d+&heading=\d+\.\d+&pitch=-?\d+\.\d+&fov=\d+\.\d+&hl=en$",
    )
    .unwrap();
    let requests = r.page.requests();
    assert_eq!(requests.len(), 6);
    assert!(requests.iter().all(|u| numbers_only.is_match(u)), "{requests:?}");
}

#[test]
fn the_selectors_match_their_lock() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(heimdall_adapter_sdk::browser_kit::check_lock(dir).unwrap(), None);
}
