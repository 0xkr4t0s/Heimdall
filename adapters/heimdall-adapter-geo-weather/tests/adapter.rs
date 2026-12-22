//! `geo_weather` and `geo_chronolocate` on the SDK's `FakeContext` (04 §8, 08 §2). A scripted server
//! stands in for Open-Meteo, reached as the run's proxy because the adapters refuse loopback
//! addresses.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use heimdall_adapter_geo_weather::chronolocate::{self, ChronolocateInput, Effect, Trust, interval};
use heimdall_adapter_geo_weather::span::{Span, day, iso};
use heimdall_adapter_geo_weather::weather::Hourly;
use heimdall_adapter_geo_weather::{Chronolocation, WeatherHistory, WeatherInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, EmitOptions, ErrorClass, RunContext, RunSummary,
};
use heimdall_ftm::Props;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const DAY: i64 = 86_400;
/// 2024-06-01T00:00:00Z.
const JUNE: i64 = 1_717_200_000;

// ---------- a made-up archive ----------

/// One hour's weather, by Open-Meteo's names; clear, dry and mild unless changed.
type Hour = BTreeMap<&'static str, Value>;

fn hour(changes: &[(&'static str, Value)]) -> Hour {
    let mut hour: Hour = [
        ("cloud_cover", json!(5)),
        ("cloud_cover_low", json!(0)),
        ("cloud_cover_mid", json!(5)),
        ("precipitation", json!(0.0)),
        ("rain", json!(0.0)),
        ("snowfall", json!(0.0)),
        ("snow_depth", json!(0.0)),
        ("temperature_2m", json!(18.5)),
    ]
    .into();
    hour.extend(changes.iter().cloned());
    hour
}

fn overcast() -> Hour {
    hour(&[("cloud_cover", json!(100)), ("cloud_cover_low", json!(98)), ("cloud_cover_mid", json!(60))])
}

/// An answer in the archive's shape for the hours from `from` (a moment) on.
fn answer(from: i64, hours: i64, weather: impl Fn(i64) -> Hour) -> Value {
    let times: Vec<i64> = (0..hours).map(|h| from + h * 3600).collect();
    let mut hourly = Map::from_iter([("time".to_owned(), json!(times))]);
    for name in hour(&[]).keys() {
        let values: Vec<Value> = times.iter().map(|t| weather(*t)[name].clone()).collect();
        hourly.insert((*name).to_owned(), json!(values));
    }
    json!({
        "latitude": 50.05,
        "longitude": 19.9,
        "generationtime_ms": 0.5,
        "utc_offset_seconds": 0,
        "timezone": "GMT",
        "timezone_abbreviation": "GMT",
        "elevation": 219.0,
        "hourly_units": {
            "time": "unixtime", "cloud_cover": "%", "cloud_cover_low": "%", "cloud_cover_mid": "%",
            "precipitation": "mm", "rain": "mm", "snowfall": "cm", "snow_depth": "m", "temperature_2m": "°C",
        },
        "hourly": hourly,
    })
}

fn query(request: &SeenRequest) -> BTreeMap<String, String> {
    request.query_pairs().into_iter().collect()
}

fn midnight(date: &str) -> i64 {
    let span: Span = serde_json::from_value(json!({"from": format!("{date}T00:00:00Z")})).unwrap();
    span.from.unwrap()
}

/// Answers any range of days with `weather`.
async fn archive(weather: impl Fn(i64) -> Hour + Send + Sync + 'static) -> ScriptedServer {
    ScriptedServer::start(move |request| {
        let asked = query(request);
        let (from, to) = (midnight(&asked["start_date"]), midnight(&asked["end_date"]) + DAY);
        Reply::ok(answer(from, (to - from) / 3600, &weather).to_string())
    })
    .await
    .unwrap()
}

fn context(adapter: &impl heimdall_adapter_sdk::DynAdapter, server: &ScriptedServer) -> FakeContext {
    let mut config = adapter.meta().config.clone();
    config.insert("endpoint".to_owned(), json!("http://archive.example.com/v1/archive"));
    FakeContext::new(adapter).with_config(config).with_proxy_http(&server.url())
}

// ---------- geo_weather ----------

async fn look_up(server: &ScriptedServer, extra: Value) -> (FakeContext, Result<RunSummary, AdapterError>) {
    let mut raw = json!({
        "latitude": 50.0541, "longitude": 19.9352, "date_from": "2024-06-01", "date_to": "2024-06-03",
    });
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let ctx = context(&adapter(), server);
    let outcome = adapter().run(&ctx, WeatherInput::validate(&raw).unwrap()).await;
    (ctx, outcome)
}

fn history(ctx: &FakeContext) -> WeatherHistory {
    let mut results = ctx.results();
    assert_eq!(results.len(), 1);
    serde_json::from_value(results.remove(0)).unwrap()
}

#[tokio::test]
async fn geo025_past_weather_day_by_day() {
    let server = archive(|t| {
        // It rained on 2 June: the sum given at 12:00 fell from 11:00 on.
        let wet = t == JUNE + DAY + 12 * 3600;
        if wet { hour(&[("precipitation", json!(4.25)), ("rain", json!(4.25))]) } else { hour(&[]) }
    })
    .await;
    let (ctx, outcome) = look_up(&server, json!({})).await;
    let summary = outcome.unwrap();
    assert_eq!((summary.message.as_str(), summary.results, summary.evidence), ("Weather for 3 days", 1, 1));

    let found = history(&ctx);
    let dates: Vec<&str> = found.days.iter().map(|d| d.date.as_str()).collect();
    assert_eq!(dates, ["2024-06-01", "2024-06-02", "2024-06-03"]);
    let rain: Vec<Option<f64>> = found.days.iter().map(|d| d.precipitation_mm).collect();
    assert_eq!(rain, [Some(0.0), Some(4.3), Some(0.0)]);
    assert_eq!((found.days[0].cloud_mean_pct, found.days[0].temperature_max_c), (Some(5.0), Some(18.5)));
    assert_eq!((found.grid_latitude, found.elevation_m), (50.05, Some(219.0)));
    assert_eq!((found.windows.len(), found.hours.checked, found.hours.without_data), (0, 72, 0));

    // The answer is evidence as it came; the exact place is not in the request.
    let asked = query(&server.requests()[0]);
    assert_eq!((asked["latitude"].as_str(), asked["longitude"].as_str()), ("50.05", "19.94"));
    assert_eq!((asked["start_date"].as_str(), asked["end_date"].as_str()), ("2024-05-31", "2024-06-04"));
    let capture = &ctx.captures()[0];
    assert_eq!(capture.sha256, found.evidence_sha256);
    assert_eq!(capture.options.origin.as_deref(), Some("api"));
    assert!(
        capture.options.source_url.as_ref().unwrap().starts_with("http://archive.example.com/v1/archive?")
    );
    assert_eq!(ctx.tokens(), 1);
    assert!(ctx.emits().is_empty(), "nothing goes to the graph");
}

#[tokio::test]
async fn geo025_the_hours_that_fit_what_the_picture_shows() {
    // Overcast but for 09:00 to 12:00 on 2 June.
    let server = archive(|t| {
        let clear = (JUNE + DAY + 9 * 3600..=JUNE + DAY + 12 * 3600).contains(&t);
        if clear { hour(&[]) } else { overcast() }
    })
    .await;
    let (ctx, outcome) = look_up(&server, json!({"seen": {"sky": "clear"}})).await;
    assert_eq!(outcome.unwrap().message, "1 of 3 days have hours that fit");
    let found = history(&ctx);
    // One hour of leeway on each side.
    let window: Vec<String> = found.windows.iter().map(interval).collect();
    assert_eq!(window, ["2024-06-02T08:00:00Z/2024-06-02T14:00:00Z"]);
    assert_eq!(found.days.iter().map(|d| d.date.as_str()).collect::<Vec<_>>(), ["2024-06-02"]);
    assert_eq!((found.hours.checked, found.hours.ruled_out), (72, 66));

    let (ctx, outcome) = look_up(&server, json!({"seen": {"precipitation": "snow"}})).await;
    assert_eq!(outcome.unwrap().message, "No hour in 3 days fits");
    assert_eq!((history(&ctx).days_total, history(&ctx).windows_total), (0, 0));
}

/// Which hours of a day fit, for a day whose weather is `weather` by hour.
fn fitting(seen: Value, weather: impl Fn(i64) -> Hour) -> Vec<i64> {
    // With the day before and after, as a run asks for them.
    let body = answer(JUNE - DAY, 73, |t| weather((t - JUNE) / 3600)).to_string();
    let hourly = Hourly::parse(body.as_bytes()).unwrap();
    let seen = serde_json::from_value(seen).unwrap();
    (0..24)
        .filter(|h| {
            // The middle of the hour.
            let at = JUNE + h * 3600 + 1800;
            !hourly.check(&seen, &[Span::new(at, at)]).left.is_empty()
        })
        .collect()
}

#[test]
fn geo025_what_each_word_for_the_weather_allows() {
    let all: Vec<i64> = (0..24).collect();
    let none: Vec<i64> = Vec::new();
    let haze = |_: i64| hour(&[("cloud_cover", json!(100)), ("cloud_cover_low", json!(0))]);
    assert_eq!(fitting(json!({"sky": "clear"}), haze), all, "high clouds can pass for a clear sky");
    assert_eq!(fitting(json!({"sun_out": true}), haze), all, "and let shadows through");
    assert_eq!(fitting(json!({"sky": "overcast"}), haze), all);
    assert_eq!(fitting(json!({"sun_out": true}), |_| overcast()), none);
    assert_eq!(fitting(json!({"sky": "partly_cloudy"}), |_| hour(&[])), none);
    assert_eq!(fitting(json!({"sky": "partly_cloudy"}), |_| overcast()), none);

    // 2 mm fell from 10:00 to 11:00: the archive gives it at 11:00.
    let shower = |h: i64| {
        if h == 11 { hour(&[("precipitation", json!(2.0)), ("rain", json!(2.0))]) } else { hour(&[]) }
    };
    assert_eq!(fitting(json!({"precipitation": "rain"}), shower), [9, 10, 11]);
    assert_eq!(fitting(json!({"precipitation": "snow"}), shower), none);
    assert_eq!(fitting(json!({"precipitation": "none"}), shower), all, "the hours next to it were dry");
    assert_eq!(fitting(json!({"ground": "wet"}), shower), (9..=16).collect::<Vec<_>>());
    let dry = fitting(json!({"ground": "dry"}), shower);
    assert!([10, 11, 12, 13].iter().all(|h| !dry.contains(h)) && dry.contains(&14), "{dry:?}");

    let snowed = |h: i64| if h == 5 { hour(&[("snowfall", json!(0.7))]) } else { hour(&[]) };
    assert_eq!(fitting(json!({"ground": "snow"}), snowed), (3..24).collect::<Vec<_>>());
    let lying = |_: i64| hour(&[("snow_depth", json!(0.4))]);
    assert_eq!(fitting(json!({"ground": "snow"}), lying), all);
    assert_eq!(fitting(json!({"ground": "dry"}), lying), none);
    assert_eq!(fitting(json!({"ground": "wet"}), lying), all, "snow melts");
}

#[test]
fn geo025_hours_without_data_are_never_ruled_out() {
    let unknown = |_: i64| {
        let mut hour = hour(&[]);
        hour.values_mut().for_each(|v| *v = Value::Null);
        hour
    };
    for seen in [
        json!({"sky": "overcast", "precipitation": "rain", "ground": "wet"}),
        json!({"sky": "clear", "precipitation": "none", "ground": "dry"}),
        json!({"sky": "partly_cloudy", "precipitation": "snow", "ground": "snow", "sun_out": true}),
    ] {
        assert_eq!(fitting(seen.clone(), unknown).len(), 24, "{seen}");
    }
    // Hours the archive has no value for, and hours it doesn't have.
    let hourly = Hourly::parse(answer(JUNE, 24, unknown).to_string().as_bytes()).unwrap();
    let checked = hourly.check(&Default::default(), &[Span::new(JUNE - DAY, JUNE + DAY - 1)]);
    assert_eq!((checked.hours.checked, checked.hours.without_data), (48, 48));
    assert_eq!(checked.left, [Span::new(JUNE - DAY, JUNE + DAY - 1)]);
}

#[test]
fn geo025_an_answer_in_another_shape_is_refused() {
    let good = answer(JUNE, 24, |_| hour(&[]));
    let refused = |change: fn(&mut Value)| {
        let mut body = good.clone();
        change(&mut body);
        let error = Hourly::parse(body.to_string().as_bytes()).unwrap_err();
        assert_eq!(error.class, ErrorClass::ParseError);
        error.message
    };
    assert_eq!(
        refused(|b| b["hourly_units"]["precipitation"] = json!("inch")),
        "Open-Meteo: precipitation is in inch, not in mm"
    );
    assert_eq!(refused(|b| b["hourly"]["rain"] = json!([1])), "Open-Meteo: rain doesn't cover the hours");
    assert_eq!(
        refused(|b| b["hourly"]["time"][3] = json!("2024-06-01T03:00")),
        "Open-Meteo: the hours are not Unix times"
    );
    assert_eq!(refused(|b| b["hourly"]["time"][3] = json!(0)), "Open-Meteo: the hours have gaps");
    assert_eq!(refused(|b| *b = json!([])), "Open-Meteo: the answer has no hourly values");
    assert_eq!(Hourly::parse(b"<html>").unwrap_err().message, "Open-Meteo: the answer is not JSON");
}

#[tokio::test]
async fn geo025_refusals_become_typed_errors_and_leave_nothing_behind() {
    for (status, class) in [
        (429, ErrorClass::RateLimited),
        (400, ErrorClass::ParseError),
        (503, ErrorClass::SourceUnavailable),
        (302, ErrorClass::SourceUnavailable),
    ] {
        let server = ScriptedServer::start(move |_| {
            Reply::status(status)
                .header("retry-after", "60")
                .header("location", "http://elsewhere.example.com/")
                .body(r#"{"error":true,"reason":"Minutely API request limit exceeded."}"#)
        })
        .await
        .unwrap();
        let (ctx, outcome) = look_up(&server, json!({})).await;
        let error = outcome.unwrap_err();
        assert_eq!(error.class, class, "{status}");
        assert_eq!(error.message, format!("Open-Meteo: HTTP {status}: Minutely API request limit exceeded."));
        assert_eq!(error.retry_after.is_some(), status == 429);
        assert!(ctx.captures().is_empty() && ctx.results().is_empty());
        assert_eq!(server.requests().len(), 1, "a redirect is not followed");
    }
}

#[tokio::test]
async fn geo025_ranges_out_of_reach_are_refused_before_any_request() {
    let server = archive(|_| hour(&[])).await;
    for (days, message) in [
        (json!({"date_from": "2023-01-01", "date_to": "2024-06-01"}), "ask for at most 366 days at a time"),
        (json!({"date_from": "2999-01-01", "date_to": "2999-01-02"}), "the days are in the future"),
    ] {
        let error = look_up(&server, days).await.1.unwrap_err();
        assert_eq!((error.class, error.message.as_str()), (ErrorClass::InvalidInput, message));
    }
    let (ctx, outcome) = look_up(&server, json!({"date_from": "2023-06-02", "date_to": "2024-06-01"})).await;
    outcome.unwrap();
    assert_eq!((history(&ctx).days.len(), history(&ctx).days_total), (14, 366));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn geo025_inputs_that_make_no_sense_are_refused() {
    let place = json!({"latitude": 50, "longitude": 20, "date_from": "2024-06-01", "date_to": "2024-06-02"});
    let refused = |field: &str, value: Value| {
        let mut raw = place.clone();
        raw[field] = value;
        WeatherInput::validate(&raw).unwrap_err()[0].msg.clone()
    };
    assert_eq!(refused("latitude", json!(91)), "Input should be between -90 and 90");
    assert_eq!(refused("date_from", json!("1 June")), "Input should be a day written YYYY-MM-DD");
    assert_eq!(refused("date_from", json!("1939-12-31")), "the archive begins on 1940-01-01");
    assert_eq!(refused("date_to", json!("2024-05-31")), "date_to is before date_from");
    assert!(refused("seen", json!({"sky": "blue"})).contains("unknown variant `blue`"));
    assert!(refused("city", json!("Kraków")).contains("unknown field `city`"));
    let read = WeatherInput::validate(&place).unwrap();
    assert_eq!(WeatherInput::validate(&read.dump().unwrap()).unwrap(), read);
}

// ---------- geo_chronolocate ----------

/// A run at Kraków's main square, on a case that holds the picture and what the claims cite.
struct Case {
    ctx: FakeContext,
    subject: String,
    /// The one evidence item.
    evidence: String,
    _dir: tempdir::Dir,
}

/// A directory of the test's own, removed when it ends.
mod tempdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Self {
            let name = format!("geo-weather-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

async fn case(server: &ScriptedServer) -> Case {
    let ctx = context(&chronolocate::adapter(), server);
    let dir = tempdir::Dir::new();
    let page = dir.path().join("page.html");
    std::fs::write(&page, "<p>posted</p>").unwrap();
    let evidence = ctx.add_evidence(&page, "text/html", "capture").unwrap().reference.sha256.to_string();
    let mut props = Props::new();
    props.set("contentHash", [evidence.as_str()]);
    let subject = ctx.emit_entity("Image", &props, EmitOptions::default()).await.unwrap().id;
    Case { ctx, subject, evidence, _dir: dir }
}

fn claim(id: &str, trust: &str, from: Option<&str>, to: Option<&str>) -> Value {
    json!({
        "id": id, "kind": id, "source": id, "trust": trust, "limits": true, "windows": [{"from": from, "to": to}],
    })
}

/// The sun due south, 60° up: around noon from the end of May to the middle of July.
fn noon(tolerance: f64) -> Value {
    json!({"clue_id": "C1", "sun": {"azimuth_deg": 180, "elevation_deg": 62, "tolerance_deg": tolerance}})
}

impl Case {
    async fn run(&self, claims: Value, extra: Value) -> Result<(RunSummary, Chronolocation), AdapterError> {
        let mut raw = json!({
            "investigation_id": "01JGEO0000000000000000TEST", "subject_id": self.subject,
            "subject_sha256": self.evidence,
            "latitude": 50.0617, "longitude": 19.9373, "accuracy_m": 30, "claims": claims,
        });
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let input = ChronolocateInput::validate(&raw).unwrap();
        let before = self.ctx.results().len();
        let summary = chronolocate::adapter().run(&self.ctx, input).await?;
        let results = self.ctx.results();
        assert_eq!(results.len(), before + 1);
        Ok((summary, serde_json::from_value(results[before].clone()).unwrap()))
    }
}

#[tokio::test]
async fn geo025_claims_shadows_and_weather_narrow_the_time_together() {
    // The sun came out on 10 and 20 June only.
    let server = archive(|t| {
        let sunny = [JUNE + 9 * DAY, JUNE + 19 * DAY].iter().any(|d| (*d..*d + DAY).contains(&t));
        if sunny { hour(&[]) } else { overcast() }
    })
    .await;
    let case = case(&server).await;
    let mut posted = claim("upload", "medium", None, Some("2024-06-28T18:00:00Z"));
    posted["evidence_sha256"] = json!(case.evidence);
    let claims = json!([
        claim("capture", "high", None, Some("2024-07-02T08:00:00Z")),
        posted,
        claim("scene_clue", "medium", Some("2024-05-01T00:00:00Z"), None),
    ]);
    let (summary, found) = case.run(claims, json!({"shadows": [noon(3.0)]})).await.unwrap();

    assert_eq!(found.windows_total, 2);
    let days: Vec<String> = found.windows.iter().map(|w| day(w.from.unwrap())).collect();
    assert_eq!(days, ["2024-06-10", "2024-06-20"]);
    for window in &found.windows {
        // Solar noon in Kraków is at about 10:41 UTC then.
        let (from, to) = (iso(window.from.unwrap()), iso(window.to.unwrap()));
        assert!(&from[11..13] == "10" && ("10:41".."10:50").contains(&&to[11..16]), "{from} {to}");
    }
    let range = found.time_range;
    assert_eq!((range.from, range.to), (found.windows[0].from, found.windows[1].to));
    assert_eq!(found.trust, Trust::Medium);
    let effects: Vec<Effect> = found.claims.iter().map(|c| c.effect).collect();
    assert_eq!(effects, [Effect::Narrowed; 3]);
    assert_eq!((found.shadows[0].effect, found.shadows[0].windows_total > 30), (Effect::Narrowed, true));
    let weather = found.weather.as_ref().unwrap();
    assert!(weather.weather.seen.sun_out, "shadows need the sun");
    assert_eq!((weather.effect, &weather.weather.clue_ids), (Effect::Narrowed, &vec!["C1".to_owned()]));
    assert!(summary.message.starts_with("Taken between 2024-06-10 10:"), "{}", summary.message);
    assert!(summary.message.ends_with(" UTC, at one of 2 times on 2 days"), "{}", summary.message);

    // The weather is asked for only where time is left.
    let asked = query(&server.requests()[0]);
    assert_eq!((asked["start_date"].as_str(), asked["end_date"].as_str()), ("2024-05-15", "2024-06-29"));
    // The finding sits on the location's entity and cites the report, which names its sources.
    let emit = case.ctx.emits().pop().unwrap();
    assert_eq!((emit.schema.as_str(), &emit.id), ("HdGeolocation", &found.entity_id));
    let stated = &case.ctx.entities()[&found.entity_id].props;
    assert_eq!(stated["timeRange"], [interval(&range)]);
    assert_eq!(emit.options.confidence, Some(0.8));
    assert_eq!(emit.options.evidence.unwrap().sha256.as_str(), found.evidence_sha256);
    let report = case.ctx.captures().pop().unwrap();
    assert_eq!(report.sha256, found.evidence_sha256);
    assert_eq!(report.options.derived_from, Some(case.evidence.clone()));
    let record = report.options.transform.unwrap();
    assert_eq!(record["sources"], json!([case.evidence, weather.archive_sha256]));
    let text: Value = serde_json::from_slice(&case.ctx.blob(&found.evidence_sha256).unwrap()).unwrap();
    assert_eq!(text["claims"][1]["evidence_sha256"], json!(case.evidence));
    assert_eq!(text["summary"], json!(summary.message));
}

#[tokio::test]
async fn geo025_without_shadows_or_weather_only_the_claims_speak() {
    let server = archive(|_| hour(&[])).await;
    let case = case(&server).await;
    let claims = json!([
        claim("capture", "high", None, Some("2024-07-02T08:00:00Z")),
        claim("first_seen", "low", None, Some("2024-06-20T00:00:00Z")),
    ]);
    let (summary, found) = case.run(claims, json!({})).await.unwrap();
    assert_eq!(summary.message, "Taken by 2024-06-20 00:00 UTC");
    assert_eq!(interval(&found.time_range), "../2024-06-20T00:00:00Z");
    assert_eq!((found.trust, found.searched, found.weather), (Trust::Low, None, None));
    assert_eq!(case.ctx.emits().pop().unwrap().options.confidence, Some(0.5));
    assert!(server.requests().is_empty(), "no weather to compare, so nothing is asked");
}

#[tokio::test]
async fn geo025_what_contradicts_the_rest_is_set_aside_and_named() {
    let server = archive(|_| overcast()).await;
    let case = case(&server).await;
    let claims = json!([
        claim("capture", "high", None, Some("2024-07-02T08:00:00Z")),
        claim("scene_clue", "medium", Some("2024-06-01T00:00:00Z"), None),
        claim("first_seen", "low", None, Some("2019-01-01T00:00:00Z")),
        {"id": "file", "kind": "file_metadata", "source": "EXIF", "trust": "low", "limits": false,
         "windows": [{"from": "2024-06-10T10:40:00Z", "to": "2024-06-10T10:42:00Z"}]},
        {"id": "file2", "kind": "file_metadata", "source": "XMP", "trust": "low", "limits": false,
         "windows": [{"from": "2024-06-10T20:00:00Z", "to": "2024-06-10T20:00:00Z"}]},
        {"id": "view", "kind": "imagery", "source": "Street View", "trust": "medium", "limits": false,
         "windows": [{"from": "2021-05-01T00:00:00Z", "to": "2021-06-01T00:00:00Z"}]},
    ]);
    let never = json!({"clue_id": "C2", "sun": {"azimuth_deg": 0, "elevation_deg": 40, "tolerance_deg": 5}});
    let (summary, found) = case.run(claims, json!({"shadows": [noon(3.0), never]})).await.unwrap();
    use Effect::{Compared, Narrowed, SetAside};
    let effects: Vec<(Effect, Option<bool>)> = found.claims.iter().map(|c| (c.effect, c.agrees)).collect();
    assert_eq!(
        effects,
        [
            (Narrowed, None),
            (Narrowed, None),
            (SetAside, None),
            (Compared, Some(true)),
            (Compared, Some(false)),
            (Compared, None),
        ]
    );
    assert_eq!((found.shadows[0].effect, found.shadows[1].effect), (Narrowed, SetAside));
    // Every hour was overcast, yet things cast shadows.
    assert_eq!(found.weather.unwrap().effect, SetAside);
    assert!(summary.message.ends_with("; 3 sources contradict this"), "{}", summary.message);
    assert_eq!(found.windows_total, 31, "once a day, from 1 June to 1 July");
    assert_eq!(found.trust, Trust::Medium, "what was set aside doesn't count");
}

#[tokio::test]
async fn geo025_time_before_the_search_stays_possible() {
    let server = archive(|_| hour(&[])).await;
    let case = case(&server).await;
    let mut old = json!([claim("capture", "high", None, Some("2024-07-02T08:00:00Z"))]);
    let (summary, found) = case.run(old.clone(), json!({"shadows": [noon(3.0)]})).await.unwrap();
    assert_eq!(found.time_range.from, None, "nothing says how old it can be");
    assert_eq!(day(found.time_range.to.unwrap()), "2024-07-01", "the last noon before it was saved");
    assert!(summary.message.starts_with("Taken by 2024-07-01 10:"), "{}", summary.message);
    let searched = found.searched.unwrap();
    assert_eq!(searched.to.unwrap() - searched.from.unwrap(), 1096 * DAY);
    assert!(found.windows_total > 50 && found.windows.len() == 50, "{}", found.windows_total);

    // A bound further back than the search holds as it is.
    old.as_array_mut().unwrap().push(claim("scene_clue", "medium", Some("2015-03-01T00:00:00Z"), None));
    let (_, found) = case.run(old, json!({"shadows": [noon(3.0)]})).await.unwrap();
    assert_eq!(found.time_range.from.map(iso).as_deref(), Some("2015-03-01T00:00:00Z"));
}

#[tokio::test]
async fn geo025_the_weather_in_the_picture_narrows_without_shadows() {
    // It snowed on 9 January.
    let january = midnight("2024-01-09");
    let server = archive(move |t| {
        let snowing = (january + 6 * 3600..january + 9 * 3600).contains(&t);
        if snowing { hour(&[("snowfall", json!(1.4)), ("cloud_cover_low", json!(100))]) } else { hour(&[]) }
    })
    .await;
    let case = case(&server).await;
    let claims =
        json!([claim("scene_clue", "medium", Some("2024-01-01T00:00:00Z"), Some("2024-01-31T00:00:00Z"))]);
    let weather = json!({"seen": {"precipitation": "snow"}});
    let (_, found) = case.run(claims, json!({"weather": weather})).await.unwrap();
    // Given at 06:00 to 08:00, so it fell from 05:00 to 08:00, with an hour of leeway.
    assert_eq!(interval(&found.time_range), "2024-01-09T04:00:00Z/2024-01-09T09:00:00Z");
    let weather = found.weather.unwrap();
    assert!(!weather.weather.seen.sun_out);
    assert_eq!(weather.hours.checked, 721);
}

#[tokio::test]
async fn geo025_a_failed_lookup_writes_nothing_and_foreign_evidence_is_refused() {
    let server = ScriptedServer::start(|_| Reply::status(503)).await.unwrap();
    let case = case(&server).await;
    let claims =
        json!([claim("capture", "high", Some("2024-06-01T00:00:00Z"), Some("2024-07-02T08:00:00Z"))]);
    let (emits, captures) = (case.ctx.emits().len(), case.ctx.captures().len());
    let error = case.run(claims, json!({"shadows": [noon(3.0)]})).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    assert_eq!((case.ctx.emits().len(), case.ctx.captures().len()), (emits, captures));
    assert!(case.ctx.results().is_empty(), "a retry must not find half an answer");

    let mut foreign = claim("upload", "medium", None, Some("2024-06-28T18:00:00Z"));
    foreign["evidence_sha256"] = json!("a".repeat(64));
    let error = case.run(json!([foreign]), json!({})).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
}

#[test]
fn geo025_the_chronolocation_input_reads_back_as_written() {
    let raw = json!({
        "investigation_id": "01J", "subject_id": "hd-1", "subject_sha256": "0", "latitude": 50, "longitude": 20,
        "claims": [claim("upload", "medium", None, Some("2024-06-28T18:00:00+02:00"))],
        "shadows": [noon(3.0)],
        "weather": {"seen": {"sky": "overcast"}, "clue_ids": ["C3"]},
    });
    let input = ChronolocateInput::validate(&raw).unwrap();
    let dumped = input.dump().unwrap();
    assert_eq!(dumped["claims"][0]["windows"][0], json!({"from": null, "to": "2024-06-28T16:00:00Z"}));
    assert_eq!(ChronolocateInput::validate(&dumped).unwrap(), input);
    let mut backwards = raw.clone();
    backwards["claims"][0]["windows"][0]["from"] = json!("2025-01-01T00:00:00Z");
    let errors = ChronolocateInput::validate(&backwards).unwrap_err();
    assert_eq!(errors[0].msg, "a window ends before it begins");
}

// ---------- the real archive's answers, recorded on 2026-12-22 ----------

/// The floods west of Valencia on 29 October 2024: a day of rain no archive can miss.
const FLOOD: (f64, f64) = (39.47, -0.72);
/// 28 to 30 October 2024 there.
const FLOOD_ANSWER: &str = include_str!("fixtures/2026-12-22_valencia_flood.json");

#[tokio::test]
async fn geo025_a_recorded_answer_reads_as_weather() {
    let server = ScriptedServer::start(|_| Reply::ok(FLOOD_ANSWER)).await.unwrap();
    let days = json!({"date_from": "2024-10-28", "date_to": "2024-10-30"});
    let (ctx, outcome) = look_up(&server, days).await;
    outcome.unwrap();
    let found = history(&ctx);
    // Each hour's sum belongs to the hour before its time stamp, so the days differ a little from sums
    // by time stamp (7.6, 119.7 and 13.6).
    let rain: Vec<Option<f64>> = found.days.iter().map(|d| d.precipitation_mm).collect();
    assert_eq!(rain, [Some(6.6), Some(121.9), Some(11.1)]);
    assert_eq!((found.elevation_m, found.hours.without_data), (Some(290.0), 0));

    let case = case(&server).await;
    let claims =
        json!([claim("upload", "medium", Some("2024-10-28T12:00:00Z"), Some("2024-10-30T18:00:00Z"))]);
    let (_, found) = case.run(claims, flooded()).await.unwrap();
    assert_flood(&found);
}

#[tokio::test]
async fn geo025_recorded_refusals_say_why() {
    for (status, body, class, says) in [
        (
            429,
            include_str!("fixtures/2026-12-22_daily_limit.json"),
            ErrorClass::RateLimited,
            "Daily API request limit exceeded",
        ),
        (400, include_str!("fixtures/2026-12-22_invalid_date.json"), ErrorClass::ParseError, "Invalid date"),
    ] {
        let server = ScriptedServer::start(move |_| Reply { status, ..Reply::ok(body) }).await.unwrap();
        let error = look_up(&server, json!({})).await.1.unwrap_err();
        assert_eq!(error.class, class);
        assert!(error.message.contains(says), "{}", error.message);
    }
}

/// The place, and rain in the picture.
fn flooded() -> Value {
    json!({
        "latitude": FLOOD.0, "longitude": FLOOD.1, "weather": {"seen": {"precipitation": "rain"}},
    })
}

fn assert_flood(found: &Chronolocation) {
    assert_eq!(found.weather.as_ref().unwrap().effect, Effect::Narrowed);
    let noon = midnight("2024-10-29") + DAY / 2;
    assert!(found.windows.iter().any(|w| w.from <= Some(noon) && w.to >= Some(noon)), "{:?}", found.windows);
}

// ---------- canaries ----------

fn live(ctx: FakeContext) -> FakeContext {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder().build().unwrap();
    ctx.with_http(client.clone(), client)
}

#[tokio::test]
#[ignore = "live: asks archive-api.open-meteo.com"]
async fn canary_geo_weather_knows_the_valencia_flood() {
    let ctx = live(FakeContext::new(&adapter()));
    let raw = json!({
        "latitude": FLOOD.0, "longitude": FLOOD.1, "date_from": "2024-10-20", "date_to": "2024-10-31",
        "seen": {"precipitation": "rain", "ground": "wet"},
    });
    adapter().run(&ctx, WeatherInput::validate(&raw).unwrap()).await.unwrap();
    let found = history(&ctx);
    let day = found.days.iter().find(|d| d.date == "2024-10-29").unwrap();
    assert!(day.precipitation_mm.unwrap() > 20.0, "{day:?}");
    assert_eq!(found.hours.without_data, 0);
}

#[tokio::test]
#[ignore = "live: asks archive-api.open-meteo.com"]
async fn canary_geo_chronolocate_finds_the_rain() {
    let server = archive(|_| hour(&[])).await;
    let mut case = case(&server).await;
    case.ctx = live(case.ctx);
    let claims =
        json!([claim("upload", "medium", Some("2024-10-27T00:00:00Z"), Some("2024-10-31T00:00:00Z"))]);
    let (_, found) = case.run(claims, flooded()).await.unwrap();
    assert_flood(&found);
}
