//! `geo_firms` (Q5a, GEO-030): fires that satellites saw around a point or in an area, over a window of
//! time, from NASA's Fire Information for Resource Management System (FIRMS).
//!
//! Five satellites pass a few times a day and mark the pixels that are hotter than their surroundings.
//! Each such pixel is a result, with how exact its position and time are. It is a fire only most of the
//! time: gas flares, furnaces, volcanoes and sun glint are hot too. No detection doesn't mean no fire,
//! so a run says which satellites had nothing for which days ([`plan`]).
//!
//! The map key is part of every address FIRMS is asked at. It is replaced before an address goes into
//! the evidence, and no error names an address or quotes an answer.

pub mod input;
pub mod parse;
pub mod plan;

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureOptions, ErrorClass, RunContext, RunSummary,
    emit_result, is_cancelled,
};
use heimdall_core::timeutil::utcnow;
use heimdall_geoint_types::lax;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

pub use input::{Confidence, FirmsInput, Place};
pub use parse::FireDetection;
use plan::Gap;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const LABEL: &str = "FIRMS";
const KEY_NAME: &str = "HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY";
/// What stands for the key in an address that is kept.
const KEY_MARK: &str = "MAP_KEY";
/// FIRMS counts a key's requests over this long.
const COUNTED_OVER: Duration = Duration::from_secs(600);
/// How long after a pass its detections are out, by NASA's own promise.
const IN_BY: time::Duration = time::Duration::hours(3);
/// The most rows a run reads, and so the most its evidence holds.
const MAX_ROWS: usize = 50_000;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_firms's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoFirms {
    GeoFirms
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GeoFirms;

struct Source<'a> {
    ctx: &'a dyn RunContext,
    endpoint: String,
    key: String,
    max_bytes: usize,
}

/// An answer as it is kept.
struct Answer {
    entry: Value,
    text: String,
}

fn config_text(ctx: &dyn RunContext, key: &str) -> String {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned()
}

impl<'a> Source<'a> {
    fn new(ctx: &'a dyn RunContext) -> Result<Self, AdapterError> {
        let key = config_text(ctx, "map_key");
        if key.is_empty() {
            return Err(AdapterError::not_configured(format!(
                "fires seen by satellite need the free map key of NASA FIRMS: set {KEY_NAME}"
            )));
        }
        // It becomes part of a path.
        if !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(AdapterError::not_configured(format!(
                "{KEY_NAME} has other than letters and digits"
            )));
        }
        let max_bytes = ctx.config().get("max_bytes").and_then(|v| lax::int(v).ok());
        let max_bytes = max_bytes
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| AdapterError::not_configured("geo_firms: config max_bytes is not a size"))?;
        let endpoint = config_text(ctx, "endpoint").trim_end_matches('/').to_owned();
        Ok(Self { ctx, endpoint, key, max_bytes })
    }

    /// `GET <endpoint>/api/<what>/csv/<key>/<rest>`: a table, or nothing at all.
    async fn get(&self, what: &str, rest: &str) -> Result<Answer, AdapterError> {
        let address = |key: &str| format!("{}/api/{what}/csv/{key}/{rest}", self.endpoint);
        let mut req = OsmRequest::new(Method::GET, address(&self.key), LABEL);
        req.timeout = Duration::from_secs(120);
        req.max_bytes = self.max_bytes;
        let answer = request(self.ctx, &req).await.map_err(|mut e| {
            if e.class == ErrorClass::RateLimited {
                e.retry_after = e.retry_after.or(Some(COUNTED_OVER));
            }
            e
        })?;
        let hash = hex::encode(Sha256::digest(&answer.body));
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        let table =
            text.trim().is_empty() || text.lines().next().is_some_and(|l| l.split(',').nth(2).is_some());
        if answer.status != 200 || !table {
            return Err(refusal(answer.status, &text));
        }
        let entry = json!({"url": address(KEY_MARK), "bytes": answer.body.len(), "sha256": hash});
        Ok(Answer { entry, text })
    }
}

/// What an answer that is no table means. FIRMS says it in a line of text, with status 400 or 200.
fn refusal(status: u16, text: &str) -> AdapterError {
    let text = text.to_ascii_lowercase();
    if text.contains("invalid map_key") {
        AdapterError::not_configured(format!("{LABEL}: the map key was refused; check {KEY_NAME}"))
    } else if text.contains("transaction limit") {
        AdapterError::rate_limited(
            format!("{LABEL}: the key's requests for 10 minutes are used up"),
            Some(COUNTED_OVER),
        )
    } else {
        AdapterError::parse_error(format!("{LABEL}: HTTP {status}, and the answer is no table"))
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The nearest first, or in an area the strongest.
fn order(a: &FireDetection, b: &FireDetection) -> Ordering {
    let far = |f: &FireDetection| f.distance_m.unwrap_or(0.0);
    let strong = |f: &FireDetection| f.power_mw.unwrap_or(0.0);
    far(a)
        .total_cmp(&far(b))
        .then(strong(b).total_cmp(&strong(a)))
        .then_with(|| a.seen_at.cmp(&b.seen_at))
        .then_with(|| a.product.cmp(&b.product))
}

/// What a run has read so far.
#[derive(Default)]
struct Found {
    answers: Vec<Value>,
    fires: Vec<FireDetection>,
    gaps: Vec<Gap>,
    rows: usize,
    unreadable: usize,
}

async fn collect(
    source: &Source<'_>,
    input: &FirmsInput,
    now: OffsetDateTime,
    found: &mut Found,
) -> Result<(), AdapterError> {
    let held = source.get("data_availability", "ALL").await?;
    let (requests, gaps) =
        plan::plan(&plan::read_held(&held.text)?, input.from.date(), input.to.min(now).date());
    found.gaps = gaps;
    let boxes = plan::boxes(&input.place);
    let mut asks = Vec::new();
    for request in &requests {
        asks.extend(boxes.iter().map(|b| (request, b)));
    }
    let total = asks.len();
    for (n, (ask, [west, south, east, north])) in asks.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)] // at most 64
        let share = n as f64 / total as f64;
        source.ctx.progress(5.0 + 85.0 * share, &format!("asking for {}", ask.satellite.name)).await?;
        let first = input::day_text(ask.first);
        let rest = format!("{}/{west},{south},{east},{north}/{}/{first}", ask.product, ask.days);
        let mut answer = source.get("area", &rest).await?;
        let table = parse::read(&answer.text, ask, input)?;
        found.rows += table.rows;
        if found.rows > MAX_ROWS {
            // Part of an answer would read as all of it.
            *found = Found::default();
            return Err(AdapterError::invalid_input(format!(
                "more than {MAX_ROWS} detections; search a smaller area or fewer days"
            )));
        }
        found.unreadable += table.unreadable;
        found.fires.extend(table.matches);
        answer.entry["product"] = json!(ask.product);
        answer.entry["first_day"] = json!(first);
        answer.entry["days"] = json!(ask.days);
        answer.entry["table"] = json!(answer.text);
        found.answers.push(answer.entry);
    }
    Ok(())
}

fn message(found: &Found, input: &FirmsInput, now: OffsetDateTime) -> String {
    let total = found.fires.len();
    let gaps = found.gaps.iter().map(Gap::text).collect::<Vec<_>>().join(", ");
    if found.answers.is_empty() {
        return format!("nothing known: FIRMS has no data from {gaps}");
    }
    let mut message = if total == 0 {
        "no fire seen, which doesn't rule one out: cloud hides fires, and so does the time between two \
         passes"
            .to_owned()
    } else {
        let satellites: BTreeSet<&str> = found.fires.iter().map(|f| f.satellite.as_str()).collect();
        format!(
            "{} by {}",
            count(total, "hot spot seen", "hot spots seen"),
            count(satellites.len(), "satellite", "satellites")
        )
    };
    if total > input.max_results {
        let which = if matches!(input.place, Place::Around { .. }) { "nearest" } else { "strongest" };
        message += &format!(", the {} {which} listed", input.max_results);
    }
    if found.unreadable > 0 {
        message += &format!("; {} can't be read", count(found.unreadable, "row", "rows"));
    }
    if !gaps.is_empty() {
        message += &format!("; no data from {gaps}");
    }
    if now - input.to < IN_BY {
        message += "; the last passes may not be in yet";
    }
    message
}

async fn search(
    ctx: &dyn RunContext,
    input: FirmsInput,
    now: OffsetDateTime,
) -> Result<RunSummary, AdapterError> {
    if input.from > now {
        return Err(AdapterError::invalid_input("the window starts in the future"));
    }
    let source = Source::new(ctx)?;
    let mut found = Found::default();
    let failed = collect(&source, &input, now, &mut found).await.err();
    // A run that is tried again asks for everything again, so nothing is given yet; any other failure
    // keeps what there is.
    if let Some(e) = &failed
        && (e.retryable() || is_cancelled(e) || found.answers.is_empty())
    {
        return Err(e.clone());
    }

    found.fires.sort_by(order);
    let summary = message(&found, &input, now);
    if found.answers.is_empty() {
        return Ok(RunSummary { message: summary, ..RunSummary::default() });
    }
    let body = json!({
        "search": input.dump(),
        "asked_at": input::moment_text(now),
        "no_data": found.gaps.iter().map(Gap::text).collect::<Vec<_>>(),
        "answers": found.answers,
        "source": {
            "name": "NASA FIRMS (Fire Information for Resource Management System), part of LANCE",
            "about": "https://earthdata.nasa.gov/firms",
        },
    });
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        origin: Some("api".to_owned()),
        source_url: Some(format!("{}/api/area/", source.endpoint)),
        original_name: Some("firms_fires.json".to_owned()),
        ..CaptureOptions::default()
    };
    let evidence = ctx.capture(body.to_string().into_bytes().into(), options).await?;
    found.fires.truncate(input.max_results);
    for (n, fire) in found.fires.iter_mut().enumerate() {
        fire.rank = n + 1;
        fire.evidence_sha256 = Some(evidence.sha256.to_string());
        emit_result(ctx, fire).await?;
    }
    if let Some(e) = failed {
        return Err(e);
    }
    Ok(RunSummary {
        message: summary,
        results: i64::try_from(found.fires.len()).unwrap_or(i64::MAX),
        evidence: 1,
        tool_version: None,
    })
}

#[async_trait]
impl Adapter for GeoFirms {
    type Input = FirmsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: FirmsInput) -> Result<RunSummary, AdapterError> {
        search(ctx, input, utcnow()).await
    }
}
