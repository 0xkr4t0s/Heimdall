//! GEO-030 on a real database: what is held about a place and a window, the job that asks the outside
//! sources, and who stayed near whom. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Env, env, hits, source, states};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// Off Helsingør, on 20 December from 08:00 to 10:00.
fn question(extra: Value) -> Value {
    let mut raw = json!({"point": {"lat": 56.0, "lon": 12.6}, "radius_m": 5000, "from": "2026-12-20T08:00:00Z",
                         "to": "2026-12-20T10:00:00Z"});
    for (key, value) in extra.as_object().unwrap() {
        raw[key] = value.clone();
    }
    raw
}

fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

impl Env {
    /// The collector's position of a ship, `sog` knots fast.
    async fn ship(&self, mmsi: &str, at: &str, lat: f64, lon: f64, sog: f64) {
        self.run(
            "INSERT INTO geo.vessel_position (ts, lat, lon, sog_kt, mmsi, method, source)
             VALUES ($2::text::timestamptz, $3::text::float8, $4::text::float8, $5::text::real, $1::text::int, 'class_a', 'test')",
            &[mmsi, at, &lat.to_string(), &lon.to_string(), &sog.to_string()],
        )
        .await;
    }

    async fn plane(&self, icao24: &str, at: &str, lat: f64, lon: f64, alt: i32) {
        self.run(
            "INSERT INTO geo.aircraft_position (ts, lat, lon, alt_baro_ft, gs_kt, on_ground, icao24, callsign, method, source)
             VALUES ($2::text::timestamptz, $3::text::float8, $4::text::float8, $5::text::int, 300, false, $1, 'SAS1', 'adsb_icao', 'test')",
            &[icao24, at, &lat.to_string(), &lon.to_string(), &alt.to_string()],
        )
        .await;
    }

    async fn area_of_interest(&self) {
        self.run(
            "INSERT INTO geo.aoi (id, name, geom) VALUES ('AOI', 'Sound', ST_MakeEnvelope(12, 55, 13, 57, 4326))",
            &[],
        )
        .await;
    }
}

/// 08:MM on the day, or later: minutes after eight.
fn at(minutes: u32) -> String {
    format!("2026-12-20T{:02}:{:02}:00Z", 8 + minutes / 60, minutes % 60)
}

#[tokio::test]
async fn geo030_an_empty_heimdall_names_every_source_and_why_it_has_nothing() {
    let Some(env) = env().await else { return };
    let answer = env.held(&question(json!({}))).await;
    let state = |name: &str, state: &str| (name.to_owned(), state.to_owned(), 0);
    assert_eq!(
        states(&answer),
        [
            state("aircraft", "not_covered"),
            state("ships", "not_covered"),
            state("media", "empty"),
            state("geo_adsb_archive", "empty"),
            state("geo_gfw", "empty"),
            state("geo_gdelt", "empty"),
            state("geo_firms", "empty"),
            state("geo_cdse", "empty"),
        ]
    );
    assert!(source(&answer, "ships")["message"].as_str().unwrap().contains("only in your areas"));
    assert_eq!(
        (&answer["hits"], &answer["meetings"], &answer["job"]),
        (&json!([]), &json!([]), &Value::Null)
    );
    env.area_of_interest().await;
    let answer = env.held(&question(json!({}))).await;
    assert_eq!(source(&answer, "ships")["state"], "empty", "an area reaches it, and nothing passed");
}

#[tokio::test]
async fn geo030_ships_and_aircraft_that_passed_and_the_two_that_met() {
    let Some(env) = env().await else { return };
    env.area_of_interest().await;
    env.run(
        "INSERT INTO geo.vessel (mmsi, name, ship_type, first_seen, last_seen) VALUES (219000001, 'ALBATROS', 70, now(), now())",
        &[],
    )
    .await;
    // One drifts at the place; the other comes to it at 08:30, stays until 09:00 and goes.
    for m in (0..=120).step_by(5) {
        env.ship("219000001", &at(m), 56.0, 12.6, 0.8).await;
        let lat = match m {
            0..30 => 56.03 - 0.001 * f64::from(m),
            30..=60 => 56.001,
            _ => 56.001 + 0.002 * f64::from(m - 60),
        };
        env.ship("219000002", &at(m), lat, 12.6, 6.0).await;
        // Never within five kilometres.
        env.ship("219000003", &at(m), 56.2, 12.6, 6.0).await;
    }
    // Before the window.
    env.ship("219000004", "2026-12-20T07:59:00Z", 56.0, 12.6, 6.0).await;
    // Over the place between two positions a minute apart.
    env.plane("45ac31", &at(10), 55.9, 12.6, 9000).await;
    env.plane("45ac31", &at(11), 56.1, 12.6, 9000).await;

    let answer = env.held(&question(json!({}))).await;
    let ships = hits(&answer, "ships");
    assert_eq!(ships.len(), 2, "{answer}");
    let albatros = ships.iter().find(|h| h["title"] == "ALBATROS").unwrap();
    assert_eq!(albatros["distance_m"], json!(0.0));
    assert_eq!((&albatros["in_place"], &albatros["in_window"]), (&json!("inside"), &json!("inside")));
    assert_eq!((&albatros["from"], &albatros["to"]), (&json!(at(0)), &json!(at(120))));
    assert_eq!((&albatros["position_basis"], &albatros["position_error_m"]), (&json!("sent"), &json!(100.0)));
    assert_eq!(albatros["details"]["ship_type"], 70);
    let plane = hits(&answer, "aircraft")[0];
    assert_eq!((&plane["title"], &plane["position_basis"]), (&json!("SAS1"), &json!("between")));
    assert_eq!(plane["nearest_at"], "2026-12-20T08:10:30Z");

    let meetings = answer["meetings"].as_array().unwrap();
    assert_eq!(meetings.len(), 1, "{meetings:?}");
    let met = &meetings[0];
    assert_eq!(met["pair"][0], json!({"kind": "ship", "identifier": "219000001", "title": "ALBATROS"}));
    assert_eq!(met["pair"][1]["title"], "Ship 219000002");
    assert_eq!((&met["nearest_m"], &met["still"]), (&json!(111.0), &json!(false)));
    // Longer than they were together, or nearer than they came: no meeting.
    for together in [json!({"minutes": 60}), json!({"within_m": 100})] {
        let answer = env.held(&question(json!({"together": together}))).await;
        assert_eq!(answer["meetings"], json!([]), "{together}");
    }
    // The other way round the clock, or somewhere else, there is nothing.
    let later = json!({"from": "2026-12-20T12:00:00Z", "to": "2026-12-20T13:00:00Z"});
    assert_eq!(env.held(&question(later)).await["hits"], json!([]));
    assert_eq!(env.held(&question(json!({"point": {"lat": 57.5, "lon": 12.6}}))).await["hits"], json!([]));
}

fn fire(lat: f64, seen_at: &str, sha: &str) -> Value {
    json!({"rank": 1, "lat": lat, "lon": 12.6, "position_error_m": 300.0, "seen_at": seen_at,
           "seen_at_error_s": 360, "satellite": "NOAA-20", "evidence_sha256": sha})
}

#[tokio::test]
async fn geo030_what_earlier_searches_found_in_any_case_is_there_once() {
    let Some(env) = env().await else { return };
    let (first, second) = (sha('1'), sha('2'));
    let near = |sha: &str| fire(56.01, "2026-12-20T09:00:00Z", sha);
    let away = fire(56.3, "2026-12-20T09:00:00Z", &first);
    let old = fire(56.01, "2026-12-10T09:00:00Z", &first);
    env.earlier("A", "geo_firms", "FireDetection", &[near(&first), away, old]).await;
    let newest = env.earlier("B", "geo_firms", "FireDetection", &[near(&second)]).await;
    let country = json!({"source": "gdelt", "event_id": "1", "date": "2026-12-20", "event_type": "fight",
                         "lat": 56.0, "lon": 12.6, "place": "Denmark", "precision": "country"});
    env.earlier("A", "geo_gdelt", "ConflictEvent", &[country]).await;

    let answer = env.held(&question(json!({}))).await;
    let [found] = hits(&answer, "geo_firms")[..] else { panic!("one fire: {answer}") };
    assert_eq!(found["case"], json!({"id": "B", "title": "The other case"}), "the newest of the two");
    assert_eq!((&found["run_id"], &found["evidence_sha256"]), (&json!(newest), &json!(second)));
    assert_eq!(source(&answer, "geo_gdelt")["too_vague"], 1);
    assert_eq!(source(&answer, "geo_gdelt")["state"], "empty");

    // Deleted evidence isn't offered; what was found stays.
    env.run(
        "UPDATE evidence.item SET deleted_at = now(), tombstone_reason = 'x' WHERE sha256 = $1",
        &[&second],
    )
    .await;
    let answer = env.held(&question(json!({}))).await;
    assert_eq!(hits(&answer, "geo_firms")[0]["evidence_sha256"], Value::Null);

    // Only one case's, for a caller that asks for it.
    let raw = serde_json::from_value(question(json!({}))).unwrap();
    let now = heimdall_jobs::models::now();
    let q = heimdall_nearby::Question::read(raw, now).unwrap();
    let mut tx = env.db.begin().await.unwrap();
    let only = heimdall_nearby::held(&mut tx, &q, Some(&["A".to_owned()]), now).await.unwrap();
    assert_eq!(only.hits[0].origin.case.as_ref().unwrap().id, "A");
    let limit: String = sqlx::query_scalar("SHOW statement_timeout").fetch_one(&mut *tx).await.unwrap();
    assert_eq!(limit, "0", "the caller's transaction keeps its own limit");
    let none = heimdall_nearby::held(&mut tx, &q, Some(&[]), now).await.unwrap();
    assert_eq!(none.hits, []);
}

#[tokio::test]
async fn geo030_photos_and_confirmed_locations_count_when_they_can_be_from_then() {
    let Some(env) = env().await else { return };
    let saved = "2026-12-21T00:00:00Z";
    let (sure, undated, file, too_early, elsewhere) = (sha('a'), sha('b'), sha('c'), sha('d'), sha('e'));
    env.photo("A", &sure, saved, Some("2026-12-20T09:00:00+00:00"), None).await;
    env.photo("A", &undated, saved, None, None).await;
    env.photo("B", &file, saved, Some("2026-12-20T09:30:00+00:00"), Some((56.001, 12.6))).await;
    env.photo("B", &too_early, "2026-12-19T00:00:00Z", None, Some((56.001, 12.6))).await;
    // The file says here, and the operator confirmed another place.
    env.photo("A", &elsewhere, saved, Some("2026-12-20T09:00:00+00:00"), Some((56.0, 12.6))).await;
    let mut confirmed = Vec::new();
    for (photo, lat) in [(&sure, "56.01"), (&undated, "56.0"), (&elsewhere, "50.0")] {
        let image = env.entity("A", "Image", &[("contentHash", photo)]).await;
        let place = env
            .entity(
                "A",
                "HdGeolocation",
                &[
                    ("name", "Quay"),
                    ("subject", &image),
                    ("latitude", lat),
                    ("longitude", "12.6"),
                    ("accuracyM", "40"),
                    ("method", "manual"),
                    ("investigation", "i"),
                    ("confirmedAt", "2026-12-21T10:00:00+00:00"),
                ],
            )
            .await;
        confirmed.push(place);
    }
    let answer = env.held(&question(json!({}))).await;
    let found: Vec<_> = hits(&answer, "media")
        .iter()
        .map(|h| {
            let text = |key: &str| h[key].as_str().unwrap().to_owned();
            (text("evidence_sha256"), text("position_basis"), text("time_basis"), text("in_window"))
        })
        .collect();
    let row = |sha: &str, place: &str, time: &str, fit: &str| {
        (sha.to_owned(), place.to_owned(), time.to_owned(), fit.to_owned())
    };
    assert_eq!(found.len(), 3, "{answer}");
    assert!(found.contains(&row(&sure, "confirmed", "moment", "inside")), "{found:?}");
    assert!(found.contains(&row(&undated, "confirmed", "undated", "maybe")), "{found:?}");
    assert!(found.iter().any(|f| f.0 == file && f.1 == "file"), "{found:?}");
    let undated = hits(&answer, "media").into_iter().find(|h| h["time_basis"] == "undated").unwrap();
    assert_eq!((&undated["entity_id"], &undated["from"]), (&json!(confirmed[1]), &Value::Null));
    assert_eq!(undated["position_error_m"], 40.0);
}

#[tokio::test]
async fn geo030_one_job_asks_every_outside_source_that_can_answer() {
    let Some(env) = env().await else { return };
    let (status, started) = env.call("POST", "/api/cases/A/nearby", Some(&question(json!({})))).await;
    assert_eq!(status, 202, "{started}");
    let job = started["job"]["id"].as_str().unwrap().to_owned();
    assert_eq!((&started["job"]["status"], &started["job"]["case_id"]), (&json!("queued"), &json!("A")));
    let running = |name: &str| (name.to_owned(), "running".to_owned(), 0);
    assert_eq!(
        states(&started),
        [
            running("geo_adsb_archive"),
            running("geo_gdelt"),
            running("geo_firms"),
            running("geo_cdse"),
            ("geo_gfw".to_owned(), "not_asked".to_owned(), 0),
        ]
    );
    let missing = source(&started, "geo_gfw")["message"].as_str().unwrap();
    assert!(missing.contains("HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN"), "{missing}");

    // The archive found two aircraft side by side, FIRMS failed, GDELT found nothing.
    let track = |icao24: &str, lon: f64| {
        let points: Vec<Value> = (0..=20)
            .map(|m| {
                json!({"ts": at(m), "lat": 55.98 + 0.002 * f64::from(m), "lon": lon, "alt_baro_ft": 800,
                            "gs_kt": 60.0, "on_ground": false, "by": "adsb"})
            })
            .collect();
        json!({"rank": 1, "source": "adsb.lol", "icao24": icao24, "callsigns": ["RESCUE"], "squawks": [],
               "first_seen": at(0), "last_seen": at(20), "within_s": 10.0, "nearest": points[10],
               "positions": 21, "points": points, "evidence_sha256": sha('9')})
    };
    let run = env.end(&job, "geo_adsb_archive", "succeeded", "2 aircraft").await;
    for payload in [track("45ac31", 12.6), track("45ac32", 12.603)] {
        env.result("A", &run, "AircraftSeen", &payload).await;
    }
    env.end(&job, "geo_firms", "failed", "FIRMS answers 503").await;
    env.end(&job, "geo_gdelt", "succeeded", "no events").await;
    let (_, answer) = env.call("GET", &format!("/api/nearby/{job}"), None).await;
    let state =
        |name: &str| (source(&answer, name)["state"].clone(), source(&answer, name)["message"].clone());
    assert_eq!(state("geo_adsb_archive"), (json!("found"), json!("2 aircraft")));
    assert_eq!(state("geo_firms"), (json!("failed"), json!("FIRMS answers 503")));
    assert_eq!(state("geo_gdelt"), (json!("empty"), json!("no events")));
    assert_eq!(state("geo_cdse"), (json!("running"), Value::Null));
    assert_eq!(answer["question"], started["question"]);
    let planes = hits(&answer, "geo_adsb_archive");
    assert_eq!((planes.len(), &planes[0]["evidence_sha256"]), (2, &json!(sha('9'))));
    let [met] = &answer["meetings"].as_array().unwrap()[..] else { panic!("one pair: {answer}") };
    assert_eq!(met["pair"][1]["identifier"], "45ac32");

    // What the job found is held from now on.
    assert_eq!(hits(&env.held(&question(json!({}))).await, "geo_adsb_archive").len(), 2);
}

#[tokio::test]
async fn geo030_a_source_is_asked_only_where_and_when_it_reaches() {
    let Some(env) = env().await else { return };
    let inputs = |adapter: &'static str| {
        let pool = env.db.pool().clone();
        async move {
            let sql = "SELECT input FROM jobs.adapter_run WHERE adapter = $1 ORDER BY id";
            sqlx::query_scalar::<_, Value>(sql).bind(adapter).fetch_all(&pool).await.unwrap()
        }
    };
    // Two weeks over the 180th meridian.
    let fiji = question(json!({"point": {"lat": -17.0, "lon": 179.99}, "from": "2026-12-01T00:30:00Z",
                               "to": "2026-12-14T00:00:00Z"}));
    let (status, answer) = env.call("POST", "/api/cases/A/nearby", Some(&fiji)).await;
    assert_eq!(status, 202, "{answer}");
    let archive = source(&answer, "geo_adsb_archive");
    assert_eq!(archive["state"], "not_asked");
    assert!(archive["message"].as_str().unwrap().contains("24 hours"));
    let news = inputs("geo_gdelt").await;
    assert_eq!(news.len(), 2, "a box on each side");
    assert_eq!((&news[0]["date_from"], &news[0]["date_to"]), (&json!("2026-12-01"), &json!("2026-12-15")));
    let scenes = inputs("geo_cdse").await;
    assert_eq!(scenes[0]["date_from"], "2026-11-30", "the strip may have begun the day before");
    assert_eq!(inputs("geo_firms").await.len(), 1);

    // Chosen ones only, for an area.
    let ring = json!([[12, 55], [13, 55], [13, 56], [12, 56], [12, 55]]);
    let area = json!({"point": null, "radius_m": null, "area": {"type": "Polygon", "coordinates": [ring]},
                      "sources": ["geo_firms", "geo_adsb_archive"]});
    let (status, answer) = env.call("POST", "/api/cases/A/nearby", Some(&question(area))).await;
    assert_eq!(status, 202, "{answer}");
    assert_eq!(source(&answer, "geo_cdse")["message"], "not chosen");
    assert_eq!(inputs("geo_firms").await[1]["polygon"]["type"], "Polygon");

    let old = json!({"from": "2011-12-01T00:00:00Z", "to": "2011-12-02T00:00:00Z", "sources": ["geo_gdelt"]});
    let (status, answer) = env.call("POST", "/api/cases/A/nearby", Some(&question(old))).await;
    assert_eq!(status, 409, "{answer}");
    assert!(answer["detail"].as_str().unwrap().contains("1 April 2013"), "{answer}");
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs.job").fetch_one(env.db.pool()).await.unwrap();
    assert_eq!(jobs, 2, "a refusal leaves no job");
}

#[tokio::test]
async fn geo030_what_cannot_be_asked_is_refused() {
    let Some(env) = env().await else { return };
    let ask = |uri: &'static str, extra: Value| {
        let (env, body) = (&env, question(extra));
        async move { env.call("POST", uri, Some(&body)).await }
    };
    let (status, answer) = ask("/api/nearby", json!({"radius_m": 0})).await;
    assert_eq!((status, &answer["errors"][0]["loc"]), (422, &json!(["body", "radius_m"])), "{answer}");
    let (status, answer) = ask("/api/cases/A/nearby", json!({"sources": ["geo_opensky"]})).await;
    assert_eq!((status, &answer["errors"][0]["loc"]), (422, &json!(["body", "sources"])), "{answer}");
    assert_eq!(ask("/api/cases/A/nearby", json!({"sources": []})).await.0, 422);
    assert_eq!(ask("/api/cases/NONE/nearby", json!({})).await.0, 404);
    env.run(r#"UPDATE core."case" SET status = 'archived' WHERE id = 'A'"#, &[]).await;
    assert_eq!(ask("/api/cases/A/nearby", json!({})).await.0, 409);
    assert_eq!(env.call("GET", "/api/nearby/none", None).await.0, 404);
    // A job of another kind isn't one of these.
    env.earlier("B", "geo_firms", "FireDetection", &[]).await;
    let (job,): (String,) = sqlx::query_as("SELECT id FROM jobs.job").fetch_one(env.db.pool()).await.unwrap();
    assert_eq!(env.call("GET", &format!("/api/nearby/{job}"), None).await.0, 404);
}

#[tokio::test]
async fn geo030_a_source_that_cannot_be_read_is_named_and_the_others_answer() {
    let Some(env) = env().await else { return };
    env.earlier("A", "geo_firms", "FireDetection", &[fire(56.0, "2026-12-20T09:00:00Z", &sha('1'))]).await;
    sqlx::raw_sql("ALTER TABLE geo.vessel_position RENAME TO gone")
        .execute(env.test.owner().pool())
        .await
        .unwrap();
    let answer = env.held(&question(json!({}))).await;
    assert_eq!(source(&answer, "ships")["state"], "failed");
    assert_eq!(
        (source(&answer, "geo_firms")["state"].clone(), hits(&answer, "geo_firms").len()),
        (json!("found"), 1)
    );
}
