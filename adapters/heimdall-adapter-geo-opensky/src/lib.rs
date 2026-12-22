//! `geo_opensky` (GEO-008, card W3.3): where one aircraft was in the last 30 days, from the OpenSky
//! Network, for a time or a place the collector (GEO-001) has no positions of.
//!
//! It lists the aircraft's flights in the window, then asks for the track of the newest ones. OpenSky
//! processes flights at night, so for today it asks for the track at the end of the window instead.
//! Each answer is evidence and each flight a run result. Nothing goes to the graph, and nothing into
//! the collector's own series: these are sparse waypoints, not positions as received.
//!
//! The adapter was built in Rust; there is no Python reference.

pub mod api;
pub mod flight;
pub mod input;

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, pystr};
use heimdall_core::timeutil::utcnow;
use heimdall_geoint_types::lax;
use serde_json::{Value, json};
use time::OffsetDateTime;

use api::{API, Answer, Client, Tokens};
pub use flight::{FlightTrack, TrackPoint};
use flight::{midway, overlap, parse_flights, parse_track, todays_moment, unprocessed_from, windows};
pub use input::OpenskyInput;

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_opensky's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoOpensky {
    GeoOpensky::default()
}

/// The adapter, with the token its runs share.
#[derive(Debug, Clone, Default)]
pub struct GeoOpensky {
    tokens: Arc<Tokens>,
}

fn config_text(ctx: &dyn RunContext, key: &str) -> String {
    ctx.config().get(key).and_then(Value::as_str).map(pystr::strip).unwrap_or_default().to_owned()
}

/// The operator's API client, or what is missing.
fn client(ctx: &dyn RunContext) -> Result<Client, AdapterError> {
    let max_bytes = ctx.config().get("max_bytes").and_then(|v| lax::int(v).ok());
    let client = Client {
        api_url: config_text(ctx, "api_url"),
        token_url: config_text(ctx, "token_url"),
        id: config_text(ctx, "client_id"),
        secret: config_text(ctx, "client_secret"),
        max_bytes: max_bytes
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| AdapterError::not_configured("geo_opensky: config max_bytes is not a size"))?,
    };
    if client.id.is_empty() || client.secret.is_empty() {
        return Err(AdapterError::not_configured(
            "flight history needs a free OpenSky account: set HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_ID and \
             HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_SECRET",
        ));
    }
    Ok(client)
}

/// Keeps an answer as evidence; returns its hash.
async fn keep(ctx: &dyn RunContext, answer: Answer, name: String) -> Result<String, AdapterError> {
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        source_url: Some(answer.url),
        original_name: Some(name),
        transform: json!({"op": "opensky", "method": "GET", "credit": "The OpenSky Network, https://opensky-network.org"})
            .as_object()
            .cloned(),
        ..CaptureOptions::default()
    };
    Ok(ctx.capture(answer.body.into(), options).await?.sha256.to_string())
}

/// What a run has found so far.
#[derive(Default)]
struct Found {
    flights: Vec<FlightTrack>,
    evidence: i64,
    /// Flights whose track wasn't asked for.
    skipped: usize,
}

impl GeoOpensky {
    async fn flights(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        input: &OpenskyInput,
        now: OffsetDateTime,
        found: &mut Found,
    ) -> Result<(), AdapterError> {
        let windows = windows(input.from, input.to, now);
        for (n, (begin, end)) in windows.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // at most 31
            let share = n as f64 / windows.len() as f64;
            ctx.progress(50.0 * share, "listing flights").await?;
            let query =
                [("icao24", input.icao24.clone()), ("begin", begin.to_string()), ("end", end.to_string())];
            let Some((answer, data)) = self.tokens.get(ctx, client, "flights/aircraft", &query).await? else {
                continue;
            };
            let sha256 = keep(ctx, answer, format!("opensky_flights_{}_{begin}.json", input.icao24)).await?;
            found.evidence += 1;
            let (from, to) = (input.from.unix_timestamp(), input.to.unix_timestamp());
            let listed = parse_flights(&data, &input.icao24, from, to, &sha256)
                .ok_or_else(|| AdapterError::parse_error(format!("{API}: not a list of flights")))?;
            // The windows overlap, so most flights are listed twice.
            for flight in listed {
                if !found.flights.iter().any(|f| f.span.0 == flight.span.0) {
                    found.flights.push(flight);
                }
            }
        }
        found.flights.sort_by_key(|f| std::cmp::Reverse(f.span));
        Ok(())
    }

    async fn track(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        icao24: &str,
        at: i64,
        found: &mut Found,
    ) -> Result<Option<FlightTrack>, AdapterError> {
        let query = [("icao24", icao24.to_owned()), ("time", at.to_string())];
        let Some((answer, data)) = self.tokens.get(ctx, client, "tracks/all", &query).await? else {
            return Ok(None);
        };
        let sha256 = keep(ctx, answer, format!("opensky_track_{icao24}_{at}.json")).await?;
        found.evidence += 1;
        parse_track(&data, icao24, &sha256)
            .map(Some)
            .ok_or_else(|| AdapterError::parse_error(format!("{API}: not a track")))
    }

    async fn tracks(
        &self,
        ctx: &dyn RunContext,
        client: &Client,
        input: &OpenskyInput,
        now: OffsetDateTime,
        found: &mut Found,
    ) -> Result<(), AdapterError> {
        let mut left = input.max_tracks;
        if input.to >= unprocessed_from(now) {
            ctx.progress(50.0, "asking for today's track").await?;
            left -= 1;
            let at = todays_moment(input.to, now);
            let today = self.track(ctx, client, &input.icao24, at, found).await?;
            let window = (input.from.unix_timestamp(), input.to.unix_timestamp());
            if let Some(track) = today.filter(|t| overlap(t.span, window)) {
                match found.flights.iter_mut().find(|f| overlap(f.span, track.span)) {
                    Some(flight) => (flight.points, flight.track_sha256) = (track.points, track.track_sha256),
                    None => found.flights.insert(0, track),
                }
            }
        }
        for n in 0..found.flights.len() {
            if found.flights[n].track_sha256.is_some() {
                continue;
            }
            if left == 0 {
                found.skipped += 1;
                continue;
            }
            left -= 1;
            #[allow(clippy::cast_precision_loss)] // a month of flights
            let share = n as f64 / found.flights.len() as f64;
            ctx.progress(50.0 + 50.0 * share, "asking for tracks").await?;
            let at = midway(found.flights[n].span);
            if let Some(track) = self.track(ctx, client, &input.icao24, at, found).await? {
                (found.flights[n].points, found.flights[n].track_sha256) = (track.points, track.track_sha256);
            }
        }
        Ok(())
    }
}

#[async_trait]
impl Adapter for GeoOpensky {
    type Input = OpenskyInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: OpenskyInput) -> Result<RunSummary, AdapterError> {
        let client = client(ctx)?;
        let now = utcnow();
        let mut found = Found::default();
        let mut outcome = self.flights(ctx, &client, &input, now, &mut found).await;
        if outcome.is_ok() {
            outcome = self.tracks(ctx, &client, &input, now, &mut found).await;
        }
        match outcome {
            // A retry asks for everything again, and flights given now would be listed twice.
            Err(e) if e.retryable() || heimdall_adapter_sdk::is_cancelled(&e) => return Err(e),
            _ => {}
        }
        for flight in &found.flights {
            emit_result(ctx, flight).await?;
        }
        outcome?;
        let with_track = found.flights.iter().filter(|f| !f.points.is_empty()).count();
        let mut message = match found.flights.len() {
            0 => format!("OpenSky has no flight of {} in this window", input.icao24),
            1 => format!("1 flight of {}, {with_track} with a track", input.icao24),
            n => format!("{n} flights of {}, {with_track} with a track", input.icao24),
        };
        if found.skipped > 0 {
            message += &format!("; not asked for the track of {} older", found.skipped);
        }
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary {
            message,
            results: i64::try_from(found.flights.len()).unwrap_or(i64::MAX),
            evidence: found.evidence,
            tool_version: None,
        })
    }
}
