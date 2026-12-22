//! A database and Redis for one test, stand-in ADS-B services on loopback, messages of ships, and the
//! routes with the check of their answers against the crate's part of the OpenAPI document.
#![allow(clippy::unwrap_used, dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_collector::flights::STATUS_KEY;
use heimdall_collector::ships::SHIPS_STATUS_KEY;
use heimdall_collector::{CollectorState, Endpoint, Flights, HEARTBEAT_KEY};
use heimdall_core::config::{FlightSource, Settings};
use heimdall_core::timeutil::utcnow;
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tower::ServiceExt;

/// The Redis of `deploy/docker-compose.test.yml`, with what the collector keeps there forgotten. Each
/// test has a database number of its own: the keys carry the services' names.
pub async fn redis(number: u8) -> ConnectionManager {
    let url = std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or("redis://127.0.0.1:56379/0".to_owned());
    let base = url.trim_end_matches(|c: char| c.is_ascii_digit());
    let client = redis::Client::open(format!("{base}{number}")).unwrap();
    let mut redis = ConnectionManager::new(client)
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let keys = [
        HEARTBEAT_KEY,
        STATUS_KEY,
        SHIPS_STATUS_KEY,
        "ratelimit:adsb.lol",
        "ratelimit:airplanes.live",
        "ratelimit:adsb.fi",
        "ratelimit:openwaters",
    ];
    let _: () = redis.del(&keys).await.unwrap();
    redis
}

pub fn settings(vars: &[(&str, &str)]) -> Arc<Settings> {
    Arc::new(Settings::from_vars(vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))).unwrap())
}

pub struct Env {
    pub test_db: TestDatabase,
    pub db: Database,
    pub redis: ConnectionManager,
    pub settings: Arc<Settings>,
}

impl Env {
    /// `None` without the test Postgres (docs/08 §8).
    pub async fn new(redis_number: u8, vars: &[(&str, &str)]) -> Option<Self> {
        let test_db = TestDatabase::migrated().await?;
        let db = test_db.runtime();
        Some(Self { test_db, db, redis: redis(redis_number).await, settings: settings(vars) })
    }

    pub fn flights(&self, endpoints: &[(FlightSource, &ScriptedServer)]) -> Flights<ConnectionManager> {
        let endpoints = endpoints
            .iter()
            .map(|(source, server)| Endpoint { source: *source, base_url: server.url() })
            .collect();
        Flights::with_endpoints(self.db.clone(), self.redis.clone(), self.settings.clone(), endpoints)
    }

    pub async fn case(&self, id: &str) {
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Harbour fire')"#)
            .bind(id)
            .execute(self.db.pool())
            .await
            .unwrap();
    }

    pub async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM geo.{table}")))
            .fetch_one(self.db.pool())
            .await
            .unwrap()
    }

    pub async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
        let state = CollectorState {
            db: self.db.clone(),
            redis: self.redis.clone(),
            settings: self.settings.clone(),
        };
        let app: Router = Router::new().nest("/api", heimdall_collector::router(state));
        let request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = app.oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    pub async fn get(&self, uri: &str) -> Value {
        let (status, body) = self.send("GET", uri, None).await;
        assert_eq!(status, 200, "{uri}: {body}");
        body
    }

    pub async fn watch(&self, id_type: &str, identifier: &str) -> Value {
        let body = json!({"id_type": id_type, "identifier": identifier});
        let (status, body) = self.send("POST", "/api/watches", Some(body)).await;
        assert_eq!(status, 201, "{body}");
        body
    }
}

/// A square of `side` degrees with its south-west corner at `west`, `south`.
pub fn square(west: f64, south: f64, side: f64) -> Value {
    let (east, north) = (west + side, south + side);
    json!({"type": "Polygon", "coordinates":
        [[[west, south], [east, south], [east, north], [west, north], [west, south]]]})
}

/// An aircraft as the services list it, its position `age` seconds old.
pub fn plane(hex: &str, lat: f64, lon: f64, age: f64) -> Value {
    json!({"hex": hex, "type": "adsb_icao", "flight": "DLH7YA  ", "r": "D-AIUP", "t": "A320",
           "alt_baro": 25125, "gs": 446.5, "track": 309.0, "squawk": "1000", "lat": lat, "lon": lon,
           "seen_pos": age, "seen": 0.1})
}

/// The services' answer, given now.
pub fn answer(planes: &[Value]) -> Reply {
    answer_at(utcnow(), planes)
}

pub fn answer_at(now: OffsetDateTime, planes: &[Value]) -> Reply {
    let now = now.unix_timestamp_nanos() / 1_000_000;
    let body =
        json!({"ac": planes, "msg": "No error", "now": i64::try_from(now).unwrap(), "total": planes.len()});
    Reply::ok(body.to_string()).header("content-type", "application/json")
}

/// A message of a ship as an aiscast server relays it, heard at `ts`.
pub fn ship_event(mmsi: i32, ts: OffsetDateTime, kind: &str, message: Value) -> Value {
    let (lat, lon) = (message["Latitude"].clone(), message["Longitude"].clone());
    json!({"type": "event", "id": "0", "time": ts.format(&Rfc3339).unwrap(), "source": "kystverket",
           "license": "NLOD-2.0", "attribution": "Contains data from Kystverket", "station": "", "channel": "A",
           "mmsi": mmsi, "msg_type": kind, "lat": lat, "lon": lon, "message": message, "synthesized": false})
}

/// A position report of a ship under way.
pub fn ship(mmsi: i32, ts: OffsetDateTime, lat: f64, lon: f64) -> Value {
    let report = json!({"Valid": true, "UserID": mmsi, "NavigationalStatus": 0, "Sog": 12.5, "Cog": 90.0,
                        "TrueHeading": 91, "Latitude": lat, "Longitude": lon});
    ship_event(mmsi, ts, "PositionReport", report)
}

/// The full report of a cargo ship, relayed with the last place the server knows.
pub fn ship_static(mmsi: i32, ts: OffsetDateTime, name: &str, lat: f64, lon: f64) -> Value {
    let report = json!({"Valid": true, "UserID": mmsi, "ImoNumber": 9_321_483, "CallSign": "LABC", "Name": name,
        "Type": 70, "Dimension": {"A": 150, "B": 30, "C": 12, "D": 16},
        "Eta": {"Month": 12, "Day": 24, "Hour": 6, "Minute": 0}, "MaximumStaticDraught": 9.8,
        "Destination": "BERGEN"});
    let mut event = ship_event(mmsi, ts, "ShipStaticData", report);
    event["lat"] = json!(lat);
    event["lon"] = json!(lon);
    event
}

/// Holds `answer` to the document's schema `name`.
pub fn conforms(name: &str, answer: &Value) {
    let schema = json!({"$ref": format!("#/components/schemas/{name}")});
    check(&heimdall_collector::routes::openapi(), &schema, answer, "answer");
}

/// Checks `value` against a schema of the document: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return check(document, wanted.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value} isn't one of {values:?}");
    }
    match schema["type"].as_str().unwrap_or_else(|| panic!("{at}: a schema without a type")) {
        "null" => assert!(value.is_null(), "{at}"),
        "integer" => assert!(value.is_i64(), "{at}: {value}"),
        "number" => assert!(value.is_number(), "{at}: {value}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => {
            for (n, v) in value.as_array().unwrap().iter().enumerate() {
                check(document, &schema["items"], v, &format!("{at}[{n}]"));
            }
        }
        "object" if schema["additionalProperties"] == true => assert!(value.is_object(), "{at}"),
        "object" => {
            let fields = value.as_object().unwrap();
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, v) in fields {
                let field = schema["properties"]
                    .get(name)
                    .unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}
