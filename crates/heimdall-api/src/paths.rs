//! How a request finds its route, as uvicorn and Starlette find it.
//!
//! uvicorn percent-decodes the path (`urllib.parse.unquote`) before Starlette routes it, and
//! Starlette's `{param}` matches one or more characters other than `/`. axum routes on the raw path
//! and lets a parameter be empty. So, before routing, [`canonical_path`] decodes the path and
//! escapes it again with only what must be escaped in a path: an escaped `/` becomes a real one (a
//! new segment, as in Python) and an escaped letter of a literal segment matches it (`/api/%63ases`
//! is `/api/cases`), while the decoded value each handler reads stays the one Python read. A path
//! under `/api/` with an empty segment (`/api/cases/`, `/api//cases`) matches no Python route but the
//! catch-all, so it is answered by the catch-all at once ([`normalize`]).
//!
//! What no route takes ([`last_resort`]): under `/api/`, the catch-all's 404 (or 405 for other
//! methods, `heimdall_http::fallback`); elsewhere the SPA when it is mounted, else Starlette's
//! trailing-slash redirect when the other spelling would match a route, else 404.

use axum::extract::Request;
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use heimdall_http::fallback::fallback;
use heimdall_http::params::unquote;
use heimdall_http::problem::{Problem, method_not_allowed, not_found};

use crate::starlette::{Routed, route, route_websocket};

/// The paths of FastAPI's own pages, outside the domain routers. They take GET and HEAD (Starlette
/// adds HEAD to a GET route that isn't a FastAPI route).
pub const OPENAPI_PATH: &str = "/api/openapi.json";
pub const DOCS_PATH: &str = "/api/docs";
pub const OAUTH2_REDIRECT_PATH: &str = "/docs/oauth2-redirect";

/// Bytes kept as they are in a path: RFC 3986 unreserved, sub-delims, `:`, `@` and `/`.
fn keep(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b)
}

/// The path decoded as uvicorn decodes it, escaped again so that axum's segments and parameters
/// are the ones Starlette saw.
pub fn canonical_path(raw: &str) -> String {
    escape(&unquote(raw))
}

/// A decoded path escaped again with only what a path must escape.
fn escape(decoded: &str) -> String {
    let mut out = String::with_capacity(decoded.len());
    for b in decoded.bytes() {
        if keep(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Routes the request as Starlette would ([`crate::starlette::route`]) and answers it here unless a
/// real route takes it; that one gets the canonical path ([`canonical_path`]) so that axum's
/// segments are Starlette's.
pub async fn normalize(spa_mounted: bool, mut req: Request, next: Next) -> Response {
    let raw = req.uri().path().to_owned();
    let decoded = unquote(&raw);
    let routed = if is_websocket(req.headers()) {
        match route_websocket(&decoded) {
            Some(shorter) => Routed::Pass(shorter),
            None => return StatusCode::FORBIDDEN.into_response(),
        }
    } else if decoded == heimdall_mcp::endpoint::PATH {
        // It answers every method itself: MCP clients expect 405 where the catch-all says 404.
        Routed::Pass(None)
    } else {
        route(&decoded, req.method(), spa_mounted)
    };
    let canonical = match routed {
        Routed::Pass(None) => canonical_path(&raw),
        Routed::Pass(Some(shorter)) => escape(&shorter),
        Routed::CatchAll(path) => return Problem::new(404, format!("no API route {path}")).into_response(),
        Routed::MethodNotAllowed => return method_not_allowed().into_response(),
        Routed::Redirect(other) => return redirect_to(&other, req.uri().query(), req.headers()),
        Routed::NotFound => return not_found().into_response(),
    };
    if canonical != raw {
        let mut parts = req.uri().clone().into_parts();
        let pq = match req.uri().query() {
            Some(q) => format!("{canonical}?{q}"),
            None => canonical,
        };
        if let Ok(pq) = PathAndQuery::try_from(pq) {
            parts.path_and_query = Some(pq);
            if let Ok(uri) = Uri::from_parts(parts) {
                *req.uri_mut() = uri;
            }
        }
    }
    next.run(req).await
}

/// uvicorn's test for a WebSocket request (its `websocket` scope): `Upgrade: websocket`, in any case.
fn is_websocket(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
}

/// A known path with a method its route doesn't take: under `/api/` the catch-all answers (404 for
/// its five methods, else 405), elsewhere Starlette's 405.
pub async fn wrong_method(method: Method, uri: Uri) -> Response {
    if uri.path().starts_with("/api/") {
        fallback(method, uri).await.into_response()
    } else {
        method_not_allowed().into_response()
    }
}

/// Starlette's `redirect_slashes`, for a request no route matched at all: the other spelling (one
/// slash added, or every trailing slash taken off) is tried, and if any route matches it, even by
/// path alone, a 307 points there. Only the catch-all (`/api/...`) and FastAPI's OAuth2 page can
/// match, since every other route is under `/api/`.
pub fn slash_redirect(decoded_path: &str, query: Option<&str>, headers: &HeaderMap) -> Option<Response> {
    if decoded_path == "/" {
        return None;
    }
    let other = if decoded_path.ends_with('/') {
        decoded_path.trim_end_matches('/').to_owned()
    } else {
        format!("{decoded_path}/")
    };
    if !(other.starts_with("/api/") || other == OAUTH2_REDIRECT_PATH) {
        return None;
    }
    Some(redirect_to(&other, query, headers))
}

/// Starlette's 307 to the other spelling of the path (decoded), with the query kept.
pub fn redirect_to(other: &str, query: Option<&str>, headers: &HeaderMap) -> Response {
    // `URL(scope=...)`: scheme, the Host header, the decoded path and the raw query; then
    // `RedirectResponse` quotes it with its safe set.
    let host = headers.get(header::HOST).map(|h| String::from_utf8_lossy(h.as_bytes()).into_owned());
    let mut url = match host {
        Some(host) => format!("http://{host}{other}"),
        None => other.to_owned(),
    };
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        url.push('?');
        url.push_str(q);
    }
    let location = redirect_quote(&url);
    let mut response = StatusCode::TEMPORARY_REDIRECT.into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&location) {
        headers.insert(header::LOCATION, value);
    }
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    response
}

/// `urllib.parse.quote(url, safe=":/%#?=@[]!$&'()*+,;")` on UTF-8.
fn redirect_quote(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for b in url.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~:/%#?=@[]!$&'()*+,;".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_paths_route_as_starlette() {
        assert_eq!(canonical_path("/api/cases"), "/api/cases");
        assert_eq!(canonical_path("/api/%63ases"), "/api/cases");
        assert_eq!(canonical_path("/api/cases/a%2Fb"), "/api/cases/a/b");
        assert_eq!(canonical_path("/api/x%20y"), "/api/x%20y");
        assert_eq!(canonical_path("/api/x%3Fy"), "/api/x%3Fy");
        assert_eq!(canonical_path("/api/%25"), "/api/%25");
        assert_eq!(canonical_path("/api/%C3%A9"), "/api/%C3%A9");
        // A bad UTF-8 escape decodes to U+FFFD, as `unquote` decodes it.
        assert_eq!(canonical_path("/api/%FF"), "/api/%EF%BF%BD");
    }
}
