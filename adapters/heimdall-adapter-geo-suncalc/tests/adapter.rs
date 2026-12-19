//! The Python adapter's tests (`geo_suncalc/test_adapter.py`) redone on the SDK's `FakeContext`:
//! golden positions against NREL SPA, shadow times, latitudes, constraints the solver accepts, no
//! network, refused inputs.
#![allow(clippy::unwrap_used, clippy::float_cmp)]

use heimdall_adapter_geo_suncalc::{Mode, SunInput, SunResult, adapter, calc, py, solar, solar_noon};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass};
use heimdall_geoint_types::constraint::Constraint;
use heimdall_geoint_types::datetime::PyDateTime;
use serde_json::{Value, json};

const MINUTE: i64 = py::US_PER_MINUTE;

fn golden() -> Vec<Value> {
    let text =
        std::fs::read_to_string(format!("{}/tests/fixtures/golden_spa.json", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["cases"].as_array().unwrap().clone()
}

fn t(text: &str) -> i64 {
    calc::utc_of(&PyDateTime::parse(text).unwrap()).unwrap()
}

fn input(raw: Value) -> SunInput {
    SunInput::validate(&raw).unwrap()
}

async fn try_run(inp: SunInput) -> Result<Value, AdapterError> {
    let ctx = FakeContext::new(&adapter());
    adapter().run(&ctx, inp).await?;
    let results = ctx.results();
    assert_eq!(results.len(), 1);
    let res = results[0].clone();
    // Every constraint is one the solver accepts.
    for c in res["constraints"].as_array().unwrap() {
        serde_json::from_value::<Constraint>(c.clone()).unwrap();
    }
    Ok(res)
}

async fn run(raw: Value) -> Value {
    try_run(input(raw)).await.unwrap()
}

fn time_of(v: &Value) -> i64 {
    t(v.as_str().unwrap())
}

/// A synthetic shadow: (bearing, length / height) for the sun at `t`.
fn shadow(lat: f64, lon: f64, at: i64) -> (f64, f64) {
    let p = solar::sun_position(lat, lon, at);
    (py::modulo(p.azimuth_deg + 180.0, 360.0), 1.0 / py::radians(p.elevation_deg).tan())
}

fn layer<'a>(res: &'a Value, name: &str) -> Vec<&'a Value> {
    res["geojson"]["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["properties"]["layer"] == name)
        .collect()
}

fn bands(res: &Value) -> Vec<(f64, f64)> {
    res["latitude_bands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b[0].as_f64().unwrap(), b[1].as_f64().unwrap()))
        .collect()
}

#[test]
fn geo016_golden_cases_cover_hemispheres_seasons_and_the_date_line() {
    let cases = golden();
    assert!(cases.len() >= 10);
    assert!(cases.iter().any(|c| c["latitude"].as_f64().unwrap() < 0.0));
    assert!(cases.iter().any(|c| c["latitude"].as_f64().unwrap() > 0.0));
    assert!(cases.iter().any(|c| c["longitude"].as_f64().unwrap().abs() > 170.0));
    let months: Vec<u8> = cases
        .iter()
        .map(|c| u8::from(PyDateTime::parse(c["time"].as_str().unwrap()).unwrap().local.month()))
        .collect();
    for m in [3, 6, 9, 12] {
        assert!(months.contains(&m), "month {m}");
    }
}

#[tokio::test]
async fn geo016_position_matches_spa_within_half_a_degree() {
    for case in golden() {
        let res = run(json!({
            "mode": "position", "latitude": case["latitude"], "longitude": case["longitude"], "time": case["time"],
        }))
        .await;
        let p = &res["position"];
        let elevation = case["elevation_deg"].as_f64().unwrap();
        assert!((p["elevation_deg"].as_f64().unwrap() - elevation).abs() <= 0.5, "{}", case["name"]);
        if elevation < 85.0 {
            let az = case["azimuth_deg"].as_f64().unwrap();
            assert!(solar::angle_diff(p["azimuth_deg"].as_f64().unwrap(), az) <= 0.5, "{}", case["name"]);
        }
    }
}

#[test]
fn geo016_spa_paper_published_example() {
    // Reda & Andreas (2004), NREL/TP-560-34302, Table A5.1: Golden, Colorado, 2003-10-17 12:30:30 -7h,
    // topocentric zenith 50.11162 deg, azimuth 194.34024 deg.
    let p = solar::sun_position(39.742476, -105.1786, t("2003-10-17T12:30:30-07:00"));
    assert!(((90.0 - p.elevation_deg) - 50.11162).abs() <= 0.5);
    assert!(solar::angle_diff(p.azimuth_deg, 194.34024) <= 0.5);
}

#[tokio::test]
async fn geo016_position_draws_the_azimuth_line_and_returns_a_sun_constraint() {
    let res = run(
        json!({"mode": "position", "latitude": 48.8584, "longitude": 2.2945, "time": "2025-06-21T15:00:00Z"}),
    )
    .await;
    let pos = &res["position"];
    let constraints = res["constraints"].as_array().unwrap();
    assert_eq!(constraints.len(), 1);
    let sun = &constraints[0];
    assert_eq!(sun["kind"], "sun");
    assert_eq!(sun["value"]["azimuth_deg"], pos["azimuth_deg"]);
    assert_eq!(sun["value"]["time_from"], "2025-06-21T15:00:00Z");
    assert_eq!(sun["value"]["time_to"], "2025-06-21T15:00:00Z");
    let lines = layer(&res, "sun_azimuth");
    assert_eq!(lines.len(), 1);
    let c = &lines[0]["geometry"]["coordinates"];
    let (lon0, lat0, lon1, lat1) = (
        c[0][0].as_f64().unwrap(),
        c[0][1].as_f64().unwrap(),
        c[1][0].as_f64().unwrap(),
        c[1][1].as_f64().unwrap(),
    );
    let r = py::radians;
    let bearing = py::degrees(
        (r(lon1 - lon0).sin() * r(lat1).cos())
            .atan2(r(lat0).cos() * r(lat1).sin() - r(lat0).sin() * r(lat1).cos() * r(lon1 - lon0).cos()),
    );
    assert!(solar::angle_diff(py::modulo(bearing, 360.0), pos["azimuth_deg"].as_f64().unwrap()) < 0.1);
    assert!(pos["shadow_ratio"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn geo016_position_at_night_has_no_constraint() {
    let res =
        run(json!({"mode": "position", "latitude": 51.5, "longitude": 0.0, "time": "2025-01-01T00:00:00Z"}))
            .await;
    assert!(res["position"]["elevation_deg"].as_f64().unwrap() < 0.0);
    assert_eq!(res["position"]["shadow_ratio"], Value::Null);
    assert_eq!(res["constraints"], json!([]));
}

#[tokio::test]
async fn geo016_synthetic_shadow_time_is_recovered_within_ten_minutes() {
    for (lat, lon, at) in [
        (48.8584, 2.2945, "2025-06-21T15:07:00Z"), // Paris, summer afternoon
        (-33.8568, 151.2153, "2025-01-15T22:41:00Z"), // Sydney, southern summer morning
        (1.8721, -157.4278, "2025-07-31T20:23:00Z"), // Kiritimati, UTC+14
        (64.1466, -21.9426, "2025-12-21T13:52:00Z"), // Reykjavik, low winter sun
    ] {
        let at = t(at);
        let (bearing, ratio) = shadow(lat, lon, at);
        let day = py::US_PER_DAY;
        let res = run(json!({
            "mode": "times", "latitude": lat, "longitude": lon,
            "time_from": py::isoformat(at - day), "time_to": py::isoformat(at + day),
            "shadow_bearing_deg": py::round_int(bearing).rem_euclid(360),
            "shadow_ratio": py::round(ratio, 2), "ratio_tolerance": 0.05,
        }))
        .await;
        let windows = res["windows"].as_array().unwrap();
        let best = windows.iter().min_by_key(|w| (time_of(&w["best"]["time"]) - at).abs()).unwrap();
        assert!((time_of(&best["best"]["time"]) - at).abs() <= 10 * MINUTE);
        assert!(time_of(&best["time_from"]) <= at && at <= time_of(&best["time_to"]) + MINUTE);
        // Three days hold at most one matching window each: the sun repeats daily, not hourly.
        let total = res["windows_total"].as_i64().unwrap();
        assert!((1..=3).contains(&total));
        let sun: Vec<&Value> = res["constraints"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "sun" && c["value"]["time_from"] == best["time_from"])
            .collect();
        assert_eq!(sun.len(), 1);
        let expected = py::modulo((py::round_int(bearing) + 180) as f64, 360.0);
        assert!(solar::angle_diff(sun[0]["value"]["azimuth_deg"].as_f64().unwrap(), expected) < 1e-6);
        assert_eq!(layer(&res, "sun_azimuth").len(), windows.len());
    }
}

#[tokio::test]
async fn geo016_times_accepts_local_offsets_across_the_date_line() {
    // Same local morning on both sides of the date line; the windows come back in UTC.
    for (lat, lon, offset) in [(-18.1416, 178.4419, "+12:00"), (-13.8333, -171.7667, "+13:00")] {
        let local = t(&format!("2026-04-10T08:30:00{offset}"));
        let (bearing, ratio) = shadow(lat, lon, local);
        let res = run(json!({
            "mode": "times", "latitude": lat, "longitude": lon,
            "time_from": format!("2026-04-10T00:00:00{offset}"), "time_to": format!("2026-04-10T23:59:00{offset}"),
            "shadow_bearing_deg": bearing, "shadow_ratio": ratio,
        }))
        .await;
        let windows = res["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        let best = windows[0]["best"]["time"].as_str().unwrap();
        assert!((t(best) - local).abs() <= 2 * MINUTE);
        assert!(best.ends_with('Z'));
    }
}

#[tokio::test]
async fn geo016_times_with_only_a_ratio_finds_morning_and_afternoon() {
    let at = t("2025-03-20T09:00:00Z");
    let (_, ratio) = shadow(51.5007, -0.1246, at);
    let res = run(json!({
        "mode": "times", "latitude": 51.5007, "longitude": -0.1246,
        "time_from": "2025-03-20T00:00:00Z", "time_to": "2025-03-20T23:59:00Z", "shadow_ratio": ratio,
    }))
    .await;
    let windows = res["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert!((time_of(&windows[0]["best"]["time"]) - at).abs() <= 10 * MINUTE);
    let pm = PyDateTime::parse(windows[1]["best"]["time"].as_str().unwrap()).unwrap();
    assert!(pm.local.hour() >= 13);
}

#[tokio::test]
async fn geo016_latitudes_along_a_meridian() {
    let (_, ratio) = shadow(48.8584, 2.2945, t("2025-09-01T11:00:00Z"));
    let res = run(json!({
        "mode": "latitudes", "longitude": 2.2945, "time": "2025-09-01T11:00:00Z",
        "shadow_ratio": ratio, "ratio_tolerance": 0.02,
    }))
    .await;
    let found = bands(&res);
    assert!(found.iter().any(|(lo, hi)| *lo <= 48.8584 && 48.8584 <= *hi));
    assert!(found.iter().all(|(lo, hi)| hi - lo < 5.0));
    let kinds: Vec<&Value> = res["constraints"].as_array().unwrap().iter().map(|c| &c["kind"]).collect();
    assert_eq!(kinds, vec![&json!("lat_band"); found.len()]);
}

#[tokio::test]
async fn geo016_latitudes_at_local_noon_gives_both_sides_of_the_sun() {
    let (lat, lon) = (-33.9249, 18.4241);
    let day = time::macros::date!(2024 - 06 - 21);
    let noon = solar_noon(day, lon).unwrap();
    let elev = solar::sun_position(lat, lon, noon).elevation_deg;
    for lon_in in [Value::Null, json!(lon)] {
        let res = run(json!({
            "mode": "latitudes", "time": "2024-06-21T12:00:00Z", "longitude": lon_in, "local_noon": true,
            "sun_elevation_deg": elev, "elevation_tolerance_deg": 0.5,
        }))
        .await;
        let found = bands(&res);
        assert!(found.iter().any(|(lo, hi)| *lo <= lat && lat <= *hi), "{found:?}");
        assert_eq!(found.len(), 2); // south of the sun (here) or as far north of it
    }
}

#[tokio::test]
async fn geo016_latitudes_without_longitude_returns_the_circle_of_equal_elevation() {
    let (lat, lon) = (35.6762, 139.6503);
    let (_, ratio) = shadow(lat, lon, t("2025-05-05T02:00:00Z"));
    let res = run(json!({"mode": "latitudes", "time": "2025-05-05T02:00:00Z", "shadow_ratio": ratio})).await;
    assert_ne!(res["subsolar"], Value::Null);
    let found = bands(&res);
    assert_eq!(found.len(), 1);
    assert!(found[0].0 <= lat && lat <= found[0].1);
    let circle = layer(&res, "sun_circle")[0];
    let pts: Vec<(f64, f64)> = circle["geometry"]["coordinates"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|line| {
            line.as_array().unwrap().iter().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
        })
        .collect();
    let dist = |(lo1, la1): (f64, f64), (lo2, la2): (f64, f64)| {
        let r = py::radians;
        py::degrees(
            (r(la1).sin() * r(la2).sin() + r(la1).cos() * r(la2).cos() * r(lo1 - lo2).cos()).min(1.0).acos(),
        )
    };
    // Tokyo lies on the circle: its nearest circle point is within half a degree.
    assert!(pts.iter().map(|p| dist(*p, (lon, lat))).fold(f64::INFINITY, f64::min) < 0.5);
    assert!(pts.iter().all(|p| (-180.0..=180.0).contains(&p.0)));
}

#[tokio::test]
async fn geo016_makes_no_network_call() {
    // The FakeContext has no HTTP client and no browser: a request would fail the run.
    let at = "2025-06-21T12:00:00Z";
    for raw in [
        json!({"mode": "position", "latitude": 10, "longitude": 10, "time": at}),
        json!({"mode": "times", "latitude": 10, "longitude": 10, "time_from": at, "time_to": "2025-06-21T18:00:00Z", "shadow_bearing_deg": 90}),
        json!({"mode": "latitudes", "time": at, "shadow_ratio": 0.5}),
        json!({"mode": "latitudes", "time": at, "longitude": 10, "shadow_ratio": 0.5}),
    ] {
        run(raw).await;
    }
    let meta = adapter().meta().clone();
    assert_eq!(meta.egress.default_route, "direct");
    assert_eq!(meta.kind.as_str(), "tool");
}

#[tokio::test]
async fn geo016_refuses_bad_input() {
    let naive = SunInput::validate(
        &json!({"mode": "position", "latitude": 0, "longitude": 0, "time": "2025-01-01T12:00:00"}),
    );
    assert!(naive.unwrap_err()[0].msg.contains("timezone"));
    let both =
        SunInput::validate(&json!({"mode": "times", "shadow_bearing_deg": 10, "sun_azimuth_deg": 190}));
    assert!(both.unwrap_err()[0].msg.contains("not both"));
    let at = "2025-01-01T00:00:00Z";
    let invalid = |e: AdapterError, text: &str| {
        assert_eq!(e.class, ErrorClass::InvalidInput);
        assert!(e.message.contains(text), "{}", e.message);
    };
    invalid(
        try_run(input(json!({"mode": "position", "latitude": 0, "time": at}))).await.unwrap_err(),
        "needs longitude",
    );
    invalid(
        try_run(input(json!({"mode": "times", "latitude": 0, "longitude": 0, "time_from": at, "time_to": "2026-02-05T00:00:00Z", "shadow_ratio": 1})))
            .await
            .unwrap_err(),
        "at most 366 days",
    );
    invalid(
        try_run(input(json!({"mode": "times", "latitude": 0, "longitude": 0, "time_from": at, "time_to": "2025-01-02T00:00:00Z"})))
            .await
            .unwrap_err(),
        "shadow bearing",
    );
    invalid(
        try_run(input(json!({"mode": "latitudes", "time": at, "shadow_bearing_deg": 10}))).await.unwrap_err(),
        "shadow ratio",
    );
}

#[test]
fn geo016_result_kind_and_mode_names() {
    assert_eq!(heimdall_adapter_sdk::context::result_kind::<SunResult>(), "SunResult");
    assert_eq!(Mode::Latitudes.as_str(), "latitudes");
}
