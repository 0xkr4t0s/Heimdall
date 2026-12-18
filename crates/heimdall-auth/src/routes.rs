//! The auth routes, ported from `heimdall/api/routes/auth.py`: sign in, sign out, and who is
//! signed in. Sign-in is public; the other two need the session (and sign-out, a change, the CSRF
//! header).
//!
//! The paths are the API's full paths (`/api/...`); `heimdall-api` merges this router with the
//! others. Responses are written as FastAPI writes the `Me` model (pydantic's `model_dump_json`,
//! which for strings is serde_json's form).

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{FromRef, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_core::config::AuthSettings;
use heimdall_http::params::FIELD_REQUIRED;
use heimdall_http::problem::no_content;
use heimdall_http::session::{CSRF_COOKIE, SESSION_COOKIE};
use heimdall_http::{LocPart, Operator, RawBody, Sessions, StrRule, Validator};
use heimdall_store::Database;
use redis::aio::ConnectionLike;
use serde::Serialize;
use serde_json::{Map, Value};
use time::{Duration, OffsetDateTime};

use crate::service::{self, AuthError, CurrentOperator, Login};

/// What the routes need. `R` is the Redis connection the failed sign-in counter lives in
/// (`redis::aio::ConnectionManager` in the application).
pub struct AuthState<R> {
    pub db: Database,
    pub redis: R,
    pub settings: AuthSettings,
    pub sessions: Sessions<CurrentOperator>,
}

impl<R: Clone> Clone for AuthState<R> {
    fn clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            redis: self.redis.clone(),
            settings: self.settings.clone(),
            sessions: self.sessions.clone(),
        }
    }
}

impl<R> FromRef<AuthState<R>> for Sessions<CurrentOperator> {
    fn from_ref(state: &AuthState<R>) -> Self {
        state.sessions.clone()
    }
}

/// The auth router.
pub fn router<R>(state: AuthState<R>) -> Router
where
    R: ConnectionLike + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/auth/login", post(login::<R>))
        .route("/api/auth/logout", post(logout::<R>))
        .route("/api/auth/me", get(me))
        .with_state(state)
}

/// The auth routes' part of the API's OpenAPI document (paths and schemas), as the frozen
/// `frontend/src/api/openapi.json` has it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// The response model `Me`.
#[derive(Debug, Serialize)]
struct Me<'a> {
    id: &'a str,
    username: &'a str,
    csrf_token: &'a str,
}

/// The address of the client (`request.client.host`), or `unknown` when the server didn't record
/// one. The application is served with connect info; Python's server ran with proxy headers off,
/// so this is the peer's address, never a forwarded one.
pub struct ClientHost(pub String);

impl<S: Send + Sync> FromRequestParts<S> for ClientHost {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map_or_else(|| "unknown".to_owned(), |ConnectInfo(addr)| addr.ip().to_string()),
        ))
    }
}

/// The request model `LoginIn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginIn {
    pub username: String,
    pub password: String,
    pub totp: String,
}

/// The fields of `LoginIn`, in their order, with their length bounds.
const LOGIN_FIELDS: [(&str, usize, usize); 3] = [("username", 1, 80), ("password", 1, 1024), ("totp", 6, 8)];

/// `LoginIn` checked as pydantic checks it: every field reported, in field order: missing, not a
/// string, or outside its length bounds (counted in characters). Unknown fields are ignored.
pub fn login_body(raw: &RawBody) -> Result<LoginIn, heimdall_http::Problem> {
    let mut v = Validator::new();
    let RawBody::Json(Value::Object(map)) = raw else {
        let _ = v.body::<Map<String, Value>>(raw);
        v.finish()?;
        return Err(heimdall_http::Problem::new(422, "request does not match the schema"));
    };
    let mut values = Vec::with_capacity(3);
    for (field, min, max) in LOGIN_FIELDS {
        let loc = || vec![LocPart::from("body"), LocPart::from(field)];
        match map.get(field) {
            None => v.error(loc(), FIELD_REQUIRED),
            Some(Value::String(text)) => {
                if let Err(msg) = StrRule::required().min_length(min).max_length(max).check(text) {
                    v.error(loc(), msg);
                }
                values.push(text.clone());
            }
            Some(_) => v.error(loc(), "Input should be a valid string"),
        }
    }
    v.finish()?;
    let [username, password, totp]: [String; 3] = values
        .try_into()
        .map_err(|_| heimdall_http::Problem::new(422, "request does not match the schema"))?;
    Ok(LoginIn { username, password, totp })
}

/// Starlette's plain 500 for an exception no handler takes.
fn internal_error(error: &AuthError) -> Response {
    tracing::error!(module = "auth", error = %error, "auth.route_failed");
    let mut response = (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

fn fail(error: &AuthError) -> Response {
    error.problem().map_or_else(|| internal_error(error), IntoResponse::into_response)
}

fn json(body: &Me<'_>) -> Response {
    let text = serde_json::to_string(body).unwrap_or_default();
    let mut response = Response::new(Body::from(text));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

fn add_cookie(response: &mut Response, cookie: &str) {
    if let Ok(value) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

/// `Response.set_cookie(...)` as Starlette writes it for the two cookies (attributes in
/// `http.cookies`' sorted order).
pub fn set_cookie(name: &str, value: &str, httponly: bool, secure: bool, max_age: u64) -> String {
    let mut cookie = format!("{name}={value}");
    if httponly {
        cookie.push_str("; HttpOnly");
    }
    cookie.push_str(&format!("; Max-Age={max_age}; Path=/; SameSite=strict"));
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// `Response.delete_cookie(name, path="/")` as Starlette writes it: an empty quoted value, expiry
/// now, and `SameSite=lax` (not the `strict` the cookie was set with).
pub fn delete_cookie(name: &str, now: OffsetDateTime) -> String {
    format!("{name}=\"\"; expires={}; Max-Age=0; Path=/; SameSite=lax", http_date(now))
}

/// `http.cookies._getdate()`: `Thu, 01 Jan 1970 00:00:00 GMT`.
fn http_date(t: OffsetDateTime) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[usize::from(t.weekday().number_days_from_monday())],
        t.day(),
        MONTHS[usize::from(u8::from(t.month())) - 1],
        t.year(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// `POST /api/auth/login`: sign in with password and authenticator code (NFR-002). Sets the
/// session and CSRF cookies.
async fn login<R>(State(state): State<AuthState<R>>, ClientHost(client): ClientHost, raw: RawBody) -> Response
where
    R: ConnectionLike + Clone + Send + Sync + 'static,
{
    let body = match login_body(&raw) {
        Ok(body) => body,
        Err(problem) => return problem.into_response(),
    };
    let cfg = &state.settings;
    let mut redis = state.redis.clone();
    // Failed attempts are audited too, so this commits either way.
    let new = async {
        let mut tx = state.db.begin().await?;
        let result = service::login(
            &mut tx,
            &mut redis,
            Login {
                username: &body.username,
                password: &body.password,
                totp_code: &body.totp,
                client: &client,
                max_failures: cfg.login_max_failures,
                window_s: cfg.login_window_s,
                now: None,
            },
        )
        .await;
        match result {
            Ok(_) | Err(AuthError::Refused { .. }) => tx.commit().await?,
            Err(_) => tx.rollback().await?,
        }
        result
    };
    let new = match new.await {
        Ok(new) => new,
        Err(e) => return fail(&e),
    };
    let op = async {
        let mut tx = state.db.begin().await?;
        let op = service::resolve_session(&mut tx, &new.token, Duration::hours(1)).await?;
        tx.commit().await?;
        Ok::<_, AuthError>(op)
    };
    let op = match op.await {
        Ok(Some(op)) => op,
        Ok(None) => return internal_error(&AuthError::refused(500, "the new session is gone")),
        Err(e) => return internal_error(&e),
    };
    let max_age = u64::from(cfg.session_idle_hours) * 3600;
    let mut response = json(&Me { id: &op.id, username: &op.username, csrf_token: &new.csrf_token });
    add_cookie(&mut response, &set_cookie(SESSION_COOKIE, &new.token, true, cfg.cookie_secure, max_age));
    add_cookie(&mut response, &set_cookie(CSRF_COOKIE, &new.csrf_token, false, cfg.cookie_secure, max_age));
    response
}

/// `POST /api/auth/logout`: end the session and clear both cookies.
async fn logout<R>(State(state): State<AuthState<R>>, Operator(op): Operator<CurrentOperator>) -> Response
where
    R: ConnectionLike + Clone + Send + Sync + 'static,
{
    let done = async {
        let mut tx = state.db.begin().await?;
        service::logout(&mut tx, &op.token_hash, &op.id).await?;
        tx.commit().await?;
        Ok::<_, AuthError>(())
    };
    if let Err(e) = done.await {
        return internal_error(&e);
    }
    let now = OffsetDateTime::now_utc();
    let mut response = no_content();
    add_cookie(&mut response, &delete_cookie(SESSION_COOKIE, now));
    add_cookie(&mut response, &delete_cookie(CSRF_COOKIE, now));
    response
}

/// `GET /api/auth/me`: the signed-in operator and the session's CSRF token.
async fn me(Operator(op): Operator<CurrentOperator>) -> Response {
    json(&Me { id: &op.id, username: &op.username, csrf_token: &op.csrf_token })
}
