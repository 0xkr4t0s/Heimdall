//! Card W1.3 (GEO-025): two adapters over Open-Meteo's weather archive.
//!
//! - [`GeoWeather`] (`geo_weather`): the weather at a place on past days, and the hours that fit what
//!   a picture shows. The geolocation agent may call it.
//! - [`GeoChronolocate`] (`geo_chronolocate`): when a picture at a confirmed place was taken, from the
//!   case's time claims, the shadows and the weather together. It writes the answer to the location's
//!   `HdGeolocation`, so it is not one of the agent's tools: the operator starts it.
//!
//! The rules are in docs/13 §6.6. Only a place rounded to about a kilometre and a range of days leave
//! the platform.

pub mod chronolocate;
pub mod input;
pub mod span;
pub mod sun;
pub mod weather;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub use chronolocate::{Chronolocation, GeoChronolocate};
pub use input::WeatherInput;
use span::Span;
use weather::{ATTRIBUTION, DAY, Day, Hours, Seen, config_int, fetch};

/// The manifest of `geo_weather`.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_weather's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoWeather {
    GeoWeather
}

/// Listed in the result, so that one result stays small enough for the agent (13 §4.2). The whole
/// answer is evidence.
const DAYS_LISTED: usize = 14;
const WINDOWS_LISTED: usize = 20;

/// The result of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherHistory {
    pub latitude: f64,
    pub longitude: f64,
    /// The middle of the model's grid cell the weather is for.
    pub grid_latitude: f64,
    pub grid_longitude: f64,
    pub elevation_m: Option<f64>,
    pub date_from: String,
    pub date_to: String,
    /// The first days of the range or, with `seen`, of those with an hour that fits.
    pub days: Vec<Day>,
    pub days_total: usize,
    pub seen: Option<Seen>,
    /// With `seen`: when the weather was like that, in UTC.
    pub windows: Vec<Span>,
    pub windows_total: usize,
    pub hours: Hours,
    pub evidence_sha256: String,
    pub attribution: String,
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoWeather;

#[async_trait]
impl Adapter for GeoWeather {
    type Input = WeatherInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: WeatherInput) -> Result<RunSummary, AdapterError> {
        let (from, to) = input.span().ok_or_else(|| AdapterError::invalid_input("the days can't be read"))?;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if from > now {
            return Err(AdapterError::invalid_input("the days are in the future"));
        }
        let to = to.min(now);
        let max_days = config_int(ctx, "max_days")?;
        if (to - from) / DAY >= max_days {
            return Err(AdapterError::invalid_input(format!("ask for at most {max_days} days at a time")));
        }
        ctx.progress(10.0, "asking Open-Meteo").await?;
        let (hourly, sha256) = fetch(ctx, (input.latitude, input.longitude), from, to).await?;

        let seen = input.seen.filter(|s| !s.is_empty());
        let checked = hourly.check(&seen.unwrap_or_default(), &[Span::new(from, to)]);
        let mut days = hourly.days(from, to);
        let days_asked = days.len();
        let mut windows = Vec::new();
        if seen.is_some() {
            windows = checked.left;
            let fits = |date: &str| {
                windows.iter().any(|w| {
                    let of = |at: Option<i64>| at.map(span::day).unwrap_or_default();
                    // A window that ends at midnight doesn't reach into the day that begins then.
                    of(w.from).as_str() <= date && date <= of(w.to.map(|t| t - 1)).as_str()
                })
            };
            days.retain(|d| fits(&d.date));
        }
        let message = match seen {
            None => format!("Weather for {days_asked} days"),
            Some(_) if windows.is_empty() => format!("No hour in {days_asked} days fits"),
            Some(_) => format!("{} of {days_asked} days have hours that fit", days.len()),
        };
        let result = WeatherHistory {
            latitude: input.latitude,
            longitude: input.longitude,
            grid_latitude: hourly.latitude,
            grid_longitude: hourly.longitude,
            elevation_m: hourly.elevation_m,
            date_from: input.date_from,
            date_to: span::day(to),
            days_total: days.len(),
            days: days.into_iter().take(DAYS_LISTED).collect(),
            seen,
            windows_total: windows.len(),
            windows: windows.into_iter().take(WINDOWS_LISTED).collect(),
            hours: checked.hours,
            evidence_sha256: sha256,
            attribution: ATTRIBUTION.to_owned(),
        };
        emit_result(ctx, &result).await?;
        Ok(RunSummary { message, results: 1, evidence: 1, tool_version: None })
    }
}
