//! The security headers every response carries (docs/06 §5), ported from `SecurityHeaders` in
//! `heimdall/api/app.py`.

use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;

/// No inline scripts; images from the API itself, `blob:` and `data:` only.
pub const SPA_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' blob: data:; media-src 'self' blob:; font-src 'self'; connect-src 'self'; \
frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Middleware: adds each header the response doesn't already set (a route may set a stricter CSP,
/// as evidence downloads do). Add with `axum::middleware::from_fn(security_headers)`.
pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    let defaults: [(HeaderName, &'static str); 4] = [
        (header::CONTENT_SECURITY_POLICY, SPA_CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ];
    for (name, value) in defaults {
        headers.entry(name).or_insert(HeaderValue::from_static(value));
    }
    response
}

/// Browsers always send `Origin` on WebSocket requests; it must name this host (CSWSH defence).
/// `urlsplit(origin).netloc == host`.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if origin.is_empty() || host.is_empty() {
        return false;
    }
    netloc(origin) == host
}

/// The netloc `urlsplit` reads: after `scheme://`, up to the first `/`, `?` or `#`.
fn netloc(url: &str) -> &str {
    let scheme_end = url.find(':').filter(|&i| {
        let scheme = &url[..i];
        !scheme.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    let rest = scheme_end.map_or(url, |i| &url[i + 1..]);
    let Some(after) = rest.strip_prefix("//") else { return "" };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    &after[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netloc_is_read_as_urlsplit_reads_it() {
        assert_eq!(netloc("http://127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(netloc("https://h.example/path?q#f"), "h.example");
        assert_eq!(netloc("http://user@h:1"), "user@h:1");
        assert_eq!(netloc("null"), "");
        assert_eq!(netloc("//h:1/x"), "h:1");
        assert_eq!(netloc("http:/h"), "");
    }

    #[test]
    fn same_origin_needs_both_headers_naming_one_host() {
        let mut h = HeaderMap::new();
        assert!(!same_origin(&h));
        h.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
        assert!(!same_origin(&h));
        h.insert(header::ORIGIN, "http://127.0.0.1:8080".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "http://evil.example".parse().unwrap());
        assert!(!same_origin(&h));
    }
}
