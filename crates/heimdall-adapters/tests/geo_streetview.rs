//! `geo_streetview` (card A26, GEO-022) on headless Chromium: the contract tests of
//! `geo_streetview/test_adapter.py` against a stand-in viewer answering the viewer's URLs, and the
//! live canary. They live here because an adapter crate may not depend on `heimdall-browser` (see
//! `revimg_yandex.rs`).
#![allow(clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::testing::{CaptureCall, FakeContext};
use heimdall_adapter_sdk::{Adapter, AdapterError, ErrorClass, RunSummary};
use heimdall_adapters::geo_streetview::parse::{destination, distance_m};
use heimdall_adapters::geo_streetview::{GeoStreetView, StreetViewInput, adapter};
use heimdall_browser::testing::{FixtureBrowser, live_browser, try_fixture_browser};
use playwright_rs::protocol::{FulfillOptions, Route};
use regex::Regex;
use serde_json::{Map, Value, json};
use url::Url;

const START: (f64, f64) = (48.8580, 2.2940);
const CHALLENGE: &str = "<!doctype html><title>Sorry</title>\
    <form id='captcha-form'>Our systems have detected unusual traffic</form>";

fn page(name: &str) -> String {
    let dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../adapters/heimdall-adapter-geo-streetview/tests/fixtures/pages");
    std::fs::read_to_string(dir.join(name)).unwrap()
}

/// What stands before the viewer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    Nothing,
    /// The consent page, until its cookie is set.
    Consent,
    /// A challenge, until the operator has solved it.
    Challenge,
}

/// Panoramas every 10 m along a straight road east from [`START`]. A request gets the nearest one
/// within 30 m, as viewers snap to the road; `pano=` pins one.
struct Road {
    panos: Vec<(f64, f64)>,
    before: Before,
    solved: AtomicBool,
    requests: Mutex<Vec<String>>,
    viewer: String,
    consent: String,
}

fn pano_id(n: usize) -> String {
    format!("FixturePano{n:011}")
}

impl Road {
    fn new(count: usize, before: Before) -> Arc<Self> {
        #[allow(clippy::cast_precision_loss)] // small counts
        let panos = (0..count).map(|n| destination(START.0, START.1, 90.0, n as f64 * 10.0)).collect();
        Arc::new(Self {
            panos,
            before,
            solved: AtomicBool::new(false),
            requests: Mutex::default(),
            viewer: page("2026-12-18_viewer.html"),
            consent: page("2026-12-18_consent.html"),
        })
    }

    fn nearest(&self, lat: f64, lon: f64) -> Option<usize> {
        let far = |n: &usize| distance_m(lat, lon, self.panos[*n].0, self.panos[*n].1);
        (0..self.panos.len()).min_by(|a, b| far(a).total_cmp(&far(b))).filter(|n| far(n) <= 30.0)
    }

    fn answer(&self, url: &str, cookie: &str) -> String {
        self.requests.lock().unwrap().push(url.to_owned());
        match self.before {
            Before::Consent if !cookie.contains("CONSENT=") => return self.consent.clone(),
            Before::Challenge if !self.solved.load(Ordering::SeqCst) => return CHALLENGE.to_owned(),
            _ => {}
        }
        let query: HashMap<String, String> = Url::parse(url).unwrap().query_pairs().into_owned().collect();
        let number = |name: &str| query[name].parse::<f64>().unwrap();
        let (lat, lon) = query["viewpoint"].split_once(',').unwrap();
        let (lat, lon) = (lat.parse::<f64>().unwrap(), lon.parse::<f64>().unwrap());
        let pinned = query.get("pano").and_then(|id| (0..self.panos.len()).find(|n| pano_id(*n) == *id));
        let pano = pinned.or_else(|| self.nearest(lat, lon)).map(|n| {
            json!({"n": n, "id": pano_id(n), "date": "May 2019", "lat": self.panos[n].0, "lon": self.panos[n].1})
        });
        let view = json!({
            "lat": lat, "lon": lon, "heading": number("heading"), "pitch": number("pitch"),
            "fov": number("fov"), "pano": pano,
        });
        self.viewer.replace("/*VIEW*/null", &view.to_string())
    }

    async fn serve(self: &Arc<Self>, browser: &FixtureBrowser) {
        let road = self.clone();
        browser
            .page()
            .inner()
            .route("https://www.google.com/**", move |route: Route| {
                let road = road.clone();
                async move {
                    let request = route.request();
                    let headers = request.all_headers().await?;
                    let body = road.answer(&request.url(), headers.get("cookie").map_or("", String::as_str));
                    let options = FulfillOptions::builder()
                        .status(200)
                        .content_type("text/html")
                        .body_string(body)
                        .build();
                    route.fulfill(Some(options)).await
                }
            })
            .await
            .unwrap();
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn at_start() -> StreetViewInput {
    StreetViewInput::at(START.0, START.1)
}

/// One run against the road, with the operator solving (or not solving) a challenge.
async fn run(
    browser: &FixtureBrowser,
    road: &Arc<Road>,
    input: StreetViewInput,
    config: &[(&str, i64)],
    solves: bool,
) -> (FakeContext, Result<RunSummary, AdapterError>) {
    road.serve(browser).await;
    let adapter = GeoStreetView::without_pauses();
    let (operator, pw) = (road.clone(), browser.page().clone());
    let mut ctx = FakeContext::new(&adapter).with_page(browser.sdk_page()).with_handoff(move |_reason| {
        let (operator, pw) = (operator.clone(), pw.clone());
        async move {
            if solves {
                operator.solved.store(true, Ordering::SeqCst);
                let _ = pw.inner().reload(None).await;
            }
        }
        .boxed()
    });
    if !config.is_empty() {
        ctx = ctx.with_config(config.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect::<Map<_, _>>());
    }
    let outcome = adapter.run(&ctx, input).await;
    (ctx, outcome)
}

fn stops(views: &[Value]) -> Vec<i64> {
    views.iter().map(|v| v["stop"].as_i64().unwrap()).collect()
}

fn distinct(captures: &[CaptureCall]) -> usize {
    captures.iter().map(|c| c.sha256.clone()).collect::<HashSet<_>>().len()
}

#[tokio::test]
async fn geo022_a_view_is_one_evidence_item_with_what_was_asked_and_what_was_shown() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Nothing);
    // 8 m off the road: the viewer snaps to the panorama.
    let (lat, lon) = destination(START.0, START.1, 0.0, 8.0);
    let input = StreetViewInput {
        heading: 120.0,
        pitch: -5.0,
        zoom: 2.0,
        zoom_defaulted: false,
        ..StreetViewInput::at(lat, lon)
    };
    let (ctx, outcome) = run(&browser, &road, input, &[], true).await;
    let summary = outcome.unwrap();
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (1, 1, 1));
    let views = ctx.results();
    let [view] = views.as_slice() else { panic!("{} views", views.len()) };
    let captures = ctx.captures();
    let [shot] = captures.as_slice() else { panic!("{} captures", captures.len()) };
    assert_eq!(view["found"], true);
    assert_eq!(view["pano_id"], pano_id(0));
    assert_eq!(view["capture_date"], "2019-05");
    assert_eq!(view["contributed"], false);
    assert!((view["actual"]["lat"].as_f64().unwrap() - START.0).abs() < 1e-6);
    assert_eq!((&view["actual"]["heading"], &view["actual"]["pitch"]), (&json!(120.0), &json!(-5.0)));
    assert!((view["offset_m"].as_f64().unwrap() - 8.0).abs() <= 0.2);
    assert_eq!(view["fov"], 53.1);
    assert_eq!(view["evidence_sha256"], shot.sha256.as_str());
    assert_eq!(shot.options.mime.as_deref(), Some("image/jpeg"));
    let source_url = shot.options.source_url.as_deref().unwrap();
    assert_eq!(view["url"], source_url);
    assert!(source_url.contains(&format!("!1s{}", pano_id(0))));
    let record = Value::Object(shot.options.transform.clone().unwrap());
    assert_eq!(record["op"], "streetview");
    assert_eq!(record["pano_id"], view["pano_id"]);
    assert_eq!(
        record["requested"],
        json!({"lat": lat, "lon": lon, "heading": 120.0, "pitch": -5.0, "zoom": 2.0})
    );
    assert_eq!(record["actual"]["lat"], view["actual"]["lat"]);

    // The fixture's interface boxes are magenta: none is left in the picture.
    let image = image::load_from_memory(&ctx.blob(&shot.sha256).unwrap()).unwrap().to_rgb8();
    assert!(image.width() > 300 && image.height() > 200);
    assert!(!image.pixels().any(|p| p[0] > 200 && p[1] < 80 && p[2] > 200));
    browser.close().await;
}

#[tokio::test]
async fn geo022_a_walk_follows_the_road_and_sweeps_at_each_stop() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Nothing);
    let input = StreetViewInput { heading: 80.0, steps: 3, step_m: 20.0, sweep: 2, ..at_start() };
    let (ctx, outcome) = run(&browser, &road, input, &[], true).await;
    let summary = outcome.unwrap();
    let views = ctx.results();
    assert_eq!(stops(&views), [0, 0, 1, 1, 2, 2, 3, 3]);
    for (i, view) in views.iter().enumerate() {
        assert_eq!(view["requested"]["heading"], if i % 2 == 0 { 80.0 } else { 260.0 });
        assert_eq!(view["pano_id"], pano_id(i / 2 * 2)); // 20 m apart; sweeps stay put
    }
    assert_eq!((ctx.captures().len(), distinct(&ctx.captures())), (8, 8));
    // One rate-limit token per page loaded.
    assert_eq!((ctx.tokens(), road.requests().len()), (8, 8));
    assert_eq!((summary.message.as_str(), summary.evidence), ("8 views at 4 stops", 8));
    // Every request carries numbers only.
    let numbers_only = Regex::new(
        r"^https://www\.google\.com/maps/@\?api=1&map_action=pano(&pano=FixturePano\d{11})?&viewpoint=-?\d+\.\d+,-?\d+\.\d+&heading=\d+\.\d+&pitch=-?\d+\.\d+&fov=\d+\.\d+&hl=en$",
    )
    .unwrap();
    for url in road.requests() {
        assert!(numbers_only.is_match(&url), "{url}");
    }
    browser.close().await;
}

#[tokio::test]
async fn a_walk_never_passes_its_step_cap_or_its_page_budget() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let input = StreetViewInput { heading: 90.0, steps: 20, step_m: 10.0, ..at_start() };
    let road = Road::new(40, Before::Nothing);
    let (ctx, outcome) =
        run(&browser, &road, input.clone(), &[("max_steps", 2), ("max_loads", 40)], true).await;
    outcome.unwrap();
    assert_eq!(stops(&ctx.results()), [0, 1, 2]); // the adapter's cap wins over the input
    browser.close().await;

    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Nothing);
    let input = StreetViewInput { sweep: 4, ..input };
    let (ctx, outcome) = run(&browser, &road, input, &[("max_steps", 12), ("max_loads", 6)], true).await;
    assert_eq!((road.requests().len(), ctx.tokens()), (6, 6));
    assert!(outcome.unwrap().message.contains("limit of 6 views"));
    browser.close().await;
}

#[tokio::test]
async fn a_walk_stops_where_the_road_ends() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(3, Before::Nothing); // 20 m of road
    let input = StreetViewInput { heading: 90.0, steps: 10, step_m: 10.0, ..at_start() };
    let (ctx, outcome) = run(&browser, &road, input, &[], true).await;
    let views = ctx.results();
    for (n, view) in views.iter().enumerate().take(3) {
        assert_eq!(view["pano_id"], pano_id(n));
    }
    // Two tries past the end, then stop; looking at the last place again adds nothing new.
    assert_eq!(stops(&views).into_iter().max(), Some(3));
    assert_eq!(road.requests().len(), 5);
    assert_eq!(distinct(&ctx.captures()), 3);
    assert!(outcome.unwrap().message.contains("the road ended after 2 steps"));
    browser.close().await;
}

#[tokio::test]
async fn geo022_a_spot_without_a_panorama_is_a_result_without_evidence() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Nothing);
    let (lat, lon) = destination(START.0, START.1, 0.0, 500.0);
    let input = StreetViewInput { steps: 3, sweep: 4, ..StreetViewInput::at(lat, lon) };
    let (ctx, outcome) = run(&browser, &road, input, &[], true).await;
    let summary = outcome.unwrap();
    let views = ctx.results();
    let [view] = views.as_slice() else { panic!("{} views", views.len()) };
    assert_eq!(view["found"], false);
    assert!(view["pano_id"].is_null() && view["evidence_sha256"].is_null());
    // No walk, no sweep.
    assert_eq!((ctx.captures().len(), summary.evidence, ctx.tokens()), (0, 0, 1));
    assert_eq!(summary.message, "no panorama here; no panorama to walk from");
    browser.close().await;
}

#[tokio::test]
async fn geo022_a_consent_page_is_dismissed_and_the_view_goes_on() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Consent);
    let (ctx, outcome) = run(&browser, &road, at_start(), &[], true).await;
    assert_eq!(outcome.unwrap().evidence, 1);
    assert_eq!(ctx.results()[0]["found"], true);
    assert!(ctx.handoffs().is_empty());
    browser.close().await;
}

#[tokio::test]
async fn ui003_a_challenge_is_handed_to_the_operator() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Challenge);
    let (ctx, outcome) = run(&browser, &road, at_start(), &[], true).await;
    assert_eq!(outcome.unwrap().evidence, 1);
    assert_eq!(ctx.handoffs().len(), 1);
    assert!(ctx.handoffs()[0].contains("Challenge on"));
    assert_eq!(ctx.results()[0]["found"], true);
    browser.close().await;
}

#[tokio::test]
async fn a_challenge_that_stays_fails_the_run() {
    let Some(browser) = try_fixture_browser(true).await else { return };
    let road = Road::new(40, Before::Challenge);
    let (_ctx, outcome) = run(&browser, &road, at_start(), &[], false).await;
    assert_eq!(outcome.unwrap_err().class, ErrorClass::ChallengeRequired);
    browser.close().await;
}

/// The live canary (08 §5), on a Paris side street: a panorama within 50 m with an id and a capture
/// date, and a one-step walk that reaches a second panorama. The screenshots (and one of where the
/// run stopped) are kept in a temporary directory, printed in the message, for the broken-adapter
/// runbook (10 §5): check there that the interface is hidden.
#[tokio::test]
#[ignore = "live: google.com/maps"]
async fn canary_a_view_and_a_short_walk_on_a_paris_side_street() {
    let dir = tempfile::tempdir().unwrap().keep();
    let kept = dir.display();
    let session = live_browser(&dir.join("profile"), false).await.unwrap();
    let adapter = adapter();
    let ctx = FakeContext::new(&adapter).with_page(Arc::new(session.playwright_page().clone()));
    let input = StreetViewInput { heading: 315.0, steps: 1, ..StreetViewInput::at(48.84236, 2.30060) };
    let outcome = adapter.run(&ctx, input).await;
    let shot = session.playwright_page().screenshot_png().await;
    session.close().await;
    if let Ok(png) = shot {
        std::fs::write(dir.join("stopped.png"), png).unwrap();
    }
    for (n, capture) in ctx.captures().iter().enumerate() {
        std::fs::write(dir.join(format!("view{n}.jpg")), ctx.blob(&capture.sha256).unwrap()).unwrap();
    }
    outcome.unwrap_or_else(|e| panic!("{e}; see {kept}"));
    let views = ctx.results();
    let first = &views[0];
    assert!(first["found"] == true && first["pano_id"].is_string(), "no panorama; see {kept}");
    assert!(first["offset_m"].as_f64().unwrap() < 50.0);
    assert!((first["actual"]["heading"].as_f64().unwrap() - 315.0).abs() <= 1.0);
    let date = first["capture_date"].as_str().unwrap_or_default();
    assert!(
        Regex::new(r"^(19|20)\d\d-(0[1-9]|1[0-2])$").unwrap().is_match(date),
        "date {date:?}; see {kept}"
    );
    let panos: HashSet<&str> = views.iter().filter_map(|v| v["pano_id"].as_str()).collect();
    assert_eq!(panos.len(), 2, "the walk did not move; see {kept}");
}
