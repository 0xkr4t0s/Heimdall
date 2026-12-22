//! Pages, feeds and files through `ctx.http`: every address checked, a redirect's too, and nothing
//! read past its limit.

use std::time::Duration;

use heimdall_adapter_sdk::pyurl::urljoin;
use heimdall_adapter_sdk::reqwest::header::{CONTENT_TYPE, LOCATION, RETRY_AFTER};
use heimdall_adapter_sdk::{AdapterError, HttpError, RunContext, cancelled, check_public_url};

const MAX_REDIRECTS: usize = 5;

/// What a site answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// After redirects.
    pub url: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

fn refusal(status: u16, retry_after: Option<Duration>, label: &str) -> AdapterError {
    let message = format!("{label}: HTTP {status}");
    match status {
        429 => AdapterError::rate_limited(message, retry_after),
        401 | 403 | 451 => AdapterError::blocked(message),
        410 => AdapterError::invalid_input(format!("{message}: it is gone")),
        _ => AdapterError::source_unavailable(message),
    }
}

async fn follow(
    ctx: &dyn RunContext,
    url: &str,
    label: &str,
    most: usize,
    timeout: Duration,
) -> Result<Answer, AdapterError> {
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        check_public_url(&url)?;
        let request = ctx.http()?.get(&url).follow_redirects(false).timeout(timeout);
        let mut response = request.send().await.map_err(|e| e.into_adapter_error(label))?;
        let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        if response.status().is_redirection()
            && let Some(next) = header(LOCATION)
        {
            url = urljoin(&url, &next)
                .map_err(|_| AdapterError::parse_error(format!("{label}: a redirect to nowhere")))?;
            continue;
        }
        if response.status().as_u16() != 200 {
            let wait = header(RETRY_AFTER).and_then(|v| v.trim().parse().ok()).map(Duration::from_secs);
            return Err(refusal(response.status().as_u16(), wait, label));
        }
        let content_type = header(CONTENT_TYPE);
        let too_big = || AdapterError::parse_error(format!("{label}: bigger than {} MB", most / 1_000_000));
        if response.content_length().is_some_and(|n| n > most as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(label))?
        {
            if body.len() + chunk.len() > most {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk);
        }
        return Ok(Answer { url, content_type, body });
    }
    Err(AdapterError::source_unavailable(format!("{label}: too many redirects")))
}

/// What is at `url`, at most `most` bytes of it. `label` names it in an error, which never repeats
/// the address.
pub async fn get(
    ctx: &dyn RunContext,
    url: &str,
    label: &str,
    most: usize,
    timeout: Duration,
) -> Result<Answer, AdapterError> {
    tokio::select! {
        answer = follow(ctx, url, label, most, timeout) => answer,
        () = ctx.cancelled().wait() => Err(cancelled()),
    }
}
