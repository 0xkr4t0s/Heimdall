//! `geo_adsb_archive` (card Q5c, GEO-030, GEO-008): which aircraft were in an area on a past date, from
//! the archive adsb.lol puts out each night.
//!
//! A day of the archive is a file of 3 to 4 GB, but in it is a snapshot of the whole world for each half
//! hour, with every aircraft's position each 10 seconds, of 10 to 25 MB. The adapter finds the ones the
//! window needs by range request ([`archive`]) and picks out the place itself ([`snapshot`]). The
//! evidence is every position in the place, with the address, bytes and hash of each snapshot read.
//!
//! An aircraft is only in the archive when it sent its position and a volunteer's receiver heard it. So
//! an empty answer isn't "nothing flew there", and a half hour the archive lacks is named.

pub mod archive;
pub mod input;
pub mod snapshot;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

use archive::{Archive, Tar};
use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureOptions, ErrorClass, RunContext, RunSummary,
    cancelled, emit_result,
};
use heimdall_core::evidence::EvidenceRef;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, OffsetDateTime};

pub use input::AdsbArchiveInput;
use input::Place;
use snapshot::{By, Found, MAX_POSITIONS, Position, Seen};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// Snapshots read at once.
const AT_ONCE: usize = 3;
/// The most positions a result lists; the evidence has them all.
const MAX_POINTS: usize = 200;
const HALF_HOUR_MS: i64 = 30 * 60 * 1000;
/// By when the archive of a day is out, counted from the day's end: it comes at about 03:30 UTC.
const SETTLE: Duration = Duration::hours(12);

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_adsb_archive's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoAdsbArchive {
    GeoAdsbArchive
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GeoAdsbArchive;

/// A point of a track, with the fields of the collector's own (07 §2, `/geo/tracks`) and how it is known.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    /// The position was received in the `within_s` seconds from here on.
    pub ts: String,
    pub lat: f64,
    pub lon: f64,
    /// By GPS where the aircraft gives no altitude by air pressure.
    pub alt_baro_ft: Option<i32>,
    pub gs_kt: Option<f64>,
    pub on_ground: bool,
    /// How the position is known, which says how exact it is (docs/11).
    pub by: By,
}

/// Where an aircraft came nearest to the point asked about, among the positions there are.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Nearest {
    pub distance_m: f64,
    #[serde(flatten)]
    pub point: Point,
}

/// One aircraft that was in the place: the result of a run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AircraftSeen {
    pub rank: usize,
    pub source: &'static str,
    /// Six hex digits, with a `~` in front when it isn't an ICAO address.
    pub icao24: String,
    pub callsigns: Vec<String>,
    pub squawks: Vec<String>,
    /// Its first and last position in the place and the window.
    pub first_seen: String,
    pub last_seen: String,
    /// How exact every time here is: the position was received up to this many seconds later.
    pub within_s: f64,
    /// Only around a point.
    pub nearest: Option<Nearest>,
    /// How many positions there are; `points` lists at most 200 of them, evenly spread.
    pub positions: usize,
    pub points: Vec<Point>,
    pub evidence_sha256: String,
}

/// Unix milliseconds as the results write them.
fn iso(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_default()
}

fn point(p: &Position) -> Point {
    Point {
        ts: iso(p.ts_ms),
        lat: p.lat,
        lon: p.lon,
        alt_baro_ft: p.alt_ft,
        gs_kt: p.gs_kt,
        on_ground: p.on_ground,
        by: p.by,
    }
}

/// At most [`MAX_POINTS`] of the positions, evenly spread, the first and the last among them.
fn thinned(positions: &[Position]) -> Vec<Point> {
    let last = positions.len().saturating_sub(1);
    if last < MAX_POINTS {
        return positions.iter().map(point).collect();
    }
    (0..MAX_POINTS).map(|n| point(&positions[n * last / (MAX_POINTS - 1)])).collect()
}

fn nearest(place: &Place, positions: &[Position]) -> Option<Nearest> {
    let distances = positions.iter().filter_map(|p| Some((place.distance(p.lat, p.lon)?, p)));
    let (distance, p) = distances.min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(Nearest { distance_m: distance.round(), point: point(p) })
}

/// The half hour of the archive that begins at `start_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct HalfHour {
    day: Date,
    number: u8,
    start_ms: i64,
}

fn millis(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos().div_euclid(1_000_000)).unwrap_or(i64::MAX)
}

/// The half hours a window touches.
fn half_hours(from_ms: i64, to_ms: i64) -> Vec<HalfHour> {
    (from_ms.div_euclid(HALF_HOUR_MS)..=(to_ms - 1).div_euclid(HALF_HOUR_MS))
        .filter_map(|n| {
            let start_ms = n * HALF_HOUR_MS;
            let day = OffsetDateTime::from_unix_timestamp(start_ms / 1000).ok()?.date();
            Some(HalfHour { day, number: u8::try_from(n.rem_euclid(48)).ok()?, start_ms })
        })
        .collect()
}

/// A snapshot to read, or one that was read.
struct Job {
    half_hour: HalfHour,
    tar: Arc<Tar>,
    release: String,
    bytes: Range<u64>,
}

/// Reads one snapshot: what it says about the place, and what the evidence says of it. `kept` counts the
/// positions of the whole run, which ends as soon as there are too many: a day of a wide area would
/// not fit in memory.
async fn read(
    archive: &Archive<'_>,
    job: Job,
    place: Arc<Place>,
    window: (i64, i64),
    kept: &AtomicUsize,
) -> Result<(HalfHour, Found, Value), AdapterError> {
    let data = archive.bytes(&job.tar, job.bytes.clone()).await?;
    let start = job.half_hour.start_ms;
    let (found, sha256) = tokio::task::spawn_blocking(move || {
        let found = snapshot::read(&snapshot::unpack(&data)?, start, &place, window, MAX_POSITIONS)?;
        Ok::<_, AdapterError>((found, hex::encode(Sha256::digest(&data))))
    })
    .await
    .map_err(|e| AdapterError::parse_error(format!("adsb.lol snapshot: {e}")))?
    .map_err(|mut e| {
        if e.class == ErrorClass::ParseError {
            // So that the rest of the day can still be searched.
            e.message = format!("{} (the half hour from {})", e.message, iso(start));
        }
        e
    })?;
    if kept.fetch_add(found.positions(), Ordering::Relaxed) + found.positions() > MAX_POSITIONS {
        return Err(snapshot::too_many());
    }
    let entry = json!({
        "from": iso(start),
        "release": job.release,
        "files": job.tar.urls(),
        "member": format!("heatmap/{:02}.bin.ttf", job.half_hour.number),
        // Counted over the release's files put together.
        "bytes": [job.bytes.start, job.bytes.end],
        "sha256": sha256,
        "positions_worldwide": found.in_file,
        "seconds_between_positions": found.every_s,
    });
    Ok((job.half_hour, found, entry))
}

/// Finds and reads the wanted half hours of a day. Returns those the archive hasn't got.
async fn read_day(
    archive: &Archive<'_>,
    wanted: Vec<HalfHour>,
    place: &Arc<Place>,
    window: (i64, i64),
    kept: &AtomicUsize,
    out: &mut BTreeMap<HalfHour, (Found, Value)>,
) -> Result<Vec<HalfHour>, AdapterError> {
    let mut left: BTreeMap<u8, HalfHour> = wanted.into_iter().map(|h| (h.number, h)).collect();
    let Some(day) = left.values().next().map(|h| h.day) else { return Ok(Vec::new()) };
    // The next release is only opened for what the one before lacks.
    for release in archive.releases(day).await? {
        if left.is_empty() {
            break;
        }
        let Some(tar) = archive.open(&release).await? else { continue };
        let tar = Arc::new(tar);
        let numbers: BTreeSet<u8> = left.keys().copied().collect();
        let jobs: Vec<Job> = archive
            .snapshots(&tar, &numbers)
            .await?
            .into_iter()
            .filter_map(|(number, bytes)| {
                let half_hour = *left.get(&number)?;
                Some(Job { half_hour, tar: tar.clone(), release: release.name.clone(), bytes })
            })
            .collect();
        let reads = jobs.into_iter().map(|job| read(archive, job, place.clone(), window, kept));
        let read: Vec<_> = futures::stream::iter(reads).buffer_unordered(AT_ONCE).try_collect().await?;
        for (half_hour, found, entry) in read {
            // A snapshot without a single position was written while the server heard nobody.
            if found.in_file > 0 {
                left.remove(&half_hour.number);
                out.insert(half_hour, (found, entry));
            }
        }
    }
    Ok(left.into_values().collect())
}

/// `2026-12-20 08:00 to 09:30`, for the half hours missing side by side.
fn spans(missing: &[HalfHour]) -> Vec<String> {
    let text = |ms: i64| iso(ms).get(..16).map(|t| t.replace('T', " ")).unwrap_or_default();
    let mut runs: Vec<(i64, i64)> = Vec::new();
    for h in missing {
        match runs.last_mut() {
            Some(run) if run.1 == h.start_ms => run.1 += HALF_HOUR_MS,
            _ => runs.push((h.start_ms, h.start_ms + HALF_HOUR_MS)),
        }
    }
    runs.into_iter().map(|(from, to)| format!("{} to {}", text(from), text(to))).collect()
}

/// What the message says about the half hours there are none of.
fn gaps(missing: &[HalfHour], now: OffsetDateTime) -> Option<String> {
    let (soon, never): (Vec<HalfHour>, Vec<HalfHour>) =
        missing.iter().partition(|h| h.day.midnight().assume_utc() + Duration::DAY + SETTLE > now);
    let mut parts = Vec::new();
    if !never.is_empty() {
        parts.push(format!("the archive has nothing for {} (UTC)", spans(&never).join(", ")));
    }
    if !soon.is_empty() {
        parts.push(format!(
            "{} (UTC) isn't in the archive yet: a day comes out the next morning",
            spans(&soon).join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The evidence: every position in the place, one row each, and where it is from.
fn evidence(input: &AdsbArchiveInput, found: &Found, snapshots: &[Value], missing: &[HalfHour]) -> Value {
    let row = |p: &Position| {
        #[allow(clippy::cast_precision_loss)] // far below 2^52
        let ts = p.ts_ms as f64 / 1000.0;
        json!([ts, p.lat, p.lon, p.alt_ft, p.gs_kt, p.on_ground, p.by])
    };
    let aircraft: Vec<Value> = found
        .aircraft
        .iter()
        .map(|(key, seen)| {
            json!({
                "icao24": snapshot::address(*key),
                "callsigns": seen.callsigns,
                "squawks": seen.squawks,
                "positions": seen.positions.iter().map(row).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "search": input.dump(),
        "position_fields": ["unix_time", "lat", "lon", "alt_ft", "gs_kt", "on_ground", "by"],
        "aircraft": aircraft,
        "source": {
            "name": "adsb.lol, historical data (Open Database License 1.0)",
            "about": "https://www.adsb.lol/docs/open-data/historical/",
            "snapshots": snapshots,
            "missing": missing.iter().map(|h| iso(h.start_ms)).collect::<Vec<_>>(),
        },
    })
}

/// The results, best first: around a point the nearest, in an area who was there longest.
fn results(input: &AdsbArchiveInput, found: &Found, evidence: &EvidenceRef) -> Vec<AircraftSeen> {
    let mut ranked: Vec<(u32, &Seen, Option<Nearest>)> = found
        .aircraft
        .iter()
        .map(|(key, seen)| (*key, seen, nearest(&input.place, &seen.positions)))
        .collect();
    ranked.sort_by(|a, b| {
        let distance = |n: &Option<Nearest>| n.as_ref().map_or(0.0, |n| n.distance_m);
        (distance(&a.2).total_cmp(&distance(&b.2)))
            .then(b.1.positions.len().cmp(&a.1.positions.len()))
            .then(a.0.cmp(&b.0))
    });
    ranked
        .into_iter()
        .take(input.max_results)
        .enumerate()
        .map(|(n, (key, seen, nearest))| AircraftSeen {
            rank: n + 1,
            source: "adsb.lol",
            icao24: snapshot::address(key),
            callsigns: seen.callsigns.clone(),
            squawks: seen.squawks.clone(),
            first_seen: seen.positions.first().map(|p| iso(p.ts_ms)).unwrap_or_default(),
            last_seen: seen.positions.last().map(|p| iso(p.ts_ms)).unwrap_or_default(),
            within_s: found.every_s,
            nearest,
            positions: seen.positions.len(),
            points: thinned(&seen.positions),
            evidence_sha256: evidence.sha256.to_string(),
        })
        .collect()
}

fn config_text<'c>(ctx: &'c dyn RunContext, key: &str) -> &'c str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            AdapterError::not_configured(format!("geo_adsb_archive: {key} must be a positive number"))
        })
}

async fn search(
    ctx: &dyn RunContext,
    input: AdsbArchiveInput,
    now: OffsetDateTime,
) -> Result<RunSummary, AdapterError> {
    if input.from >= now {
        return Err(AdapterError::invalid_input("the window hasn't begun yet"));
    }
    let max_snapshot = config_count(ctx, "max_snapshot_mb")?.saturating_mul(1_000_000);
    let archive = Archive::new(ctx, config_text(ctx, "lists"), config_text(ctx, "files"), max_snapshot);
    let window = (millis(input.from), millis(input.to));
    let place = Arc::new(input.place.clone());

    let mut days: BTreeMap<Date, Vec<HalfHour>> = BTreeMap::new();
    for half_hour in half_hours(window.0, window.1) {
        days.entry(half_hour.day).or_default().push(half_hour);
    }
    let mut read = BTreeMap::new();
    let kept = AtomicUsize::new(0);
    let mut missing = Vec::new();
    #[allow(clippy::cast_precision_loss)] // one or two
    let share = 90.0 / days.len() as f64;
    let mut done = 1.0;
    for (day, wanted) in days {
        ctx.progress(done, &format!("reading {} half hours of {day}", wanted.len())).await?;
        missing.extend(read_day(&archive, wanted, &place, window, &kept, &mut read).await?);
        done += share;
    }
    let mut found = Found::default();
    let mut snapshots = Vec::new();
    for (snapshot, entry) in read.into_values() {
        found.extend(snapshot);
        snapshots.push(entry);
    }
    let gaps = gaps(&missing, now);
    if snapshots.is_empty() {
        let mut message = gaps.unwrap_or_default();
        if let Some(first) = message.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        return Ok(RunSummary { message, ..RunSummary::default() });
    }

    let body = evidence(&input, &found, &snapshots, &missing).to_string();
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        origin: Some("api".to_owned()),
        source_url: snapshots[0]["files"][0].as_str().map(str::to_owned),
        original_name: Some("adsb_archive_aircraft.json".to_owned()),
        ..CaptureOptions::default()
    };
    let evidence = ctx.capture(body.into_bytes().into(), options).await?;
    let results = results(&input, &found, &evidence);
    for result in &results {
        emit_result(ctx, result).await?;
    }

    let total = found.aircraft.len();
    let mut message = match total {
        0 => "No aircraft in the archive there and then".to_owned(),
        1 => "1 aircraft".to_owned(),
        n => format!("{n} aircraft"),
    };
    if results.len() < total {
        let which = if matches!(input.place, Place::Circle { .. }) { "nearest" } else { "longest there" };
        message += &format!(", the {} {which} listed", results.len());
    }
    if let Some(gaps) = gaps {
        message += &format!("; {gaps}");
    }
    message += &format!(
        "; {} MB read; only aircraft that send their position and were heard by a receiver are in it",
        archive.bytes_read().div_ceil(1_000_000)
    );
    Ok(RunSummary {
        message,
        results: i64::try_from(results.len()).unwrap_or(i64::MAX),
        evidence: 1,
        tool_version: None,
    })
}

#[async_trait]
impl Adapter for GeoAdsbArchive {
    type Input = AdsbArchiveInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: AdsbArchiveInput) -> Result<RunSummary, AdapterError> {
        tokio::select! {
            done = search(ctx, input, OffsetDateTime::now_utc()) => done,
            () = ctx.cancelled().wait() => Err(cancelled()),
        }
    }
}
