//! Bulk data as OpenSanctions publishes it, and others in its form: a small index per dataset, and the
//! file of entities it names.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use heimdall_core::AdapterError;
use heimdall_core::config::Settings;
use heimdall_egress::{
    HttpClientOptions, ROUTE_CHECK_TIMEOUT, ResolvedRoute, build_http_client, check_public_url,
    ensure_route_up, route_for,
};
use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use tokio::io::AsyncWriteExt;

use crate::{Result, SanctionsError};

/// The file with every entity of a collection, one a line.
const FILE: &str = "entities.ftm.json";
/// The wait for each piece of an answer.
const TIMEOUT: Duration = Duration::from_secs(60);
const ATTEMPTS: u32 = 5;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
/// The PEP file is under 1 GB in 2026.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// What is published for a collection now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub title: String,
    pub version: String,
    pub url: String,
    /// SHA-1, lower-case hex.
    pub checksum: String,
    pub size: u64,
    pub publisher: Option<String>,
    /// The day it was published, `YYYY-MM-DD`.
    pub published_on: Option<String>,
}

#[derive(Deserialize)]
struct Index {
    #[serde(default)]
    title: String,
    publisher: Option<Publisher>,
    last_export: Option<String>,
    updated_at: Option<String>,
    version: Option<String>,
    #[serde(default)]
    resources: Vec<Resource>,
}

#[derive(Deserialize)]
struct Publisher {
    name: Option<String>,
}

#[derive(Deserialize)]
struct Resource {
    name: String,
    url: Option<String>,
    checksum: Option<String>,
    size: Option<u64>,
}

/// OpenSanctions as the settings reach it.
pub struct Source {
    base: String,
    route: ResolvedRoute,
    client: Client,
    first_delay: Duration,
}

impl Source {
    pub fn from_settings(settings: &Settings) -> Result<Self> {
        Self::over(settings, &settings.sanctions.route)
    }

    /// The same over another egress route.
    pub fn over(settings: &Settings, route: &str) -> Result<Self> {
        let route = route_for(settings, route)?;
        let options = HttpClientOptions { timeout: TIMEOUT, ..HttpClientOptions::default() };
        let client = build_http_client(&route, &options)?;
        let base = settings.sanctions.url.trim_end_matches('/').to_owned();
        Ok(Self { base, route, client, first_delay: Duration::from_secs(2) })
    }

    /// The pause before the second attempt, which doubles (tests).
    #[doc(hidden)]
    pub fn with_first_delay(mut self, delay: Duration) -> Self {
        self.first_delay = delay;
        self
    }

    /// Fails when the egress route is down; nothing is sent then.
    pub async fn ready(&self) -> Result<()> {
        Ok(ensure_route_up(&self.route, ROUTE_CHECK_TIMEOUT).await?)
    }

    /// Reads the collection's index.
    pub async fn published(&self, dataset: &str) -> Result<Published> {
        if dataset.is_empty()
            || !dataset.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            let message = format!("{dataset:?} is not a dataset name: those are like icij_offshoreleaks");
            return Err(AdapterError::not_configured(message).into());
        }
        self.published_at(dataset, &format!("{}/datasets/latest/{dataset}/index.json", self.base)).await
    }

    /// Reads the index of a dataset at `url`, which may be another publisher's.
    pub async fn published_at(&self, dataset: &str, url: &str) -> Result<Published> {
        check_public_url(url)?;
        let mut delay = self.first_delay;
        let mut attempt = 1;
        let body = loop {
            match self.index_once(url).await {
                Ok(body) => break body,
                Err(e) if attempt < ATTEMPTS && e.retryable() => {}
                Err(e) => return Err(e.into()),
            }
            tokio::time::sleep(delay).await;
            delay *= 2;
            attempt += 1;
        };
        let index: Index = serde_json::from_slice(&body)
            .map_err(|e| SanctionsError::Data(format!("the index of {dataset} can't be read: {e}")))?;
        let incomplete = || SanctionsError::Data(format!("the index of {dataset} names no complete {FILE}"));
        let file = index.resources.into_iter().find(|r| r.name == FILE).ok_or_else(incomplete)?;
        let (Some(url), Some(checksum), Some(size), Some(version)) =
            (file.url, file.checksum, file.size, index.version)
        else {
            return Err(incomplete());
        };
        let checksum = checksum.to_ascii_lowercase();
        if checksum.len() != 40 || version.is_empty() || version.len() > 64 {
            return Err(incomplete());
        }
        if size > MAX_FILE_BYTES {
            return Err(SanctionsError::Data(format!(
                "{FILE} of {dataset} is larger than expected: {size} bytes"
            )));
        }
        check_public_url(&url)?;
        let title = if index.title.is_empty() { dataset.to_owned() } else { index.title };
        let published_on = index
            .last_export
            .or(index.updated_at)
            .and_then(|at| at.get(..10).map(str::to_owned))
            .filter(|day| day.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        let publisher = index.publisher.and_then(|p| p.name).filter(|name| !name.is_empty());
        Ok(Published { title, version, url, checksum, size, publisher, published_on })
    }

    /// Who is asked, for messages.
    fn who(&self, url: &str) -> String {
        if url.starts_with(&self.base) {
            return "OpenSanctions".to_owned();
        }
        let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned));
        host.unwrap_or_else(|| "the publisher".to_owned())
    }

    async fn index_once(&self, url: &str) -> std::result::Result<Vec<u8>, AdapterError> {
        let who = self.who(url);
        let mut response = answered(&who, self.client.get(url).send().await)?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(&who, e))? {
            if body.len() + chunk.len() > MAX_INDEX_BYTES {
                return Err(AdapterError::parse_error(format!("the index of {who} is larger than expected")));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// Downloads the file to `path`, going on where a broken connection left off, and checks it
    /// against the size and checksum of the index.
    pub async fn download(&self, file: &Published, path: &Path) -> Result<()> {
        let mut out = tokio::fs::File::create(path).await?;
        let mut have = 0_u64;
        let mut delay = self.first_delay;
        let mut failures = 0;
        while have < file.size {
            let before = have;
            match self.download_from(file, &mut out, &mut have).await {
                Ok(()) if have < file.size => {
                    // The server closed early without an error.
                    failures += 1;
                }
                Ok(()) => break,
                Err(SanctionsError::Source(e)) if e.retryable() && failures + 1 < ATTEMPTS => {
                    tracing::warn!(module = "sanctions", error = %e, have, "sanctions.download_broken");
                    failures += 1;
                }
                Err(e) => return Err(e),
            }
            if failures >= ATTEMPTS {
                return Err(AdapterError::source_unavailable(format!("{FILE} ended early")).into());
            }
            if have > before {
                // It got further: only failures without progress count.
                failures = 1;
                delay = self.first_delay;
            }
            tokio::time::sleep(delay).await;
            delay *= 2;
        }
        out.flush().await?;
        out.sync_all().await?;
        drop(out);
        let owned = path.to_owned();
        let sum = tokio::task::spawn_blocking(move || sha1_of(&owned))
            .await
            .map_err(|e| SanctionsError::Data(e.to_string()))??;
        if have != file.size || sum != file.checksum {
            return Err(SanctionsError::Data(format!("{FILE} doesn't match its published checksum")));
        }
        Ok(())
    }

    async fn download_from(&self, file: &Published, out: &mut tokio::fs::File, have: &mut u64) -> Result<()> {
        // As it is: a compressed answer couldn't be continued.
        let mut request = self.client.get(&file.url).header(ACCEPT_ENCODING, "identity");
        if *have > 0 {
            request = request.header(RANGE, format!("bytes={have}-"));
        }
        let who = self.who(&file.url);
        let mut response = answered(&who, request.send().await)?;
        if *have > 0 && response.status() != StatusCode::PARTIAL_CONTENT {
            // It sends the whole file again.
            out.set_len(0).await?;
            tokio::io::AsyncSeekExt::seek(out, std::io::SeekFrom::Start(0)).await?;
            *have = 0;
        }
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(&who, e))? {
            *have += chunk.len() as u64;
            if *have > file.size {
                return Err(SanctionsError::Data(format!("{FILE} is larger than its published size")));
            }
            out.write_all(&chunk).await?;
        }
        Ok(())
    }
}

fn failed(who: &str, e: reqwest::Error) -> AdapterError {
    if e.is_timeout() {
        AdapterError::timeout(format!("{who} didn't answer in time"))
    } else {
        AdapterError::source_unavailable(format!("{who}: {}", e.without_url()))
    }
}

fn answered(
    who: &str,
    result: std::result::Result<reqwest::Response, reqwest::Error>,
) -> std::result::Result<reqwest::Response, AdapterError> {
    let response = result.map_err(|e| failed(who, e))?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(AdapterError::rate_limited(format!("{who} answered 429"), None));
    }
    if status.is_server_error() {
        return Err(AdapterError::source_unavailable(format!("{who} answered {status}")));
    }
    if !status.is_success() {
        return Err(AdapterError::parse_error(format!("{who} answered {status}")));
    }
    Ok(response)
}

fn sha1_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha1::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&buffer[..read]);
    }
}
