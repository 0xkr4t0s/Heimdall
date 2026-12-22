//! `geo_gfw` (GEO-030, card Q5b): the ships in an area on past dates, and what they did there, from
//! Global Fishing Watch.
//!
//! One report lists the ships that were in the area; four lists of events hold their meetings, their
//! loitering, their port calls and the gaps in their AIS signal. Each is asked for on its own, so one
//! that fails is named and the others are kept. Each answer is evidence and each hit a run result that
//! says how exact its place and time are. Nothing goes to the graph.
//!
//! The adapter was built in Rust; there is no Python reference.

pub mod api;
pub mod input;
pub mod ship;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, ErrorClass, RunContext, RunSummary, cancelled, emit_result,
    is_cancelled, pystr,
};
use heimdall_core::timeutil::utcnow;
use heimdall_geoint_types::lax;
use serde_json::{Value, json};
use time::OffsetDateTime;

use api::{Answer, Client, LABEL, TOO_BIG, events_body};
pub use input::{Activity, GfwInput, Place};
pub use ship::{Port, PositionBasis, Ship, ShipActivity};
use ship::{Window, longest, merge_meetings, parse_events, parse_presence};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

/// Up to this many days a ship's hours in the area are asked for one by one; a longer window would make
/// the report too big.
const HOURLY_DAYS: i64 = 2;
/// Events on a page, and the most pages read.
const PAGE: u64 = 1000;
const PAGES: u64 = 10;
/// The source is this far behind.
const BEHIND: time::Duration = time::Duration::hours(96);

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_gfw's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoGfw {
    GeoGfw
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GeoGfw;

fn config_text(ctx: &dyn RunContext, key: &str) -> String {
    ctx.config().get(key).and_then(Value::as_str).map(pystr::strip).unwrap_or_default().to_owned()
}

fn config_count(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    ctx.config()
        .get(key)
        .and_then(|v| lax::int(v).ok())
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| AdapterError::not_configured(format!("geo_gfw: config {key} is not a number")))
}

fn client(ctx: &dyn RunContext) -> Result<Client<'_>, AdapterError> {
    let token = config_text(ctx, "api_token");
    if token.is_empty() {
        return Err(AdapterError::not_configured(
            "past ship positions need the token of a free Global Fishing Watch account: set \
             HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN",
        ));
    }
    Ok(Client {
        ctx,
        api_url: config_text(ctx, "api_url").trim_end_matches('/').to_owned(),
        token,
        max_bytes: usize::try_from(config_count(ctx, "max_bytes")?).unwrap_or(usize::MAX),
        wait: Duration::from_secs(config_count(ctx, "wait_s")?),
    })
}

/// The dataset of an activity's events.
fn dataset(activity: Activity) -> &'static str {
    match activity {
        Activity::Present => "public-global-presence:latest",
        Activity::Meeting => "public-global-encounters-events:latest",
        Activity::Loitering => "public-global-loitering-events:latest",
        Activity::PortVisit => "public-global-port-visits-events:latest",
        Activity::AisGap => "public-global-gaps-events:latest",
    }
}

/// What one and several of an activity are called.
fn names(activity: Activity) -> (&'static str, &'static str) {
    match activity {
        Activity::Present => ("ship in the area", "ships in the area"),
        Activity::Meeting => ("meeting", "meetings"),
        Activity::Loitering => ("ship loitering", "ships loitering"),
        Activity::PortVisit => ("port call", "port calls"),
        Activity::AisGap => ("AIS gap", "AIS gaps"),
    }
}

/// `1 meeting`, `3 meetings`.
fn count(n: usize, activity: Activity) -> String {
    let (one, many) = names(activity);
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What one part of the search found.
struct Part {
    activity: Activity,
    found: Vec<ShipActivity>,
    /// The source holds more than was read.
    more: bool,
}

struct Search<'a> {
    client: Client<'a>,
    input: &'a GfwInput,
    window: Window,
    evidence: i64,
}

impl Search<'_> {
    /// Keeps an answer as evidence; returns its hash.
    async fn keep(
        &mut self,
        answer: &mut Answer,
        activity: Activity,
        asked: &Value,
    ) -> Result<String, AdapterError> {
        let options = CaptureOptions {
            mime: Some("application/json".to_owned()),
            source_url: Some(answer.url.clone()),
            original_name: Some(format!("gfw_{}.json", json!(activity).as_str().unwrap_or("ships"))),
            transform: json!({
                "op": "global_fishing_watch",
                "method": "POST",
                "body": asked,
                "datasets": answer.datasets,
                "credit": "Powered by Global Fishing Watch, https://globalfishingwatch.org",
            })
            .as_object()
            .cloned(),
            ..CaptureOptions::default()
        };
        let body = std::mem::take(&mut answer.body);
        let kept = self.client.ctx.capture(body.into(), options).await?;
        self.evidence += 1;
        Ok(kept.sha256.to_string())
    }

    async fn present(&mut self) -> Result<Part, AdapterError> {
        let (first, end) = self.window.days();
        let mut hourly = (end - first).whole_days() <= HOURLY_DAYS;
        let asked = json!({"geojson": self.input.place.geometry()});
        let mut answer = loop {
            // The service gives no place within the area for a ship of its own: grouped by ship it
            // answers only for the area as a whole.
            let query = [
                ("spatial-aggregation", "true".to_owned()),
                ("spatial-resolution", "LOW".to_owned()),
                ("temporal-resolution", if hourly { "HOURLY" } else { "ENTIRE" }.to_owned()),
                ("group-by", "VESSEL_ID".to_owned()),
                ("datasets[0]", dataset(Activity::Present).to_owned()),
                ("date-range", format!("{first},{end}")),
                ("format", "JSON".to_owned()),
            ];
            match self.client.post("4wings/report", &query, &asked).await {
                // A busy place by the hour can be too much; without the hours it is one row a ship.
                Err(e) if hourly && e.message.contains(TOO_BIG) => hourly = false,
                answer => break answer?,
            }
        };
        // Tens of megabytes at a busy place.
        let (place, window) = (self.input.place.clone(), self.window);
        let body = std::mem::take(&mut answer.body);
        let (body, read) = tokio::task::spawn_blocking(move || {
            let read = parse_presence(&body, &place, window);
            (body, read)
        })
        .await
        .map_err(|e| AdapterError::parse_error(format!("{LABEL} report: {e}")))?;
        answer.body = body;
        let sha256 = self.keep(&mut answer, Activity::Present, &asked).await?;
        let mut found = read.map_err(unreadable)?;
        for ship in &mut found {
            ship.evidence_sha256.clone_from(&sha256);
        }
        Ok(Part { activity: Activity::Present, found, more: false })
    }

    async fn events(&mut self, activity: Activity) -> Result<Part, AdapterError> {
        let (first, end) = self.window.days();
        let mut asked = events_body(
            dataset(activity),
            &first.to_string(),
            &end.to_string(),
            &self.input.place.geometry(),
        );
        if activity == Activity::PortVisit {
            asked["confidences"] = json!(["2", "3", "4"]);
        }
        let mut found = Vec::new();
        let mut offset = 0;
        for page in 1..=PAGES {
            let query = [("limit", PAGE.to_string()), ("offset", offset.to_string())];
            let mut answer = self.client.post("events", &query, &asked).await?;
            let version = answer.datasets.clone().unwrap_or_else(|| dataset(activity).to_owned());
            let read = parse_events(&answer.body, activity, self.window, &version);
            let sha256 = self.keep(&mut answer, activity, &asked).await?;
            let mut read = read.map_err(unreadable)?;
            for event in &mut read.found {
                event.evidence_sha256.clone_from(&sha256);
            }
            found.append(&mut read.found);
            match read.next {
                Some(next) if next > offset && page < PAGES => offset = next,
                next => {
                    if activity == Activity::Meeting {
                        found = merge_meetings(found);
                    }
                    return Ok(Part { activity, found, more: next.is_some_and(|next| next > offset) });
                }
            }
        }
        Ok(Part { activity, found, more: true })
    }
}

fn unreadable(what: ship::Unreadable) -> AdapterError {
    AdapterError::parse_error(format!("{LABEL}: {what}"))
}

async fn search(
    ctx: &dyn RunContext,
    input: &GfwInput,
    now: OffsetDateTime,
) -> Result<RunSummary, AdapterError> {
    let window = Window { from: input.from, to: input.to };
    let mut search = Search { client: client(ctx)?, input, window, evidence: 0 };
    let mut parts: Vec<Part> = Vec::new();
    let mut failed: Vec<(Activity, AdapterError)> = Vec::new();
    for (n, activity) in input.activities.iter().copied().enumerate() {
        #[allow(clippy::cast_precision_loss)] // at most five
        let share = n as f64 / input.activities.len() as f64;
        ctx.progress(100.0 * share, &format!("asking for {}", names(activity).1)).await?;
        let part = match activity {
            Activity::Present => search.present().await,
            _ => search.events(activity).await,
        };
        match part {
            Ok(part) => parts.push(part),
            // A refused token is refused for the rest too.
            Err(e) if e.class == ErrorClass::NotConfigured || is_cancelled(&e) => return Err(e),
            Err(e) => failed.push((activity, e)),
        }
    }
    if parts.is_empty() {
        // Nothing was given yet, so the queue can try again.
        return Err(failed.swap_remove(0).1);
    }

    let mut said = Vec::new();
    let mut results = 0;
    for part in parts {
        let total = part.found.len();
        let listed = longest(part.found, input.max_results);
        for hit in &listed {
            emit_result(ctx, hit).await?;
        }
        results += listed.len();
        let mut line = count(total, part.activity);
        if part.more {
            line = format!("more than {line}");
        }
        if listed.len() < total {
            line += &format!(" (the {} longest listed)", listed.len());
        }
        said.push(line);
    }
    let mut message = said.join(", ");
    for (activity, e) in &failed {
        message += &format!("; {} not read ({})", names(*activity).1, e.message);
    }
    if input.to > now - BEHIND {
        let until = (now - BEHIND).date();
        message += &format!("; the data is about four days behind, so what is after {until} can be missing");
    }
    message += "; only ships that send AIS";
    ctx.progress(100.0, &message).await?;
    Ok(RunSummary {
        message,
        results: i64::try_from(results).unwrap_or(i64::MAX),
        evidence: search.evidence,
        tool_version: None,
    })
}

#[async_trait]
impl Adapter for GeoGfw {
    type Input = GfwInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: GfwInput) -> Result<RunSummary, AdapterError> {
        tokio::select! {
            done = search(ctx, &input, utcnow()) => done,
            () = ctx.cancelled().wait() => Err(cancelled()),
        }
    }
}
