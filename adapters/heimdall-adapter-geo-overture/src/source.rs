//! The source's files: which there are in a release, and parts of them by range request through
//! `ctx.http`, with a cap on what a run reads and a cache that spares the next run most of it.
//!
//! The list of a table's files gives each one's version (its ETag). Every later request names that
//! version, and so does the cache, so a run never mixes two versions of a file and a changed file is
//! never read from the cache.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use heimdall_adapter_sdk::reqwest::header::{HeaderMap, HeaderValue, IF_MATCH, RANGE};
use heimdall_adapter_sdk::{AdapterError, ErrorClass, HttpError, RunContext, check_public_url};
use serde_json::json;
use sha2::{Digest, Sha256};

const LABEL: &str = "Overture map files";
const TIMEOUT: Duration = Duration::from_secs(60);
/// A run is thousands of requests; one that fails in passing is asked again before the run gives up.
const TRIES: u32 = 4;
/// A list has at most 1,000 files, a few hundred bytes each.
const MAX_LIST: usize = 4 << 20;

/// One file of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub key: String,
    pub etag: String,
    pub size: u64,
}

/// What a run has read.
#[derive(Debug, Default)]
struct Read {
    /// Bytes by file, whether from the source or the cache.
    files: BTreeMap<String, u64>,
    /// Parts already counted: a part two filters need is read once.
    parts: HashSet<(String, u64, u64)>,
    total: u64,
    /// Bytes added to the cache.
    kept: u64,
}

/// The files of one run.
pub struct Source<'a> {
    ctx: &'a dyn RunContext,
    endpoint: String,
    cache: Option<Cache>,
    most: u64,
    read: Mutex<Read>,
}

/// Where parts are kept between runs.
#[derive(Debug)]
pub struct Cache {
    pub dir: PathBuf,
    /// The most one run adds. What is over [`trim`]'s bound goes when the run ends, so the directory
    /// never holds more than both together.
    pub most: u64,
}

struct Answer {
    status: u16,
    wait: Option<Duration>,
    body: Vec<u8>,
}

fn refusal(answer: &Answer) -> AdapterError {
    let message = format!("{LABEL}: HTTP {}", answer.status);
    match answer.status {
        429 | 503 => AdapterError::rate_limited(message, answer.wait),
        400 | 401 | 403 => {
            AdapterError::blocked(format!("{message}: the files can't be read without an account"))
        }
        412 => AdapterError::source_unavailable(format!("{message}: a file changed while it was being read")),
        _ => AdapterError::source_unavailable(message),
    }
}

/// The text of every `<name>` element, in order.
fn elements<'t>(xml: &'t str, name: &str) -> Vec<&'t str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    xml.split(open.as_str()).skip(1).filter_map(|rest| Some(rest.split_once(close.as_str())?.0)).collect()
}

/// Whether a key is safe to put in a URL as it is.
fn plain(key: &str) -> bool {
    key.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.=".contains(&b)) && !key.contains("..")
}

pub fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1_000_000)
}

impl<'a> Source<'a> {
    /// `cache` is None when nothing is to be kept; `most` is the most bytes the run may read.
    pub fn new(ctx: &'a dyn RunContext, endpoint: &str, cache: Option<Cache>, most: u64) -> Self {
        let endpoint = endpoint.trim_end_matches('/').to_owned();
        Self { ctx, endpoint, cache, most, read: Mutex::default() }
    }

    pub fn url(&self, key: &str) -> String {
        format!("{}/{key}", self.endpoint)
    }

    fn state(&self) -> MutexGuard<'_, Read> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Bytes read so far, by file and in all.
    pub fn used(&self) -> (BTreeMap<String, u64>, u64) {
        let read = self.state();
        (read.files.clone(), read.total)
    }

    /// Refuses a step that would take the run over its cap, before it starts.
    pub fn afford<'p>(
        &self,
        parts: impl IntoIterator<Item = (&'p Object, Range<u64>)>,
        step: &str,
    ) -> Result<(), AdapterError> {
        let read = self.state();
        let mut seen = HashSet::new();
        let mut more = 0;
        for (object, range) in parts {
            let part = (object.key.clone(), range.start, range.end);
            if !read.parts.contains(&part) && seen.insert(part) {
                more += range.end - range.start;
            }
        }
        if read.total + more > self.most {
            return Err(AdapterError::invalid_input(format!(
                "this search would read {} MB of map files ({step}), over the {} MB a run may read; search a \
                 smaller area, or name a rarer feature",
                megabytes(read.total + more),
                megabytes(self.most)
            )));
        }
        Ok(())
    }

    async fn once(
        &self,
        url: &str,
        query: &[(String, String)],
        headers: HeaderMap,
        most: usize,
    ) -> Result<Answer, AdapterError> {
        check_public_url(url)?;
        let request = self.ctx.http()?.get(url).headers(headers).follow_redirects(false).timeout(TIMEOUT);
        let request = if query.is_empty() { request } else { request.query(query.to_vec()) };
        let mut response = request.send().await.map_err(|e| e.into_adapter_error(LABEL))?;
        let status = response.status().as_u16();
        let wait = response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok());
        let mut body = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(LABEL))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > most {
                return Err(AdapterError::parse_error(format!("{LABEL}: more bytes than were asked for")));
            }
        }
        Ok(Answer { status, wait: wait.map(Duration::from_secs), body })
    }

    async fn ask(
        &self,
        url: &str,
        query: &[(String, String)],
        headers: &HeaderMap,
        most: usize,
        wanted: u16,
    ) -> Result<Vec<u8>, AdapterError> {
        let mut tried = 1;
        loop {
            let error = match self.once(url, query, headers.clone(), most).await {
                Ok(answer) if answer.status == wanted => return Ok(answer.body),
                Ok(answer) if answer.status == 200 => {
                    return Err(AdapterError::parse_error(format!(
                        "{LABEL}: the range asked for was ignored"
                    )));
                }
                Ok(answer) => refusal(&answer),
                Err(e) => e,
            };
            let passing = matches!(
                error.class,
                ErrorClass::SourceUnavailable | ErrorClass::Timeout | ErrorClass::RateLimited
            );
            if tried == TRIES || !passing {
                return Err(error);
            }
            self.ctx.log().info("overture.retry", &[("url", json!(url)), ("reason", json!(error.message))]);
            tokio::time::sleep(Duration::from_millis(500) * 2_u32.pow(tried)).await;
            tried += 1;
        }
    }

    async fn list(&self, prefix: &str) -> Result<String, AdapterError> {
        let query = [("list-type", "2"), ("delimiter", "/"), ("prefix", prefix)];
        let query = query.map(|(k, v)| (k.to_owned(), v.to_owned()));
        let body = self.ask(&format!("{}/", self.endpoint), &query, &HeaderMap::new(), MAX_LIST, 200).await?;
        let text = String::from_utf8(body)
            .map_err(|_| AdapterError::parse_error(format!("{LABEL}: a list that is not text")))?;
        if elements(&text, "IsTruncated") != ["false"] {
            return Err(AdapterError::parse_error(format!("{LABEL}: an incomplete list of files")));
        }
        Ok(text)
    }

    /// The newest release. The bucket keeps the last two or so.
    pub async fn newest(&self) -> Result<String, AdapterError> {
        let list = self.list("release/").await?;
        let names = elements(&list, "Prefix").into_iter().filter_map(|p| {
            let name = p.strip_prefix("release/")?.strip_suffix('/')?;
            // A date and a revision: 2026-12-16.0.
            let (date, revision) = name.split_once('.')?;
            let revision: u32 = revision.parse().ok()?;
            (date.len() == 10 && plain(date)).then(|| (date.to_owned(), revision))
        });
        let (date, revision) =
            names.max().ok_or_else(|| AdapterError::parse_error(format!("{LABEL}: no release found")))?;
        Ok(format!("{date}.{revision}"))
    }

    /// Every file of one of a release's tables, by name.
    pub async fn files(&self, release: &str, table: &str) -> Result<Vec<Object>, AdapterError> {
        let list = self.list(&format!("release/{release}/{table}/")).await?;
        let bad = || AdapterError::parse_error(format!("{LABEL}: a file without name, version or length"));
        let mut out = Vec::new();
        for entry in elements(&list, "Contents") {
            let one = |name| elements(entry, name).first().copied().ok_or_else(bad);
            let key = one("Key")?;
            if !key.ends_with(".parquet") {
                continue;
            }
            let etag = one("ETag")?.replace("&quot;", "\"");
            let size = one("Size")?.parse().map_err(|_| bad())?;
            if !plain(key) {
                return Err(bad());
            }
            out.push(Object { key: key.to_owned(), etag, size });
        }
        if out.is_empty() {
            return Err(AdapterError::source_unavailable(format!(
                "{LABEL}: release {release} has no {table} (the source keeps only its newest releases)"
            )));
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    /// Some bytes of a file, from the cache or the source.
    pub async fn part(&self, object: &Object, range: Range<u64>) -> Result<Bytes, AdapterError> {
        self.afford([(object, range.clone())], "map data")?;
        let length = usize::try_from(range.end - range.start).unwrap_or(usize::MAX);
        {
            let mut read = self.state();
            if read.parts.insert((object.key.clone(), range.start, range.end)) {
                *read.files.entry(object.key.clone()).or_default() += range.end - range.start;
                read.total += range.end - range.start;
            }
        }
        let kept = self.cache.as_ref().map(|cache| {
            let key = format!("{}\n{}\n{}-{}", object.key, object.etag, range.start, range.end);
            cache.dir.join(hex::encode(Sha256::digest(key)))
        });
        if let Some(path) = kept.clone()
            && let Some(bytes) = blocking(move || recall(&path, length)).await
        {
            return Ok(bytes);
        }
        let value =
            |text: &str| HeaderValue::from_str(text).map_err(|_| AdapterError::parse_error("bad header"));
        let headers = HeaderMap::from_iter([
            (RANGE, value(&format!("bytes={}-{}", range.start, range.end - 1))?),
            (IF_MATCH, value(&object.etag)?),
        ]);
        let bytes = Bytes::from(self.ask(&self.url(&object.key), &[], &headers, length, 206).await?);
        if bytes.len() != length {
            return Err(AdapterError::source_unavailable(format!("{LABEL}: an answer cut short")));
        }
        let room = |cache: &Cache| {
            let mut read = self.state();
            let fits = read.kept + bytes.len() as u64 <= cache.most;
            read.kept += if fits { bytes.len() as u64 } else { 0 };
            fits
        };
        if let Some(path) = kept
            && self.cache.as_ref().is_some_and(room)
        {
            let copy = bytes.clone();
            // A full disk costs the next run its head start, not this run its result.
            if let Err(e) = blocking(move || keep(&path, &copy)).await {
                self.ctx.log().info("overture.cache_failed", &[("reason", json!(e.kind().to_string()))]);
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
