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
use heimdall_http::problem::method_not_allowed;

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
    let decoded = unquote(raw);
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

/// A path under `/api/` that only the catch-all route matches in Python: one with an empty segment,
/// or a glyph request whose `{glyph_range}` in `{glyph_range}.pbf` would be empty (the maps router
/// takes the file name as one parameter).
pub fn only_catch_all(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/") else { return false };
    let segments: Vec<&str> = rest.split('/').collect();
    segments.iter().any(|s| s.is_empty())
        || matches!(segments.as_slice(), ["map", "fonts", _, last] if *last == ".pbf")
}

/// Middleware, before routing: rewrites the path to [`canonical_path`] and answers the paths only
/// the catch-all takes.
pub async fn normalize(mut req: Request, next: Next) -> Response {
    let raw = req.uri().path().to_owned();
    let canonical = canonical_path(&raw);
    if only_catch_all(&canonical) {
        return fallback(req.method().clone(), req.uri().clone()).await.into_response();
    }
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

/// Middleware: HEAD as Starlette answers it. No FastAPI route takes HEAD, so wherever a route
/// matches the path (anything under `/api/`, and every path once the SPA is mounted) it is a 405
/// before routing; FastAPI's own pages take it (Starlette adds HEAD to their GET); elsewhere it goes
/// on to [`last_resort`] like any method no route takes. Replaces `heimdall_http::fallback::refuse_head`
/// here for these exceptions.
pub async fn refuse_head(spa_mounted: bool, req: Request, next: Next) -> Response {
    if req.method() == Method::HEAD {
        let path = canonical_path(req.uri().path());
        let own_page = path == OPENAPI_PATH || path == DOCS_PATH || path == OAUTH2_REDIRECT_PATH;
        if !own_page && (path.starts_with("/api/") || spa_mounted) {
            return method_not_allowed().into_response();
        }
    }
    next.run(req).await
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
    // `URL(scope=...)`: scheme, the Host header, the decoded path and the raw query; then
    // `RedirectResponse` quotes it with its safe set.
    let host = headers.get(header::HOST).map(|h| String::from_utf8_lossy(h.as_bytes()).into_owned());
    let mut url = match host {
        Some(host) => format!("http://{host}{other}"),
        None => other,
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
    Some(response)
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

    #[test]
    fn empty_segments_under_api_reach_only_the_catch_all() {
        assert!(only_catch_all("/api/"));
        assert!(only_catch_all("/api/cases/"));
        assert!(only_catch_all("/api//cases"));
        assert!(!only_catch_all("/api/cases"));
        assert!(!only_catch_all("/api"));
        assert!(!only_catch_all("//x"));
        assert!(only_catch_all("/api/map/fonts/Noto/.pbf"));
        assert!(!only_catch_all("/api/map/fonts/Noto/0-255.pbf"));
    }
}
