//! GEO-007 on a real database: positions as the collector stores them, and what the tick makes of them.
//! What each position means is in `src/areas/presence.rs`. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Env, documented, env};
use heimdall_collector::process::HEARTBEAT_KEY;
use heimdall_collector::{flights, ships};
use heimdall_graph::routes::output::pydantic_time;
use heimdall_jobs::models::now;
use heimdall_monitors::areas::Areas;
use pretty_assertions::assert_eq;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};

/// The degree north-east of 0, 0, sixty nautical miles a side.
const AREA: &str = "INSERT INTO geo.aoi (id, case_id, name, geom) VALUES
    ('AREA', 'CASE', 'The strait', ST_MakeEnvelope(0, 0, 1, 1, 4326))";
const URI: &str = "/api/aois/AREA/alerts";

/// A test's minutes, from a moment past on, so that nothing lies in the future.
struct World {
    env: Env,
    /// The collector's state is under fixed keys, so each test has a Redis database of its own.
    redis: ConnectionManager,
    start: OffsetDateTime,
}

impl World {
    /// The collector listens, and the alerts have been on for half an hour.
    async fn new(database: u8, alerts: Value) -> Option<Self> {
        let env = env().await?;
        let url = std::env::var("HEIMDALL_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
        let url = format!("{}/{database}", url.rsplit_once('/').unwrap().0);
        let redis = ConnectionManager::new(redis::Client::open(url).unwrap()).await.unwrap();
        env.sql(AREA).await;
        let (status, answer) = env.call("PUT", URI, Some(alerts)).await;
        assert_eq!(status, 200, "{answer}");
        let world = Self { env, redis, start: now() - Duration::hours(30) };
        world.listens(true, &[]).await;
        for minute in [-30, -20, -10, 0] {
            assert_eq!(world.tick(minute).await, Vec::<String>::new());
        }
        Some(world)
    }

    fn at(&self, minute: i64) -> OffsetDateTime {
        self.start + Duration::minutes(minute)
    }

    /// The flight services last answered in the far future: at every tick of the test, just now.
    async fn listens(&self, listens: bool, left_out: &[&str]) {
        let mut redis = self.redis.clone();
        let last_ok = listens.then(|| pydantic_time(now() + Duration::days(9)));
        let flights = json!([{"name": "adsb.lol", "last_ok": last_ok}]).to_string();
        let ships =
            json!({"connected": listens, "areas_left_out": left_out, "vessels_left_out": []}).to_string();
        let _: () = redis.set(HEARTBEAT_KEY, "1").await.unwrap();
        let _: () = redis.set(flights::STATUS_KEY, flights).await.unwrap();
        let _: () = redis.set(ships::SHIPS_STATUS_KEY, ships).await.unwrap();
    }

    /// A ship on the way east at 12 knots.
    async fn ship(&self, mmsi: i32, minute: i64, lon: f64) {
        sqlx::query(
            "INSERT INTO geo.vessel_position (ts, lat, lon, mmsi, sog_kt, cog_deg, method, source)
             VALUES ($1, 0.5, $2, $3, 12, 90, 'class_a', 'x')",
        )
        .bind(self.at(minute))
        .bind(lon)
        .bind(mmsi)
        .execute(self.env.db.pool())
        .await
        .unwrap();
    }

    async fn aircraft(&self, icao24: &str, minute: i64, lat: f64, lon: f64) {
        sqlx::query(
            "INSERT INTO geo.aircraft_position (ts, lat, lon, icao24, gs_kt, track_deg, alt_baro_ft, on_ground, source)
             VALUES ($1, $2, $3, $4, 120, 90, 20000, false, 'x')",
        )
        .bind(self.at(minute))
        .bind(lat)
        .bind(lon)
        .bind(icao24)
        .execute(self.env.db.pool())
        .await
        .unwrap();
    }

    /// The titles of the alerts this minute's look raises.
    async fn tick(&self, minute: i64) -> Vec<String> {
        let before = self.env.alerts().await.len();
        let raised = Areas { db: &self.env.db, redis: &self.redis }.tick(self.at(minute)).await.unwrap();
        let alerts = self.env.alerts().await;
        assert_eq!(alerts.len(), before + raised);
        alerts[..raised].iter().map(|a| a["title"].as_str().unwrap().to_owned()).collect()
    }

    async fn done(self) {
        self.env.test.drop().await;
    }
}

fn everything(who: &str) -> Value {
    json!({"aircraft": true, "vessels": true, "who": who, "enter": true, "leave": true, "dark_min": 60})
}

#[tokio::test]
async fn geo007_a_track_that_enters_raises_exactly_one_alert() {
    let Some(world) = World::new(1, everything("any")).await else { return };
    world
        .env
        .sql(
            "INSERT INTO geo.vessel (mmsi, name, first_seen, last_seen) VALUES (244000001, 'NORDIC STAR', now(), now())",
        )
        .await;
    world.ship(244_000_001, 1, -0.05).await;
    assert_eq!(world.tick(1).await, Vec::<String>::new());
    let mut told = Vec::new();
    for minute in 2..=12 {
        #[allow(clippy::cast_precision_loss)]
        world.ship(244_000_001, minute, 0.05 * minute as f64).await;
        told.extend(world.tick(minute).await);
    }
    assert_eq!(told, ["The strait: NORDIC STAR entered"]);
    let alert = world.env.alerts().await.remove(0);
    documented("AlertOut", &alert);
    assert_eq!((&alert["kind"], &alert["case_id"]), (&json!("area"), &json!("CASE")));
    let payload = &alert["payload"];
    assert_eq!(payload["counts"], json!({"enter": 1}));
    assert_eq!((&payload["area_id"], &payload["area"]), (&json!("AREA"), &json!("The strait")));
    let event = &payload["events"][0];
    assert_eq!((&event["what"], &event["how"]), (&json!("enter"), &json!("crossed")));
    assert_eq!(
        (&event["kind"], &event["id"], &event["lon"]),
        (&json!("vessel"), &json!("244000001"), &json!(0.1))
    );
    assert_eq!(event["ts"], json!(pydantic_time(world.at(2))));

    // It leaves while another is first heard coming in: one alert for both.
    world.ship(244_000_001, 13, 1.1).await;
    world.ship(244_000_002, 13, 0.01).await;
    assert_eq!(world.tick(13).await, ["The strait: 1 entered, 1 left"]);
    world.done().await;
}

#[tokio::test]
async fn geo007_two_workers_at_once_raise_one_alert() {
    let Some(world) = World::new(6, everything("any")).await else { return };
    world.ship(244_000_001, 1, 0.5).await;
    let areas = Areas { db: &world.env.db, redis: &world.redis };
    let (one, other) = tokio::join!(areas.tick(world.at(1)), areas.tick(world.at(1)));
    assert_eq!(one.unwrap() + other.unwrap(), 1);
    assert_eq!(world.env.alerts().await.len(), 1);
    world.done().await;
}

#[tokio::test]
async fn geo007_only_watched_ones_unless_everyone_is_asked_for() {
    let Some(world) = World::new(2, everything("watched")).await else { return };
    world
        .env
        .sql(
            r#"INSERT INTO core."case" (id, title) VALUES ('OTHER', 'Another');
               INSERT INTO geo.watch (id, case_id, kind, id_type, identifier, label) VALUES
                 ('W1', 'CASE', 'vessel', 'mmsi', '244000001', 'The tanker'),
                 ('W2', 'OTHER', 'vessel', 'mmsi', '244000002', ''),
                 ('W3', NULL, 'aircraft', 'registration', 'EI-DVM', '');
               INSERT INTO geo.aircraft (icao24, registration, first_seen, last_seen)
                 VALUES ('4ca87c', 'EI-DVM', now(), now())"#,
        )
        .await;
    for mmsi in [244_000_001, 244_000_002, 244_000_003] {
        world.ship(mmsi, 1, 0.5).await;
    }
    assert_eq!(world.tick(1).await, ["The strait: The tanker was first heard inside"]);
    world.aircraft("4ca87c", 2, 0.5, 0.01).await;
    world.aircraft("4ca87d", 2, 0.5, 0.01).await;
    assert_eq!(world.tick(2).await, ["The strait: EI-DVM entered"]);
    // Asking for everyone later doesn't bring up who was there already.
    assert_eq!(world.env.call("PUT", URI, Some(everything("any"))).await.0, 200);
    assert_eq!(world.tick(3).await, Vec::<String>::new());
    world.ship(244_000_004, 4, 0.5).await;
    assert_eq!(world.tick(4).await, ["The strait: Ship 244000004 was first heard inside"]);
    // An archived case rests.
    world.env.sql(r#"UPDATE core."case" SET status = 'archived' WHERE id = 'CASE'"#).await;
    world.ship(244_000_005, 5, 0.5).await;
    assert_eq!(world.tick(5).await, Vec::<String>::new());
    world.done().await;
}

#[tokio::test]
async fn geo007_dark_is_told_once_and_not_when_nobody_listened() {
    let Some(world) = World::new(3, everything("any")).await else { return };
    let silent = |from: i64, to: i64| {
        let world = &world;
        async move {
            let mut told = Vec::new();
            for minute in (from..=to).step_by(5) {
                told.extend(world.tick(minute).await.into_iter().map(|t| (minute, t)));
            }
            told
        }
    };
    world.ship(244_000_001, 1, 0.5).await;
    world.tick(1).await;
    // The connection is down from minute 20 to 40, so an hour of silence is over at 100.
    assert_eq!(silent(5, 20).await, []);
    world.listens(false, &[]).await;
    assert_eq!(silent(25, 40).await, []);
    world.listens(true, &[]).await;
    assert_eq!(silent(45, 200).await, [(100, "The strait: Ship 244000001 went dark".to_owned())]);
    let alert = world.env.alerts().await.remove(0);
    assert_eq!(alert["payload"]["events"][0]["silent_s"], 99 * 60);
    world.ship(244_000_001, 203, 0.6).await;
    assert_eq!(world.tick(205).await, ["The strait: Ship 244000001 is heard again"]);

    // An area the network doesn't take isn't listened to either, for ships.
    world.listens(true, &["AREA"]).await;
    assert_eq!(silent(210, 400).await, []);
    world.done().await;
}

#[tokio::test]
async fn geo007_an_unwatched_aircraft_that_loiters_is_told_once() {
    let alerts = json!({"aircraft": true, "loiter_min": 60, "severity": "warning"});
    let Some(world) = World::new(4, alerts).await else { return };
    let mut told = Vec::new();
    for minute in 1..=90_i32 {
        // Round and round, 12 minutes a turn, and another straight across at 45 kt.
        let (sin, cos) = (f64::from(minute) / 12.0 * std::f64::consts::TAU).sin_cos();
        world.aircraft("4ca87c", minute.into(), 0.5 + sin / 12.0, 0.5 + cos / 12.0).await;
        world.aircraft("4ca87d", minute.into(), 0.5, f64::from(minute) / 80.0).await;
        told.extend(world.tick(minute.into()).await.into_iter().map(|t| (minute, t)));
    }
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        (60..=66).contains(&told[0].0) && told[0].1 == "The strait: Aircraft 4ca87c is loitering",
        "{told:?}"
    );
    assert_eq!(world.env.alerts().await[0]["severity"], "warning");
    world.done().await;
}

#[tokio::test]
async fn geo007_a_changed_area_starts_over() {
    let Some(world) = World::new(5, everything("any")).await else { return };
    world.ship(244_000_001, 1, 0.9).await;
    world.ship(244_000_002, 1, 1.5).await;
    assert_eq!(world.tick(1).await.len(), 1);
    world.env.sql("UPDATE geo.aoi SET geom = ST_MakeEnvelope(1.2, 0, 2, 1, 4326)").await;
    assert_eq!(world.tick(2).await, Vec::<String>::new(), "who is in the new one was there");
    // A new name is not another area.
    world.env.sql("UPDATE geo.aoi SET name = 'The sound'").await;
    for minute in [10, 18] {
        world.tick(minute).await;
    }
    world.ship(244_000_003, 19, 1.21).await;
    assert_eq!(world.tick(19).await, ["The sound: Ship 244000003 entered"]);
    // Off for a day: who came in meanwhile is there, not entering.
    world.ship(244_000_004, 1200, 1.5).await;
    assert_eq!(world.tick(1203).await, Vec::<String>::new());
    world.done().await;
}

#[tokio::test]
async fn geo007_the_routes_answer_as_documented() {
    let Some(env) = env().await else { return };
    env.sql(AREA).await;
    let whole =
        json!({"aircraft": false, "vessels": true, "leave": true, "dark_min": 120, "severity": "critical"});
    let (status, set) = env.call("PUT", URI, Some(whole)).await;
    assert_eq!(status, 200, "{set}");
    documented("AreaAlertOut", &set);
    assert_eq!(
        (&set["who"], &set["enter"], &set["dark_min"]),
        (&json!("watched"), &json!(false), &json!(120))
    );
    let (_, list) = env.call("GET", "/api/area-alerts?case_id=CASE", None).await;
    documented("AreaAlertsOut", &list);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(env.call("GET", "/api/area-alerts?case_id=OTHER", None).await.1, json!({"items": []}));

    for (wrong, field) in [
        (json!({"enter": true}), "aircraft"),
        (json!({"vessels": true}), "enter"),
        (json!({"vessels": true, "dark_min": 29}), "dark_min"),
        (json!({"vessels": true, "loiter_min": 1441}), "loiter_min"),
        (json!({"vessels": true, "enter": true, "who": "me"}), "who"),
    ] {
        let (status, answer) = env.call("PUT", URI, Some(wrong)).await;
        assert_eq!(status, 422, "{answer}");
        assert!(answer.to_string().contains(field), "{answer}");
    }
    let fine = json!({"vessels": true, "enter": true});
    assert_eq!(env.call("PUT", "/api/aois/NONE/alerts", Some(fine)).await.0, 404);
    assert_eq!(env.call("DELETE", URI, None).await.0, 204);
    assert_eq!(env.call("DELETE", URI, None).await.0, 404);
    let actions = env
        .text("SELECT string_agg(action, ' ' ORDER BY id) FROM core.audit_log WHERE subject_id = 'AREA'")
        .await;
    assert_eq!(actions, "area_alert.set area_alert.delete");
    env.test.drop().await;
}
