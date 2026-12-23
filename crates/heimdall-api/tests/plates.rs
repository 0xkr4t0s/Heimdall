//! INV-012 and UI-015 through the API: keys entered in Settings, the plates an investigation read, and a
//! lookup run by the real job runner with those keys, against a scripted service. Needs the test
//! Postgres and Redis.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_api::AppState;
use heimdall_core::config::Settings;
use heimdall_core::ids::new_id;
use heimdall_core::plates::SERVICES;
use heimdall_core::vault::new_master_key;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_geoint::service::{self as geoint, ClueEdits, NewInvestigation, Writer};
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

const KEY: &str = "entered-key-9f3a";
const ENV_KEY: &str = "environment-key-77";

struct Env {
    db: TestDatabase,
    app: Router,
    deps: Deps,
    headers: [(&'static str, String); 2],
    dvla: ScriptedServer,
    _dir: tempfile::TempDir,
}

/// `master`: the `HEIMDALL_SECRETS_KEY`.
async fn env(master: Option<&str>) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url.clone()).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dvla = ScriptedServer::start(|_| {
        Reply::ok(json!({"registrationNumber": "AB12CDE", "make": "TESTMAKE", "colour": "BLUE"}).to_string())
    })
    .await
    .unwrap();
    let mut vars = vec![
        ("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_REDIS_URL", url),
        ("HEIMDALL_EGRESS__ROUTES", json!({"vpn": {"proxy": dvla.url()}}).to_string()),
    ];
    vars.extend(master.map(|m| ("HEIMDALL_SECRETS_KEY", m.to_owned())));
    let settings = Settings::from_vars(vars).unwrap();
    std::fs::create_dir_all(&settings.evidence_dir).unwrap();
    let environ = [
        ("HEIMDALL_ADAPTER__INV_PLATE__DVLA_ENDPOINT".to_owned(), "http://dvla.example.com/v1".to_owned()),
        ("HEIMDALL_ADAPTER__INV_PLATE__DVLA_API_KEY".to_owned(), ENV_KEY.to_owned()),
    ];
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
        dvla,
        _dir: dir,
    })
}

impl Env {
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        };
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn case(&self) -> String {
        let case_id = new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Street')"#)
            .bind(&case_id)
            .execute(self.deps.db.pool())
            .await
            .unwrap();
        case_id
    }

    async fn investigation(&self, case_id: &str) -> String {
        let mut conn = self.deps.db.begin().await.unwrap();
        let mut photo = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(8, 8).write_to(&mut photo, image::ImageFormat::Png).unwrap();
        let from = Provenance::new("upload", "operator");
        let subject =
            capture_bytes(&mut conn, &self.deps.store, case_id, photo.into_inner(), &from).await.unwrap();
        let new = NewInvestigation {
            subject_sha256: subject.sha256.to_string(),
            subject_kind: None,
            title: "Street".to_owned(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let budget = Budget { max_rounds: 1, max_tool_calls: 1, max_input_tokens: 1000 };
        let id = geoint::create_investigation(&mut conn, case_id, &new, &budget).await.unwrap().id;
        conn.commit().await.unwrap();
        id
    }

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

    /// Starts a lookup of `AB12CDE` and runs it: the job's id and the run's status and message.
    async fn look_up(&self, case_id: &str) -> (String, String, String) {
        let body = json!({"adapters": ["inv_plate"], "input": {"plate": "AB12 CDE", "country": "GB"}});
        let (status, job) = self.call("POST", &format!("/api/cases/{case_id}/jobs"), body).await;
        assert!((200..300).contains(&status), "{job}");
        let job_id = job["job_id"].as_str().unwrap().to_owned();
        let run_id: String = sqlx::query_scalar("SELECT id FROM jobs.adapter_run WHERE job_id = $1")
            .bind(&job_id)
            .fetch_one(self.deps.db.pool())
            .await
            .unwrap();
        let status = execute_run(&self.deps, &run_id).await.unwrap();
        let error: Option<String> =
            sqlx::query_scalar("SELECT error_message FROM jobs.adapter_run WHERE id = $1")
                .bind(&run_id)
                .fetch_one(self.deps.db.pool())
                .await
                .unwrap();
        (job_id, status, error.unwrap_or_default())
    }

    fn key_sent(&self) -> Option<String> {
        self.dvla.requests().last().and_then(|r| r.header("x-api-key").map(str::to_owned))
    }
}

fn service<'a>(answer: &'a Value, id: &str) -> &'a Value {
    answer["services"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()
}

#[tokio::test]
async fn ui015_a_key_entered_in_settings_is_sealed_and_used_by_the_next_lookup() {
    let master = new_master_key();
    let Some(env) = env(Some(master.expose())).await else { return };
    let (status, before) = env.call("GET", "/api/plate-services", Value::Null).await;
    assert_eq!((status, before["services"].as_array().unwrap().len()), (200, SERVICES.len()));
    assert_eq!(before["key_storage_ready"], true);
    assert_eq!(
        (&service(&before, "rdw")["ready"], &service(&before, "rdw")["needs_key"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(service(&before, "dvla")["key_source"], "environment");
    assert_eq!(
        (&service(&before, "carjam")["ready"], &service(&before, "carjam")["key_source"]),
        (&json!(false), &Value::Null)
    );

    let case_id = env.case().await;
    assert_eq!(env.look_up(&case_id).await.1, "succeeded");
    assert_eq!(env.key_sent().as_deref(), Some(ENV_KEY));

    // The entered key goes before the environment's, without a restart.
    let path = "/api/plate-services/dvla/key";
    let (status, after) = env.call("PUT", path, json!({"key": format!(" {KEY} ")})).await;
    assert_eq!(status, 200, "{after}");
    let dvla = service(&after, "dvla");
    assert_eq!(
        (&dvla["key_source"], &dvla["key_hint"], &dvla["ready"]),
        (&json!("settings"), &json!("9f3a"), &json!(true))
    );
    assert!(!after.to_string().contains(KEY));
    assert_eq!(env.look_up(&case_id).await.1, "succeeded");
    assert_eq!(env.key_sent().as_deref(), Some(KEY));

    // Neither key is in the database in the clear: not in the settings, the runs or the audit log.
    let dump: String = sqlx::query_scalar(
        "SELECT concat((SELECT string_agg(s::text, ' ') FROM core.setting s),
                       (SELECT string_agg(r::text, ' ') FROM jobs.adapter_run r),
                       (SELECT string_agg(p::text, ' ') FROM jobs.run_result p),
                       (SELECT string_agg(e::text, ' ') FROM jobs.run_event e),
                       (SELECT string_agg(a::text, ' ') FROM core.audit_log a))",
    )
    .fetch_one(env.db.owner().pool())
    .await
    .unwrap();
    assert!(dump.contains("secret:plate_dvla") && dump.contains("settings.secret_set"));
    assert!(!dump.contains(KEY) && !dump.contains(ENV_KEY));

    // No prompt may hold it either; one too short to tell from a word isn't looked for.
    env.call("PUT", "/api/plate-services/regcheck/key", json!({"key": "anna"})).await;
    let mut conn = env.deps.db.acquire().await.unwrap();
    let master = env.deps.settings.secrets_key.as_ref();
    assert_eq!(heimdall_ai::plans::stored_secrets(&mut conn, master).await.unwrap(), [KEY]);
    drop(conn);

    let (status, cleared) = env.call("DELETE", path, Value::Null).await;
    assert_eq!((status, &service(&cleared, "dvla")["key_source"]), (200, &json!("environment")));
    env.db.drop().await;
}

#[tokio::test]
async fn ui015_a_stored_key_that_cannot_be_read_never_falls_back() {
    let master = new_master_key();
    let Some(env) = env(Some(master.expose())).await else { return };
    env.call("PUT", "/api/plate-services/dvla/key", json!({"key": KEY})).await;
    // As after the secrets key was replaced: the row no longer opens.
    sqlx::query(r#"UPDATE core.setting SET value = '{"hint": "9f3a"}' WHERE key = 'secret:plate_dvla'"#)
        .execute(env.db.owner().pool())
        .await
        .unwrap();
    let (_, answer) = env.call("GET", "/api/plate-services", Value::Null).await;
    let dvla = service(&answer, "dvla");
    assert_eq!((&dvla["ready"], &dvla["key_source"]), (&json!(false), &json!("settings")));
    assert!(dvla["key_problem"].as_str().unwrap().contains("can't be decrypted"));
    let case_id = env.case().await;
    let (_, status, error) = env.look_up(&case_id).await;
    assert_eq!(status, "failed");
    assert!(error.contains("can't be decrypted"), "{error}");
    assert!(env.dvla.requests().is_empty());
    assert_eq!(heimdall_jobs::plate_keys::UNREADABLE_KEYS, heimdall_adapters::inv_plate::UNREADABLE_KEYS);
    env.db.drop().await;
}

#[tokio::test]
async fn ui015_keys_that_are_refused() {
    let Some(env) = env(None).await else { return };
    let (_, answer) = env.call("GET", "/api/plate-services", Value::Null).await;
    assert_eq!(answer["key_storage_ready"], false);
    for (path, body, expected) in [
        ("/api/plate-services/dvla/key", json!({"key": KEY}), 409), // no HEIMDALL_SECRETS_KEY
        ("/api/plate-services/rdw/key", json!({"key": KEY}), 409),
        ("/api/plate-services/nope/key", json!({"key": KEY}), 404),
        ("/api/plate-services/dvla/key", json!({"key": "ab"}), 422),
        ("/api/plate-services/dvla/key", json!({"key": "two words"}), 422),
        ("/api/plate-services/dvla/key", json!({"key": 5}), 422),
        ("/api/plate-services/dvla/key", json!({}), 422),
        ("/api/plate-services/dvla/key", json!([]), 422),
    ] {
        let (status, answer) = env.call("PUT", path, body.clone()).await;
        assert_eq!(status, expected, "{path} {body}: {answer}");
        assert!(!answer.to_string().contains("two words"));
    }
    env.db.drop().await;
}

#[tokio::test]
async fn inv012_the_plates_an_investigation_read_are_listed_with_their_countries() {
    let Some(env) = env(None).await else { return };
    let case_id = env.case().await;
    let path = format!("/api/cases/{case_id}/plates");
    assert_eq!(env.call("GET", &path, Value::Null).await, (200, json!([])));
    let id = env.investigation(&case_id).await;
    let plate = |text: &str, countries: Value| {
        let constraints = match countries {
            Value::Null => json!([]),
            countries => json!([{"kind": "country_in", "value": countries}]),
        };
        json!({"type": "licence_plate", "value": {"text": text}, "summary": "A plate", "constraints": constraints})
    };
    env.clue(&id, None, plate("AB12 CDE", json!(["GB"]))).await;
    env.clue(&id, Some("accepted"), plate("ab12-cde", json!(["IE"]))).await;
    env.clue(&id, None, plate("XX-9?9-X", json!(["NL"]))).await;
    env.clue(&id, None, plate("ZZ 000 ZZ", Value::Null)).await;
    env.clue(&id, Some("rejected"), plate("NO 11111", json!(["NO"]))).await;
    env.clue(&id, None, json!({"type": "text", "value": {"text": "CC33 CCC"}, "summary": "A sign"})).await;
    // Another case's plates stay there.
    let other = env.case().await;
    let elsewhere = env.investigation(&other).await;
    env.clue(&elsewhere, None, plate("DD44 DDD", json!(["GB"]))).await;

    let (job_id, ..) = env.look_up(&case_id).await;
    let (status, found) = env.call("GET", &path, Value::Null).await;
    assert_eq!(status, 200);
    let entry = |plate: &str, complete: bool, countries: Value, lookups: Value| {
        json!({"plate": plate, "complete": complete, "countries": countries,
               "investigation_ids": [id], "lookups": lookups})
    };
    let made = json!([{"job_id": job_id, "status": "succeeded", "country": "GB"}]);
    assert_eq!(
        found,
        json!([
            entry("ZZ000ZZ", true, json!([]), json!([])),
            entry("XX9?9X", false, json!(["NL"]), json!([])),
            entry("AB12CDE", true, json!(["IE", "GB"]), made),
        ])
    );
    assert_eq!(env.call("GET", "/api/cases/none/plates", Value::Null).await.0, 404);
    env.db.drop().await;
}
