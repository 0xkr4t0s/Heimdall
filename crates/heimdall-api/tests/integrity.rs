//! EVD-005 through the whole API: the Verify button on a damaged file raises a critical alert, which
//! the Monitors screen and "waiting for you" then list. Needs the test Postgres and Redis.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_api::AppState;
use heimdall_core::config::Settings;
use heimdall_core::ids::new_id;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_jobs::RecordingEnqueuer;
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

#[tokio::test]
async fn evd005_verifying_a_damaged_file_raises_an_alert() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let database = db.runtime();
    let (session, csrf) = (new_id(), new_id());
    let mut tx = database.begin().await.unwrap();
    let operator =
        heimdall_auth::service::create_operator(&mut tx, "operator", "correct horse battery staple")
            .await
            .unwrap()
            .operator
            .id;
    sqlx::query(
        "INSERT INTO core.session (token_hash, operator_id, csrf_token, last_seen_at) VALUES ($1, $2, $3, now())",
    )
    .bind(hex::encode(Sha256::digest(session.as_bytes())))
    .bind(&operator)
    .bind(&csrf)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ('C1', 'Harbour')"#)
        .execute(&mut *tx)
        .await
        .unwrap();
    let from = Provenance::new("upload", "operator");
    let sha =
        capture_bytes(&mut tx, &store, "C1", b"a note".to_vec(), &from).await.unwrap().sha256.to_string();
    tx.commit().await.unwrap();
    let app = heimdall_api::app(AppState::new(
        Settings::from_vars([("HEIMDALL_EVIDENCE_DIR", dir.path().to_string_lossy().into_owned())]).unwrap(),
        database,
        redis.clone(),
        client,
        store.clone(),
        heimdall_adapters::registry(&[]).unwrap(),
        Arc::new(RecordingEnqueuer::new()),
        Arc::new(RedisTileRequester::new(redis)),
    ));
    let call = async |method: &str, path: &str| -> Value {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("cookie", format!("heimdall_session={session}"))
            .header("x-csrf-token", &csrf)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
    };

    let verify = format!("/api/evidence/{sha}/verify");
    assert_eq!(call("POST", &verify).await["ok"], true);
    assert_eq!(call("GET", "/api/alerts").await["items"], json!([]));

    std::fs::remove_file(store.path(&sha).unwrap()).unwrap();
    assert_eq!(call("POST", &verify).await["ok"], false);
    let alerts = call("GET", "/api/alerts").await;
    assert_eq!(alerts["unseen_total"], 1);
    assert_eq!(alerts["items"][0]["severity"], "critical");
    assert_eq!(
        alerts["items"][0]["payload"]["files"],
        json!([{"sha256": sha, "detail": "blob file is missing", "cases": [{"id": "C1", "title": "Harbour"}]}])
    );
    let waiting = call("GET", "/api/inbox").await;
    assert_eq!(waiting["waiting"][0]["kind"], "alerts");
    db.drop().await;
}
