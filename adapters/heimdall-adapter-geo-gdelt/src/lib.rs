//! `geo_gdelt` (W3.6, GEO-006): conflict events over an area and a range of days, from GDELT's public
//! event files.
//!
//! GDELT's software reads the world's news and writes a row for each event it thinks it found, with a
//! kind, a day and a place. Nobody checks the rows, and many are wrong: a film can be a shooting, and
//! a battle lands on the capital the article names. So a result is a lead to an article, never a
//! finding, and nothing goes to the graph unless the job asks for it.
//!
//! The files hold the whole world; the adapter downloads the days asked for ([`files`]) and picks the
//! rows itself ([`parse`]). The evidence is every matching row as published, with the addresses and
//! hashes of the files read.

pub mod files;
pub mod input;
pub mod parse;

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use files::File;
use futures::StreamExt;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureOptions, EmitOptions, RunContext, RunSummary,
    cancelled, emit_result,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{Date, OffsetDateTime};

pub use input::{Events, GdeltInput, Place};
pub use parse::{ConflictEvent, Precision};
use parse::{Matches, Row};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const LABEL: &str = "GDELT";
/// Files read at once.
const AT_ONCE: usize = 8;
/// A run is up to 6,000 requests (a month the daily files lack); one that fails in passing is asked again before the run gives up.
const TRIES: u32 = 4;
/// The most matching rows a run keeps, and so the most its evidence holds.
const MAX_ROWS: usize = 20_000;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_gdelt's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoGdelt {
    GeoGdelt
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GeoGdelt;

/// What a run has read so far.
#[derive(Default)]
struct Found {
    rows: Vec<Row>,
    vague: usize,
    /// Address, size and hash of each file.
    files: Vec<Value>,
    /// Paths that should be there and aren't.
    missing: Vec<String>,
    /// Days with at least one file.
    days: BTreeSet<Date>,
}

struct Source<'a> {
    ctx: &'a dyn RunContext,
    endpoint: String,
    max_bytes: usize,
    input: Arc<GdeltInput>,
}

impl Source<'_> {
    /// A file's bytes; None when there is no such file.
    async fn download(&self, url: &str) -> Result<Option<Vec<u8>>, AdapterError> {
        let mut req = OsmRequest::new(Method::GET, url, LABEL);
        req.timeout = Duration::from_secs(120);
        req.max_bytes = self.max_bytes;
        let mut tried = 1;
        loop {
            let error = match request(self.ctx, &req).await {
                Ok(answer) if answer.status == 200 => return Ok(Some(answer.body)),
                Ok(answer) if answer.status == 404 => return Ok(None),
                Ok(answer) => AdapterError::parse_error(format!("{LABEL}: HTTP {}", answer.status)),
                Err(e) => e,
            };
            if tried == TRIES || !error.retryable() || self.ctx.cancelled().is_set() {
                return Err(error);
            }
            let wait = error.retry_after.unwrap_or(Duration::from_millis(250) * 2_u32.pow(tried));
            tokio::time::sleep(wait.min(Duration::from_secs(30))).await;
            tried += 1;
        }
    }

    /// A file's matching rows and what the evidence says of the file.
    async fn read(&self, file: File) -> Result<(File, Option<(Value, Matches)>), AdapterError> {
        let url = format!("{}/{}", self.endpoint, file.path);
        let Some(data) = self.download(&url).await? else { return Ok((file, None)) };
        let input = self.input.clone();
        let read = tokio::task::spawn_blocking(move || {
            let entry =
                json!({"url": url, "bytes": data.len(), "sha256": hex::encode(Sha256::digest(&data))});
            let table = parse::unzip(&data)
                .map_err(|e| AdapterError::parse_error(format!("{} ({url})", e.message)))?;
            Ok((entry, parse::matches(&table, &input)?))
        })
        .await
        .map_err(|e| AdapterError::parse_error(format!("{LABEL} file: {e}")))?;
        Ok((file, Some(read?)))
    }

    /// Reads `files` into `found`, with the progress from one percentage to another. Returns the
    /// files there are none of.
    async fn read_all(
        &self,
        files: Vec<File>,
        found: &mut Found,
        progress: (f64, f64),
    ) -> Result<Vec<File>, AdapterError> {
        let total = files.len();
        let mut absent = Vec::new();
        let mut reads =
            futures::stream::iter(files.into_iter().map(|f| self.read(f))).buffer_unordered(AT_ONCE);
        let mut done = 0_usize;
        while let Some(read) = reads.next().await {
            let (file, read) = read?;
            done += 1;
            match read {
                Some((entry, matches)) => {
                    found.days.insert(file.day);
                    found.files.push(entry);
                    found.vague += matches.vague;
                    found.rows.extend(matches.rows);
                }
                None => absent.push(file),
            }
            if found.rows.len() > MAX_ROWS {
                return Err(AdapterError::invalid_input(format!(
                    "more than {MAX_ROWS} events match; search a smaller area, fewer days, or raise the \
                     fewest mentions"
                )));
            }
            if done.is_multiple_of(50) || done == total {
                #[allow(clippy::cast_precision_loss)] // a few thousand files
                let pct = progress.0 + (progress.1 - progress.0) * done as f64 / total as f64;
                self.ctx.progress(pct, &format!("{done} of {total} files read")).await?;
            }
        }
        Ok(absent)
    }
}

fn config_text<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| AdapterError::not_configured(format!("geo_gdelt: {key} must be a positive number")))
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `RUSSIA and UKRAINE; 12 mentions …`.
fn summary(event: &ConflictEvent) -> String {
    let who =
        if event.actors.is_empty() { String::new() } else { format!("{}; ", event.actors.join(" and ")) };
    let mentions = count(event.mentions as usize, "mention", "mentions");
    format!("{who}{mentions}. Read from a news article by GDELT's software and not checked.")
}

/// A report as an `HdConflictEvent`, citing the rows it comes from.
async fn emit_event(
    ctx: &dyn RunContext,
    event: &ConflictEvent,
    evidence: &EvidenceRef,
) -> Result<(), AdapterError> {
    let mut props = Props::new();
    props
        .set("name", [format!("{}, {}", event.event_type, event.place)])
        .set("source", [event.source.clone()])
        .set("sourceEventId", [event.event_id.clone()])
        .set("eventType", [event.event_type.clone()])
        .set("startDate", [event.date.clone()])
        .set("location", [event.place.clone()])
        .set("sourceUrl", event.url.clone())
        .set("publisher", [LABEL])
        .set("summary", [summary(event)]);
    let options =
        EmitOptions { evidence: Some(evidence.clone()), skip_invalid: true, ..EmitOptions::default() };
    ctx.emit_entity("HdConflictEvent", &props, options).await?;
    Ok(())
}

/// What the message says about files that aren't there.
fn gaps(days: &[Date], found: &Found) -> Option<String> {
    let empty: Vec<String> =
        days.iter().filter(|d| !found.days.contains(d)).map(|d| input::day_text(*d)).collect();
    match empty.as_slice() {
        [] if found.missing.is_empty() => None,
        [] => Some(format!("{} missing at the source", count(found.missing.len(), "file is", "files are"))),
        [day] => Some(format!("GDELT has no files for {day}")),
        [first, .., last] => {
            Some(format!("GDELT has no files for {} days from {first} to {last}", empty.len()))
        }
    }
}

async fn search(
    ctx: &dyn RunContext,
    input: GdeltInput,
    now: OffsetDateTime,
) -> Result<RunSummary, AdapterError> {
    let days = files::days(input.date_from, input.date_to, now);
    if days.is_empty() {
        return Err(AdapterError::invalid_input("the days asked for haven't begun yet (UTC)"));
    }
    let input = Arc::new(input);
    let source = Source {
        ctx,
        endpoint: config_text(ctx, "endpoint").trim_end_matches('/').to_owned(),
        max_bytes: config_count(ctx, "max_bytes")?,
        input: input.clone(),
    };
    let mut found = Found::default();
    let whole: Vec<File> = days.iter().filter_map(|d| files::whole_day(*d, now)).collect();
    let mut english: BTreeSet<Date> = days.iter().copied().collect();
    for file in &whole {
        english.remove(&file.day);
    }
    for file in source.read_all(whole, &mut found, (1.0, 30.0)).await? {
        // Not out yet, or lost: the 15-minute files hold the same events.
        english.insert(file.day);
        if file.due {
            found.missing.push(file.path);
        }
    }
    let mut parts: Vec<File> = english.iter().flat_map(|d| files::quarters(*d, false, now)).collect();
    if input.translated {
        parts.extend(days.iter().flat_map(|d| files::quarters(*d, true, now)));
    }
    let absent = source.read_all(parts, &mut found, (30.0, 90.0)).await?;
    found.missing.extend(absent.into_iter().filter(|f| f.due).map(|f| f.path));
    found.missing.sort();
    found.files.sort_by(|a, b| a["url"].as_str().cmp(&b["url"].as_str()));
    found.rows.sort_by(|a, b| a.id.cmp(&b.id));
    if found.files.is_empty() {
        return Ok(RunSummary {
            message: gaps(&days, &found)
                .unwrap_or_else(|| "GDELT has no files for these days yet".to_owned()),
            ..RunSummary::default()
        });
    }

    let lines: Vec<&str> = found.rows.iter().map(|r| r.line.as_str()).collect();
    let body = json!({
        "search": input.dump(),
        "events": lines,
        "source": {
            "name": "The GDELT Project, event database",
            "about": "https://www.gdeltproject.org",
            "files": found.files,
            "missing": found.missing,
        },
    });
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        origin: Some("api".to_owned()),
        source_url: Some(format!("{}/", source.endpoint)),
        original_name: Some("gdelt_events.json".to_owned()),
        ..CaptureOptions::default()
    };
    let evidence = ctx.capture(body.to_string().into_bytes().into(), options).await?;

    let gaps = gaps(&days, &found);
    let mut events = parse::reports(found.rows);
    let total = events.len();
    let places: BTreeSet<(u64, u64)> = events.iter().map(|e| (e.lat.to_bits(), e.lon.to_bits())).collect();
    events.truncate(usize::try_from(input.max_results).unwrap_or(0));
    for event in &mut events {
        event.evidence_sha256 = Some(evidence.sha256.to_string());
        emit_result(ctx, event).await?;
    }
    if input.add_to_graph {
        for event in &events {
            emit_event(ctx, event, &evidence).await?;
        }
    }

    let mut message = format!(
        "{} at {}",
        count(total, "news report", "news reports"),
        count(places.len(), "place", "places")
    );
    if events.len() < total {
        message += &format!(", the {} most mentioned listed", events.len());
    }
    if found.vague > 0 {
        message += &format!("; {} left out, placed only in a region or country", found.vague);
    }
    if let Some(gaps) = gaps {
        message += &format!("; {gaps}");
    }
    message += "; read by software, not checked";
    Ok(RunSummary {
        message,
        results: i64::try_from(events.len()).unwrap_or(i64::MAX),
        evidence: 1,
        tool_version: None,
    })
}

#[async_trait]
impl Adapter for GeoGdelt {
    type Input = GdeltInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: GdeltInput) -> Result<RunSummary, AdapterError> {
        tokio::select! {
            done = search(ctx, input, OffsetDateTime::now_utc()) => done,
            () = ctx.cancelled().wait() => Err(cancelled()),
        }
    }
}
