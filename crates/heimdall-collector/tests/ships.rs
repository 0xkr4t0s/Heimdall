//! GEO-002 on a real database and Redis: the connection to a stand-in AIS network on loopback that
//! drops it, refuses it, limits it and falls silent, and what is stored of what it says. Skipped
//! without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use common::{Env, conforms, ship, ship_static, square};
use heimdall_collector::process::maintain;
use heimdall_collector::ships::SHIPS_STATUS_KEY;
use heimdall_collector::store::bucket;
use heimdall_collector::{HEARTBEAT_KEY, Pace, Ships};
use heimdall_core::timeutil::utcnow;
use heimdall_egress::DEFAULT_USER_AGENT;
use pretty_assertions::assert_eq;
use redis::AsyncCommands;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::{Duration as Span, OffsetDateTime};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(10);
/// What Open Waters allows without a token.
fn anonymous() -> Value {
    json!({"conns": 2, "rate": 20, "area": 100, "mmsis": 10})
}

/// One connection of the collector to the stand-in, for the test to answer.
struct Session {
    headers: HeaderMap,
    socket: WebSocket,
}

impl Session {
    async fn say(&mut self, message: &Value) {
        self.socket.send(Message::text(message.to_string())).await.unwrap();
    }

    async fn welcome(&mut self, limits: Value) {
        self.say(&json!({"type": "welcome", "role": "anonymous", "limits": limits})).await;
    }

    /// The next message of the collector. `None` when it closed the connection.
    async fn heard(&mut self) -> Option<Value> {
        loop {
            match timeout(PATIENCE, self.socket.recv()).await.expect("the collector says nothing") {
                Some(Ok(Message::Text(text))) => return Some(serde_json::from_str(&text).unwrap()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }
}

type Refusals = Arc<Mutex<VecDeque<StatusCode>>>;

/// An AIS network on loopback.
struct Network {
    url: String,
    sessions: mpsc::UnboundedReceiver<Session>,
    /// Statuses to refuse the next connections with.
    refusals: Refusals,
}

impl Network {
    async fn start() -> Self {
        async fn open(
            State((sessions, refusals)): State<(mpsc::UnboundedSender<Session>, Refusals)>,
            headers: HeaderMap,
            upgrade: WebSocketUpgrade,
        ) -> Response {
            if let Some(status) = refusals.lock().unwrap().pop_front() {
                return status.into_response();
            }
            upgrade.on_upgrade(async move |socket| {
                let _ = sessions.send(Session { headers, socket });
            })
        }
        let (sender, sessions) = mpsc::unbounded_channel();
        let refusals = Refusals::default();
        let app = Router::new().route("/v1/stream", get(open)).with_state((sender, refusals.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/stream", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, sessions, refusals }
    }

    async fn session(&mut self) -> Session {
        timeout(PATIENCE, self.sessions.recv()).await.expect("the collector doesn't connect").unwrap()
    }

    /// The next connection, greeted, and what it subscribes to.
    async fn subscribed(&mut self) -> (Session, Value) {
        let mut session = self.session().await;
        session.welcome(anonymous()).await;
        let subscription = session.heard().await.unwrap();
        (session, subscription)
    }

    async fn env(&self, redis_number: u8, vars: &[(&str, &str)]) -> Option<Env> {
        let mut vars = vars.to_vec();
        vars.insert(0, ("HEIMDALL_COLLECTOR__AIS_URL", &self.url));
        Env::new(redis_number, &vars).await
    }
}

/// A hundred times faster than the real pauses, and patient with a slow test machine.
const FAST: Pace = Pace {
    targets: Duration::from_millis(100),
    store: Duration::from_millis(50),
    silence: Duration::from_secs(30),
    rest: Duration::from_millis(100),
    settled: Duration::from_secs(60),
};

/// The ship tracker, running until the test ends.
struct Running(JoinHandle<()>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn run(env: &Env, pace: Pace) -> Running {
    let mut ships = Ships::with_pace(env.db.clone(), env.redis.clone(), env.settings.clone(), pace);
    Running(tokio::spawn(async move { ships.run().await }))
}

async fn area(env: &Env, name: &str, geometry: Value) -> String {
    let body = json!({"name": name, "geometry": geometry});
    let (status, area) = env.send("POST", "/api/aois", Some(body)).await;
    assert_eq!(status, 201, "{area}");
    area["id"].as_str().unwrap().to_owned()
}

/// The state the collector wrote, once `done` holds of it.
async fn status(env: &Env, done: impl Fn(&Value) -> bool) -> Value {
    let mut redis = env.redis.clone();
    let mut last = Value::Null;
    for _ in 0..500 {
        let text: Option<String> = redis.get(SHIPS_STATUS_KEY).await.unwrap();
        last = text.map_or(Value::Null, |t| serde_json::from_str(&t).unwrap());
        if done(&last) {
            return last;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("the state stays {last}");
}

async fn stored(env: &Env, table: &str, rows: i64) {
    let mut now = 0;
    for _ in 0..500 {
        now = env.count(table).await;
        if now == rows {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("{table} has {now} rows, not {rows}");
}

fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap()
}

#[tokio::test]
async fn geo002_ships_in_an_area_and_watched_ones_are_stored() {
    let mut network = Network::start().await;
    let Some(env) = network.env(4, &[("HEIMDALL_COLLECTOR__AIS_API_KEY", "k-ship")]).await else { return };
    // Half of its box.
    let triangle =
        json!({"type": "Polygon", "coordinates": [[[5.0, 60.0], [6.0, 60.0], [5.0, 61.0], [5.0, 60.0]]]});
    area(&env, "Bergen", triangle).await;
    let watch = env.watch("mmsi", " 244123456 ").await;
    conforms("WatchOut", &watch);
    assert_eq!((&watch["kind"], &watch["identifier"]), (&json!("vessel"), &json!("244123456")));
    let again = json!({"id_type": "mmsi", "identifier": "244123456"});
    let (code, problem) = env.send("POST", "/api/watches", Some(again)).await;
    assert_eq!((code, &problem["detail"]), (409, &json!("this vessel is already watched here")));

    let _running = run(&env, FAST);
    let (mut session, subscription) = network.subscribed().await;
    assert_eq!(session.headers["authorization"], "Bearer k-ship");
    assert_eq!(session.headers["user-agent"], DEFAULT_USER_AGENT);
    assert_eq!(
        subscription,
        json!({"type": "subscribe", "snapshot": true, "bbox": [[60.0, 5.0, 61.0, 6.0]], "mmsi": [244_123_456]})
    );
    let start = utcnow().replace_nanosecond(0).unwrap() - Span::minutes(3);
    for event in [
        ship(257_000_001, start, 60.2, 5.2),
        // Too soon after the last one to say anything new, and then late enough.
        ship(257_000_001, start + Span::seconds(10), 60.21, 5.21),
        ship(257_000_001, start + Span::seconds(40), 60.24, 5.24),
        // In the box, not in the area.
        ship(257_000_002, start, 60.9, 5.9),
        ship_static(257_000_002, start, "ELSEWHERE", 60.9, 5.9),
        // Anywhere at all, as it is watched.
        ship(244_123_456, start, 51.4, 3.6),
        ship_static(257_000_001, start + Span::seconds(50), "NORDLYS", 60.24, 5.24),
    ] {
        session.say(&event).await;
    }
    stored(&env, "vessel_position", 3).await;
    stored(&env, "vessel", 2).await;

    let track = env.get("/api/geo/vessel-tracks?mmsi=257000001").await;
    conforms("VesselTrackOut", &track);
    let points = track["points"].as_array().unwrap();
    assert_eq!(points.len(), 2);
    assert_eq!(
        points[0],
        json!({"ts": rfc3339(start), "lat": 60.2, "lon": 5.2, "sog_kt": 12.5, "cog_deg": 90.0, "heading_deg": 91,
               "nav_status": 0, "method": "class_a", "source": "kystverket"})
    );
    let vessel = &track["vessel"];
    assert_eq!((&vessel["name"], &vessel["imo"]), (&json!("NORDLYS"), &json!(9_321_483)));
    assert_eq!((&vessel["length_m"], &vessel["destination"]), (&json!(180), &json!("BERGEN")));
    assert_eq!(env.get("/api/watches").await["items"][0]["vessel"]["mmsi"], 244_123_456);

    let mut redis = env.redis.clone();
    let _: () = redis.set(HEARTBEAT_KEY, utcnow().unix_timestamp()).await.unwrap();
    status(&env, |s| s["connected"] == true && !s["last_message"].is_null()).await;
    let state = env.get("/api/geo/collector").await;
    conforms("CollectorOut", &state);
    let ships = &state["ships"];
    assert_eq!((&ships["connected"], &ships["stale"]), (&json!(true), &json!(false)));
    assert_eq!(ships["credits"], json!(["Contains data from Kystverket"]));
    assert!(!state.to_string().contains("k-ship"));
    assert_eq!((&state["active_watches"], &ships["active_watches"]), (&json!(0), &json!(1)));
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_a_connection_that_breaks_is_opened_again() {
    let mut network = Network::start().await;
    let Some(env) = network.env(5, &[]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    network.refusals.lock().unwrap().push_back(StatusCode::SERVICE_UNAVAILABLE);
    let pace = Pace { rest: Duration::from_millis(500), ..FAST };
    let _running = run(&env, pace);
    let down = status(&env, |s| !s["error"].is_null()).await;
    assert_eq!((&down["connected"], &down["error"]), (&json!(false), &json!("HTTP 503")));
    assert_eq!(down["error_class"], "SourceUnavailable");
    assert!(!down["resting_until"].is_null());

    let (mut session, first) = network.subscribed().await;
    assert_eq!(session.headers.get("authorization"), None);
    assert_eq!(first["bbox"], json!([[60.0, 5.0, 61.0, 6.0]]));
    status(&env, |s| s["connected"] == true && s["error"].is_null() && s["resting_until"].is_null()).await;
    let start = utcnow() - Span::minutes(5);
    session.say(&ship(257_000_001, start, 60.5, 5.5)).await;
    // It breaks before the position was stored, or after: it is there either way.
    drop(session);
    let broken = status(&env, |s| s["connected"] == false).await;
    assert_eq!(broken["error_class"], "SourceUnavailable");
    stored(&env, "vessel_position", 1).await;

    // An area drawn meanwhile is in the next subscription. The server repeats what it heard lately.
    area(&env, "Oslo", square(10.0, 59.0, 1.0)).await;
    let (mut session, second) = network.subscribed().await;
    assert_eq!(second["bbox"], json!([[60.0, 5.0, 61.0, 6.0], [59.0, 10.0, 60.0, 11.0]]));
    assert_eq!(second["snapshot"], true);
    session.say(&ship(257_000_001, start, 60.5, 5.5)).await;
    session.say(&ship(257_000_001, start + Span::minutes(2), 60.6, 5.6)).await;
    stored(&env, "vessel_position", 2).await;
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_the_subscription_follows_the_areas() {
    let mut network = Network::start().await;
    let Some(env) = network.env(6, &[]).await else { return };
    let _running = run(&env, FAST);
    status(&env, |s| s["connected"] == false).await;
    sleep(Duration::from_millis(300)).await;
    assert!(network.sessions.try_recv().is_err(), "nothing is watched, so nobody is asked");

    let bergen = area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let (mut session, _) = network.subscribed().await;
    env.watch("mmsi", "257000001").await;
    let next = session.heard().await.unwrap();
    assert_eq!((next["bbox"].as_array().unwrap().len(), &next["mmsi"]), (1, &json!([257_000_001])));
    let (code, _) = env.send("DELETE", &format!("/api/aois/{bergen}"), None).await;
    assert_eq!(code, 204);
    assert_eq!(
        session.heard().await,
        Some(json!({"type": "subscribe", "snapshot": true, "mmsi": [257_000_001]}))
    );
    let watch = env.get("/api/watches").await["items"][0]["id"].as_str().unwrap().to_owned();
    env.send("PATCH", &format!("/api/watches/{watch}"), Some(json!({"active": false}))).await;
    assert_eq!(session.heard().await, None, "nothing is watched any more, so it hangs up");
    let idle = status(&env, |s| s["connected"] == false).await;
    assert_eq!(idle["error"], Value::Null);
    assert_eq!(env.get("/api/geo/collector").await["ships"]["stale"], false);
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_what_the_network_allows_is_kept_to_and_the_rest_is_told() {
    let mut network = Network::start().await;
    let Some(env) = network.env(7, &[]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let oslo = area(&env, "Oslo", square(10.0, 59.0, 1.0)).await;
    env.watch("mmsi", "257000001").await;
    env.watch("mmsi", "257000002").await;
    let _running = run(&env, FAST);
    let mut session = network.session().await;
    session.welcome(json!({"area": 1.5, "mmsis": 1})).await;
    let subscription = session.heard().await.unwrap();
    assert_eq!(subscription["bbox"], json!([[60.0, 5.0, 61.0, 6.0]]));
    assert_eq!(subscription["mmsi"], json!([257_000_001]));
    let told = status(&env, |s| s["connected"] == true).await;
    assert_eq!((&told["areas_left_out"], &told["vessels_left_out"]), (&json!([oslo]), &json!(["257000002"])));

    // More is allowed now, and it is asked for.
    session.welcome(anonymous()).await;
    let subscription = session.heard().await.unwrap();
    assert_eq!(subscription["bbox"].as_array().unwrap().len(), 2);
    assert_eq!(subscription["mmsi"].as_array().unwrap().len(), 2);
    status(&env, |s| s["areas_left_out"] == json!([]) && s["vessels_left_out"] == json!([])).await;
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_an_area_too_big_never_becomes_the_whole_world() {
    let mut network = Network::start().await;
    let Some(env) = network.env(8, &[]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, FAST);
    let mut session = network.session().await;
    session.welcome(json!({"area": 0.5, "mmsis": 1})).await;
    assert_eq!(session.heard().await, None, "it subscribes to nothing");
    let told = status(&env, |s| !s["error"].is_null()).await;
    assert_eq!(
        (&told["error_class"], told["areas_left_out"].as_array().unwrap().len()),
        (&json!("NotConfigured"), 1)
    );
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_a_refused_token_is_told_without_it_and_not_tried_again_soon() {
    let mut network = Network::start().await;
    let Some(env) = network.env(9, &[("HEIMDALL_COLLECTOR__AIS_API_KEY", "k-ship")]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, FAST);
    let mut session = network.session().await;
    session.say(&json!({"type": "error", "error": "invalid token k-ship"})).await;
    let told = status(&env, |s| !s["error"].is_null()).await;
    assert_eq!(told["error"], "refused: invalid token [token]");
    assert_eq!(told["error_class"], "Blocked");
    let until = OffsetDateTime::parse(told["resting_until"].as_str().unwrap(), &Rfc3339).unwrap();
    assert!(until - utcnow() > Span::minutes(50), "{until}");
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_a_silent_connection_is_given_up() {
    let mut network = Network::start().await;
    let Some(env) = network.env(12, &[]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, Pace { silence: Duration::from_secs(1), ..FAST });
    let (mut session, _) = network.subscribed().await;
    // A ping is a sign of life.
    for _ in 0..4 {
        sleep(Duration::from_millis(400)).await;
        session.socket.send(Message::Ping(Vec::new().into())).await.unwrap();
    }
    assert_eq!(status(&env, |s| !s["connected"].is_null()).await["connected"], true);
    let told = status(&env, |s| !s["error"].is_null()).await;
    assert_eq!((&told["error_class"], &told["error"]), (&json!("Timeout"), &json!("nothing heard for 1 s")));
    network.subscribed().await;
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_what_the_database_does_not_take_is_kept() {
    let mut network = Network::start().await;
    let Some(env) = network.env(13, &[]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, FAST);
    let (mut session, _) = network.subscribed().await;
    let owner = env.test_db.owner();
    let rename = async |from: &str, to: &str| {
        let sql = format!("ALTER TABLE geo.{from} RENAME TO {to}");
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(owner.pool()).await.unwrap();
    };
    rename("vessel_position", "away").await;
    session.say(&ship(257_000_001, utcnow() - Span::minutes(5), 60.5, 5.5)).await;
    status(&env, |s| !s["last_message"].is_null()).await;
    sleep(Duration::from_millis(200)).await;
    rename("away", "vessel_position").await;
    session.say(&ship(257_000_001, utcnow() - Span::minutes(1), 60.6, 5.6)).await;
    stored(&env, "vessel_position", 2).await;
    assert!(network.sessions.try_recv().is_err(), "the same connection did it");
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr009_nobody_is_asked_without_a_server_or_over_a_route_that_is_down() {
    let Some(env) = Env::new(14, &[("HEIMDALL_COLLECTOR__AIS_URL", "")]).await else { return };
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let mut off = Ships::new(env.db.clone(), env.redis.clone(), env.settings.clone());
    timeout(PATIENCE, off.run()).await.expect("it ends at once");
    let state = env.get("/api/geo/collector").await;
    conforms("CollectorOut", &state);
    assert_eq!((&state["ships"]["enabled"], &state["ships"]["stale"]), (&json!(false), &json!(false)));
    assert_eq!(state["ships"]["source"], Value::Null);
    env.test_db.drop().await;

    let mut network = Network::start().await;
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let proxy = format!("socks5://{closed}");
    let vars =
        [("HEIMDALL_EGRESS__ROUTES__VPN__PROXY", proxy.as_str()), ("HEIMDALL_COLLECTOR__ROUTE", "vpn")];
    let env = network.env(14, &vars).await.unwrap();
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, FAST);
    let told = status(&env, |s| !s["error"].is_null()).await;
    assert_eq!(told["connected"], false);
    assert!(network.sessions.try_recv().is_err());
    assert_eq!(env.get("/api/geo/collector").await["ships"]["stale"], true);
    env.test_db.drop().await;
}

#[tokio::test]
async fn geo002_vessels_are_told_for_a_time_from_positions_and_then_from_samples() {
    let mut network = Network::start().await;
    let Some(env) = network.env(15, &[]).await else { return };
    let now = utcnow().replace_nanosecond(0).unwrap();
    // As an earlier month's collector left it: the stream doesn't bring anything this old.
    let old = bucket(now - Span::days(120), 300);
    for (table, column) in [("vessel_position", ""), ("vessel_sample", "bucket, ")] {
        let first = if column.is_empty() { "" } else { "$1, " };
        let sql = format!(
            "INSERT INTO geo.{table} ({column}ts, lat, lon, mmsi, method, source)
             VALUES ({first}$1, 60.5, 5.5, 257000009, 'class_b', 'kystverket')"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).bind(old).execute(env.db.pool()).await.unwrap();
    }
    area(&env, "Bergen", square(5.0, 60.0, 1.0)).await;
    let _running = run(&env, FAST);
    let (mut session, _) = network.subscribed().await;
    for (mmsi, ago) in [(257_000_001, 60), (257_000_002, 13 * 60), (257_000_003, 40 * 60)] {
        session.say(&ship(mmsi, now - Span::seconds(ago), 60.5, 5.5)).await;
    }
    stored(&env, "vessel_position", 4).await;
    assert_eq!(maintain(&env.db, 90).await.unwrap(), 1);

    let mmsis = |placed: &Value| -> Vec<i64> {
        placed["items"].as_array().unwrap().iter().map(|p| p["mmsi"].as_i64().unwrap()).collect()
    };
    let placed = env.get("/api/geo/vessel-positions?bbox=5,60,6,61").await;
    conforms("VesselPositionsOut", &placed);
    assert_eq!(mmsis(&placed), [257_000_001, 257_000_002], "one at rest stays on the map");
    assert_eq!(mmsis(&env.get("/api/geo/vessel-positions?bbox=0,60,1,61").await), [0i64; 0]);
    let at = rfc3339(old + Span::minutes(12));
    let then = env.get(&format!("/api/geo/vessel-positions?bbox=5,60,6,61&at={at}")).await;
    assert_eq!((mmsis(&then), &then["sampled"]), (vec![257_000_009], &json!(true)));
    let (from, to) = (rfc3339(old - Span::days(1)), rfc3339(now));
    let track = env.get(&format!("/api/geo/vessel-tracks?mmsi=257000009&from={from}&to={to}")).await;
    conforms("VesselTrackOut", &track);
    assert_eq!((track["points"].as_array().unwrap().len(), &track["vessel"]), (1, &Value::Null));
    for uri in [
        "/api/geo/vessel-tracks",
        "/api/geo/vessel-tracks?mmsi=12",
        "/api/geo/vessel-tracks?mmsi=257000009&from=2020-01-01T00:00:00Z",
        "/api/geo/vessel-positions?bbox=6,49,4,51",
    ] {
        assert_eq!(env.send("GET", uri, None).await.0, 422, "{uri}");
    }
    env.test_db.drop().await;
}
