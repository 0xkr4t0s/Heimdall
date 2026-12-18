//! What the Python API answers for requests no route takes, ported from `api_not_found` in
//! `heimdall/api/app.py` and from how Starlette routes.
//!
//! - A path under `/api/` that no route has, with GET, POST, PUT, PATCH or DELETE, is a 404 problem
//!   `no API route /api/...` (the path percent-decoded). So is one of those methods on a path that
//!   exists but doesn't take it: the Python catch-all route matches it before the 405 would.
//! - Any other method there (OPTIONS) is a 405 problem.
//! - HEAD is a 405 everywhere: no Python route takes it ([`refuse_head`]).
//! - Outside `/api/`, a 404 problem `Not Found`; card R21 serves the SPA there instead.
//!
//! Wire them with `Router::fallback(fallback)`, `Router::method_not_allowed_fallback(fallback)` and
//! `Router::layer(axum::middleware::from_fn(refuse_head))`, added before the security headers so
//! that the 405 carries them too.

use axum::extract::Request;
use axum::http::{Method, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::params::unquote;
use crate::problem::{Problem, method_not_allowed, not_found};

/// The methods the Python catch-all route takes.
pub const CATCH_ALL_METHODS: [Method; 5] =
    [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE];

/// The answer to a request no route takes (see the module docs).
pub async fn fallback(method: Method, uri: Uri) -> Problem {
    answer(&method, uri.path())
}

fn answer(method: &Method, raw_path: &str) -> Problem {
    let path = unquote(raw_path);
    if path.starts_with("/api/") {
        if CATCH_ALL_METHODS.contains(method) {
            Problem::new(404, format!("no API route {path}"))
        } else {
            method_not_allowed()
        }
    } else {
        not_found()
    }
}

/// Middleware: HEAD is refused with a 405, before routing, as the Python API refuses it.
pub async fn refuse_head(req: Request, next: Next) -> Response {
    if req.method() == Method::HEAD {
        return method_not_allowed().into_response();
    }
    next.run(req).await
}
