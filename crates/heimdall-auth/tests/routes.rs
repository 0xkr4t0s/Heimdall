//! The auth routes over HTTP, on the test Postgres and Redis: the Python API tests of sign-in
//! (`tests/integration/test_api.py`, NFR-002 and docs/06 §5) redone, plus the cookie settings,
//! the client address the counter is kept by, and the failures Python answers with a plain 500.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, Response};
use heimdall_auth::service::{self, PgSessions, failure_key};
use heimdall_auth::{AuthState, router, totp};
use heimdall_core::config::AuthSettings;
use heimdall_http::Sessions;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use redis::aio::MultiplexedConnection;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery staple";

struct Api {
    test_db: TestDatabase,
    db: Database,
    app: Router,
    secret: String,
    peer: SocketAddr,
    redis: MultiplexedConnection,
}

async fn redis() -> MultiplexedConnection {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    redis::Client::open(url).unwrap().get_multiplexed_async_connection().await.unwrap()
}

impl Api {
    async fn new(settings: AuthSettings) -> Option<Self> {
        let test_db = TestDatabase::migrated().await?;
        let db = test_db.runtime();
        let mut tx = db.begin().await.unwrap();
        let new = service::create_operator(&mut tx, "operator", PASSWORD).await.unwrap();
        tx.commit().await.unwrap();
        let sessions = Sessions::new(PgSessions::new(db.clone(), settings.session_idle_hours));
        let redis = redis().await;
        let app = router(AuthState { db: db.clone(), redis: redis.clone(), settings, sessions });
        let n = rand::random::<u32>() & 0x00FF_FFFF;
        let peer = SocketAddr::from(([127, (n >> 16) as u8, (n >> 8) as u8, n as u8 | 1], 50000));
        Some(Self { test_db, db, app, secret: new.totp_secret, peer, redis })
    }

    fn code(&self, offset: u64) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        totp::code_at(&self.secret, now / 30 + offset).unwrap()
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Response<Body> {
        let mut req = Request::builder().method(method).uri(uri);
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        req.extensions_mut().insert(ConnectInfo(self.peer));
        self.app.clone().oneshot(req).await.unwrap()
    }

    async fn login(&self, code: &str) -> Response<Body> {
        self.call(
            "POST",
            "/api/auth/login",
            &[],
            Some(json!({"username": "operator", "password": PASSWORD, "totp": code})),
        )
        .await
    }
}

async fn body(res: Response<Body>) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap()
}

fn cookies(res: &Response<Body>) -> Vec<String> {
    res.headers().get_all("set-cookie").iter().map(|v| v.to_str().unwrap().to_owned()).collect()
}

fn cookie_value(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().split_once('=').unwrap().1.to_owned()
}

#[tokio::test]
async fn nfr002_login_sets_httponly_strict_session_and_me_answers() {
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    let res = api.login(&api.code(0)).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "application/json");
    let set = cookies(&res);
    assert_eq!(set.len(), 2);
    assert!(set[0].starts_with("heimdall_session="));
    assert!(set[0].ends_with("; HttpOnly; Max-Age=43200; Path=/; SameSite=strict"));
    assert!(
        set[1].starts_with("heimdall_csrf=") && set[1].ends_with("; Max-Age=43200; Path=/; SameSite=strict")
    );
    let (token, csrf) = (cookie_value(&set[0]), cookie_value(&set[1]));
    let me = body(res).await;
    assert_eq!(me["username"], "operator");
    assert_eq!(me["csrf_token"], csrf.as_str());
    let cookie = format!("heimdall_session={token}; heimdall_csrf={csrf}");
    let res = api.call("GET", "/api/auth/me", &[("cookie", &cookie)], None).await;
    assert_eq!(res.status(), 200);
    let again = body(res).await;
    assert_eq!(again, me);
    // The body keeps the model's field order.
    let res = api.call("GET", "/api/auth/me", &[("cookie", &cookie)], None).await;
    let text =
        String::from_utf8(axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(
        text.starts_with(r#"{"id":""#) && text.contains(r#"","username":"operator","csrf_token":""#),
        "{text}"
    );
    let actions: Vec<(String, Value)> =
        sqlx::query_as("SELECT action, details FROM core.audit_log WHERE action LIKE 'auth.%' ORDER BY id")
            .fetch_all(api.db.pool())
            .await
            .unwrap();
    assert_eq!(actions, vec![("auth.login".to_owned(), json!({"client": api.peer.ip().to_string()}))]);
    api.test_db.drop().await;
}

#[tokio::test]
async fn nfr002_06_logout_needs_the_csrf_header_and_clears_the_cookies() {
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    let res = api.login(&api.code(0)).await;
    let set = cookies(&res);
    let (token, csrf) = (cookie_value(&set[0]), cookie_value(&set[1]));
    let cookie = format!("heimdall_session={token}; heimdall_csrf={csrf}");
    let res = api.call("POST", "/api/auth/logout", &[("cookie", &cookie)], None).await;
    assert_eq!(res.status(), 403);
    assert_eq!(body(res).await["detail"], "missing or wrong X-CSRF-Token header");
    let res =
        api.call("POST", "/api/auth/logout", &[("cookie", &cookie), ("x-csrf-token", "wrong")], None).await;
    assert_eq!(res.status(), 403);
    let res =
        api.call("POST", "/api/auth/logout", &[("cookie", &cookie), ("x-csrf-token", &csrf)], None).await;
    assert_eq!(res.status(), 204);
    assert_eq!(res.headers()["content-type"], "application/json");
    let set = cookies(&res);
    assert_eq!(set.len(), 2);
    for (cookie, name) in set.iter().zip(["heimdall_session", "heimdall_csrf"]) {
        assert!(cookie.starts_with(&format!("{name}=\"\"; expires=")), "{cookie}");
        assert!(cookie.ends_with(" GMT; Max-Age=0; Path=/; SameSite=lax"), "{cookie}");
    }
    let res = api.call("GET", "/api/auth/me", &[("cookie", &cookie)], None).await;
    assert_eq!(res.status(), 401);
    assert_eq!(body(res).await["detail"], "your session has ended; sign in again");
    api.test_db.drop().await;
}

#[tokio::test]
async fn cookie_settings_are_followed() {
    let settings = AuthSettings { cookie_secure: true, session_idle_hours: 2, ..AuthSettings::default() };
    let Some(api) = Api::new(settings).await else { return };
    let res = api.login(&api.code(0)).await;
    let set = cookies(&res);
    assert!(set[0].ends_with("; HttpOnly; Max-Age=7200; Path=/; SameSite=strict; Secure"), "{}", set[0]);
    assert!(set[1].ends_with("; Max-Age=7200; Path=/; SameSite=strict; Secure"), "{}", set[1]);
    api.test_db.drop().await;
}

#[tokio::test]
async fn nfr002_failed_logins_are_rate_limited_per_client() {
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    for _ in 0..5 {
        let res = api
            .call(
                "POST",
                "/api/auth/login",
                &[],
                Some(json!({"username": "operator", "password": "nope", "totp": "123456"})),
            )
            .await;
        assert_eq!(res.status(), 401);
        assert_eq!(res.headers()["content-type"], "application/problem+json");
        assert_eq!(body(res).await["detail"], "username, password or code is wrong");
    }
    let res = api.login(&api.code(0)).await;
    assert_eq!(res.status(), 429);
    assert_eq!(body(res).await["detail"], "too many failed sign-ins; wait 15 minutes and try again");
    let failed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM core.audit_log WHERE action = 'auth.login_failed'")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
    assert_eq!(failed, 5);
    // The counter is the client's: the peer address, as Python's server read it (no proxy headers).
    let mut redis = api.redis.clone();
    let count: i64 = redis::cmd("GET")
        .arg(failure_key("operator", &api.peer.ip().to_string()))
        .query_async(&mut redis)
        .await
        .unwrap();
    assert_eq!(count, 5);
    api.test_db.drop().await;
}

#[tokio::test]
async fn a_request_without_a_peer_address_counts_as_unknown() {
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    let username = format!("nobody-{}", heimdall_core::new_id());
    let req = Request::post("/api/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(json!({"username": username, "password": "x", "totp": "123456"}).to_string()))
        .unwrap();
    let res = api.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 401);
    let mut redis = api.redis.clone();
    let count: i64 =
        redis::cmd("GET").arg(failure_key(&username, "unknown")).query_async(&mut redis).await.unwrap();
    assert_eq!(count, 1);
    api.test_db.drop().await;
}

#[tokio::test]
async fn bad_bodies_are_fastapis_422s() {
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    let res =
        api.call("POST", "/api/auth/login", &[], Some(json!({"username": "operator", "totp": "1"}))).await;
    assert_eq!(res.status(), 422);
    assert_eq!(
        body(res).await["errors"],
        json!([
            {"loc": ["body", "password"], "msg": "Field required"},
            {"loc": ["body", "totp"], "msg": "String should have at least 6 characters"}
        ])
    );
    let res = api.call("POST", "/api/auth/login", &[], None).await;
    assert_eq!(res.status(), 422);
    assert_eq!(body(res).await["errors"], json!([{"loc": ["body"], "msg": "Field required"}]));
    api.test_db.drop().await;
}

#[tokio::test]
async fn nfr002_a_code_in_other_digits_is_an_ordinary_401() {
    // Python's plain 500 here is fixed on purpose: the same answer as a wrong code.
    let Some(api) = Api::new(AuthSettings::default()).await else { return };
    let code: String =
        api.code(0).chars().map(|c| char::from_u32(0x660 + c.to_digit(10).unwrap()).unwrap()).collect();
    let res = api.login(&code).await;
    assert_eq!(res.status(), 401);
    assert_eq!(res.headers()["content-type"], "application/problem+json");
    assert_eq!(body(res).await["detail"], "username, password or code is wrong");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM core.audit_log WHERE action = 'auth.login_failed'")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
    assert_eq!(rows, 1);
    api.test_db.drop().await;
}
