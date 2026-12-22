#![allow(clippy::unwrap_used)]
//! The AI settings routes on a real database, from the Python `test_api.py` (status, the
//! write-only Anthropic key) and `test_ai_spend.py` (limits through the API), plus the answers at
//! the edges: sign-in, CSRF, bodies that aren't JSON, a case that doesn't exist.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use heimdall_ai::plans::HelperAccess;
use heimdall_ai::policy::load_providers;
use heimdall_ai::routes::{AiState, router};
use heimdall_core::config::Settings;
use heimdall_core::secret::Secret;
use heimdall_core::vault::new_master_key;
use heimdall_http::{Problem, SessionStore, Sessions, SignedIn};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone)]
struct Op;

impl SignedIn for Op {
    fn csrf_token(&self) -> &str {
        "csrf"
    }
}

struct OneSession;

#[async_trait]
impl SessionStore<Op> for OneSession {
    async fn resolve(&self, token: &str) -> Result<Option<Op>, Problem> {
        Ok((token == "good").then_some(Op))
    }
}

const NO_ENV: [(&str, &str); 0] = [];

fn app(db: &Database, settings: &Settings) -> Router {
    router(AiState {
        db: db.clone(),
        settings: Arc::new(settings.clone()),
        sessions: Sessions::new(OneSession),
        desk: Arc::new(heimdall_ai::plans::NoDesk),
        helper: Arc::new(heimdall_ai::plans::NoHelper),
    })
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", "heimdall_session=good")
        .header("x-csrf-token", "csrf");
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn get(app: &Router, uri: &str) -> Value {
    let (status, text) = call(app, "GET", uri, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    serde_json::from_str(&text).unwrap()
}

async fn audit_actions(db: &Database) -> Vec<(String, String)> {
    sqlx::query_as("SELECT action, subject_id FROM core.audit_log ORDER BY id")
        .fetch_all(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn ai006_status_reports_configuration_never_keys() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let settings = Settings::default();
    let body = get(&app(&db, &settings), "/api/ai/status").await;
    assert_eq!(body["policies"], json!(["hosted", "local_only", "disabled"]));
    assert_eq!(body["default_policy"], "hosted");
    assert_eq!(
        (body["hosted"]["api_key_set"].clone(), body["hosted"]["configured"].clone()),
        (json!(false), json!(false))
    );
    assert_eq!(body["hosted"]["model"], settings.ai.model.as_str());
    assert_eq!(body["local"]["configured"], false);
    test_db.drop().await;
}

#[tokio::test]
async fn nfr008_anthropic_key_entered_in_settings_is_write_only_and_encrypted() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let key = format!("sk-ant-api03-{}Q7rT", "k".repeat(40));
    let mut settings =
        Settings::from_vars([("HEIMDALL_AI__ANTHROPIC_API_KEY", "sk-ant-from-the-environment")]).unwrap();

    // Without HEIMDALL_SECRETS_KEY nothing can be stored; the environment's key is in use.
    let hosted = get(&app(&db, &settings), "/api/ai/status").await["hosted"].clone();
    assert_eq!(
        (hosted["key_storage_ready"].clone(), hosted["api_key_source"].clone()),
        (json!(false), json!("environment"))
    );
    let (status, text) =
        call(&app(&db, &settings), "PUT", "/api/ai/anthropic-key", Some(json!({"api_key": key}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");

    let master = new_master_key();
    settings.secrets_key = Some(master.clone());
    let api = app(&db, &settings);
    let (status, _) = call(&api, "PUT", "/api/ai/anthropic-key", Some(json!({"api_key": "too short"}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let near_miss = format!("sk-ant-api03-{} tail", "z".repeat(30)); // a real key with a typo is still a secret
    let (status, text) =
        call(&api, "PUT", "/api/ai/anthropic-key", Some(json!({"api_key": near_miss}))).await;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && !text.contains("zzzz"), "{text}");
    let (status, text) =
        call(&api, "PUT", "/api/ai/anthropic-key", Some(json!({"api_key": format!("  {key}\n")}))).await;
    assert!(status == StatusCode::OK && !text.contains(&key), "{text}");
    let hosted = serde_json::from_str::<Value>(&text).unwrap()["hosted"].clone();
    assert_eq!(hosted["api_key_source"], "settings");
    assert_eq!(hosted["api_key_hint"], "Q7rT");
    assert_eq!((hosted["configured"].clone(), hosted["api_key_problem"].clone()), (json!(true), Value::Null));
    let (_, status_text) = call(&api, "GET", "/api/ai/status", None).await;
    assert!(!status_text.contains(&key) && !status_text.contains("sk-ant-from-the-environment"));

    let (row,): (String,) =
        sqlx::query_as("SELECT value::text FROM core.setting WHERE key = 'secret:anthropic_api_key'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert!(!row.contains(&key));
    let details: Vec<(String,)> =
        sqlx::query_as("SELECT details::text FROM core.audit_log").fetch_all(db.pool()).await.unwrap();
    assert!(details.iter().all(|(d,)| !d.contains(&key)));
    assert_eq!(
        audit_actions(&db).await,
        [("settings.secret_set".to_owned(), "anthropic_api_key".to_owned())]
    );

    // The workers use the stored key over the environment's.
    let providers = load_providers(&db, &settings, NO_ENV, &HelperAccess::none()).await.unwrap();
    let claude = providers
        .hosted
        .as_ref()
        .unwrap()
        .as_any()
        .downcast_ref::<heimdall_ai::claude::ClaudeProvider>()
        .unwrap();
    assert_eq!(claude.api_key().expose(), key);

    // Another HEIMDALL_SECRETS_KEY, or none, can't read it: no hosted provider and no quiet fallback.
    for other in [Some(new_master_key()), None::<Secret>] {
        settings.secrets_key = other;
        let hosted = get(&app(&db, &settings), "/api/ai/status").await["hosted"].clone();
        assert_eq!(hosted["configured"], false);
        assert!(hosted["api_key_problem"].is_string());
        let providers = load_providers(&db, &settings, NO_ENV, &HelperAccess::none()).await.unwrap();
        assert!(providers.hosted.is_none());
        let problem = providers.hosted_problem.unwrap();
        assert!(!problem.contains(&key), "{problem}");
    }

    // A damaged row reads as unusable rather than failing the status or a run.
    settings.secrets_key = Some(master);
    sqlx::query(
        "UPDATE core.setting SET value = jsonb_build_object('key_id', value->'key_id', 'hint', 'Q7rT')
         WHERE key = 'secret:anthropic_api_key'",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let api = app(&db, &settings);
    let hosted = get(&api, "/api/ai/status").await["hosted"].clone();
    assert_eq!(hosted["configured"], false);
    assert!(hosted["api_key_problem"].is_string());
    assert!(load_providers(&db, &settings, NO_ENV, &HelperAccess::none()).await.unwrap().hosted.is_none());

    assert_eq!(call(&api, "DELETE", "/api/ai/anthropic-key", None).await.0, StatusCode::NO_CONTENT);
    let hosted = get(&api, "/api/ai/status").await["hosted"].clone();
    assert_eq!(
        (hosted["api_key_source"].clone(), hosted["api_key_hint"].clone()),
        (json!("environment"), Value::Null)
    );
    assert_eq!(call(&api, "DELETE", "/api/ai/anthropic-key", None).await.0, StatusCode::NO_CONTENT);
    // Only the clear that removed something is in the audit log.
    let actions: Vec<String> = audit_actions(&db).await.into_iter().map(|(a, _)| a).collect();
    assert_eq!(actions, ["settings.secret_set", "settings.secret_clear"]);
    test_db.drop().await;
}

#[tokio::test]
async fn ai011_spend_limits_through_the_api() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let settings = Settings::from_vars([("HEIMDALL_AI__CAP_CASE_TOKENS", "500")]).unwrap();
    let api = app(&db, &settings);

    let usage = get(&api, "/api/ai/usage").await;
    assert_eq!(usage["limits_source"], "environment");
    assert_eq!(usage["limits"]["case_tokens"], 500);
    assert_eq!(usage["blocked"], Value::Null);
    assert!(usage["day_started_at"].as_str().unwrap().ends_with("T00:00:00Z"));
    assert!(usage.get("case").is_none());

    let (status, text) = call(&api, "PUT", "/api/ai/spend-limits", Some(json!({"day_usd": 5}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text.contains("a dollar cap needs a price for claude-opus-5-6"), "{text}");
    let body = json!({"day_usd": 5, "prices": {"claude-opus-5": {"input": 5, "output": 25}}});
    let (status, text) = call(&api, "PUT", "/api/ai/spend-limits", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let usage: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(usage["limits_source"], "settings");
    assert_eq!(usage["limits"]["case_tokens"], Value::Null); // saved limits win whole
    assert_eq!(usage["limits"]["day_usd"], 5.0);
    assert_eq!(usage["hosted_model_priced"], true);

    // A day's spend over the cap blocks the next call.
    let case_id = heimdall_core::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Spend')"#)
        .bind(&case_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO core.ai_usage (case_id, adapter, provider, model, prompt, hosted, input_tokens, cost_micros, pending)
         VALUES ($1, 'ai_summary', 'anthropic', 'claude-opus-5-6', 'p.v1', true, 1000, 5000001, false)",
    )
    .bind(&case_id)
    .execute(db.pool())
    .await
    .unwrap();
    let usage = get(&api, &format!("/api/cases/{case_id}/ai/usage")).await;
    assert_eq!(usage["case"]["calls"], 1);
    assert_eq!(usage["case"]["cost_usd"], 5.000001);
    assert_eq!(usage["day"]["hosted_tokens"], 1000);
    assert_eq!(
        usage["blocked"],
        "the AI spend cap for today (UTC) is reached: $5.00 of $5.00 used; raise the cap in Settings"
    );
    let (status, text) = call(&api, "GET", "/api/cases/01MISSING/ai/usage", None).await;
    assert!(status == StatusCode::NOT_FOUND && text.contains("case not found"), "{text}");

    assert_eq!(call(&api, "DELETE", "/api/ai/spend-limits", None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&api, "DELETE", "/api/ai/spend-limits", None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(get(&api, "/api/ai/usage").await["limits_source"], "environment");
    let actions: Vec<(String, String)> = audit_actions(&db).await;
    assert_eq!(
        actions,
        [
            ("settings.ai_spend_set".to_owned(), "ai.spend".to_owned()),
            ("settings.ai_spend_clear".to_owned(), "ai.spend".to_owned())
        ]
    );
    let (details,): (Value,) = sqlx::query_as("SELECT details FROM core.audit_log ORDER BY id LIMIT 1")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(details["prices"]["claude-opus-5"], json!({"input": 5.0, "output": 25.0}));
    test_db.drop().await;
}

#[tokio::test]
async fn every_route_needs_the_operator_and_changes_need_the_csrf_header() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let api = app(&db, &Settings::default());
    for (method, uri) in [
        ("GET", "/api/ai/status"),
        ("PUT", "/api/ai/anthropic-key"),
        ("DELETE", "/api/ai/anthropic-key"),
        ("GET", "/api/ai/usage"),
        ("PUT", "/api/ai/spend-limits"),
        ("DELETE", "/api/ai/spend-limits"),
        ("GET", "/api/cases/x/ai/usage"),
    ] {
        let req = Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
        assert_eq!(
            api.clone().oneshot(req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri}"
        );
        if method != "GET" {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header("cookie", "heimdall_session=good")
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                api.clone().oneshot(req).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "{method} {uri}"
            );
        }
    }
    // Bodies: none, not JSON, not an object.
    let (status, text) = call(&api, "PUT", "/api/ai/spend-limits", None).await;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && text.contains("Field required"), "{text}");
    let (status, text) = call(&api, "PUT", "/api/ai/spend-limits", Some(json!([1]))).await;
    assert!(
        status == StatusCode::UNPROCESSABLE_ENTITY && text.contains("valid dictionary or object"),
        "{text}"
    );
    let req = Request::builder()
        .method("PUT")
        .uri("/api/ai/anthropic-key")
        .header("cookie", "heimdall_session=good")
        .header("x-csrf-token", "csrf")
        .header("content-type", "text/plain")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(api.clone().oneshot(req).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    test_db.drop().await;
}
