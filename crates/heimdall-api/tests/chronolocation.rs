//! GEO-025 from the request to the graph: an investigation with accepted clues and a confirmed place,
//! the route that starts the run, and the run itself through the real job runner, with a scripted
//! server for the weather archive. Needs the test Postgres and Redis.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_api::AppState;
use heimdall_core::config::Settings;
use heimdall_core::ids::new_id;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_geoint::service::{self as geoint, ClueEdits, Confirmation, NewInvestigation, Writer};
use heimdall_geoint_types::Budget;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Enqueuer, RecordingEnqueuer};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

/// The one clear day of the made-up June.
const CLEAR_DAY: &str = "2024-06-12";

/// Overcast all month but for [`CLEAR_DAY`].
async fn archive() -> ScriptedServer {
    ScriptedServer::start(|request| {
        let asked: std::collections::BTreeMap<String, String> = request.query_pairs().into_iter().collect();
        let day = |text: &str| {
            let format = time::macros::format_description!("[year]-[month]-[day]");
            time::Date::parse(text, format).unwrap().midnight().assume_utc().unix_timestamp()
        };
        let times: Vec<i64> =
            (day(&asked["start_date"])..day(&asked["end_date"]) + 86_400).step_by(3600).collect();
        let clear = |t: &i64| (day(CLEAR_DAY)..day(CLEAR_DAY) + 86_400).contains(t);
        let cloud = |t: &i64| if clear(t) { 0 } else { 100 };
        let all = |value: Value| vec![value; times.len()];
        let clouds: Vec<i32> = times.iter().map(cloud).collect();
        Reply::ok(
            json!({
                "latitude": 50.05, "longitude": 19.9, "elevation": 219.0, "utc_offset_seconds": 0,
                "hourly": {
                    "time": times, "cloud_cover": clouds, "cloud_cover_low": clouds, "cloud_cover_mid": clouds,
                    "precipitation": all(json!(0.0)), "rain": all(json!(0.0)), "snowfall": all(json!(0.0)),
                    "snow_depth": all(json!(0.0)), "temperature_2m": all(json!(18.0)),
                },
            })
            .to_string(),
        )
    })
    .await
    .unwrap()
}

struct Env {
    db: TestDatabase,
    app: Router,
    deps: Deps,
    headers: [(&'static str, String); 2],
    archive: ScriptedServer,
    _dir: tempfile::TempDir,
}

async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url.clone()).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let archive = archive().await;
    let settings = Settings::from_vars([
        ("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_REDIS_URL", url),
        ("HEIMDALL_EGRESS__ROUTES", json!({"vpn": {"proxy": archive.url()}}).to_string()),
    ])
    .unwrap();
    std::fs::create_dir_all(&settings.evidence_dir).unwrap();
    let environ = [(
        "HEIMDALL_ADAPTER__GEO_CHRONOLOCATE__ENDPOINT".to_owned(),
        "http://archive.example.com/v1/archive".to_owned(),
    )];
    let database = db.runtime();
    let mut tx = database.begin().await.unwrap();
    let operator =
        heimdall_auth::service::create_operator(&mut tx, "operator", "correct horse battery staple")
            .await
            .unwrap()
            .operator
            .id;
    tx.commit().await.unwrap();
    let (session, csrf) = (new_id(), new_id());
    sqlx::query(
        "INSERT INTO core.session (token_hash, operator_id, csrf_token, last_seen_at) VALUES ($1, $2, $3, now())",
    )
    .bind(hex::encode(Sha256::digest(session.as_bytes())))
    .bind(&operator)
    .bind(&csrf)
    .execute(database.pool())
    .await
    .unwrap();
    let store = FilesystemBlobStore::new(&settings.evidence_dir).unwrap();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(RecordingEnqueuer::new());
    let state = AppState::new(
        settings.clone(),
        database.clone(),
        redis.clone(),
        client,
        store.clone(),
        heimdall_adapters::registry(&environ).unwrap(),
        enqueuer.clone(),
        Arc::new(RedisTileRequester::new(redis.clone())),
    );
    let deps = Deps {
        db: database,
        redis,
        store,
        registry: Arc::new(heimdall_adapters::registry(&environ).unwrap()),
        settings: Arc::new(settings),
        enqueuer,
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    Some(Env {
        db,
        app: heimdall_api::app(state),
        deps,
        headers: [("cookie", format!("heimdall_session={session}")), ("x-csrf-token", csrf)],
        archive,
        _dir: dir,
    })
}

impl Env {
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let mut request = Request::post(path).header("content-type", "application/json");
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    /// An investigation on a photo with one possible place: its id and the candidate's.
    async fn investigation(&self) -> (String, String) {
        let case_id = new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Square')"#)
            .bind(&case_id)
            .execute(self.deps.db.pool())
            .await
            .unwrap();
        let mut conn = self.deps.db.begin().await.unwrap();
        let mut photo = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(8, 8).write_to(&mut photo, image::ImageFormat::Png).unwrap();
        let from = Provenance::new("upload", "operator");
        let subject =
            capture_bytes(&mut conn, &self.deps.store, &case_id, photo.into_inner(), &from).await.unwrap();
        let new = NewInvestigation {
            subject_sha256: subject.sha256.to_string(),
            subject_kind: None,
            title: "Square".to_owned(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let budget = Budget { max_rounds: 1, max_tool_calls: 1, max_input_tokens: 1000 };
        let id = geoint::create_investigation(&mut conn, &case_id, &new, &budget).await.unwrap().id;
        let place = serde_json::from_value(json!({
            "label": "The square", "geom": {"type": "Point", "coordinates": [19.9352, 50.0541]}, "radius_m": 50,
            "confidence": 0.9,
        }))
        .unwrap();
        let added = geoint::add_candidates(&mut conn, &id, &[place], &Writer::operator(), None, None).await;
        conn.commit().await.unwrap();
        (id, added.unwrap()[0].id.clone())
    }

    /// Adds a clue as the agent does, and decides it if `status` says how.
    async fn clue(&self, investigation: &str, status: Option<&str>, clue: Value) {
        let agent = Writer { actor: "adapter:ai_geolocate".to_owned(), ..Writer::operator() };
        let mut conn = self.deps.db.begin().await.unwrap();
        let clue = serde_json::from_value(clue).unwrap();
        let added = geoint::add_clues(&mut conn, investigation, &[clue], &agent, None).await.unwrap();
        if let Some(status) = status {
            geoint::decide_clue(&mut conn, &added[0].id, status, &ClueEdits::default()).await.unwrap();
        }
        conn.commit().await.unwrap();
    }

    /// Runs the job's only run; its status, message and result.
    async fn run(&self, job_id: &str) -> (String, Value, Value) {
        let run_id: String = sqlx::query_scalar("SELECT id FROM jobs.adapter_run WHERE job_id = $1")
            .bind(job_id)
            .fetch_one(self.deps.db.pool())
            .await
            .unwrap();
        let status = execute_run(&self.deps, &run_id).await.unwrap();
        let error: Value = sqlx::query_scalar("SELECT to_jsonb(r) FROM jobs.adapter_run r WHERE id = $1")
            .bind(&run_id)
            .fetch_one(self.deps.db.pool())
            .await
            .unwrap();
        let result: Option<Value> =
            sqlx::query_scalar("SELECT payload FROM jobs.run_result WHERE run_id = $1")
                .bind(&run_id)
                .fetch_optional(self.deps.db.pool())
                .await
                .unwrap();
        (status, error, result.unwrap_or(Value::Null))
    }
}

/// This sky, with the sun out because the shadows need it.
fn seen(sky: &str) -> Value {
    json!({"sky": sky, "precipitation": null, "ground": null, "sun_out": true})
}

fn sun(azimuth: i32, elevation: i32) -> Value {
    json!([{"kind": "sun",
            "value": {"azimuth_deg": azimuth, "elevation_deg": elevation, "tolerance_deg": 3}}])
}

#[tokio::test]
async fn geo025_a_confirmed_place_gets_its_time_range() {
    let Some(env) = env().await else { return };
    let (id, candidate) = env.investigation().await;
    let path = format!("/api/geoint/investigations/{id}/chronolocate");
    let june = json!([{"kind": "time_range",
                       "value": {"earliest": "2024-06-01T00:00:00Z", "latest": "2024-06-30T23:59:59Z"}}]);
    env.clue(&id, Some("accepted"), json!({"type": "text", "summary": "June poster", "constraints": june}))
        .await;
    env.clue(
        &id,
        Some("accepted"),
        json!({"type": "sun_shadow", "summary": "Short shadows to the north", "constraints": sun(180, 62)}),
    )
    .await;
    // What nobody accepted has no say.
    env.clue(&id, None, json!({"type": "sun_shadow", "summary": "Not accepted", "constraints": sun(90, 30)}))
        .await;
    let rejected = json!({"type": "weather_season", "value": {"precipitation": "snow"}, "summary": "Snow"});
    env.clue(&id, Some("rejected"), rejected).await;
    let clear = json!({"type": "weather_season", "value": {"sky": "clear", "season": "summer"}, "summary": "Blue sky"});
    env.clue(&id, Some("accepted"), clear).await;

    // Not before a place is confirmed.
    let (status, answer) = env.post(&path, Value::Null).await;
    assert_eq!((status, &answer["detail"]), (409, &json!("confirm a location first")));
    let mut conn = env.deps.db.begin().await.unwrap();
    let confirmed = geoint::confirm_candidate(&mut conn, &candidate, &Confirmation::default()).await.unwrap();
    conn.commit().await.unwrap();

    let (status, answer) = env.post(&path, Value::Null).await;
    assert_eq!(status, 202, "{answer}");
    let (status, run, result) = env.run(answer["job_id"].as_str().unwrap()).await;
    assert_eq!(status, "succeeded", "{run:#}");
    assert_eq!(result["days_total"], 1, "{result:#}");
    let range = &result["time_range"];
    assert!(range["from"].as_str().unwrap().starts_with(CLEAR_DAY), "{range}");
    assert!(range["to"].as_str().unwrap().starts_with(CLEAR_DAY), "{range}");
    assert_eq!(result["trust"], "medium");
    assert_eq!(result["shadows"].as_array().unwrap().len(), 1);
    assert_eq!(result["shadows"][0]["source"], "Short shadows to the north");
    assert_eq!(result["weather"]["seen"], seen("clear"));
    let kinds: Vec<&str> =
        result["claims"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["capture", "scene_clue"]);

    // The finding is on the confirmed location itself, and cites the report.
    assert_eq!(result["entity_id"], json!(confirmed.entity_id));
    let (value, origin, evidence): (String, String, Option<String>) = sqlx::query_as(
        "SELECT value, origin, evidence_sha256 FROM graph.statement WHERE entity_id = $1 AND prop = 'timeRange'",
    )
    .bind(confirmed.entity_id.as_deref().unwrap())
    .fetch_one(env.deps.db.pool())
    .await
    .unwrap();
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    assert_eq!(value, format!("{}/{}", text(&range["from"]), text(&range["to"])));
    assert_eq!((origin.as_str(), evidence), ("adapter", Some(text(&result["evidence_sha256"]))));
    // The operator's own values are untouched: one place, by one origin.
    let places: Vec<(String, String)> = sqlx::query_as(
        "SELECT prop, origin FROM graph.statement WHERE entity_id = $1 AND prop IN ('latitude', 'label', 'confirmedAt')
         ORDER BY prop",
    )
    .bind(confirmed.entity_id.as_deref().unwrap())
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap();
    assert!(places.iter().all(|(_, origin)| origin == "operator"), "{places:?}");

    // The weather in the request goes before the clues'.
    let (status, answer) = env.post(&path, json!({"seen": {"sky": "overcast"}})).await;
    assert_eq!(status, 202, "{answer}");
    let (_, _, result) = env.run(answer["job_id"].as_str().unwrap()).await;
    assert_eq!(result["weather"]["seen"], seen("overcast"));
    assert_eq!(result["weather"]["clue_ids"], json!([]));
    assert_eq!(env.archive.requests().len(), 2);
    env.db.drop().await;
}

#[tokio::test]
async fn geo025_requests_that_cannot_start_a_run() {
    let Some(env) = env().await else { return };
    let (id, _) = env.investigation().await;
    let path = format!("/api/geoint/investigations/{id}/chronolocate");
    let (status, _) = env.post("/api/geoint/investigations/none/chronolocate", Value::Null).await;
    assert_eq!(status, 404);
    for (body, at) in [
        (json!([]), json!(["body"])),
        (json!({"weather": {}}), json!(["body", "weather"])),
        (json!({"seen": {"sky": "purple"}}), json!(["body", "seen"])),
        (json!({"seen": {"wind": "strong"}}), json!(["body", "seen"])),
    ] {
        let (status, answer) = env.post(&path, body.clone()).await;
        assert_eq!((status, &answer["errors"][0]["loc"]), (422, &at), "{body}: {answer}");
    }
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs.job").fetch_one(env.deps.db.pool()).await.unwrap();
    assert_eq!(jobs, 0);
    env.db.drop().await;
}
