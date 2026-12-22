//! The auth service against the test Postgres and Redis (`deploy/docker-compose.test.yml`): the
//! Python tests of sign-in (`tests/integration/test_api.py`, NFR-002) redone on the service, and
//! what `auth/service.py` does that they don't reach: rate limits by client, the rehash, idle
//! sessions, logout, the CLI's create and reset.
//!
//! Each test has its own database; Redis is shared, so each test signs in from a client address of
//! its own (the failure counter is kept per username and client).
#![allow(clippy::unwrap_used)]

use heimdall_auth::password;
use heimdall_auth::service::{self, AuthError, Login, failure_key};
use heimdall_auth::totp;
use heimdall_core::canonical::sha256_hex;
use heimdall_core::new_id;
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use redis::aio::MultiplexedConnection;
use serde_json::Value;
use time::{Duration, OffsetDateTime};

const PASSWORD: &str = "correct horse battery staple";
const NOW: f64 = 1_766_083_215.25;

async fn redis() -> MultiplexedConnection {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

struct Env {
    test_db: TestDatabase,
    db: Database,
    redis: MultiplexedConnection,
    secret: String,
    operator_id: String,
    client: String,
}

impl Env {
    async fn new() -> Option<Self> {
        let test_db = TestDatabase::migrated().await?;
        let db = test_db.runtime();
        let mut tx = db.begin().await.unwrap();
        let new = service::create_operator(&mut tx, "operator", PASSWORD).await.unwrap();
        tx.commit().await.unwrap();
        Some(Self {
            test_db,
            db,
            redis: redis().await,
            secret: new.totp_secret,
            operator_id: new.operator.id,
            client: format!("test-{}", new_id()),
        })
    }

    fn code(&self, now: f64) -> String {
        totp::code_at(&self.secret, (now / 30.0).floor() as u64).unwrap()
    }

    /// One sign-in, committed whatever it answers (as the route does).
    async fn login(
        &mut self,
        username: &str,
        password: &str,
        code: &str,
        now: f64,
    ) -> Result<service::NewSession, AuthError> {
        let mut tx = self.db.begin().await.unwrap();
        let attempt = Login {
            username,
            password,
            totp_code: code,
            client: &self.client,
            max_failures: 5,
            window_s: 900,
            now: Some(now),
        };
        let result = service::login(&mut tx, &mut self.redis, attempt).await;
        tx.commit().await.unwrap();
        result
    }

    async fn audit(&self, action: &str) -> Vec<(Option<String>, Value)> {
        let rows: Vec<(Option<String>, Value)> =
            sqlx::query_as("SELECT subject_id, details FROM core.audit_log WHERE action = $1 ORDER BY id")
                .bind(action)
                .fetch_all(self.db.pool())
                .await
                .unwrap();
        rows
    }

    async fn scalar<T>(&self, sql: &'static str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        let (v,): (T,) = sqlx::query_as(sql).fetch_one(self.db.pool()).await.unwrap();
        v
    }

    async fn drop(self) {
        self.test_db.drop().await;
    }
}

fn status(result: Result<service::NewSession, AuthError>) -> u16 {
    match result {
        Ok(_) => 200,
        Err(AuthError::Refused { status, .. }) => status,
        Err(e) => panic!("unexpected failure: {e}"),
    }
}

#[tokio::test]
async fn nfr002_login_creates_a_hashed_session_and_audits_it() {
    let Some(mut env) = Env::new().await else { return };
    let code = env.code(NOW);
    let new = env.login("operator", PASSWORD, &code, NOW).await.unwrap();
    assert_eq!(new.token.len(), 43);
    assert_eq!(new.csrf_token.len(), 43);
    let (stored_hash, csrf): (String, String) =
        sqlx::query_as("SELECT token_hash, csrf_token FROM core.session")
            .fetch_one(env.db.pool())
            .await
            .unwrap();
    assert_eq!(stored_hash, sha256_hex(&new.token));
    assert_eq!(csrf, new.csrf_token);
    let counter: i64 = env.scalar("SELECT totp_last_counter FROM core.operator").await;
    assert_eq!(counter, (NOW / 30.0).floor() as i64);
    let logins = env.audit("auth.login").await;
    assert_eq!(logins.len(), 1);
    assert_eq!(logins[0].0.as_deref(), Some(env.operator_id.as_str()));
    assert_eq!(logins[0].1, serde_json::json!({"client": env.client}));

    let mut tx = env.db.begin().await.unwrap();
    let op = service::resolve_session(&mut tx, &new.token, Duration::hours(12)).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    assert_eq!((op.id.as_str(), op.username.as_str()), (env.operator_id.as_str(), "operator"));
    assert_eq!(op.csrf_token, new.csrf_token);
    assert_eq!(op.token_hash, sha256_hex(&new.token));
    env.drop().await;
}

#[tokio::test]
async fn nfr002_wrong_code_and_replayed_code_are_refused() {
    let Some(mut env) = Env::new().await else { return };
    let code = env.code(NOW);
    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert_eq!(status(env.login("operator", PASSWORD, wrong, NOW).await), 401);
    assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 200);
    // The same time step can't be used twice, nor the one before it.
    assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 401);
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW - 30.0), NOW).await), 401);
    // One step of drift is allowed forwards.
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW + 30.0), NOW).await), 200);
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW + 60.0), NOW).await), 401);
    env.drop().await;
}

#[tokio::test]
async fn nfr002_failed_logins_are_rate_limited_and_audited() {
    let Some(mut env) = Env::new().await else { return };
    for _ in 0..5 {
        assert_eq!(status(env.login("operator", "nope", "123456", NOW).await), 401);
    }
    let code = env.code(NOW);
    let blocked = env.login("operator", PASSWORD, &code, NOW).await.unwrap_err();
    assert_eq!(blocked.to_string(), "too many failed sign-ins; wait 15 minutes and try again");
    assert_eq!(blocked.problem().unwrap().status, 429);
    let failed = env.audit("auth.login_failed").await;
    assert_eq!(failed.len(), 5);
    for (subject, details) in &failed {
        assert_eq!(subject, &None);
        assert_eq!(details, &serde_json::json!({"username": "operator", "client": env.client}));
        assert!(!details.to_string().contains("nope"));
    }
    assert_eq!(env.audit("auth.login_blocked").await.len(), 1);
    // The counter expires with the window.
    let key = failure_key("operator", &env.client);
    let ttl: i64 = redis::cmd("TTL").arg(&key).query_async(&mut env.redis).await.unwrap();
    assert!((1..=900).contains(&ttl), "{ttl}");
    // Another client isn't blocked, and a success clears its counter.
    env.client = format!("test-{}", new_id());
    assert_eq!(status(env.login("operator", "nope", "123456", NOW).await), 401);
    assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 200);
    let key = failure_key("operator", &env.client);
    let left: Option<String> = redis::cmd("GET").arg(&key).query_async(&mut env.redis).await.unwrap();
    assert_eq!(left, None);
    env.drop().await;
}

#[tokio::test]
async fn nfr002_the_counter_ignores_username_case_and_counts_unknown_users() {
    let Some(mut env) = Env::new().await else { return };
    for name in ["Nobody", "NOBODY", "nobody", "noBody", "nObody"] {
        assert_eq!(status(env.login(name, PASSWORD, "123456", NOW).await), 401);
    }
    assert_eq!(status(env.login("nobody", PASSWORD, "123456", NOW).await), 429);
    // The operator's own counter is another key.
    let code = env.code(NOW);
    assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 200);
    env.drop().await;
}

#[tokio::test]
async fn nfr002_a_hash_with_old_parameters_is_replaced_at_sign_in() {
    let Some(mut env) = Env::new().await else { return };
    // A hash argon2-cffi made with other parameters (t=2, 1 MiB, one lane), from the fixtures.
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/argon2.json")).unwrap();
    let old = fixtures.as_array().unwrap().iter().find(|c| c["label"] == "t2").unwrap();
    let old_hash = old["hash"].as_str().unwrap();
    sqlx::query("UPDATE core.operator SET password_hash = $1")
        .bind(old_hash)
        .execute(env.db.pool())
        .await
        .unwrap();
    let code = env.code(NOW);
    assert_eq!(status(env.login("operator", "pw", &code, NOW).await), 200);
    let new_hash: String = env.scalar("SELECT password_hash FROM core.operator").await;
    assert_ne!(new_hash, old_hash);
    assert!(new_hash.starts_with("$argon2id$v=19$m=65536,t=3,p=4$"));
    assert_eq!(password::verify(&new_hash, "pw"), Ok(true));
    assert_eq!(password::needs_rehash(&new_hash), Ok(false));
    env.drop().await;
}

#[tokio::test]
async fn nfr002_a_python_hash_signs_in() {
    let Some(mut env) = Env::new().await else { return };
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/argon2.json")).unwrap();
    let python = fixtures.as_array().unwrap().iter().find(|c| c["label"] == "service-0").unwrap();
    let hash = python["hash"].as_str().unwrap();
    sqlx::query("UPDATE core.operator SET password_hash = $1")
        .bind(hash)
        .execute(env.db.pool())
        .await
        .unwrap();
    let code = env.code(NOW);
    assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 200);
    // The parameters are today's: the hash stays.
    let stored: String = env.scalar("SELECT password_hash FROM core.operator").await;
    assert_eq!(stored, hash);
    env.drop().await;
}

#[tokio::test]
async fn nfr002_a_code_in_other_digits_is_a_counted_failure() {
    // Python answered a 500 here once the password was right (see the crate README); refused on
    // purpose as a wrong code: 401, audited, counted toward the rate limit.
    let Some(mut env) = Env::new().await else { return };
    let code: String =
        env.code(NOW).chars().map(|c| char::from_u32(0x660 + c.to_digit(10).unwrap()).unwrap()).collect();
    for _ in 0..5 {
        assert_eq!(status(env.login("operator", PASSWORD, &code, NOW).await), 401);
    }
    assert_eq!(env.audit("auth.login_failed").await.len(), 5);
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW), NOW).await), 429);
    env.drop().await;
}

#[tokio::test]
async fn sessions_end_when_idle_and_are_touched_once_a_minute() {
    let Some(mut env) = Env::new().await else { return };
    let code = env.code(NOW);
    let new = env.login("operator", PASSWORD, &code, NOW).await.unwrap();
    let set_seen = |ago: Duration| {
        let pool = env.db.pool().clone();
        async move {
            sqlx::query("UPDATE core.session SET last_seen_at = $1")
                .bind(OffsetDateTime::now_utc() - ago)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let seen = || async { env.scalar::<OffsetDateTime>("SELECT last_seen_at FROM core.session").await };
    let resolve = |idle: Duration| {
        let (db, token) = (env.db.clone(), new.token.clone());
        async move {
            let mut tx = db.begin().await.unwrap();
            let op = service::resolve_session(&mut tx, &token, idle).await.unwrap();
            tx.commit().await.unwrap();
            op
        }
    };
    // Seen 30 s ago: not written back.
    set_seen(Duration::seconds(30)).await;
    let before = seen().await;
    assert!(resolve(Duration::hours(1)).await.is_some());
    assert_eq!(seen().await, before);
    // Seen 2 minutes ago: marked seen now.
    set_seen(Duration::minutes(2)).await;
    assert!(resolve(Duration::hours(1)).await.is_some());
    assert!(OffsetDateTime::now_utc() - seen().await < Duration::seconds(10));
    // Idle longer than allowed: gone.
    set_seen(Duration::hours(2)).await;
    assert!(resolve(Duration::hours(1)).await.is_none());
    let left: i64 = env.scalar("SELECT count(*) FROM core.session").await;
    assert_eq!(left, 0);
    // An unknown token is no session.
    let mut tx = env.db.begin().await.unwrap();
    assert!(service::resolve_session(&mut tx, "made-up", Duration::hours(1)).await.unwrap().is_none());
    tx.rollback().await.unwrap();
    env.drop().await;
}

#[tokio::test]
async fn logout_ends_the_session_and_audits_it() {
    let Some(mut env) = Env::new().await else { return };
    let code = env.code(NOW);
    let new = env.login("operator", PASSWORD, &code, NOW).await.unwrap();
    let mut tx = env.db.begin().await.unwrap();
    service::logout(&mut tx, &sha256_hex(&new.token), &env.operator_id).await.unwrap();
    tx.commit().await.unwrap();
    let left: i64 = env.scalar("SELECT count(*) FROM core.session").await;
    assert_eq!(left, 0);
    let rows = env.audit("auth.logout").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.as_deref(), Some(env.operator_id.as_str()));
    env.drop().await;
}

#[tokio::test]
async fn there_is_one_operator_with_a_long_password() {
    let Some(env) = Env::new().await else { return };
    let mut tx = env.db.begin().await.unwrap();
    // The count is checked before the password.
    let err = service::create_operator(&mut tx, "second", "short").await.unwrap_err();
    assert_eq!(err.problem().unwrap().status, 409);
    assert_eq!(err.to_string(), "an operator already exists; Heimdall has one account");
    tx.rollback().await.unwrap();
    let created = env.audit("operator.create").await;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].1, serde_json::json!({"username": "operator"}));
    let hash: String = env.scalar("SELECT password_hash FROM core.operator").await;
    assert!(hash.starts_with("$argon2id$v=19$m=65536,t=3,p=4$"));
    assert_eq!(password::verify(&hash, PASSWORD), Ok(true));
    env.drop().await;

    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut tx = db.begin().await.unwrap();
    let err = service::create_operator(&mut tx, "operator", "eleven char").await.unwrap_err();
    assert_eq!(err.problem().unwrap().status, 422);
    assert_eq!(err.to_string(), "use at least 12 characters");
    // Twelve characters, counted as characters.
    let new = service::create_operator(&mut tx, "öperator", "ääääääääääää").await.unwrap();
    assert_eq!(new.totp_secret.len(), 32);
    assert_eq!(
        new.provisioning_uri,
        format!("otpauth://totp/Heimdall:%C3%B6perator?secret={}&issuer=Heimdall", new.totp_secret)
    );
    tx.commit().await.unwrap();
    test_db.drop().await;
}

#[tokio::test]
async fn reset_totp_replaces_the_secret_and_ends_sessions() {
    let Some(mut env) = Env::new().await else { return };
    let code = env.code(NOW);
    env.login("operator", PASSWORD, &code, NOW).await.unwrap();
    let mut tx = env.db.begin().await.unwrap();
    let reset = service::reset_totp(&mut tx, "operator").await.unwrap();
    tx.commit().await.unwrap();
    assert_ne!(reset.totp_secret, env.secret);
    assert_eq!(reset.operator.totp_last_counter, 0);
    let (secret, counter): (String, i64) =
        sqlx::query_as("SELECT totp_secret, totp_last_counter FROM core.operator")
            .fetch_one(env.db.pool())
            .await
            .unwrap();
    assert_eq!((secret.as_str(), counter), (reset.totp_secret.as_str(), 0));
    let sessions: i64 = env.scalar("SELECT count(*) FROM core.session").await;
    assert_eq!(sessions, 0);
    assert_eq!(env.audit("operator.reset_totp").await.len(), 1);
    // The old secret's codes no longer work; the new one's do, even for an earlier step.
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW + 30.0), NOW).await), 401);
    env.secret = reset.totp_secret;
    assert_eq!(status(env.login("operator", PASSWORD, &env.code(NOW), NOW).await), 200);

    let mut tx = env.db.begin().await.unwrap();
    let err = service::reset_totp(&mut tx, "nobody").await.unwrap_err();
    assert_eq!((err.problem().unwrap().status, err.to_string()), (404, "no such operator".to_owned()));
    tx.rollback().await.unwrap();
    env.drop().await;
}

#[tokio::test]
async fn nfr013_a_confirming_code_is_fresh_and_used_up() {
    let Some(mut env) = Env::new().await else { return };
    let operator = service::CurrentOperator {
        id: env.operator_id.clone(),
        username: "operator".into(),
        csrf_token: String::new(),
        token_hash: String::new(),
    };
    let codes = [env.code(NOW), env.code(NOW + 30.0)];
    // The code the operator just signed in with doesn't confirm anything.
    env.login("operator", PASSWORD, &codes[0], NOW).await.unwrap();
    let mut answers = Vec::new();
    for code in [&codes[0], &codes[1], &codes[1], "123", "٠١٢٣٤٥", "", "000000x"] {
        let mut tx = env.db.begin().await.unwrap();
        let attempt = service::Confirm {
            operator: &operator,
            totp_code: code,
            client: &env.client,
            max_failures: 5,
            window_s: 900,
            now: Some(NOW),
        };
        answers.push(match service::confirm_totp(&mut tx, &mut env.redis, attempt).await {
            Ok(()) => 200,
            Err(AuthError::Refused { status, .. }) => status,
            Err(e) => panic!("{e}"),
        });
        tx.commit().await.unwrap();
    }
    // The good code cleared the first failure; five more reach the limit, which sign-in shares.
    assert_eq!(answers, [422, 200, 422, 422, 422, 422, 422]);
    assert_eq!(env.audit("auth.confirm_failed").await.len(), 6);
    let next = env.code(NOW + 60.0);
    assert_eq!(status(env.login("operator", PASSWORD, &next, NOW + 60.0).await), 429);
    env.drop().await;
}
