//! Parts of the source's files by range request through `ctx.http`, and the cache that spares the next
//! run over the same area most of them.
//!
//! The first request to a file in a run always goes to the source and brings the file's version
//! (its ETag); every later one names that version, in the request and in the cache, so a run never
//! mixes two versions of a file and a changed file is never read from the cache.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use heimdall_adapter_sdk::reqwest::Response;
use heimdall_adapter_sdk::reqwest::header::{HeaderMap, HeaderValue, IF_MATCH, RANGE};
use heimdall_adapter_sdk::{AdapterError, ErrorClass, HttpError, RunContext, check_public_url};
use serde_json::json;
use sha2::{Digest, Sha256};

const LABEL: &str = "satellite embeddings";
const TIMEOUT: Duration = Duration::from_secs(60);
/// A run is hundreds of requests; one that fails in passing is asked again before the run gives up.
const TRIES: u32 = 3;

/// The version of a file that a run reads, for the evidence record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub etag: String,
    /// Cloud Storage's own number for the version.
    pub generation: Option<String>,
    /// The whole file's MD5 (base64), as the source gives it.
    pub md5: Option<String>,
    /// The whole file's length.
    pub size: u64,
}

/// Which bytes of a file.
#[derive(Debug, Clone)]
pub enum Part {
    /// The first `n`, or fewer if the file is shorter.
    Head(usize),
    /// The last `n`.
    Tail(usize),
}

/// The files of one run.
pub struct Source<'a> {
    ctx: &'a dyn RunContext,
    endpoint: String,
    cache: Option<PathBuf>,
}

fn header<'r>(response: &'r Response, name: &str) -> Option<&'r str> {
    response.headers().get(name)?.to_str().ok()
}

fn version(response: &Response) -> Option<Version> {
    // `x-goog-hash` comes once per kind, or once with both, separated by a comma.
    let hashes = response.headers().get_all("x-goog-hash");
    let mut hashes = hashes.iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(','));
    Some(Version {
        etag: header(response, "etag")?.to_owned(),
        generation: header(response, "x-goog-generation").map(str::to_owned),
        md5: hashes.find_map(|h| h.trim().strip_prefix("md5=")).map(str::to_owned),
        size: header(response, "content-range")?.rsplit_once('/')?.1.parse().ok()?,
    })
}

fn refusal(response: &Response) -> AdapterError {
    let status = response.status().as_u16();
    let message = format!("{LABEL}: HTTP {status}");
    match status {
        429 => {
            let wait = header(response, "retry-after").and_then(|v| v.trim().parse().ok());
            AdapterError::rate_limited(message, wait.map(Duration::from_secs))
        }
        // What a bucket that wants an account to bill answers; asking again won't help.
        400 | 401 | 403 => {
            AdapterError::blocked(format!("{message}: the files can't be read without an account"))
        }
        412 => AdapterError::source_unavailable(format!("{message}: a file changed while it was being read")),
        _ => AdapterError::source_unavailable(message),
    }
}

impl<'a> Source<'a> {
    /// `cache` is None when nothing is to be kept.
    pub fn new(ctx: &'a dyn RunContext, endpoint: &str, cache: Option<PathBuf>) -> Self {
        Self { ctx, endpoint: endpoint.trim_end_matches('/').to_owned(), cache }
    }

    pub fn url(&self, object: &str) -> String {
        format!("{}/{object}", self.endpoint)
    }

    async fn once(
        &self,
        object: &str,
        range: &str,
        most: usize,
        etag: Option<&str>,
    ) -> Result<(Bytes, Version), AdapterError> {
        let url = self.url(object);
        check_public_url(&url)?;
        let mut headers = HeaderMap::new();
        let value =
            |text: &str| HeaderValue::from_str(text).map_err(|_| AdapterError::parse_error("bad header"));
        headers.insert(RANGE, value(range)?);
        if let Some(etag) = etag {
            headers.insert(IF_MATCH, value(etag)?);
        }
        let request = self.ctx.http()?.get(&url).headers(headers).follow_redirects(false).timeout(TIMEOUT);
        let mut response = request.send().await.map_err(|e| e.into_adapter_error(LABEL))?;
        if response.status().as_u16() != 206 {
            if response.status().is_success() {
                return Err(AdapterError::parse_error(format!(
                    "{LABEL}: the source ignored the range asked for"
                )));
            }
            return Err(refusal(&response));
        }
        let version = version(&response).ok_or_else(|| {
            AdapterError::parse_error(format!("{LABEL}: an answer without version or length"))
        })?;
        let mut body = Vec::with_capacity(most);
        while let Some(chunk) =
            response.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(LABEL))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > most {
                return Err(AdapterError::parse_error(format!("{LABEL}: more bytes than were asked for")));
            }
        }
        Ok((body.into(), version))
    }

    async fn ask(
        &self,
        object: &str,
        range: &str,
        most: usize,
        etag: Option<&str>,
    ) -> Result<(Bytes, Version), AdapterError> {
        let mut tried = 1;
        loop {
            match self.once(object, range, most, etag).await {
                Err(e)
                    if tried < TRIES
                        && matches!(e.class, ErrorClass::SourceUnavailable | ErrorClass::Timeout) =>
                {
                    self.ctx
                        .log()
                        .info("embed.retry", &[("object", json!(object)), ("reason", json!(e.message))]);
                    tokio::time::sleep(Duration::from_millis(500) * tried).await;
                    tried += 1;
                }
                answer => return answer,
            }
        }
    }

    /// The start or end of a file, always from the source, with the file's version.
    pub async fn part(&self, object: &str, part: Part) -> Result<(Bytes, Version), AdapterError> {
        match part {
            Part::Head(n) => self.ask(object, &format!("bytes=0-{}", n - 1), n, None).await,
            Part::Tail(n) => self.ask(object, &format!("bytes=-{n}"), n, None).await,
        }
    }

    /// Some bytes of a known version of a file, from the cache or the source.
    pub async fn range(
        &self,
        object: &str,
        version: &Version,
        range: Range<u64>,
    ) -> Result<Bytes, AdapterError> {
        let length = usize::try_from(range.end - range.start).unwrap_or(usize::MAX);
        let kept = self.cache.as_ref().map(|dir| {
            let key = format!("{object}\n{}\n{}-{}", version.etag, range.start, range.end);
            dir.join(hex::encode(Sha256::digest(key)))
        });
        if let Some(path) = kept.clone()
            && let Some(bytes) = blocking(move || recall(&path, length)).await
        {
            return Ok(bytes);
        }
        let header = format!("bytes={}-{}", range.start, range.end - 1);
        let (bytes, _) = self.ask(object, &header, length, Some(&version.etag)).await?;
        if bytes.len() != length {
            return Err(AdapterError::source_unavailable(format!("{LABEL}: an answer cut short")));
        }
        if let Some(path) = kept {
            let copy = bytes.clone();
            // A full disk costs the next run its head start, not this run its result.
            if let Err(e) = blocking(move || keep(&path, &copy)).await {
                self.ctx.log().info("embed.cache_failed", &[("reason", json!(e.kind().to_string()))]);
            }
        }
        Ok(bytes)
    }
}

/// Runs blocking work off the async threads.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

fn recall(path: &Path, length: usize) -> Option<Bytes> {
    let bytes = std::fs::read(path).ok().filter(|b| b.len() == length)?;
    // The time of last use, which [`trim`] goes by.
    if let Ok(file) = std::fs::File::options().append(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(bytes.into())
}

/// Written beside its name and renamed, so a part cut short by a crash is never read.
fn keep(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let unfinished = path.with_extension("part");
    std::fs::write(&unfinished, bytes)?;
    std::fs::rename(&unfinished, path)
}

/// Removes the parts used longest ago until the rest is at most `most` bytes.
pub fn trim(dir: &Path, most: u64) -> std::io::Result<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_file() {
            files.push((meta.modified()?, entry.path(), meta.len()));
        }
    }
    files.sort();
    let mut total: u64 = files.iter().map(|(.., n)| n).sum();
    for (_, path, n) in files {
        if total <= most {
            break;
        }
        std::fs::remove_file(path)?;
        total -= n;
    }
    Ok(())
}
