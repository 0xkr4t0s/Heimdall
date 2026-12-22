//! The requests to Global Fishing Watch: typed errors, waiting, and trying again.

use std::time::Duration;

use heimdall_adapter_sdk::http::HttpError;
use heimdall_adapter_sdk::reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use heimdall_adapter_sdk::reqwest::{Method, StatusCode};
use heimdall_adapter_sdk::{AdapterError, RunContext, check_public_url};
use serde_json::{Value, json};

/// What the service is called in errors, which never name a URL.
pub const LABEL: &str = "Global Fishing Watch";

/// In the error of an answer that is over the size limit.
pub const TOO_BIG: &str = "answer bigger than";

/// The gateway gives up on a report after 100 seconds, with the status below.
const TIMEOUT: Duration = Duration::from_secs(120);
const STILL_WORKING: u16 = 524;
/// How often one request is made before its part of the search counts as failed.
const TRIES: u32 = 3;
/// How often a report that takes long is looked for: five minutes, at the default wait.
const LOOKS: u32 = 30;

#[derive(Debug)]
pub struct Answer {
    pub url: String,
    pub body: Vec<u8>,
    /// The datasets and their versions, as the service names them.
    pub datasets: Option<String>,
}

pub struct Client<'a> {
    pub ctx: &'a dyn RunContext,
    pub api_url: String,
    pub token: String,
    pub max_bytes: usize,
    pub wait: Duration,
}

/// A request that failed, and whether the service goes on working on it.
struct Failure {
    error: AdapterError,
    still_working: bool,
}

impl From<AdapterError> for Failure {
    fn from(error: AdapterError) -> Self {
        Self { error, still_working: false }
    }
}

fn number(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

/// Either the day's or month's requests are used up, which lasts for hours or weeks, or another report
/// of the same account is running, which passes.
fn too_many(headers: &HeaderMap) -> AdapterError {
    for (period, reset, unit) in [("monthly", "days", "days"), ("daily", "hours", "hours")] {
        let left = number(headers, &format!("x-ratelimit-{period}-remaining-requests"));
        let wait = number(headers, &format!("x-ratelimit-{period}-reset-{reset}")).filter(|n| *n > 0);
        if left == Some(0) || wait.is_some() {
            let when = wait.map(|n| format!("; there are new ones in {n} {unit}")).unwrap_or_default();
            return AdapterError::blocked(format!("{LABEL}: the account's requests are used up{when}"));
        }
    }
    let wait = number(headers, "retry-after").map(Duration::from_secs);
    AdapterError::rate_limited(format!("{LABEL}: HTTP 429 (another report is running)"), wait)
}

/// The reason in an error answer, cut short.
fn reason(body: &[u8]) -> Option<String> {
    let data: Value = serde_json::from_slice(body).ok()?;
    let text = data["messages"][0]["detail"].as_str().or_else(|| data["error"].as_str())?;
    Some(text.chars().take(200).collect())
}

impl Client<'_> {
    async fn send(&self, method: Method, url: &str, body: Option<&Value>) -> Result<Answer, Failure> {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", self.token)).map_err(|_| {
            AdapterError::not_configured(format!("{LABEL}: HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN is no token"))
        })?;
        bearer.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, bearer);
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        // A redirect would take the token along to wherever it points; the service answers in place.
        let mut request =
            self.ctx.http()?.request(method, url).follow_redirects(false).timeout(TIMEOUT).headers(headers);
        if let Some(body) = body {
            request = request.json(body);
        }
        let mut resp = request.send().await.map_err(|e| e.into_adapter_error(LABEL))?;
        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(too_many(resp.headers()).into());
        }
        if status.is_server_error() {
            return Err(Failure {
                error: AdapterError::source_unavailable(format!("{LABEL}: HTTP {}", status.as_u16())),
                still_working: status.as_u16() == STILL_WORKING,
            });
        }
        let datasets = resp.headers().get("x-datasets").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let url = resp.url().to_string();
        let mut body = Vec::new();
        while let Some(chunk) =
            resp.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(LABEL))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > self.max_bytes {
                return Err(AdapterError::parse_error(format!(
                    "{LABEL}: {TOO_BIG} {} bytes; search a smaller area or fewer days",
                    self.max_bytes
                ))
                .into());
            }
        }
        let why = || reason(&body).map(|text| format!(": {text}")).unwrap_or_default();
        match status.as_u16() {
            200 => Ok(Answer { url, body, datasets }),
            401 => Err(AdapterError::not_configured(format!(
                "{LABEL}: HTTP 401: the token was refused; check HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN"
            ))
            .into()),
            403 => Err(AdapterError::blocked(format!("{LABEL}: HTTP 403{}", why())).into()),
            413 => Err(AdapterError::invalid_input(format!(
                "{LABEL}: the polygon has too many points; simplify it"
            ))
            .into()),
            status => Err(AdapterError::parse_error(format!("{LABEL}: HTTP {status}{}", why())).into()),
        }
    }

    /// The report the service went on working on after it stopped answering. It keeps the last one of
    /// the account, and the account can have only one at a time.
    async fn last_report(&self) -> Result<Answer, AdapterError> {
        let url = format!("{}/4wings/last-report", self.api_url);
        for _ in 0..LOOKS {
            tokio::time::sleep(self.wait).await;
            let answer = match self.send(Method::GET, &url, None).await {
                Ok(answer) => answer,
                Err(failure) if failure.error.retryable() => continue,
                Err(failure) => return Err(failure.error),
            };
            // A finished report has entries; one that failed or is still being made has a status.
            let state: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            if state.get("status").and_then(Value::as_str) == Some("running") {
                continue;
            }
            if state.get("entries").is_none() {
                let why = reason(&answer.body)
                    .or_else(|| reason(state["message"].to_string().as_bytes()))
                    .unwrap_or_else(|| "the report failed".to_owned());
                return Err(AdapterError::parse_error(format!("{LABEL}: {why}")));
            }
            return Ok(answer);
        }
        Err(AdapterError::timeout(format!("{LABEL}: the report wasn't ready in time; search a smaller area")))
    }

    /// `POST <api>/<path>`, tried again when it fails in passing.
    pub async fn post(
        &self,
        path: &str,
        query: &[(&str, String)],
        body: &Value,
    ) -> Result<Answer, AdapterError> {
        let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let url = format!("{}/{path}?{}", self.api_url, query.join("&"));
        check_public_url(&url)?;
        let mut tried = 1;
        loop {
            let failure = match self.send(Method::POST, &url, Some(body)).await {
                Ok(answer) => return Ok(answer),
                Err(failure) => failure,
            };
            if failure.still_working {
                return self.last_report().await;
            }
            if tried == TRIES || !failure.error.retryable() {
                return Err(failure.error);
            }
            let wait = failure.error.retry_after.unwrap_or(self.wait * tried);
            tokio::time::sleep(wait.min(Duration::from_secs(60))).await;
            tried += 1;
        }
    }
}

/// The body that asks for events of one dataset.
pub fn events_body(dataset: &str, start: &str, end: &str, geometry: &Value) -> Value {
    json!({"datasets": [dataset], "startDate": start, "endDate": end, "geometry": geometry})
}
