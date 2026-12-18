//! The signed-in operator and the CSRF check (docs/06 §5), ported from `current_operator` in
//! `heimdall/api/deps.py`.
//!
//! This crate doesn't know how sessions are stored: `heimdall-auth` implements [`SessionStore`]
//! (looking the token up, sliding the idle timeout) and the application hands it over as
//! [`Sessions`]. A router that needs the operator on every route adds [`require_operator`] as a
//! route layer, as the Python routers add `dependencies=[RequireOperator]`; a handler that needs the
//! operator's identity takes [`Operator`].

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{FromRef, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::cookies::request_cookies;
use crate::problem::Problem;

pub const SESSION_COOKIE: &str = "heimdall_session";
pub const CSRF_COOKIE: &str = "heimdall_csrf";
pub const CSRF_HEADER: &str = "X-CSRF-Token";

/// The methods that change nothing and so need no CSRF header.
pub const SAFE_METHODS: [Method; 3] = [Method::GET, Method::HEAD, Method::OPTIONS];

/// What a session resolves to: the operator, with the CSRF token of their session.
pub trait SignedIn: Clone + Send + Sync + 'static {
    fn csrf_token(&self) -> &str;
}

/// Looks a session token up. `Ok(None)` when there is no such session or it has ended.
#[async_trait]
pub trait SessionStore<O>: Send + Sync {
    async fn resolve(&self, token: &str) -> Result<Option<O>, Problem>;
}

/// The session store the application uses, shared by every router.
pub struct Sessions<O>(Arc<dyn SessionStore<O>>);

impl<O> Clone for Sessions<O> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<O> std::fmt::Debug for Sessions<O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sessions")
    }
}

impl<O: SignedIn> Sessions<O> {
    pub fn new(store: impl SessionStore<O> + 'static) -> Self {
        Self(Arc::new(store))
    }

    /// The operator of the request: 401 without a session cookie or when its session has ended; for
    /// a method that changes something, 403 unless the `X-CSRF-Token` header equals the session's
    /// token.
    pub async fn authenticate(&self, method: &Method, headers: &HeaderMap) -> Result<O, Problem> {
        let token = request_cookies(headers).remove(SESSION_COOKIE).unwrap_or_default();
        if token.is_empty() {
            return Err(Problem::new(401, "sign in to continue"));
        }
        let Some(op) = self.0.resolve(&token).await? else {
            return Err(Problem::new(401, "your session has ended; sign in again"));
        };
        if !SAFE_METHODS.contains(method) {
            let sent = headers.get(CSRF_HEADER).map(|v| v.as_bytes()).unwrap_or_default();
            if !constant_time_eq(sent, op.csrf_token().as_bytes()) {
                return Err(Problem::new(403, format!("missing or wrong {CSRF_HEADER} header")));
            }
        }
        Ok(op)
    }
}

/// Compares in time that depends only on the lengths, as `secrets.compare_digest` does.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Route layer: refuse the request unless an operator is signed in (and, for changes, sent the CSRF
/// header), and keep the operator for [`Operator`]. Add with
/// `axum::middleware::from_fn_with_state(sessions, require_operator::<Op>)`.
pub async fn require_operator<O: SignedIn>(
    State(sessions): State<Sessions<O>>,
    mut req: Request,
    next: Next,
) -> Response {
    match sessions.authenticate(req.method(), req.headers()).await {
        Ok(op) => {
            req.extensions_mut().insert(op);
            next.run(req).await
        }
        Err(problem) => problem.into_response(),
    }
}

/// The signed-in operator, from [`require_operator`] when it ran, else checked here.
#[derive(Debug, Clone)]
pub struct Operator<O>(pub O);

impl<S, O> FromRequestParts<S> for Operator<O>
where
    S: Send + Sync,
    O: SignedIn,
    Sessions<O>: FromRef<S>,
{
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        if let Some(op) = parts.extensions.get::<O>() {
            return Ok(Self(op.clone()));
        }
        let sessions = Sessions::<O>::from_ref(state);
        sessions.authenticate(&parts.method, &parts.headers).await.map(Self)
    }
}
