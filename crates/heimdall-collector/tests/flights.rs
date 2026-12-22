//! GEO-001 on a real database and Redis: rounds of flight tracking against stand-in services on
//! loopback, their fallback and limits. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Env, answer, answer_at, plane, square};
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_collector::{HEARTBEAT_KEY, Round};
use heimdall_core::config::FlightSource::{AdsbFi, AdsbLol, AirplanesLive};
use heimdall_core::timeutil::utcnow;
use pretty_assertions::assert_eq;
use redis::AsyncCommands;
use serde_json::{Value, json};
use time::OffsetDateTime;

/// Without one airplanes.live isn't asked.
const LIVE_KEY: (&str, &str) = ("HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY", "k-live");

fn names(round: &Round) -> (usize, usize, usize) {
    (round.questions, round.answered, round.stored)
}

#[tokio::test]
async fn geo001_areas_and_watched_aircraft_become_a_time_series() {
    let Some(env) = Env::new(3, &[("HEIMDALL_COLLECTOR__ADSBLOL_API_KEY", "k-123")]).await else { return };
    let start = utcnow() - time::Duration::minutes(1);
    let step = Arc::new(Mutex::new(0.0_f64));
    let moved = step.clone();
    let server = ScriptedServer::start(move |request| {
        let step = *moved.lock().unwrap();
        // A clock that goes on by the step, so a new position is a newer one.
        let now = start + time::Duration::seconds_f64(step);
        if request.target.starts_with("/v2/point/") {
            // The second is in the circle but not in the area.
            answer_at(
                now,
                &[plane("3c66b0", 50.5 + step / 1000.0, 5.5, 1.0), plane("4ca87c", 50.5, 6.2, 1.0)],
            )
        } else {
            answer_at(now, &[plane("ae01ce", 10.0 + step / 1000.0, 20.0, 2.0)])
        }
    })
    .await
    .unwrap();
    let mut flights = env.flights(&[(AdsbLol, &server)]);

    assert_eq!(names(&flights.round().await.unwrap()), (0, 0, 0));
    assert_eq!(server.requests(), [], "nothing is watched, so nobody is asked");

    let area = json!({"name": "Ardennes", "geometry": square(5.0, 50.0, 1.0)});
    assert_eq!(env.send("POST", "/api/aois", Some(area)).await.0, 201);
    env.watch("icao24", "AE01CE").await;
    env.watch("callsign", "dlh7ya").await;
    assert_eq!(names(&flights.round().await.unwrap()), (3, 3, 2));
    assert_eq!(server.targets(), ["/v2/point/50.5000/5.5000/36", "/v2/hex/ae01ce", "/v2/callsign/DLH7YA"]);
    let request = &server.requests()[0];
    assert_eq!(request.header("x-api-key"), Some("k-123"));
    assert!(!request.header("user-agent").unwrap().is_empty());

    // The same answer again says nothing new, to this collector and to one that just started.
    assert_eq!(flights.round().await.unwrap().stored, 0);
    assert_eq!(env.flights(&[(AdsbLol, &server)]).round().await.unwrap().stored, 0);
    *step.lock().unwrap() = 30.0;
    assert_eq!(flights.round().await.unwrap().stored, 2);
    assert_eq!(env.count("aircraft_position").await, 4);
    // One sample per interval; the half minute can straddle two.
    assert!((2..=4).contains(&env.count("aircraft_sample").await));

    let track = env.get("/api/geo/tracks?id=3c66b0").await;
    let lats: Vec<&Value> = track["points"].as_array().unwrap().iter().map(|p| &p["lat"]).collect();
    assert_eq!(lats, [&json!(50.5), &json!(50.53)]);
    assert_eq!(track["points"][0]["source"], "adsb.lol");
    assert_eq!(track["aircraft"]["registration"], "D-AIUP");
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_the_next_source_answers_when_one_fails() {
    let Some(env) = Env::new(4, &[LIVE_KEY]).await else { return };
    let status = Arc::new(AtomicU16::new(503));
    let first = status.clone();
    let lol = ScriptedServer::start(move |_| Reply::status(first.load(Ordering::Relaxed))).await.unwrap();
    let live = ScriptedServer::start(|_| Reply::status(403).body("contact us")).await.unwrap();
    let fi = ScriptedServer::start(|_| answer(&[plane("4ca87c", 1.0, 2.0, 0.0)])).await.unwrap();
    env.watch("icao24", "4ca87c").await;
    let mut flights = env.flights(&[(AdsbLol, &lol), (AirplanesLive, &live), (AdsbFi, &fi)]);
    assert_eq!(flights.round().await.unwrap().answered, 1);
    // They rest now, so the next round goes to the third at once.
    assert_eq!(flights.round().await.unwrap().answered, 1);
    assert_eq!((lol.requests().len(), live.requests().len(), fi.requests().len()), (1, 1, 2));
    // Each key goes to its own service.
    let key = |server: &ScriptedServer| server.requests()[0].header("x-api-key").map(str::to_owned);
    assert_eq!([key(&lol), key(&live), key(&fi)], [None, Some("k-live".to_owned()), None]);
    assert_eq!(fi.targets()[0], "/v2/icao/4ca87c");

    let state = flights.status();
    let faults: Vec<_> = state.iter().map(|s| (s.name, s.error_class)).collect();
    assert_eq!(
        faults,
        [("adsb.lol", Some("SourceUnavailable")), ("airplanes.live", Some("Blocked")), ("adsb.fi", None)]
    );
    let rest = |n: usize| (state[n].resting_until.unwrap() - utcnow()).whole_seconds();
    assert!((25..=38).contains(&rest(0)) && rest(1) > 3500, "{} {}", rest(0), rest(1));

    // As the API tells it.
    let seen = env.get("/api/geo/collector").await;
    common::conforms("CollectorOut", &seen);
    assert_eq!(seen["sources"][1]["error"], "airplanes.live: HTTP 403");
    assert_eq!((&seen["stale"], &seen["active_watches"]), (&json!(false), &json!(1)));
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr005_a_source_without_tokens_is_passed_over() {
    // 25 a day: a burst of one.
    let Some(env) = Env::new(5, &[("HEIMDALL_COLLECTOR__ADSBLOL_REQUESTS_PER_DAY", "25")]).await else {
        return;
    };
    let lol = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    let fi = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    env.watch("icao24", "4ca87c").await;
    env.watch("registration", "G-KELS").await;
    env.watch("callsign", "DLH7YA").await;
    let mut flights = env.flights(&[(AdsbLol, &lol), (AdsbFi, &fi)]);
    let started = std::time::Instant::now();
    assert_eq!(names(&flights.round().await.unwrap()), (3, 3, 0));
    assert_eq!((lol.requests().len(), fi.requests().len()), (1, 2));
    assert!(started.elapsed() >= Duration::from_secs(1), "the second question to adsb.fi waits its turn");

    // The only source is out for the day: the question stays open, and nobody is hammered.
    let mut alone = env.flights(&[(AdsbLol, &lol)]);
    assert_eq!(names(&alone.round().await.unwrap()), (3, 0, 0));
    assert_eq!(lol.requests().len(), 1);
    assert!(alone.status()[0].error_class.is_none(), "it didn't fail");
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_a_source_that_needs_a_key_is_not_asked_without_one() {
    // An empty variable, as `.env.example` has it, is no key.
    let vars = [("HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY", "")];
    let Some(env) = Env::new(10, &vars).await else { return };
    let live = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    let fi = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    env.watch("icao24", "4ca87c").await;
    let mut flights = env.flights(&[(AirplanesLive, &live), (AdsbFi, &fi)]);
    assert_eq!(names(&flights.round().await.unwrap()), (1, 1, 0));
    assert_eq!((live.requests().len(), fi.requests().len()), (0, 1));
    let seen = env.get("/api/geo/collector").await;
    common::conforms("CollectorOut", &seen);
    assert_eq!(seen["sources"][0]["error_class"], "NotConfigured");
    let error = seen["sources"][0]["error"].as_str().unwrap();
    assert!(error.contains("HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY"), "{error}");
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_a_source_that_says_wait_is_left_alone_that_long() {
    let Some(env) = Env::new(6, &[LIVE_KEY]).await else { return };
    let lol = ScriptedServer::start(|_| Reply::status(429).header("Retry-After", "7200")).await.unwrap();
    let live = ScriptedServer::start(|_| Reply::ok("<html>down for maintenance</html>")).await.unwrap();
    let fi = ScriptedServer::start(|_| Reply::drop_connection()).await.unwrap();
    env.watch("icao24", "4ca87c").await;
    let mut flights = env.flights(&[(AdsbLol, &lol), (AirplanesLive, &live), (AdsbFi, &fi)]);
    assert_eq!(names(&flights.round().await.unwrap()), (1, 0, 0));
    let state = flights.status();
    assert_eq!(
        state.iter().map(|s| s.error_class.unwrap()).collect::<Vec<_>>(),
        ["RateLimited", "ParseError", "SourceUnavailable"]
    );
    assert!((state[0].resting_until.unwrap() - utcnow()).whole_seconds() > 7100);
    // The URL names the aircraft watched, so it is in no message.
    assert!(state.iter().all(|s| !s.error.as_ref().unwrap().contains("4ca87c")), "{state:?}");
    assert_eq!(env.get("/api/geo/collector").await["stale"], true);
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_nobody_is_asked_when_the_route_is_down() {
    // Nothing listens on port 1.
    let vars =
        [("HEIMDALL_COLLECTOR__ROUTE", "vpn"), ("HEIMDALL_EGRESS__ROUTES__VPN__PROXY", "http://127.0.0.1:1")];
    let Some(env) = Env::new(7, &vars).await else { return };
    let server = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    env.watch("icao24", "4ca87c").await;
    let mut flights = env.flights(&[(AdsbLol, &server)]);
    let error = flights.round().await.unwrap_err().to_string();
    assert!(error.contains("vpn"), "{error}");
    assert_eq!(server.requests(), []);
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_what_is_switched_off_or_archived_is_not_asked_about() {
    let Some(env) = Env::new(8, &[]).await else { return };
    env.case("c1").await;
    env.case("c2").await;
    let server = ScriptedServer::start(|_| answer(&[])).await.unwrap();
    let mut flights = env.flights(&[(AdsbLol, &server)]);
    for (case, hex) in [("c1", "4ca87c"), ("c2", "3c66b0"), ("c2", "4ca87c")] {
        let body = json!({"id_type": "icao24", "identifier": hex, "case_id": case});
        assert_eq!(env.send("POST", "/api/watches", Some(body)).await.0, 201);
    }
    let off = env.watch("registration", "G-KELS").await;
    let uri = format!("/api/watches/{}", off["id"].as_str().unwrap());
    assert_eq!(env.send("PATCH", &uri, Some(json!({"active": false}))).await.1["active"], false);
    flights.round().await.unwrap();
    sqlx::query(r#"UPDATE core."case" SET status = 'archived' WHERE id = 'c2'"#)
        .execute(env.db.pool())
        .await
        .unwrap();
    flights.round().await.unwrap();
    assert_eq!(server.targets(), ["/v2/hex/3c66b0,4ca87c", "/v2/hex/4ca87c"]);
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo001_the_collector_writes_its_heartbeat() {
    let mut check = common::redis(9).await;
    let before = OffsetDateTime::now_utc().unix_timestamp();
    let beat = heimdall_collector::process::heartbeat(check.clone(), Duration::from_secs(30));
    assert!(tokio::time::timeout(Duration::from_secs(1), beat).await.is_err(), "it goes on");
    let value: String = check.get(HEARTBEAT_KEY).await.unwrap();
    let at: f64 = value.parse().unwrap();
    assert!(at >= before as f64 && at < before as f64 + 5.0, "{value}");
    let ttl: i64 = check.ttl(HEARTBEAT_KEY).await.unwrap();
    assert!((110..=120).contains(&ttl), "int(30 * 4) seconds: {ttl}");
}
