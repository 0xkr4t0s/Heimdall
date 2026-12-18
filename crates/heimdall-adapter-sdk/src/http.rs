//! `ctx.http`: the run's HTTP client (04 §3 rule 1). In the reference it is an `httpx.AsyncClient`
//! from `core.egress` whose request hook takes a rate-limit token before every request; here that
//! hook is this wrapper. It never builds a client: the runner hands it clients `heimdall-egress`
//! built for the run's route, so every request goes through the route's proxy and fails closed
//! with it.
//!
//! httpx decides per request whether to follow redirects; reqwest decides per client. The wrapper
//! therefore holds two clients for the same route, one that follows redirects (the default, as
//! `build_http_client` makes it) and one that doesn't, picked with
//! [`HttpRequest::follow_redirects`].

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use heimdall_core::AdapterError;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, Response};
use serde::Serialize;

use crate::context::RateGate;

/// The run's client. Cheap to clone.
#[derive(Clone)]
pub struct Http {
    follow: Client,
    no_follow: Client,
    rate: Arc<dyn RateGate>,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http").finish_non_exhaustive()
    }
}

/// A request failed before or while it was sent.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// The rate gate refused (its wait would pass its deadline: class `Timeout`).
    #[error(transparent)]
    Rate(AdapterError),
    #[error(transparent)]
    Request(#[from] reqwest::Error),
}

impl HttpError {
    /// httpx's `TimeoutException`.
    pub fn is_timeout(&self) -> bool {
        match self {
            HttpError::Rate(e) => e.class == heimdall_core::ErrorClass::Timeout,
            HttpError::Request(e) => e.is_timeout(),
        }
    }

    /// What an adapter raises for it when it has nothing better: `Timeout` for a timeout,
    /// `SourceUnavailable` otherwise, named by `label` and never repeating the URL (it can hold a
    /// token).
    pub fn into_adapter_error(self, label: &str) -> AdapterError {
        match self {
            HttpError::Rate(e) => e,
            HttpError::Request(e) if e.is_timeout() => AdapterError::timeout(format!("{label} timed out")),
            HttpError::Request(e) => {
                AdapterError::source_unavailable(format!("{label}: {}", request_error_kind(&e)))
            }
        }
    }
}

/// A short name for what went wrong, standing in for httpx's exception class name.
pub fn request_error_kind(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "TimeoutException"
    } else if e.is_connect() {
        "ConnectError"
    } else if e.is_redirect() {
        "TooManyRedirects"
    } else if e.is_body() || e.is_decode() {
        "ReadError"
    } else if e.is_builder() {
        "InvalidURL"
    } else {
        "HTTPError"
    }
}

impl Http {
    /// `follow` follows redirects and `no_follow` doesn't; both are built by `heimdall-egress` for
    /// the run's route. Every request takes a token from `rate` first.
    pub fn new(follow: Client, no_follow: Client, rate: Arc<dyn RateGate>) -> Self {
        Self { follow, no_follow, rate }
    }

    pub fn request(&self, method: Method, url: &str) -> HttpRequest<'_> {
        HttpRequest { http: self, method, url: url.to_owned(), follow: true, parts: Vec::new() }
    }

    pub fn get(&self, url: &str) -> HttpRequest<'_> {
        self.request(Method::GET, url)
    }

    pub fn post(&self, url: &str) -> HttpRequest<'_> {
        self.request(Method::POST, url)
    }
}

type Part = Box<dyn FnOnce(RequestBuilder) -> RequestBuilder + Send>;

/// A request being built. Nothing is sent, and no token taken, until [`HttpRequest::send`].
pub struct HttpRequest<'a> {
    http: &'a Http,
    method: Method,
    url: String,
    follow: bool,
    parts: Vec<Part>,
}

impl HttpRequest<'_> {
    fn with(mut self, part: impl FnOnce(RequestBuilder) -> RequestBuilder + Send + 'static) -> Self {
        self.parts.push(Box::new(part));
        self
    }

    /// httpx's `follow_redirects` for this request (default true).
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow = follow;
        self
    }

    /// Query parameters, appended to the URL's own (httpx's `params=`), form-encoded.
    pub fn query(mut self, pairs: Vec<(String, String)>) -> Self {
        if pairs.is_empty() {
            return self;
        }
        let encoded = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
        let (base, fragment) = match self.url.split_once('#') {
            Some((b, f)) => (b.to_owned(), Some(f.to_owned())),
            None => (self.url.clone(), None),
        };
        let joiner = if !base.contains('?') {
            "?"
        } else if base.ends_with('?') || base.ends_with('&') {
            ""
        } else {
            "&"
        };
        self.url = format!("{base}{joiner}{encoded}");
        if let Some(fragment) = fragment {
            self.url = format!("{}#{fragment}", self.url);
        }
        self
    }

    /// Form fields, url-encoded (httpx's `data=`).
    pub fn form(self, fields: Vec<(String, String)>) -> Self {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
        self.with(move |b| {
            b.header(
                reqwest::header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            )
            .body(body)
        })
    }

    pub fn json<T: Serialize + ?Sized>(self, body: &T) -> Self {
        let body = serde_json::to_value(body).unwrap_or(serde_json::Value::Null);
        self.with(move |b| b.json(&body))
    }

    pub fn body(self, body: impl Into<reqwest::Body>) -> Self {
        let body = body.into();
        self.with(move |b| b.body(body))
    }

    pub fn header(self, name: HeaderName, value: HeaderValue) -> Self {
        self.with(move |b| b.header(name, value))
    }

    pub fn headers(self, headers: HeaderMap) -> Self {
        self.with(move |b| b.headers(headers))
    }

    /// A limit on the whole request (httpx's timeout limits each wait instead).
    pub fn timeout(self, timeout: Duration) -> Self {
        self.with(move |b| b.timeout(timeout))
    }

    /// Takes a rate-limit token, then sends.
    pub async fn send(self) -> Result<Response, HttpError> {
        let client = if self.follow { &self.http.follow } else { &self.http.no_follow };
        let mut builder = client.request(self.method, self.url.as_str());
        for part in self.parts {
            builder = part(builder);
        }
        let request = builder.build()?;
        self.http.rate.acquire().await.map_err(HttpError::Rate)?;
        Ok(client.execute(request).await?)
    }
}
