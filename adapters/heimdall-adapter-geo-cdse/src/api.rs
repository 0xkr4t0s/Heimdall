//! The requests: one helper for all three services, and the OAuth token Sentinel Hub needs.
//!
//! This isn't `osm_kit`, because Sentinel Hub gives `Retry-After` in milliseconds, and because a
//! refused token or a spent quota needs its own error.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use heimdall_adapter_sdk::http::{HttpError, HttpRequest};
use heimdall_adapter_sdk::reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use heimdall_adapter_sdk::{AdapterError, RunContext, cancelled, check_public_url, pyfloat, pystr};
use heimdall_core::canonical::sha256_hex;
use serde_json::Value;

/// What a service is called in errors, which never name a URL.
pub const CATALOGUE: &str = "Copernicus catalogue";
pub const LOGIN: &str = "Copernicus login";
pub const HUB: &str = "Sentinel Hub";

/// An answer that is no transport, rate or server error.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

fn retry_after(label: &str, headers: &HeaderMap) -> Option<Duration> {
    let value = pyfloat::parse(headers.get("retry-after")?.to_str().ok()?)?;
    let seconds = if label == HUB { value / 1000.0 } else { value };
    Duration::try_from_secs_f64(seconds).ok()
}

async fn exchange(label: &str, request: HttpRequest<'_>, max_bytes: usize) -> Result<Answer, AdapterError> {
    // A redirect would take the token along to wherever it points; these services answer in place.
    let mut resp = request.follow_redirects(false).send().await.map_err(|e| e.into_adapter_error(label))?;
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(AdapterError::rate_limited(
            format!("{label}: HTTP 429"),
            retry_after(label, resp.headers()),
        ));
    }
    if status >= 500 {
        return Err(AdapterError::source_unavailable(format!("{label}: HTTP {status}")));
    }
    let (url, headers) = (resp.url().to_string(), resp.headers().clone());
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(label))? {
        body.extend_from_slice(&chunk);
        if body.len() > max_bytes {
            return Err(AdapterError::parse_error(format!("{label}: answer bigger than {max_bytes} bytes")));
        }
    }
    Ok(Answer { status, url, headers, body })
}

/// What a request carries.
#[derive(Debug, Clone)]
pub enum Payload {
    /// A GET.
    Nothing,
    /// A POST of form fields.
    Form(Vec<(String, String)>),
    /// A POST of JSON.
    Json(Value),
}

/// One request. `label` names the service in errors.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub label: &'static str,
    pub url: &'a str,
    pub payload: Payload,
    pub headers: HeaderMap,
    pub max_bytes: usize,
    pub timeout: Duration,
}

/// Sends a request and reads its answer, broken off when the run is cancelled. An internal URL is
/// refused before anything is sent (06 §8).
pub async fn send(ctx: &dyn RunContext, request: Request<'_>) -> Result<Answer, AdapterError> {
    check_public_url(request.url)?;
    if ctx.cancelled().is_set() {
        return Err(cancelled());
    }
    let http = ctx.http()?;
    let built = match request.payload {
        Payload::Nothing => http.get(request.url),
        Payload::Form(fields) => http.post(request.url).form(fields),
        Payload::Json(body) => http.post(request.url).json(&body),
    };
    let built = built.headers(request.headers).timeout(request.timeout);
    tokio::select! {
        answer = exchange(request.label, built, request.max_bytes) => answer,
        () = ctx.cancelled().wait() => Err(cancelled()),
    }
}

/// What an error answer says, for the operator: Sentinel Hub's `error.message`, the catalogue's
/// `description`, `detail` or first `detail[].msg`; at most 300 characters.
pub fn reason(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let text = value
        .pointer("/error/message")
        .or_else(|| value.get("description"))
        .or_else(|| value.pointer("/detail/0/msg"))
        .or_else(|| value.get("detail"))?
        .as_str()?;
    Some(pystr::prefix(text, 300).to_owned())
}

/// `<label>: HTTP <status>`, with the reason when the answer gives one.
pub fn refusal(label: &str, answer: &Answer) -> String {
    match reason(&answer.body) {
        Some(reason) => format!("{label}: HTTP {}: {reason}", answer.status),
        None => format!("{label}: HTTP {}", answer.status),
    }
}

/// An access token and until when it is used.
#[derive(Clone)]
struct Token {
    /// Which client it is for: a hash over the login address, the client id and the secret.
    client: String,
    value: String,
    until: Instant,
}

/// The current token, shared by the runs of one process. Copernicus asks clients to reuse a token
/// while it is valid and limits how often one may ask for it.
#[derive(Default)]
pub struct Tokens(Mutex<Option<Token>>);

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tokens(…)")
    }
}

/// A token isn't used in its last minute, so it can't run out on the way.
const MARGIN: Duration = Duration::from_secs(60);

/// The OAuth client of the operator's account.
pub struct Client {
    pub token_url: String,
    pub id: String,
    pub secret: String,
}

impl Client {
    fn key(&self) -> String {
        sha256_hex(format!("{}\n{}\n{}", self.token_url, self.id, self.secret))
    }
}

impl Tokens {
    /// Drops the token, after Sentinel Hub refused it.
    pub fn forget(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn current(&self, client: &str) -> Option<String> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref().filter(|t| t.client == client && Instant::now() < t.until).map(|t| t.value.clone())
    }

    /// The token as an `Authorization` header, asked for when there is none.
    pub async fn bearer(&self, ctx: &dyn RunContext, client: &Client) -> Result<HeaderValue, AdapterError> {
        let key = client.key();
        let token = match self.current(&key) {
            Some(token) => token,
            None => self.fetch(ctx, client, key).await?,
        };
        let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| AdapterError::parse_error(format!("{LOGIN}: the token is not usable")))?;
        header.set_sensitive(true);
        Ok(header)
    }

    async fn fetch(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        key: String,
    ) -> Result<String, AdapterError> {
        let form = vec![
            ("grant_type".to_owned(), "client_credentials".to_owned()),
            ("client_id".to_owned(), client.id.clone()),
            ("client_secret".to_owned(), client.secret.clone()),
        ];
        let asked = Instant::now();
        let request = Request {
            label: LOGIN,
            url: &client.token_url,
            payload: Payload::Form(form),
            headers: HeaderMap::new(),
            max_bytes: 100_000,
            timeout: Duration::from_secs(30),
        };
        let answer = send(ctx, request).await?;
        // The answer holds the token, so no part of it goes into an error, a log or the evidence.
        if matches!(answer.status, 400 | 401 | 403) {
            return Err(AdapterError::not_configured(format!(
                "{LOGIN}: HTTP {}: the OAuth client was refused; check HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID \
                 and HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET",
                answer.status
            )));
        }
        if answer.status != 200 {
            return Err(AdapterError::parse_error(format!("{LOGIN}: HTTP {}", answer.status)));
        }
        let unreadable = || AdapterError::parse_error(format!("{LOGIN}: the answer holds no token"));
        let data: Value = serde_json::from_slice(&answer.body).map_err(|_| unreadable())?;
        let value = data.get("access_token").and_then(Value::as_str).ok_or_else(unreadable)?.to_owned();
        let lifetime = data.get("expires_in").and_then(Value::as_u64).map(Duration::from_secs);
        let token = lifetime
            .and_then(|life| asked.checked_add(life)?.checked_sub(MARGIN))
            .map(|until| Token { client: key, value: value.clone(), until });
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = token;
        Ok(value)
    }
}

/// The headers of a process request.
pub fn picture_headers(bearer: HeaderValue) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, bearer);
    headers.insert(ACCEPT, HeaderValue::from_static("image/png"));
    headers
}
