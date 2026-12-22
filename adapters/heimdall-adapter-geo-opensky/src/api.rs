//! The requests to OpenSky, and the OAuth token they need.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use heimdall_adapter_sdk::http::{HttpError, HttpRequest};
use heimdall_adapter_sdk::reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use heimdall_adapter_sdk::{AdapterError, RunContext, cancelled, check_public_url};
use heimdall_core::canonical::sha256_hex;
use serde_json::Value;

/// What the services are called in errors, which never name a URL.
pub const API: &str = "OpenSky";
pub const LOGIN: &str = "OpenSky login";

const TIMEOUT: Duration = Duration::from_secs(60);
/// A refusal that lasts longer than this is a spent day, not a request too many: retrying the run
/// wouldn't help.
const SPENT: Duration = Duration::from_secs(300);

/// An answer that is no transport, rate or server error.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub url: String,
    pub body: Vec<u8>,
}

fn too_many(label: &str, headers: &HeaderMap) -> AdapterError {
    let wait = ["x-rate-limit-retry-after-seconds", "retry-after"]
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok()?.trim().parse().ok())
        .map(Duration::from_secs);
    match wait {
        Some(wait) if wait > SPENT => AdapterError::blocked(format!(
            "{label}: the account's credits are used up; there are new ones in {} minutes",
            wait.as_secs().div_ceil(60)
        )),
        _ => AdapterError::rate_limited(format!("{label}: HTTP 429"), wait),
    }
}

async fn exchange(label: &str, request: HttpRequest<'_>, max_bytes: usize) -> Result<Answer, AdapterError> {
    // A redirect would take the token along to wherever it points; these services answer in place.
    let request = request.follow_redirects(false).timeout(TIMEOUT);
    let mut resp = request.send().await.map_err(|e| e.into_adapter_error(label))?;
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(too_many(label, resp.headers()));
    }
    if status >= 500 {
        return Err(AdapterError::source_unavailable(format!("{label}: HTTP {status}")));
    }
    let url = resp.url().to_string();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(label))? {
        body.extend_from_slice(&chunk);
        if body.len() > max_bytes {
            return Err(AdapterError::parse_error(format!("{label}: answer bigger than {max_bytes} bytes")));
        }
    }
    Ok(Answer { status, url, body })
}

/// Sends a request and reads its answer, broken off when the run is cancelled.
async fn send(
    ctx: &dyn RunContext,
    label: &str,
    request: HttpRequest<'_>,
    max_bytes: usize,
) -> Result<Answer, AdapterError> {
    tokio::select! {
        answer = exchange(label, request, max_bytes) => answer,
        () = ctx.cancelled().wait() => Err(cancelled()),
    }
}

/// An access token and until when it is used.
struct Token {
    /// Which client it is for: a hash over the login address, the client id and the secret.
    client: String,
    value: String,
    until: Instant,
}

/// The current token, shared by the runs of one process: it is good for half an hour.
#[derive(Default)]
pub struct Tokens(Mutex<Option<Token>>);

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tokens(…)")
    }
}

/// A token isn't used in its last minute, so it can't run out on the way.
const MARGIN: Duration = Duration::from_secs(60);

/// The API client of the operator's account.
pub struct Client {
    pub api_url: String,
    pub token_url: String,
    pub id: String,
    pub secret: String,
    pub max_bytes: usize,
}

impl Client {
    fn key(&self) -> String {
        sha256_hex(format!("{}\n{}\n{}", self.token_url, self.id, self.secret))
    }
}

impl Tokens {
    fn put(&self, token: Option<Token>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = token;
    }

    fn current(&self, client: &str) -> Option<String> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref().filter(|t| t.client == client && Instant::now() < t.until).map(|t| t.value.clone())
    }

    /// The token as an `Authorization` header, asked for when there is none.
    async fn bearer(&self, ctx: &dyn RunContext, client: &Client) -> Result<HeaderValue, AdapterError> {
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
        check_public_url(&client.token_url)?;
        let form = vec![
            ("grant_type".to_owned(), "client_credentials".to_owned()),
            ("client_id".to_owned(), client.id.clone()),
            ("client_secret".to_owned(), client.secret.clone()),
        ];
        let asked = Instant::now();
        let answer = send(ctx, LOGIN, ctx.http()?.post(&client.token_url).form(form), 100_000).await?;
        // The answer holds the token, so no part of it goes into an error, a log or the evidence.
        if matches!(answer.status, 400 | 401 | 403) {
            return Err(refused(LOGIN, answer.status));
        }
        if answer.status != 200 {
            return Err(AdapterError::parse_error(format!("{LOGIN}: HTTP {}", answer.status)));
        }
        let unreadable = || AdapterError::parse_error(format!("{LOGIN}: the answer holds no token"));
        let data: Value = serde_json::from_slice(&answer.body).map_err(|_| unreadable())?;
        let value = data.get("access_token").and_then(Value::as_str).ok_or_else(unreadable)?.to_owned();
        let lifetime = data.get("expires_in").and_then(Value::as_u64).map(Duration::from_secs);
        let until = lifetime.and_then(|life| asked.checked_add(life)?.checked_sub(MARGIN));
        self.put(until.map(|until| Token { client: key, value: value.clone(), until }));
        Ok(value)
    }

    /// `GET <api>/<path>`; a token that is refused is replaced once. `None` when there is nothing
    /// (HTTP 404).
    pub async fn get(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Option<(Answer, Value)>, AdapterError> {
        let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let url = format!("{}/{path}?{}", client.api_url.trim_end_matches('/'), query.join("&"));
        check_public_url(&url)?;
        let mut renewed = false;
        loop {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, self.bearer(ctx, client).await?);
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            let answer = send(ctx, API, ctx.http()?.get(&url).headers(headers), client.max_bytes).await?;
            match answer.status {
                200 => {
                    let data = serde_json::from_slice(&answer.body)
                        .map_err(|_| AdapterError::parse_error(format!("{API}: the answer is not JSON")))?;
                    return Ok(Some((answer, data)));
                }
                404 => return Ok(None),
                401 if !renewed => {
                    self.put(None);
                    renewed = true;
                }
                401 => {
                    self.put(None);
                    return Err(refused(API, 401));
                }
                403 => return Err(AdapterError::blocked(format!("{API}: HTTP 403"))),
                status => return Err(AdapterError::parse_error(format!("{API}: HTTP {status}"))),
            }
        }
    }
}

fn refused(label: &str, status: u16) -> AdapterError {
    AdapterError::not_configured(format!(
        "{label}: HTTP {status}: the API client was refused; check HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_ID and \
         HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_SECRET"
    ))
}
