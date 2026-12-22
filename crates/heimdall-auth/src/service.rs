//! Single-operator auth (NFR-002, docs/06 §5), ported from `heimdall/auth/service.py`: an Argon2id
//! password plus a TOTP code, server-side sessions, CSRF tokens.
//!
//! Session cookies hold a random token; only its SHA-256 is stored. TOTP codes can't be replayed:
//! the last accepted time step is stored and steps at or before it are refused.
//!
//! Every function takes the caller's connection and writes inside the caller's transaction (the
//! audit log refuses a connection without one), as the Python functions take an `AsyncSession`.

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use heimdall_core::canonical::sha256_hex;
use heimdall_core::new_id;
use heimdall_core::timeutil::utcnow;
use heimdall_http::{Problem, SessionStore, SignedIn};
use heimdall_store::Database;
use heimdall_store::audit::{self, AuditError, Entry};
use redis::aio::ConnectionLike;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::password::{self, HashError};
use crate::pystr::py_lower;
use crate::totp::{self, TotpError};

/// A session is written back as seen at most once a minute.
pub const TOUCH_EVERY: Duration = Duration::seconds(60);

/// What went wrong. [`AuthError::Refused`] is the Python `AuthError` (a problem response with its
/// status); everything else is an exception the Python routes don't catch (a plain 500).
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    #[error(transparent)]
    Hash(#[from] HashError),
    #[error(transparent)]
    Totp(#[from] TotpError),
    /// The failed sign-in counter in Redis holds something `int()` can't read.
    #[error("the failed sign-in counter is not a number")]
    BadCounter,
    /// The blocking Argon2 task didn't finish.
    #[error("the password hashing task failed")]
    Task,
}

impl AuthError {
    pub fn refused(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }

    /// The problem response of a refusal; `None` for a failure that is a 500.
    pub fn problem(&self) -> Option<Problem> {
        match self {
            Self::Refused { status, detail } => Some(Problem::new(*status, detail.clone())),
            _ => None,
        }
    }
}

/// The `core.operator` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub id: String,
    pub username: String,
    pub password_hash: String,
    pub totp_secret: String,
    pub totp_last_counter: i64,
    pub created_at: OffsetDateTime,
}

/// A created operator or a reset authenticator: the secret and URI to show once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOperator {
    pub operator: Operator,
    pub totp_secret: String,
    pub provisioning_uri: String,
}

/// A new session: the token goes in the HttpOnly cookie and is never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    pub token: String,
    pub csrf_token: String,
}

/// The signed-in operator of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentOperator {
    pub id: String,
    pub username: String,
    pub csrf_token: String,
    pub token_hash: String,
}

impl SignedIn for CurrentOperator {
    fn csrf_token(&self) -> &str {
        &self.csrf_token
    }
}

/// At least 12 characters (a 422 otherwise).
pub fn validate_password(password: &str) -> Result<(), AuthError> {
    if password.chars().count() < 12 {
        return Err(AuthError::refused(422, "use at least 12 characters"));
    }
    Ok(())
}

/// Argon2 is slow on purpose: it runs off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, AuthError> {
    tokio::task::spawn_blocking(f).await.map_err(|_| AuthError::Task)
}

async fn hash_password(password: &str) -> Result<String, AuthError> {
    let password = password.to_owned();
    blocking(move || password::hash_password(&password)).await
}

/// Create the one operator account (`heimdall create-operator`): 409 when one exists, 422 for a
/// short password.
pub async fn create_operator(
    conn: &mut PgConnection,
    username: &str,
    password: &str,
) -> Result<NewOperator, AuthError> {
    let count = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM core.operator"#)
        .fetch_one(&mut *conn)
        .await?;
    if count != 0 {
        return Err(AuthError::refused(409, "an operator already exists; Heimdall has one account"));
    }
    validate_password(password)?;
    let secret = totp::random_base32();
    let id = new_id();
    let password_hash = hash_password(password).await?;
    let created_at = sqlx::query_scalar!(
        "INSERT INTO core.operator (id, username, password_hash, totp_secret, totp_last_counter)
         VALUES ($1, $2, $3, $4, 0) RETURNING created_at",
        id,
        username,
        password_hash,
        secret,
    )
    .fetch_one(&mut *conn)
    .await?;
    audit::append(
        conn,
        Entry::new("system", "operator.create").subject("operator", &id).detail("username", username),
    )
    .await?;
    let provisioning_uri = totp::provisioning_uri(&secret, username);
    let operator = Operator {
        id,
        username: username.to_owned(),
        password_hash,
        totp_secret: secret.clone(),
        totp_last_counter: 0,
        created_at,
    };
    Ok(NewOperator { operator, totp_secret: secret, provisioning_uri })
}

/// Give the operator a new TOTP secret and end every session (`heimdall reset-totp`): 404 for an
/// unknown username.
pub async fn reset_totp(conn: &mut PgConnection, username: &str) -> Result<NewOperator, AuthError> {
    let Some(mut op) = operator_by_username(conn, username).await? else {
        return Err(AuthError::refused(404, "no such operator"));
    };
    op.totp_secret = totp::random_base32();
    op.totp_last_counter = 0;
    sqlx::query!(
        "UPDATE core.operator SET totp_secret = $2, totp_last_counter = 0 WHERE id = $1",
        op.id,
        op.totp_secret
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM core.session WHERE operator_id = $1", op.id).execute(&mut *conn).await?;
    audit::append(conn, Entry::new("system", "operator.reset_totp").subject("operator", &op.id)).await?;
    let provisioning_uri = totp::provisioning_uri(&op.totp_secret, username);
    let totp_secret = op.totp_secret.clone();
    Ok(NewOperator { operator: op, totp_secret, provisioning_uri })
}

async fn operator_by_username(
    conn: &mut PgConnection,
    username: &str,
) -> Result<Option<Operator>, AuthError> {
    Ok(sqlx::query_as!(
        Operator,
        "SELECT id, username, password_hash, totp_secret, totp_last_counter, created_at
         FROM core.operator WHERE username = $1",
        username
    )
    .fetch_optional(&mut *conn)
    .await?)
}

/// The Redis key counting failed sign-ins of one username from one client.
pub fn failure_key(username: &str, client: &str) -> String {
    let digest = sha256_hex(py_lower(username));
    format!("login-fail:{}:{client}", &digest[..16])
}

/// One sign-in attempt.
#[derive(Debug, Clone)]
pub struct Login<'a> {
    pub username: &'a str,
    pub password: &'a str,
    pub totp_code: &'a str,
    /// The client's address, which the failure counter is kept by.
    pub client: &'a str,
    pub max_failures: u32,
    pub window_s: u64,
    /// Seconds since the epoch; the clock when `None`.
    pub now: Option<f64>,
}

/// Sign in: 429 once `max_failures` attempts failed within the window, 401 for a wrong username,
/// password or code (counted and audited), else a new session. The caller commits either way, so
/// failed attempts stay audited.
pub async fn login<C: ConnectionLike + Send>(
    conn: &mut PgConnection,
    redis: &mut C,
    attempt: Login<'_>,
) -> Result<NewSession, AuthError> {
    let Login { username, password, totp_code, client, max_failures, window_s, now } = attempt;
    let key = failure_key(username, client);
    if failures(redis, &key).await? >= i128::from(max_failures) {
        audit::append(
            conn,
            Entry::new("operator", "auth.login_blocked")
                .detail("username", username)
                .detail("client", client),
        )
        .await?;
        return Err(AuthError::refused(429, "too many failed sign-ins; wait 15 minutes and try again"));
    }

    let op = operator_by_username(conn, username).await?;
    let ok_password = match &op {
        Some(op) => {
            let (hash, pw) = (op.password_hash.clone(), password.to_owned());
            match blocking(move || password::verify(&hash, &pw)).await? {
                Ok(ok) => ok,
                Err(HashError::Invalid) => false,
                Err(e @ HashError::NotAscii) => return Err(e.into()),
            }
        }
        None => {
            // Spend the same time as a real check.
            hash_password(password).await?;
            false
        }
    };
    let counter = match &op {
        Some(op) if ok_password => {
            let now = now.unwrap_or_else(epoch_seconds);
            totp::matching_counter(&op.totp_secret, totp_code, now, op.totp_last_counter)?
        }
        _ => None,
    };
    let (Some(op), Some(counter)) = (op, counter) else {
        count_failure(redis, &key, window_s).await?;
        audit::append(
            conn,
            Entry::new("operator", "auth.login_failed").detail("username", username).detail("client", client),
        )
        .await?;
        return Err(AuthError::refused(401, "username, password or code is wrong"));
    };

    sqlx::query!("UPDATE core.operator SET totp_last_counter = $2 WHERE id = $1", op.id, counter)
        .execute(&mut *conn)
        .await?;
    if password::needs_rehash(&op.password_hash)? {
        let rehashed = hash_password(password).await?;
        sqlx::query!("UPDATE core.operator SET password_hash = $2 WHERE id = $1", op.id, rehashed)
            .execute(&mut *conn)
            .await?;
    }
    redis::cmd("DEL").arg(&key).query_async::<()>(redis).await?;
    let (token, csrf_token) = (token_urlsafe(), token_urlsafe());
    sqlx::query!(
        "INSERT INTO core.session (token_hash, operator_id, csrf_token, last_seen_at) VALUES ($1, $2, $3, $4)",
        sha256_hex(&token),
        op.id,
        csrf_token,
        utcnow(),
    )
    .execute(&mut *conn)
    .await?;
    audit::append(
        conn,
        Entry::new("operator", "auth.login").subject("operator", &op.id).detail("client", client),
    )
    .await?;
    Ok(NewSession { token, csrf_token })
}

/// A fresh authenticator code from the signed-in operator, for a step a stolen session alone must not
/// be able to take.
#[derive(Debug, Clone)]
pub struct Confirm<'a> {
    pub operator: &'a CurrentOperator,
    pub totp_code: &'a str,
    /// The client's address, which the failure counter is kept by.
    pub client: &'a str,
    pub max_failures: u32,
    pub window_s: u64,
    /// Seconds since the epoch; the clock when `None`.
    pub now: Option<f64>,
}

/// Checks the code and uses it up, so neither a sign-in nor another confirmation takes it again: 422
/// for a wrong or used one, 429 once too many failed. Wrong codes count with the failed sign-ins of
/// the same name and client. The caller commits either way, so failed attempts stay audited.
pub async fn confirm_totp<C: ConnectionLike + Send>(
    conn: &mut PgConnection,
    redis: &mut C,
    attempt: Confirm<'_>,
) -> Result<(), AuthError> {
    let Confirm { operator, totp_code, client, max_failures, window_s, now } = attempt;
    let key = failure_key(&operator.username, client);
    if failures(redis, &key).await? >= i128::from(max_failures) {
        return Err(AuthError::refused(429, "too many wrong codes; wait 15 minutes and try again"));
    }
    let Some(op) = operator_by_username(conn, &operator.username).await? else {
        return Err(AuthError::refused(401, "your session has ended; sign in again"));
    };
    let now = now.unwrap_or_else(epoch_seconds);
    let mut fresh = false;
    if let Some(counter) = totp::matching_counter(&op.totp_secret, totp_code, now, op.totp_last_counter)? {
        // Of two requests with one code, one gets it.
        let used = sqlx::query!(
            "UPDATE core.operator SET totp_last_counter = $2 WHERE id = $1 AND totp_last_counter < $2",
            op.id,
            counter
        )
        .execute(&mut *conn)
        .await?;
        fresh = used.rows_affected() == 1;
    }
    if !fresh {
        count_failure(redis, &key, window_s).await?;
        audit::append(
            conn,
            Entry::new("operator", "auth.confirm_failed")
                .subject("operator", &op.id)
                .detail("client", client),
        )
        .await?;
        return Err(AuthError::refused(
            422,
            "that code is wrong or was already used; wait for the next one in your authenticator app",
        ));
    }
    redis::cmd("DEL").arg(&key).query_async::<()>(redis).await?;
    Ok(())
}

async fn failures<C: ConnectionLike + Send>(redis: &mut C, key: &str) -> Result<i128, AuthError> {
    let stored: Option<Vec<u8>> = redis::cmd("GET").arg(key).query_async(redis).await?;
    py_int(stored.as_deref().unwrap_or_default()).ok_or(AuthError::BadCounter)
}

async fn count_failure<C: ConnectionLike + Send>(
    redis: &mut C,
    key: &str,
    window_s: u64,
) -> Result<(), AuthError> {
    redis::pipe()
        .atomic()
        .cmd("INCR")
        .arg(key)
        .ignore()
        .cmd("EXPIRE")
        .arg(key)
        .arg(window_s)
        .ignore()
        .query_async::<()>(redis)
        .await?;
    Ok(())
}

/// The session of a cookie token, or `None` when there is none or it has been idle longer than
/// `idle` (then it is deleted). A session seen more than a minute ago is marked seen now.
pub async fn resolve_session(
    conn: &mut PgConnection,
    token: &str,
    idle: Duration,
) -> Result<Option<CurrentOperator>, AuthError> {
    let token_hash = sha256_hex(token);
    let Some(row) = sqlx::query!(
        "SELECT token_hash, operator_id, csrf_token, last_seen_at FROM core.session WHERE token_hash = $1",
        token_hash
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let now = utcnow();
    if now - row.last_seen_at > idle {
        sqlx::query!("DELETE FROM core.session WHERE token_hash = $1", row.token_hash)
            .execute(&mut *conn)
            .await?;
        return Ok(None);
    }
    if now - row.last_seen_at > TOUCH_EVERY {
        sqlx::query!("UPDATE core.session SET last_seen_at = $2 WHERE token_hash = $1", row.token_hash, now)
            .execute(&mut *conn)
            .await?;
    }
    let Some(username) =
        sqlx::query_scalar!("SELECT username FROM core.operator WHERE id = $1", row.operator_id)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(None);
    };
    Ok(Some(CurrentOperator {
        id: row.operator_id,
        username,
        csrf_token: row.csrf_token,
        token_hash: row.token_hash,
    }))
}

/// End the session and audit it.
pub async fn logout(conn: &mut PgConnection, token_hash: &str, operator_id: &str) -> Result<(), AuthError> {
    sqlx::query!("DELETE FROM core.session WHERE token_hash = $1", token_hash).execute(&mut *conn).await?;
    audit::append(conn, Entry::new("operator", "auth.logout").subject("operator", operator_id)).await?;
    Ok(())
}

/// The session store the HTTP layer's operator guard asks (`current_operator` in
/// `api/deps.py`): one transaction per lookup.
#[derive(Debug, Clone)]
pub struct PgSessions {
    db: Database,
    idle: Duration,
}

impl PgSessions {
    /// Sessions end after `idle_hours` without a request (`auth.session_idle_hours`).
    pub fn new(db: Database, idle_hours: u32) -> Self {
        Self { db, idle: Duration::hours(i64::from(idle_hours)) }
    }
}

#[async_trait]
impl SessionStore<CurrentOperator> for PgSessions {
    async fn resolve(&self, token: &str) -> Result<Option<CurrentOperator>, Problem> {
        let lookup = async {
            let mut tx = self.db.begin().await?;
            let op = resolve_session(&mut tx, token, self.idle).await?;
            tx.commit().await?;
            Ok::<_, AuthError>(op)
        };
        lookup.await.map_err(|e| {
            tracing::error!(module = "auth", error = %e, "auth.session_lookup_failed");
            Problem::new(500, "Internal Server Error")
        })
    }
}

/// `secrets.token_urlsafe(32)`: 32 random bytes in unpadded URL-safe base64.
fn token_urlsafe() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn epoch_seconds() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `int(value or 0)` for the bytes Redis returns: empty is 0; otherwise Python's `int(bytes)`
/// (whitespace around, a sign, underscores between digits). INCR only ever writes plain digits.
fn py_int(value: &[u8]) -> Option<i128> {
    if value.is_empty() {
        return Some(0);
    }
    let text = std::str::from_utf8(value).ok()?.trim_matches(|c: char| c.is_ascii_whitespace());
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    let n: i128 = digits.replace('_', "").parse().ok()?;
    Some(if negative { -n } else { n })
}
