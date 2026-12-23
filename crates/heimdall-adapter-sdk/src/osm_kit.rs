//! Shared by the OpenStreetMap service adapters, `geo_overpass` and `geo_nominatim` (MG.5a,
//! GEO-015): port of `adapters/osm_kit.py`.
//!
//! One HTTP request through `ctx.http` (so through the run's egress route, taking a rate-limit
//! token), the answer read up to a size cap, HTTP statuses mapped to typed errors (04 §3 rule 3),
//! and the wait broken off when the run is cancelled (rule 5), since an Overpass query can take
//! minutes.

use std::time::Duration;

use heimdall_core::AdapterError;
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::context::RunContext;
use crate::http::{HttpError, request_error_kind};
use crate::{cancelled, check_url_on};

/// One request. `label` names the service in errors and never the URL.
#[derive(Debug, Clone)]
pub struct OsmRequest {
    pub method: Method,
    pub url: String,
    pub label: String,
    pub params: Vec<(String, String)>,
    /// Form fields (httpx's `data=`).
    pub data: Option<Vec<(String, String)>>,
    /// A JSON body; `data` is left empty then.
    pub json: Option<serde_json::Value>,
    /// Gives back a 403 or 5xx answer instead of the error it means, for a service that says in the
    /// body which of several things went wrong.
    pub keep_refusals: bool,
    pub headers: Vec<(String, String)>,
    pub timeout: Duration,
    pub max_bytes: usize,
}

impl OsmRequest {
    /// The reference's defaults: 30 s, 5 MB.
    pub fn new(method: Method, url: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            label: label.into(),
            params: Vec::new(),
            data: None,
            json: None,
            keep_refusals: false,
            headers: Vec::new(),
            timeout: Duration::from_secs(30),
            max_bytes: 5_000_000,
        }
    }
}

/// An answer below 500 other than 403, 418 and 429, or any but 429 with `keep_refusals`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsmResponse {
    pub status: u16,
    /// The URL that answered, query included.
    pub url: String,
    pub body: Vec<u8>,
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let text = headers.get("retry-after")?.to_str().ok()?;
    let seconds = crate::pyfloat::parse(text)?;
    Duration::try_from_secs_f64(seconds).ok()
}

fn request_error(label: &str, e: &reqwest::Error) -> AdapterError {
    if e.is_timeout() {
        AdapterError::timeout(format!("{label} timed out"))
    } else {
        AdapterError::source_unavailable(format!("{label}: {}", request_error_kind(e)))
    }
}

async fn fetch(ctx: &dyn RunContext, req: &OsmRequest) -> Result<OsmResponse, AdapterError> {
    let label = req.label.as_str();
    let mut headers = HeaderMap::new();
    for (name, value) in &req.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| AdapterError::invalid_input(format!("{label}: bad header name")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| AdapterError::invalid_input(format!("{label}: bad header value")))?;
        headers.append(name, value);
    }
    let mut request = ctx
        .http()?
        .request(req.method.clone(), &req.url)
        .follow_redirects(false)
        .timeout(req.timeout)
        .headers(headers);
    if !req.params.is_empty() {
        request = request.query(req.params.clone());
    }
    if let Some(data) = &req.data {
        request = request.form(data.clone());
    }
    if let Some(json) = &req.json {
        request = request.json(json);
    }
    let mut resp = match request.send().await {
        Ok(resp) => resp,
        Err(HttpError::Rate(e)) => return Err(e),
        Err(HttpError::Request(e)) => return Err(request_error(label, &e)),
    };
    let status = resp.status().as_u16();
    match status {
        429 => {
            return Err(AdapterError::rate_limited(
                format!("{label}: HTTP 429"),
                retry_after(resp.headers()),
            ));
        }
        _ if req.keep_refusals => {}
        403 | 418 => return Err(AdapterError::blocked(format!("{label}: HTTP {status}"))),
        // Overpass: no slot freed in time, or the server is overloaded.
        504 => return Err(AdapterError::source_unavailable(format!("{label}: HTTP 504 (server busy)"))),
        s if s >= 500 => return Err(AdapterError::source_unavailable(format!("{label}: HTTP {s}"))),
        _ => {}
    }
    let url = resp.url().to_string();
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if body.len() > req.max_bytes {
                    return Err(AdapterError::parse_error(format!(
                        "{label}: answer bigger than {} bytes",
                        req.max_bytes
                    )));
                }
            }
            Ok(None) => break,
            Err(e) => return Err(request_error(label, &e)),
        }
    }
    Ok(OsmResponse { status, url, body })
}

/// `request`: the answer, or the typed error its status means. Redirects are not followed: these
/// services answer in place, and a redirect means a misconfigured endpoint. An internal URL is
/// refused before anything is sent (06 §8), and so is an onion address on any route but Tor; a
/// cancelled run stops the wait at once ([`crate::cancelled`]).
pub async fn request(ctx: &dyn RunContext, req: &OsmRequest) -> Result<OsmResponse, AdapterError> {
    check_url_on(ctx.egress(), &req.url)?;
    if ctx.cancelled().is_set() {
        return Err(cancelled());
    }
    tokio::select! {
        answer = fetch(ctx, req) => answer,
        () = ctx.cancelled().wait() => Err(cancelled()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use heimdall_core::ErrorClass;
    use heimdall_egress::{ResolvedRoute, build_sdk_http_client};
    use wiremock::matchers::{body_string, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::adapter::DynAdapter;
    use crate::testing::FakeContext;

    struct Osm;

    static META: std::sync::LazyLock<crate::AdapterMeta> = std::sync::LazyLock::new(|| {
        crate::AdapterMeta::from_toml(
            "name = 'geo_osm'\nversion = '1'\nkind = 'api'\ntitle = 'OSM'\ninputs = []\noutputs = []\nsource_key = 'osm'\n",
        )
        .unwrap()
    });

    #[async_trait::async_trait]
    impl crate::Adapter for Osm {
        type Input = crate::case_kit::CaseInput;

        fn meta(&self) -> &crate::AdapterMeta {
            &META
        }

        async fn run(
            &self,
            _ctx: &dyn RunContext,
            _input: Self::Input,
        ) -> Result<crate::RunSummary, AdapterError> {
            Ok(crate::RunSummary::default())
        }
    }

    fn ctx() -> FakeContext {
        let client =
            build_sdk_http_client(&ResolvedRoute::new("direct", None), Duration::from_secs(5)).unwrap();
        let adapter: &dyn DynAdapter = &Osm;
        FakeContext::new(adapter).with_http(client.clone(), client)
    }

    async fn answer(status: u16, headers: &[(&str, &str)]) -> Result<OsmResponse, AdapterError> {
        let server = MockServer::start().await;
        let mut template = ResponseTemplate::new(status).set_body_string("{}");
        for (k, v) in headers {
            template = template.insert_header(*k, *v);
        }
        Mock::given(method("GET")).respond_with(template).mount(&server).await;
        let ctx = ctx();
        fetch(&ctx, &OsmRequest::new(Method::GET, server.uri(), "Overpass")).await
    }

    #[tokio::test]
    async fn statuses_map_to_typed_errors() {
        let limited = answer(429, &[("retry-after", "7")]).await.unwrap_err();
        assert_eq!(limited.class, ErrorClass::RateLimited);
        assert_eq!(limited.retry_after, Some(Duration::from_secs(7)));
        assert_eq!(limited.message, "Overpass: HTTP 429");
        assert_eq!(answer(403, &[]).await.unwrap_err().class, ErrorClass::Blocked);
        assert_eq!(answer(418, &[]).await.unwrap_err().class, ErrorClass::Blocked);
        let busy = answer(504, &[]).await.unwrap_err();
        assert_eq!(
            (busy.class, busy.message.as_str()),
            (ErrorClass::SourceUnavailable, "Overpass: HTTP 504 (server busy)")
        );
        assert_eq!(answer(502, &[]).await.unwrap_err().class, ErrorClass::SourceUnavailable);
        let ok = answer(404, &[]).await.unwrap();
        assert_eq!((ok.status, ok.body.as_slice()), (404, b"{}".as_slice()));
    }

    #[tokio::test]
    async fn params_and_form_are_sent_and_big_answers_refused() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/interpreter"))
            .and(query_param("format", "json"))
            .and(body_string("data=%5Bout%3Ajson%5D%3B+node%28id%3A1%29"))
            .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(100)))
            .mount(&server)
            .await;
        let ctx = ctx();
        let mut req = OsmRequest::new(Method::POST, format!("{}/api/interpreter", server.uri()), "Overpass");
        req.params = vec![("format".to_owned(), "json".to_owned())];
        req.data = Some(vec![("data".to_owned(), "[out:json]; node(id:1)".to_owned())]);
        let resp = fetch(&ctx, &req).await.unwrap();
        assert_eq!(resp.body.len(), 100);
        assert_eq!(ctx.tokens(), 1);
        req.max_bytes = 10;
        let err = fetch(&ctx, &req).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::ParseError);
    }

    #[tokio::test]
    async fn a_json_body_is_sent_and_refusals_are_kept_on_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(wiremock::matchers::body_json(serde_json::json!({"plate": "AB12CDE"})))
            .respond_with(ResponseTemplate::new(500).set_body_string("no credit"))
            .mount(&server)
            .await;
        let ctx = ctx();
        let mut req = OsmRequest::new(Method::POST, server.uri(), "Plates");
        req.json = Some(serde_json::json!({"plate": "AB12CDE"}));
        assert_eq!(fetch(&ctx, &req).await.unwrap_err().class, ErrorClass::SourceUnavailable);
        req.keep_refusals = true;
        let kept = fetch(&ctx, &req).await.unwrap();
        assert_eq!((kept.status, kept.body.as_slice()), (500, b"no credit".as_slice()));
    }

    #[tokio::test]
    async fn internal_urls_and_cancelled_runs_send_nothing() {
        let ctx = ctx();
        let err = request(&ctx, &OsmRequest::new(Method::GET, "http://127.0.0.1:9/x", "Overpass"))
            .await
            .unwrap_err();
        assert_eq!(err.class, ErrorClass::InvalidInput);
        ctx.cancelled.set();
        let err = request(&ctx, &OsmRequest::new(Method::GET, "https://overpass-api.de/api", "Overpass"))
            .await
            .unwrap_err();
        assert!(crate::is_cancelled(&err));
        assert_eq!(ctx.tokens(), 0);
    }
}
