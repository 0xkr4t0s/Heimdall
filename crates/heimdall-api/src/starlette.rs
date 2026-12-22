//! Which Python route a request reaches, decided the way Starlette's router decides it, before axum
//! routes the request.
//!
//! axum's router is close to Starlette's but not the same where it matters at the edges, so the
//! decision is taken here on the decoded path (as uvicorn hands it over) and axum only dispatches a
//! request that reaches a real route:
//!
//! - A route's `{param}` is `[^/]+`: one character or more, a newline included.
//! - The catch-all `/api/{path:path}` (and the SPA's `/{path:path}`) is `.*`, which doesn't match a
//!   newline. Every pattern is matched as `^...$` with `re.match`, and `$` also matches before one
//!   final newline: so a path with a newline inside reaches neither, while one whose only newline is
//!   its last character reaches them (and literal routes) as if the newline weren't there.
//! - The routes are tried in order and the first full match (path and method) wins; else the first
//!   one that matched the path alone answers 405; else Starlette's slash redirect, when the path
//!   with its trailing slashes taken off (or one added) matches any route; else 404.
//!
//! The route table is the merged OpenAPI document ([`crate::openapi::DOCUMENT`], whose paths are
//! exactly the mounted API routes) plus FastAPI's own pages, which take GET and HEAD.

use std::sync::LazyLock;

use axum::http::Method;
use heimdall_http::fallback::CATCH_ALL_METHODS;

use crate::paths::{DOCS_PATH, OAUTH2_REDIRECT_PATH, OPENAPI_PATH};

/// One segment of a route's path: a literal, or a parameter with the literal text around it in the
/// segment (`{glyph_range}.pbf`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Param { prefix: String, suffix: String },
}

impl Segment {
    fn parse(text: &str) -> Self {
        match (text.find('{'), text.rfind('}')) {
            (Some(open), Some(close)) if open < close => {
                Segment::Param { prefix: text[..open].to_owned(), suffix: text[close + 1..].to_owned() }
            }
            _ => Segment::Literal(text.to_owned()),
        }
    }

    /// Starlette's `re.escape(prefix) + "[^/]+" + re.escape(suffix)` on a segment without `/`.
    fn matches(&self, segment: &str) -> bool {
        match self {
            Segment::Literal(literal) => literal == segment,
            Segment::Param { prefix, suffix } => {
                segment.len() > prefix.len() + suffix.len()
                    && segment.starts_with(prefix.as_str())
                    && segment.ends_with(suffix.as_str())
            }
        }
    }
}

/// A route: its path pattern and the methods it takes.
#[derive(Debug, Clone)]
struct Route {
    segments: Vec<Segment>,
    methods: Vec<Method>,
}

impl Route {
    fn new(template: &str, methods: Vec<Method>) -> Self {
        Self { segments: template.split('/').map(Segment::parse).collect(), methods }
    }

    fn matches_exactly(&self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').collect();
        parts.len() == self.segments.len() && self.segments.iter().zip(&parts).all(|(s, p)| s.matches(p))
    }

    /// `^pattern$`: `Some(false)` on the path itself, `Some(true)` only without its final newline.
    fn matches(&self, path: &str) -> Option<bool> {
        dollar(path, |p| self.matches_exactly(p))
    }
}

/// How `re.match("^...$")` matches: on the whole path, or on the path without one final newline
/// (`Some(true)`).
fn dollar(path: &str, matches: impl Fn(&str) -> bool) -> Option<bool> {
    if matches(path) {
        return Some(false);
    }
    match path.strip_suffix('\n') {
        Some(shorter) if matches(shorter) => Some(true),
        _ => None,
    }
}

/// `^{prefix}(?P<path>.*)$`: the rest holds no newline, but for one at its very end.
fn path_param(path: &str, prefix: &str) -> Option<bool> {
    dollar(path, |p| p.strip_prefix(prefix).is_some_and(|rest| !rest.contains('\n')))
}

static ROUTES: LazyLock<Vec<Route>> = LazyLock::new(|| {
    let get_head = || vec![Method::GET, Method::HEAD];
    let mut routes = vec![
        Route::new(OPENAPI_PATH, get_head()),
        Route::new(DOCS_PATH, get_head()),
        Route::new(OAUTH2_REDIRECT_PATH, get_head()),
    ];
    if let Ok(document) = &*crate::openapi::DOCUMENT
        && let Some(paths) = document.get("paths").and_then(|p| p.as_object())
    {
        for (template, operations) in paths {
            let methods = operations
                .as_object()
                .into_iter()
                .flat_map(|ops| ops.keys())
                .filter_map(|m| Method::from_bytes(m.to_ascii_uppercase().as_bytes()).ok())
                .collect();
            routes.push(Route::new(template, methods));
        }
    }
    routes
});

/// The WebSocket routes. Starlette tries them only for a WebSocket request (uvicorn's `websocket`
/// scope), and an HTTP route never matches one: the catch-all included.
static WEBSOCKET_ROUTES: LazyLock<Vec<Route>> = LazyLock::new(|| {
    [
        heimdall_browser::routes::LIVE_VIEW_PATH,
        heimdall_helper_link::socket::PATH,
        heimdall_helper_link::code::TERMINAL_PATH,
    ]
    .map(|path| Route::new(path, vec![Method::GET]))
    .into()
});

/// Where a WebSocket request goes: `Some` (as [`Routed::Pass`]) when a WebSocket route matches,
/// `None` when none does, which Starlette answers by closing before accepting (HTTP 403).
pub fn route_websocket(path: &str) -> Option<Option<String>> {
    WEBSOCKET_ROUTES.iter().find_map(|r| r.matches(path)).map(|stripped| shortened(path, stripped))
}

/// Where a request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Routed {
    /// To the axum router, which has the route: with the path as it came, or (`Some`) with the
    /// decoded path the pattern matched once its final newline was taken off.
    Pass(Option<String>),
    /// The catch-all's 404, for this decoded path (`/api/` and its `path` parameter).
    CatchAll(String),
    /// A route matched the path but not the method.
    MethodNotAllowed,
    /// Starlette's 307 to this decoded path.
    Redirect(String),
    /// Nothing matched: Starlette's 404.
    NotFound,
}

fn shortened(path: &str, stripped: bool) -> Option<String> {
    stripped.then(|| path[..path.len() - 1].to_owned())
}

/// Whether any route (the catch-all and the SPA included) matches the path, whatever the method.
fn any_matches(path: &str, spa_mounted: bool) -> bool {
    ROUTES.iter().any(|r| r.matches(path).is_some())
        || path_param(path, "/api/").is_some()
        || (spa_mounted && path_param(path, "/").is_some())
}

/// The decision for a decoded path and a method (see the module docs).
pub fn route(path: &str, method: &Method, spa_mounted: bool) -> Routed {
    let mut partial = false;
    for r in ROUTES.iter() {
        if let Some(stripped) = r.matches(path) {
            if r.methods.contains(method) {
                return Routed::Pass(shortened(path, stripped));
            }
            partial = true;
        }
    }
    if let Some(stripped) = path_param(path, "/api/") {
        if CATCH_ALL_METHODS.contains(method) {
            return Routed::CatchAll(shortened(path, stripped).unwrap_or_else(|| path.to_owned()));
        }
        partial = true;
    }
    if spa_mounted && let Some(stripped) = path_param(path, "/") {
        if method == Method::GET {
            return Routed::Pass(shortened(path, stripped));
        }
        partial = true;
    }
    if partial {
        return Routed::MethodNotAllowed;
    }
    if path != "/" {
        let other =
            if path.ends_with('/') { path.trim_end_matches('/').to_owned() } else { format!("{path}/") };
        if any_matches(&other, spa_mounted) {
            return Routed::Redirect(other);
        }
    }
    Routed::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newline_inside_the_path_escapes_the_catch_all_but_not_a_parameter() {
        let r = |p: &str, m: Method| route(p, &m, false);
        assert_eq!(r("/api/cases/x", Method::GET), Routed::Pass(None));
        assert_eq!(r("/api/cases/\n", Method::GET), Routed::Pass(None));
        assert_eq!(
            r("/api/cases/x/evidence\n", Method::GET),
            Routed::Pass(Some("/api/cases/x/evidence".into()))
        );
        assert_eq!(r("/api/nothing", Method::GET), Routed::CatchAll("/api/nothing".into()));
        assert_eq!(r("/api/nothing\n", Method::GET), Routed::CatchAll("/api/nothing".into()));
        assert_eq!(r("/api/cases", Method::OPTIONS), Routed::MethodNotAllowed);
        assert_eq!(r("/api/cases/\nx/nothing", Method::DELETE), Routed::NotFound);
        assert_eq!(r("/api/cases/\nx/nothing", Method::HEAD), Routed::NotFound);
        assert_eq!(r("/api/jobs/\n/events", Method::PATCH), Routed::MethodNotAllowed);
        assert_eq!(r("/api/cases/\nx/", Method::GET), Routed::Redirect("/api/cases/\nx".into()));
        assert_eq!(r("/api/map/CONFIG", Method::GET), Routed::CatchAll("/api/map/CONFIG".into()));
        assert_eq!(
            r("/api/map/fonts/Noto/.pbf", Method::GET),
            Routed::CatchAll("/api/map/fonts/Noto/.pbf".into())
        );
        assert_eq!(r("/api", Method::GET), Routed::Redirect("/api/".into()));
        assert_eq!(r("/x", Method::GET), Routed::NotFound);
        assert_eq!(route("/x", &Method::GET, true), Routed::Pass(None));
        assert_eq!(route("/x", &Method::POST, true), Routed::MethodNotAllowed);
    }

    #[test]
    fn websocket_requests_only_reach_websocket_routes() {
        assert_eq!(route_websocket("/api/runs/r1/live-view"), Some(None));
        assert_eq!(route_websocket("/api/runs/r1/live-view\n"), Some(Some("/api/runs/r1/live-view".into())));
        assert_eq!(route_websocket("/api/runs//live-view"), None);
        assert_eq!(route_websocket("/api/helper/link"), Some(None));
        assert_eq!(route_websocket("/api/code/terminal"), Some(None));
        assert_eq!(route_websocket("/api/cases"), None);
    }
}
