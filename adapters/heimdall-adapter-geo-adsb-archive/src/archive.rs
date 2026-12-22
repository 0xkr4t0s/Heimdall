//! The archive: which releases hold a day, and the half-hour snapshots inside a release's tar file,
//! read by range request.
//!
//! A release is one plain tar of 1 to 4 GB, cut into parts of 2 GB (`….tar.aa`, `….tar.ab`) when it is
//! bigger than that. Its members have no index, but the 48 snapshots lie side by side in the directory
//! `heatmap/`, somewhere before, after or between the traces (`traces/xx/…`, some 80,000 small files).
//! So a run reads the tar's headers from the start; when it comes upon the traces first, it looks at
//! places spread over the file and closes in on where the snapshots begin ([`Archive::snapshots`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use heimdall_adapter_sdk::reqwest::header::{HeaderMap, HeaderValue, LOCATION, RANGE};
use heimdall_adapter_sdk::{AdapterError, HttpError, RunContext, check_public_url};
use time::Date;

const LABEL: &str = "adsb.lol archive";
const TIMEOUT: Duration = Duration::from_secs(300);
/// A request that fails in passing is made again before the run gives up.
const TRIES: u32 = 4;
/// A year's list is about 150 KB.
const MAX_LIST: u64 = 4 << 20;
const BLOCK: u64 = 512;
/// How many places are looked at when the traces come first. The snapshots take at least a sixth of
/// the file, so several of them fall among the snapshots.
const PROBES: u64 = 16;
/// Read at each place; a trace is 40 KB on average, so this nearly always holds a member's header.
const PROBE: u64 = 128 << 10;
/// Read when that held none. No trace is this long, so a place without a header here is in a snapshot.
const LONG_PROBE: u64 = 1 << 20;

/// A release of one of adsb.lol's servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The repository's year.
    pub year: i32,
    /// `v2026.12.20-planes-readsb-prod-0`.
    pub name: String,
    pub megabytes: u64,
}

/// The releases of a day in a year's list, best first: the biggest, but the main server ("prod") when
/// it is about as big. The releases with only MLAT positions are left out: the others hold those too.
pub fn releases(list: &str, year: i32, day: Date) -> Vec<Release> {
    let day = (day.year(), u8::from(day.month()), day.day());
    let line_start = format!("- {:04}-{:02}-{:02} ", day.0, day.1, day.2);
    let tag = format!("v{:04}.{:02}.{:02}-", day.0, day.1, day.2);
    let mut found: Vec<Release> = Vec::new();
    for entry in list.lines().filter_map(|l| l.strip_prefix(&line_start)).flat_map(|l| l.split('[').skip(1)) {
        // `planes-readsb-prod-0 (3377 MiB)](…)`
        let Some((name, rest)) = entry.split_once(" (") else { continue };
        let size = rest.split_once(' ').and_then(|(n, _)| n.parse().ok()).unwrap_or(0);
        let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if plain && size > 0 && name.starts_with("planes-readsb-") && !name.contains("mlatonly") {
            found.push(Release { year, name: format!("{tag}{name}"), megabytes: size });
        }
    }
    let biggest = found.iter().map(|r| r.megabytes).max().unwrap_or(0);
    found.sort_by_key(|r| {
        let main = r.name.contains("-prod-") && r.megabytes * 10 >= biggest * 9;
        (!main, std::cmp::Reverse(r.megabytes), r.name.clone())
    });
    found
}

/// The header of a tar member.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    /// Without the leading `./`.
    name: String,
    /// Where its contents lie.
    data: Range<u64>,
}

impl Member {
    /// Reads the header at `at`; None when these bytes are none.
    fn read(block: &[u8], at: u64) -> Option<Self> {
        let block = block.get(..512)?;
        let octal = |field: &[u8]| {
            let text = std::str::from_utf8(field).ok()?.trim_matches([' ', '\0']);
            u64::from_str_radix(text, 8).ok()
        };
        let sum: u64 = block
            .iter()
            .enumerate()
            .map(|(i, b)| u64::from(if (148..156).contains(&i) { b' ' } else { *b }))
            .sum();
        if &block[257..262] != b"ustar" || octal(&block[148..156])? != sum {
            return None;
        }
        let name = block[..100].split(|b| *b == 0).next().and_then(|n| std::str::from_utf8(n).ok())?;
        let data = at + BLOCK;
        Some(Self {
            name: name.strip_prefix("./").unwrap_or(name).to_owned(),
            data: data..data.checked_add(octal(&block[124..136])?)?,
        })
    }

    /// The first header in `bytes`, which start at `at`.
    fn first(bytes: &[u8], at: u64) -> Option<Self> {
        (0_u64..).zip(bytes.chunks_exact(512)).find_map(|(n, block)| Self::read(block, at + n * BLOCK))
    }

    fn next(&self) -> u64 {
        self.data.end.next_multiple_of(BLOCK)
    }

    fn in_snapshots(&self) -> bool {
        self.name.starts_with("heatmap/")
    }

    /// Which half hour of the day it is the snapshot of.
    fn half_hour(&self) -> Option<u8> {
        let number = self.name.strip_prefix("heatmap/")?.strip_suffix(".bin.ttf")?;
        number.parse().ok().filter(|n| *n < 48 && number.len() == 2)
    }
}

/// One part of a release's tar.
#[derive(Debug)]
struct Part {
    url: String,
    /// Where `url` leads: an address that is good for about an hour.
    leads_to: Mutex<String>,
    size: u64,
}

/// A release's tar, opened.
#[derive(Debug)]
pub struct Tar {
    parts: Vec<Part>,
    pub size: u64,
}

impl Tar {
    pub fn urls(&self) -> Vec<&str> {
        self.parts.iter().map(|p| p.url.as_str()).collect()
    }
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

pub struct Archive<'a> {
    pub ctx: &'a dyn RunContext,
    /// Where the lists of releases are, and the releases.
    pub lists: String,
    pub files: String,
    pub max_snapshot: u64,
    read: AtomicU64,
}

fn text_header<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
    headers.get(name)?.to_str().ok()
}

impl<'a> Archive<'a> {
    pub fn new(ctx: &'a dyn RunContext, lists: &str, files: &str, max_snapshot: u64) -> Self {
        let base = |url: &str| url.trim_end_matches('/').to_owned();
        Self { ctx, lists: base(lists), files: base(files), max_snapshot, read: AtomicU64::new(0) }
    }

    /// Bytes read so far.
    pub fn bytes_read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }

    async fn once(&self, url: &str, range: Option<&Range<u64>>, most: u64) -> Result<Answer, AdapterError> {
        check_public_url(url)?;
        let mut request = self.ctx.http()?.get(url).follow_redirects(false).timeout(TIMEOUT);
        if let Some(range) = range {
            let value = HeaderValue::from_str(&format!("bytes={}-{}", range.start, range.end - 1))
                .map_err(|_| AdapterError::parse_error(format!("{LABEL}: bad range")))?;
            request = request.header(RANGE, value);
        }
        let mut response = request.send().await.map_err(|e| e.into_adapter_error(LABEL))?;
        let (status, headers) = (response.status().as_u16(), response.headers().clone());
        if status == 429 || (status == 403 && headers.contains_key("retry-after")) {
            let wait = text_header(&headers, "retry-after").and_then(|v| v.trim().parse().ok());
            let message = format!("{LABEL}: HTTP {status}");
            return Err(AdapterError::rate_limited(message, wait.map(Duration::from_secs)));
        }
        if status >= 500 {
            return Err(AdapterError::source_unavailable(format!("{LABEL}: HTTP {status}")));
        }
        let mut body = Vec::new();
        // What an error page says doesn't matter, and it may be of any length.
        while (200..300).contains(&status)
            && let Some(chunk) =
                response.chunk().await.map_err(|e| HttpError::Request(e).into_adapter_error(LABEL))?
        {
            body.extend_from_slice(&chunk);
            self.read.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            if body.len() as u64 > most {
                return Err(AdapterError::parse_error(format!("{LABEL}: more bytes than were asked for")));
            }
        }
        Ok(Answer { status, headers, body })
    }

    async fn ask(&self, url: &str, range: Option<&Range<u64>>, most: u64) -> Result<Answer, AdapterError> {
        let mut tried = 1;
        loop {
            match self.once(url, range, most).await {
                Err(e) if tried < TRIES && e.retryable() => {
                    let wait = e.retry_after.unwrap_or(Duration::from_millis(250) * 2_u32.pow(tried));
                    if wait > Duration::from_secs(60) {
                        return Err(e);
                    }
                    tokio::time::sleep(wait).await;
                    tried += 1;
                }
                done => return done,
            }
        }
    }

    /// The releases of a day, best first; none when there is no archive of it.
    pub async fn releases(&self, day: Date) -> Result<Vec<Release>, AdapterError> {
        // The last days of a year are often filed under the next one, and once a first of January under
        // the year before.
        let year = day.year();
        for year in [year, if day.ordinal() > 180 { year + 1 } else { year - 1 }] {
            let url = format!("{}/globe_history_{year}/main/RELEASES.md", self.lists);
            let answer = self.ask(&url, None, MAX_LIST).await?;
            match answer.status {
                200 => {}
                404 => continue,
                status => return Err(AdapterError::source_unavailable(format!("{LABEL}: HTTP {status}"))),
            }
            let found = releases(&String::from_utf8_lossy(&answer.body), year, day);
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// Where a file's address leads now; None when there is no such file.
    async fn follow(&self, url: &str) -> Result<Option<String>, AdapterError> {
        let answer = self.ask(url, Some(&(0..1)), 1).await?;
        match answer.status {
            206 => Ok(Some(url.to_owned())),
            404 => Ok(None),
            301 | 302 | 303 | 307 | 308 => text_header(&answer.headers, LOCATION.as_str())
                .filter(|to| to.starts_with("http"))
                .map(|to| Some(to.to_owned()))
                .ok_or_else(|| AdapterError::parse_error(format!("{LABEL}: a redirect to nowhere"))),
            status => Err(AdapterError::source_unavailable(format!("{LABEL}: HTTP {status}"))),
        }
    }

    async fn part(&self, url: String) -> Result<Option<Part>, AdapterError> {
        let Some(leads_to) = self.follow(&url).await? else { return Ok(None) };
        let answer = self.ask(&leads_to, Some(&(0..1)), 1).await?;
        let size = text_header(&answer.headers, "content-range")
            .and_then(|v| v.rsplit_once('/')?.1.parse().ok())
            .filter(|_| answer.status == 206)
            .ok_or_else(|| {
                AdapterError::source_unavailable(format!("{LABEL}: the file can't be read in parts"))
            })?;
        Ok(Some(Part { url, leads_to: Mutex::new(leads_to), size }))
    }

    /// Opens a release's tar; None when it has none.
    pub async fn open(&self, release: &Release) -> Result<Option<Tar>, AdapterError> {
        let base = format!(
            "{}/globe_history_{}/releases/download/{name}/{name}.tar",
            self.files,
            release.year,
            name = release.name
        );
        let mut parts = Vec::new();
        for letter in 'a'..='z' {
            match self.part(format!("{base}.a{letter}")).await? {
                Some(part) => parts.push(part),
                None => break,
            }
        }
        if parts.is_empty() {
            parts.extend(self.part(base).await?);
        }
        let size = parts.iter().map(|p| p.size).sum();
        Ok((!parts.is_empty()).then_some(Tar { parts, size }))
    }

    async fn part_bytes(&self, part: &Part, range: Range<u64>) -> Result<Vec<u8>, AdapterError> {
        let mut renewed = false;
        loop {
            let url = part.leads_to.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let answer = self.ask(&url, Some(&range), range.end - range.start).await?;
            match answer.status {
                206 if answer.body.len() as u64 == range.end - range.start => return Ok(answer.body),
                206 => return Err(AdapterError::source_unavailable(format!("{LABEL}: an answer cut short"))),
                // The address has run out.
                400 | 401 | 403 | 404 if !renewed => {
                    renewed = true;
                    let fresh = self.follow(&part.url).await?.ok_or_else(|| {
                        AdapterError::source_unavailable(format!("{LABEL}: a file went away"))
                    })?;
                    *part.leads_to.lock().unwrap_or_else(PoisonError::into_inner) = fresh;
                }
                status => return Err(AdapterError::source_unavailable(format!("{LABEL}: HTTP {status}"))),
            }
        }
    }

    /// Some bytes of a tar, which may lie in two of its parts.
    pub async fn bytes(&self, tar: &Tar, range: Range<u64>) -> Result<Vec<u8>, AdapterError> {
        let mut out = Vec::new();
        let mut start = 0;
        for part in &tar.parts {
            let here = range.start.max(start)..range.end.min(start + part.size);
            if here.start < here.end {
                out.extend(self.part_bytes(part, here.start - start..here.end - start).await?);
            }
            start += part.size;
        }
        Ok(out)
    }

    /// The member whose header is at `at`; None at the end of the tar.
    async fn member(&self, tar: &Tar, at: u64) -> Result<Option<Member>, AdapterError> {
        if at + BLOCK > tar.size {
            return Ok(None);
        }
        let block = self.bytes(tar, at..at + BLOCK).await?;
        if block.iter().all(|b| *b == 0) {
            return Ok(None);
        }
        Member::read(&block, at)
            .map(Some)
            .ok_or_else(|| AdapterError::parse_error(format!("{LABEL}: not a tar file any more")))
    }

    /// Whether the tar holds snapshots around `at`: the next header is one's, or there is none near.
    async fn among_snapshots(&self, tar: &Tar, at: u64) -> Result<bool, AdapterError> {
        let mut from = at;
        for length in [PROBE, LONG_PROBE] {
            let to = (from + length).min(tar.size);
            if let Some(member) = Member::first(&self.bytes(tar, from..to).await?, from) {
                return Ok(member.in_snapshots());
            }
            from = to;
        }
        Ok(from < tar.size)
    }

    /// The first snapshot of a tar whose traces begin at `traces`, before the snapshots.
    async fn search(&self, tar: &Tar, traces: u64) -> Result<Option<Member>, AdapterError> {
        let step = ((tar.size - traces) / PROBES).next_multiple_of(BLOCK);
        let places: Vec<u64> =
            (1..PROBES).map(|n| (traces / BLOCK) * BLOCK + n * step).filter(|at| *at < tar.size).collect();
        let among: Vec<bool> =
            futures::stream::iter(places.clone().into_iter().map(|at| self.among_snapshots(tar, at)))
                .buffered(4)
                .try_collect()
                .await?;
        let mut before = traces;
        for (at, among) in places.into_iter().zip(among) {
            if !among {
                before = at;
                continue;
            }
            let (mut low, mut high) = (before, at);
            while high - low > PROBE {
                let middle = (low + (high - low) / 2).next_multiple_of(BLOCK);
                if self.among_snapshots(tar, middle).await? {
                    high = middle;
                } else {
                    low = middle;
                }
            }
            // The last trace before the snapshots may begin before `low`.
            let end = (high + LONG_PROBE).min(tar.size);
            let bytes = self.bytes(tar, low..end).await?;
            let mut from = low;
            while let Some(member) = bytes
                .get(usize::try_from(from - low).unwrap_or(usize::MAX)..)
                .and_then(|b| Member::first(b, from))
            {
                if member.half_hour().is_some() {
                    return Ok(Some(member));
                }
                from = member.next().min(end);
            }
            before = at;
        }
        Ok(None)
    }

    /// Where the snapshots of the `wanted` half hours lie in a tar. One that isn't there is left out.
    pub async fn snapshots(
        &self,
        tar: &Tar,
        wanted: &BTreeSet<u8>,
    ) -> Result<BTreeMap<u8, Range<u64>>, AdapterError> {
        let mut found = BTreeMap::new();
        let mut at = 0;
        let mut member = loop {
            match self.member(tar, at).await? {
                Some(member) if member.half_hour().is_some() => break Some(member),
                Some(member) if member.name.starts_with("traces") => {
                    break self.search(tar, member.data.start).await?;
                }
                Some(member) => at = member.next(),
                None => break None,
            }
        };
        while let Some(here) = member.filter(Member::in_snapshots) {
            if let Some(half_hour) = here.half_hour().filter(|n| wanted.contains(n)) {
                if here.data.end - here.data.start > self.max_snapshot {
                    return Err(AdapterError::parse_error(format!(
                        "{LABEL}: the snapshot {} is bigger than max_snapshot_mb allows",
                        here.name
                    )));
                }
                found.insert(half_hour, here.data.clone());
            }
            if found.len() == wanted.len() {
                break;
            }
            member = self.member(tar, here.next()).await?;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use time::macros::date;

    use super::*;

    const LIST: &str = "# Releases\n# 2026-12\n\
        - 2026-12-20 [planes-readsb-staging-0 (3451 MiB)](https://x) [planes-readsb-prod-0 (3377 MiB)](https://x) [planes-readsb-mlatonly-0 (1134 MiB)](https://x) \n\
        - 2026-06-06 [planes-readsb-staging-0 (3927 MiB)](https://x) [planes-readsb-prod-0 (3107 MiB)](https://x) \n\
        - 2026-05-06 [planes-readsb-mlatonly-0 (35 MiB)](https://x) \n\
        - 2023-03-10 [planes-readsb-prod-0 (0 MB)](https://x) [planes-readsb-staging-0 (779 MB)](https://x) \n";

    #[test]
    fn geo030_a_day_is_read_from_its_fullest_release() {
        let names = |day| -> Vec<String> { releases(LIST, 2026, day).into_iter().map(|r| r.name).collect() };
        // About as big: the main server's. Much bigger: the other's.
        assert_eq!(
            names(date!(2026 - 12 - 20)),
            ["v2026.12.20-planes-readsb-prod-0", "v2026.12.20-planes-readsb-staging-0"]
        );
        assert_eq!(
            names(date!(2026 - 06 - 06)),
            ["v2026.06.06-planes-readsb-staging-0", "v2026.06.06-planes-readsb-prod-0"]
        );
        // Days with only MLAT positions, with an empty release, and without any.
        assert!(names(date!(2026 - 05 - 06)).is_empty());
        assert_eq!(names(date!(2023 - 03 - 10)), ["v2023.03.10-planes-readsb-staging-0"]);
        assert!(names(date!(2026 - 12 - 21)).is_empty());
    }
}
