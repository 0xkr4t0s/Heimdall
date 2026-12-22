//! NFR-010 and the routes over the series, on a real database: what is stored and kept, and what is
//! told of it. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Env, conforms, square};
use heimdall_collector::process::maintain;
use heimdall_collector::store::{self, bucket};
use heimdall_collector::{IdType, Sighting};
use heimdall_core::timeutil::utcnow;
use heimdall_store::Database;
use heimdall_store::migrate::MIGRATOR;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

fn sighting(icao24: &str, ts: OffsetDateTime, lat: f64) -> Sighting {
    Sighting {
        icao24: icao24.to_owned(),
        ts,
        lat,
        lon: 5.0,
        alt_baro_ft: Some(30_000),
        gs_kt: Some(420.5),
        track_deg: Some(90.0),
        on_ground: false,
        callsign: Some("DLH7YA".to_owned()),
        squawk: None,
        method: Some("mlat".to_owned()),
        registration: Some("D-AIUP".to_owned()),
        type_code: Some("A320".to_owned()),
        military: false,
    }
}

async fn save(db: &Database, seen: &[Sighting]) {
    let mut tx = db.begin().await.unwrap();
    store::save(&mut tx, "adsb.fi", seen, 300).await.unwrap();
    tx.commit().await.unwrap();
}

/// A position every 30 seconds for half an hour from `start`.
async fn half_hour(db: &Database, start: OffsetDateTime) {
    for i in 0..60 {
        save(db, &[sighting("3c66b0", start + Duration::seconds(30 * i), 50.0 + i as f64 / 100.0)]).await;
    }
}

fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap()
}

/// Positions of 100 days ago and of today, and what the hourly maintenance leaves of them.
async fn keeps_samples_and_drops_the_rest(db: &Database, hypertable: bool) {
    let now = utcnow();
    let (old, today) = (bucket(now - Duration::days(100), 300), bucket(now - Duration::hours(1), 300));
    half_hour(db, old).await;
    half_hour(db, today).await;
    let count = async |table: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM geo.{table}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(db.pool()).await.unwrap()
    };
    assert_eq!((count("aircraft_position").await, count("aircraft_sample").await), (120, 12));
    let mut conn = db.acquire().await.unwrap();
    let is_hypertable: bool = sqlx::query_scalar("SELECT geo.is_hypertable('aircraft_position')")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(is_hypertable, hypertable);
    let bytes = store::series_bytes(&mut conn).await.unwrap();
    assert!(bytes.positions_bytes > 0 && bytes.samples_bytes > 0);

    // One day's chunk, or its 60 rows. (The half hour can straddle midnight.)
    let gone = maintain(db, 90).await.unwrap();
    assert!(if hypertable { (1..=2).contains(&gone) } else { gone == 60 }, "{gone}");
    assert_eq!((count("aircraft_position").await, count("aircraft_sample").await), (60, 12));
    assert_eq!(maintain(db, 90).await.unwrap(), 0);

    // The old track is still there, one point in five minutes; the new one in full.
    let track = async |from: OffsetDateTime| {
        let mut conn = db.acquire().await.unwrap();
        store::track(&mut conn, "3c66b0", from, from + Duration::hours(1), 100).await.unwrap()
    };
    let then = track(old).await;
    assert_eq!(
        then.points.iter().map(|p| p.ts).collect::<Vec<_>>(),
        (0..6).map(|i| old + Duration::minutes(5 * i)).collect::<Vec<_>>()
    );
    assert_eq!((then.points[1].lat, then.points[1].gs_kt), (50.1, Some(420.5)));
    let recent = track(today).await;
    assert_eq!((recent.points.len(), recent.sampled, recent.truncated), (60, false, false));
}

#[tokio::test]
async fn nfr010_old_positions_go_and_samples_stay_in_timescaledb() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let superuser = test_db.superuser();
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'timescaledb')",
    )
    .fetch_one(superuser.pool())
    .await
    .unwrap();
    if !available {
        #[allow(clippy::print_stderr)] // a skipped test says so
        {
            eprintln!("skipped: the test Postgres has no TimescaleDB");
        }
        return test_db.drop().await;
    }
    // On a connection of its own: the extension has to be made before anything else runs on one.
    let made = sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS timescaledb").execute(superuser.pool()).await;
    made.unwrap();
    superuser.close().await;
    let owner = test_db.owner();
    MIGRATOR.run(owner.pool()).await.unwrap();
    let db = test_db.runtime();
    keeps_samples_and_drops_the_rest(&db, true).await;

    // The old samples' chunk is settled, so it was compressed; today's isn't, and takes new rows.
    let compressed: Vec<(String, bool)> = sqlx::query_as(
        "SELECT hypertable_name::text, is_compressed FROM timescaledb_information.chunks
         WHERE hypertable_schema = 'geo' ORDER BY range_end",
    )
    .fetch_all(test_db.superuser().pool())
    .await
    .unwrap();
    assert_eq!(compressed.first(), Some(&("aircraft_sample".to_owned(), true)), "{compressed:?}");
    assert!(compressed.iter().any(|(name, done)| name == "aircraft_position" && !done), "{compressed:?}");
    test_db.drop().await;
}

#[tokio::test]
async fn nfr010_a_plain_postgres_keeps_the_same_rows() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let superuser = test_db.superuser();
    // The test image has it in every new database.
    let dropped =
        sqlx::raw_sql("DROP EXTENSION IF EXISTS timescaledb CASCADE").execute(superuser.pool()).await;
    dropped.unwrap();
    superuser.close().await;
    let owner = test_db.owner();
    MIGRATOR.run(owner.pool()).await.unwrap();
    keeps_samples_and_drops_the_rest(&test_db.runtime(), false).await;
    test_db.drop().await;
}

#[tokio::test]
async fn geo001_a_long_track_is_thinned_and_then_cut() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let start = bucket(utcnow() - Duration::hours(2), 300);
    half_hour(&db, start).await;
    let mut conn = db.acquire().await.unwrap();
    let mut track = async |limit| {
        let to = start + Duration::hours(1);
        store::track(&mut conn, "3c66b0", start, to, limit).await.unwrap()
    };
    let all = track(60).await;
    assert_eq!((all.points.len(), all.sampled, all.truncated), (60, false, false));
    assert!(all.points.is_sorted_by_key(|p| p.ts));
    let thinned = track(59).await;
    assert_eq!((thinned.points.len(), thinned.sampled, thinned.truncated), (6, true, false));
    let cut = track(4).await;
    assert_eq!((cut.points.len(), cut.sampled, cut.truncated), (4, true, true));
    assert_eq!(cut.points[0].ts, start + Duration::minutes(10), "the newest stay");
    drop(conn);
    test_db.drop().await;
}

#[tokio::test]
async fn geo001_what_an_aircraft_is_is_kept_up_to_date() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let start = utcnow().replace_nanosecond(0).unwrap() - Duration::hours(1);
    save(&db, &[sighting("3c66b0", start, 50.0)]).await;
    let read = async || store::aircraft(&mut db.acquire().await.unwrap(), "3c66b0").await.unwrap().unwrap();
    // Some seconds later and nothing else new: not worth a rewrite.
    let mut later = sighting("3c66b0", start + Duration::seconds(30), 50.1);
    save(&db, &[later.clone()]).await;
    assert_eq!(read().await.last_seen, start);
    // Another flight, from a source that doesn't know the registration.
    later.ts = start + Duration::seconds(40);
    later.callsign = Some("DLH8".to_owned());
    later.registration = None;
    later.military = true;
    save(&db, &[later]).await;
    let now = read().await;
    assert_eq!((now.first_seen, now.last_seen), (start, start + Duration::seconds(40)));
    assert_eq!((now.callsign.as_deref(), now.registration.as_deref()), (Some("DLH8"), Some("D-AIUP")));
    assert!(now.military);
    test_db.drop().await;
}

#[tokio::test]
async fn geo001_areas_and_watches_are_kept_through_the_api() {
    let Some(env) = Env::new(10, &[]).await else { return };
    env.case("c1").await;
    let new = json!({"name": " Ardennes ", "geometry": square(5.0, 50.0, 1.0), "case_id": "c1"});
    let (status, area) = env.send("POST", "/api/aois", Some(new)).await;
    assert_eq!(status, 201, "{area}");
    conforms("AoiOut", &area);
    assert_eq!((&area["name"], &area["active"]), (&json!("Ardennes"), &json!(true)));
    assert_eq!(area["geometry"]["coordinates"][0][2], json!([6, 51]));
    let uri = format!("/api/aois/{}", area["id"].as_str().unwrap());
    let changes = json!({"name": "Eifel", "geometry": square(6.0, 50.0, 0.5), "active": false});
    let (status, changed) = env.send("PATCH", &uri, Some(changes)).await;
    assert_eq!((status, &changed["name"], &changed["active"]), (200, &json!("Eifel"), &json!(false)));
    assert_eq!(changed["geometry"]["coordinates"][0][0], json!([6, 50]));
    let listed = env.get("/api/aois?case_id=c1").await;
    conforms("AoisOut", &listed);
    assert_eq!(listed["items"], json!([changed]));
    assert_eq!(env.get("/api/aois?case_id=c2").await["items"], json!([]));

    let refused = async |body: Value| {
        let (status, body) = env.send("POST", "/api/aois", Some(body)).await;
        (status, body["errors"][0]["loc"].clone())
    };
    let bow_tie = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 1], [1, 0], [0, 1], [0, 0]]]});
    let at = |field: &str| (422, json!(["body", field]));
    assert_eq!(refused(json!({"name": "x", "geometry": bow_tie})).await, at("geometry"));
    assert_eq!(refused(json!({"name": "x", "geometry": square(0.0, 0.0, 9.0)})).await, at("geometry"));
    assert_eq!(refused(json!({"name": " ", "geometry": square(0.0, 0.0, 1.0)})).await, at("name"));
    assert_eq!(refused(json!({"geometry": square(0.0, 0.0, 1.0)})).await, at("name"));
    let elsewhere = json!({"name": "x", "geometry": square(0.0, 0.0, 1.0), "case_id": "nope"});
    assert_eq!(refused(elsewhere).await.0, 404);
    assert_eq!(env.send("DELETE", &uri, None).await.0, 204);
    assert_eq!(env.send("DELETE", &uri, None).await.0, 404);
    assert_eq!(env.send("PATCH", &uri, Some(json!({}))).await.0, 404);

    let watch = env.watch("registration", "d-aiup").await;
    conforms("WatchOut", &watch);
    assert_eq!((&watch["identifier"], &watch["aircraft"]), (&json!("D-AIUP"), &Value::Null));
    let same = json!({"id_type": "registration", "identifier": "D-AIUP"});
    assert_eq!(env.send("POST", "/api/watches", Some(same)).await.0, 409);
    let in_a_case = json!({"id_type": "registration", "identifier": "D-AIUP", "case_id": "c1"});
    assert_eq!(env.send("POST", "/api/watches", Some(in_a_case)).await.0, 201);
    for (id_type, identifier, field) in [("imo", "9321483", "id_type"), ("mmsi", "002442000", "identifier")] {
        let bad = json!({"id_type": id_type, "identifier": identifier});
        let (status, body) = env.send("POST", "/api/watches", Some(bad)).await;
        assert_eq!((status, &body["errors"][0]["loc"]), (422, &json!(["body", field])));
    }
    save(&env.db, &[sighting("3c66b0", utcnow(), 50.0)]).await;
    let listed = env.get("/api/watches").await;
    conforms("WatchesOut", &listed);
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);
    assert_eq!(listed["items"][0]["aircraft"]["icao24"], "3c66b0");
    let uri = format!("/api/watches/{}", watch["id"].as_str().unwrap());
    assert_eq!(env.send("PATCH", &uri, Some(json!({"label": "The one"}))).await.1["label"], "The one");
    assert_eq!(env.send("DELETE", &uri, None).await.0, 204);
    assert_eq!(env.send("DELETE", &uri, None).await.0, 404);

    let done: Vec<String> = sqlx::query_scalar("SELECT action FROM core.audit_log ORDER BY id")
        .fetch_all(env.db.pool())
        .await
        .unwrap();
    assert_eq!(
        done,
        [
            "aoi.create",
            "aoi.update",
            "aoi.delete",
            "watch.create",
            "watch.create",
            "watch.update",
            "watch.delete"
        ]
    );
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_positions_and_tracks_are_told_for_a_time() {
    let Some(env) = Env::new(11, &[]).await else { return };
    let now = utcnow().replace_nanosecond(0).unwrap();
    let ago = |s| now - Duration::seconds(s);
    // One in the box, one that has left it, one long gone.
    save(
        &env.db,
        &[
            sighting("3c66b0", ago(60), 50.0),
            sighting("4ca87c", ago(120), 50.0),
            sighting("ae01ce", ago(900), 50.0),
        ],
    )
    .await;
    save(&env.db, &[sighting("4ca87c", ago(30), 52.0)]).await;
    let placed = env.get("/api/geo/positions?bbox=4,49,6,51").await;
    conforms("PositionsOut", &placed);
    let hexes = |placed: &Value| -> Vec<String> {
        let items = placed["items"].as_array().unwrap();
        items.iter().map(|p| p["icao24"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(hexes(&placed), ["3c66b0"]);
    let then = env.get(&format!("/api/geo/positions?bbox=4,49,6,51&at={}", rfc3339(ago(90)))).await;
    assert_eq!(hexes(&then), ["4ca87c"]);

    // Past the retention period the samples answer.
    let old = now - Duration::days(120);
    save(&env.db, &[sighting("3c66b0", old, 50.0)]).await;
    maintain(&env.db, 90).await.unwrap();
    let uri = format!("/api/geo/positions?bbox=4,49,6,51&at={}", rfc3339(old + Duration::minutes(5)));
    let then = env.get(&uri).await;
    assert_eq!((hexes(&then), &then["sampled"]), (vec!["3c66b0".to_owned()], &json!(true)));

    let track = env.get("/api/geo/tracks?id=3C66B0").await;
    conforms("TrackOut", &track);
    assert_eq!(track["points"].as_array().unwrap().len(), 1);
    assert_eq!(track["points"][0]["ts"], rfc3339(ago(60)));
    let (from, to) = (rfc3339(old - Duration::days(1)), rfc3339(now));
    let track = env.get(&format!("/api/geo/tracks?kind=aircraft&id=3c66b0&from={from}&to={to}")).await;
    assert_eq!(track["points"].as_array().unwrap().len(), 2);
    let unseen = env.get("/api/geo/tracks?id=000001").await;
    conforms("TrackOut", &unseen);
    assert_eq!((&unseen["aircraft"], &unseen["points"]), (&Value::Null, &json!([])));

    for uri in [
        "/api/geo/tracks",
        "/api/geo/tracks?id=D-AIUP",
        "/api/geo/tracks?id=3c66b0&kind=vessel",
        "/api/geo/tracks?id=3c66b0&from=2026-02-01T00:00:00Z&to=2026-01-01T00:00:00Z",
        "/api/geo/tracks?id=3c66b0&from=2020-01-01T00:00:00Z",
        "/api/geo/positions?bbox=6,49,4,51",
        "/api/geo/positions?bbox=4,49,6,51&at=yesterday",
    ] {
        assert_eq!(env.send("GET", uri, None).await.0, 422, "{uri}");
    }

    // A collector that never ran, with nothing to do.
    let state = env.get("/api/geo/collector").await;
    conforms("CollectorOut", &state);
    assert_eq!(
        (&state["running"], &state["stale"], &state["sources"]),
        (&json!(false), &json!(false), &json!([]))
    );
    assert_eq!(state["settings"]["retention_days"], 90);
    assert_eq!(IdType::from_name("icao24"), Some(IdType::Icao24));
    env.test_db.drop().await;
}
