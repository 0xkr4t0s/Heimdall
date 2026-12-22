//! Hourly weather from Open-Meteo's archive, and which hours fit what a picture shows.
//!
//! The archive is a model's reconstruction on a grid of 9 to 25 km, not a measurement at the place, so
//! the rules here are lenient: an hour is ruled out only when neither it nor the hours next to it fit,
//! and an hour without data never is.

use std::time::Duration;

use heimdall_adapter_sdk::{
    AdapterError, CaptureOptions, HttpError, RunContext, cancelled, check_public_url,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::span::{Span, day, intersect, normalise};

const HOUR: i64 = 3600;
pub const DAY: i64 = 86_400;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// The first day the archive has: 1940-01-01.
pub const ARCHIVE_START: i64 = -946_771_200;
/// The credit the data's licence (CC BY 4.0) asks for.
pub const ATTRIBUTION: &str = "Weather data by Open-Meteo.com (CC BY 4.0)";

/// What is asked for, with the unit each is read in.
const VARIABLES: [(&str, &str); 8] = [
    ("cloud_cover", "%"),
    ("cloud_cover_low", "%"),
    ("cloud_cover_mid", "%"),
    ("precipitation", "mm"),
    ("rain", "mm"),
    ("snowfall", "cm"),
    ("snow_depth", "m"),
    ("temperature_2m", "°C"),
];

// ---------- what a picture shows ----------

/// The sky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sky {
    Clear,
    PartlyCloudy,
    Overcast,
}

/// What is falling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Falling {
    None,
    Rain,
    Snow,
}

/// The ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ground {
    Dry,
    Wet,
    Snow,
}

/// The weather a picture shows; what it doesn't show is left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    #[serde(default)]
    pub sky: Option<Sky>,
    #[serde(default)]
    pub precipitation: Option<Falling>,
    #[serde(default)]
    pub ground: Option<Ground>,
    /// The sun casts shadows.
    #[serde(default)]
    pub sun_out: bool,
}

impl Seen {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The JSON Schema of the job input's field.
    pub fn json_schema() -> Value {
        let one_of = |values: [&str; 3], title: &str, description: &str| {
            json!({
                "anyOf": [{"enum": values, "type": "string"}, {"type": "null"}],
                "default": null,
                "description": description,
                "title": title,
            })
        };
        json!({
            "additionalProperties": false,
            "properties": {
                "sky": one_of(["clear", "partly_cloudy", "overcast"], "Sky", "The sky in the picture"),
                "precipitation": one_of(["none", "rain", "snow"], "Falling", "What is falling"),
                "ground": one_of(["dry", "wet", "snow"], "Ground", "The ground"),
                "sun_out": {
                    "default": false,
                    "description": "Things cast shadows, so the sun is out",
                    "title": "Sun out",
                    "type": "boolean",
                },
            },
            "title": "Seen",
            "type": "object",
        })
    }
}

// ---------- the archive's answer ----------

/// The weather from `start` on, one entry an hour. A slot `i` is the hour that begins at
/// `start + i` hours: clouds, snow on the ground and temperature are as at its beginning, what fell is
/// the hour's sum.
#[derive(Debug, Clone, PartialEq)]
pub struct Hourly {
    pub start: i64,
    /// The middle of the grid cell the values are for.
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: Option<f64>,
    slots: Vec<Slot>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Slot {
    cloud: Option<f64>,
    /// The thicker of low and middle clouds: high ones let shadows through.
    cloud_below: Option<f64>,
    precipitation: Option<f64>,
    rain: Option<f64>,
    snowfall: Option<f64>,
    snow_depth: Option<f64>,
    temperature: Option<f64>,
}

impl Slot {
    fn is_unknown(&self) -> bool {
        self.cloud.is_none() && self.precipitation.is_none()
    }
}

fn unreadable(what: &str) -> AdapterError {
    AdapterError::parse_error(format!("Open-Meteo: {what}"))
}

impl Hourly {
    /// Reads an answer to [`request`].
    pub fn parse(body: &[u8]) -> Result<Self, AdapterError> {
        let answer: Value = serde_json::from_slice(body).map_err(|_| unreadable("the answer is not JSON"))?;
        let number = |key: &str| answer.get(key).and_then(Value::as_f64);
        let hourly = answer.get("hourly").ok_or_else(|| unreadable("the answer has no hourly values"))?;
        let times: Vec<i64> = hourly
            .get("time")
            .and_then(Value::as_array)
            .and_then(|list| list.iter().map(Value::as_i64).collect())
            .ok_or_else(|| unreadable("the hours are not Unix times"))?;
        let Some(&start) = times.first() else { return Err(unreadable("the answer has no hours")) };
        if times.windows(2).any(|w| w[1] - w[0] != HOUR) {
            return Err(unreadable("the hours have gaps"));
        }
        let mut columns = Vec::with_capacity(VARIABLES.len());
        for (name, unit) in VARIABLES {
            let given = answer.pointer(&format!("/hourly_units/{name}")).and_then(Value::as_str);
            // A variable the model lacks can come without a unit, and with no values.
            if given.is_some_and(|given| given != unit && given != "undefined") {
                return Err(unreadable(&format!(
                    "{name} is in {}, not in {unit}",
                    given.unwrap_or_default()
                )));
            }
            let values = hourly.get(name).and_then(Value::as_array);
            let values = values.filter(|v| v.len() == times.len());
            let values = values.ok_or_else(|| unreadable(&format!("{name} doesn't cover the hours")))?;
            columns.push(values.iter().map(Value::as_f64).collect::<Vec<_>>());
        }
        let at = |column: usize, i: usize| columns[column].get(i).copied().flatten();
        let slots = (0..times.len())
            .map(|i| Slot {
                cloud: at(0, i),
                cloud_below: match (at(1, i), at(2, i)) {
                    (Some(low), Some(mid)) => Some(low.max(mid)),
                    (one, other) => one.or(other),
                },
                // The archive gives the sum of the hour before.
                precipitation: at(3, i + 1),
                rain: at(4, i + 1),
                snowfall: at(5, i + 1),
                snow_depth: at(6, i),
                temperature: at(7, i),
            })
            .collect();
        Ok(Self {
            start,
            latitude: number("latitude").ok_or_else(|| unreadable("the answer has no latitude"))?,
            longitude: number("longitude").ok_or_else(|| unreadable("the answer has no longitude"))?,
            elevation_m: number("elevation"),
            slots,
        })
    }

    fn slot(&self, i: i64) -> Option<&Slot> {
        usize::try_from(i).ok().and_then(|i| self.slots.get(i))
    }

    /// Each value of the hours `from..=to` that is known.
    fn known(&self, from: i64, to: i64, value: impl Fn(&Slot) -> Option<f64>) -> impl Iterator<Item = f64> {
        (from..=to).filter_map(move |i| self.slot(i).and_then(&value))
    }

    /// Whether some hour from the one before `i` to the one after passes `test`; an hour whose value is
    /// unknown does.
    fn near(&self, i: i64, value: impl Fn(&Slot) -> Option<f64>, test: impl Fn(f64) -> bool) -> bool {
        (i - 1..=i + 1).any(|n| self.slot(n).and_then(&value).is_none_or(&test))
    }

    /// Whether the hour can look as `seen` says. Each part is held against the hour and the ones next
    /// to it on its own.
    fn fits(&self, i: i64, seen: &Seen) -> bool {
        let sky = seen.sky.is_none_or(|sky| match sky {
            Sky::Clear => self.near(i, |s| s.cloud_below, |c| c <= CLEAR_MOST),
            Sky::PartlyCloudy => {
                self.near(i, |s| s.cloud, |c| c >= PARTLY_LEAST)
                    && self.near(i, |s| s.cloud_below, |c| c <= PARTLY_MOST)
            }
            Sky::Overcast => self.near(i, |s| s.cloud, |c| c >= OVERCAST_LEAST),
        });
        let falling = seen.precipitation.is_none_or(|falling| match falling {
            Falling::None => self.near(i, |s| s.precipitation, |p| p <= DRY_HOUR_MM),
            Falling::Rain => self.near(i, |s| s.rain, |r| r >= FALLING_LEAST),
            Falling::Snow => self.near(i, |s| s.snowfall, |s| s >= FALLING_LEAST),
        });
        let ground = seen.ground.is_none_or(|ground| match ground {
            Ground::Dry => {
                self.near(i, |s| s.snow_depth, |d| d <= PATCHY_SNOW_M)
                    && self.known(i - 3, i, |s| s.precipitation).sum::<f64>() <= DRY_GROUND_MM
            }
            Ground::Wet => {
                let hours = i - 6..=i;
                hours.clone().any(|n| self.slot(n).is_none_or(|s| s.precipitation.is_none()))
                    || self.known(*hours.start(), i + 1, |s| s.precipitation).sum::<f64>() >= WET_GROUND_MM
                    || self.near(i, |s| s.snow_depth, |d| d >= SNOW_LEAST_M)
            }
            Ground::Snow => {
                self.near(i, |s| s.snow_depth, |d| d >= SNOW_LEAST_M)
                    || self.known(i - 24, i + 1, |s| s.snowfall).sum::<f64>() >= FALLING_LEAST
            }
        });
        let sun = !seen.sun_out || self.near(i, |s| s.cloud_below, |c| c <= SUN_OUT_MOST);
        sky && falling && ground && sun
    }

    /// The parts of `within` (bounded spans) whose hours can look as `seen` says, and how the hours
    /// they touch came out. Time the archive doesn't cover stays in.
    pub fn check(&self, seen: &Seen, within: &[Span]) -> Checked {
        let mut fitting = Vec::new();
        let mut hours = Hours::default();
        let mut last = i64::MIN;
        for span in within {
            let (Some(from), Some(to)) = (span.from, span.to) else { continue };
            let slot = |at: i64| (at - self.start).div_euclid(HOUR);
            for i in slot(from).max(last.saturating_add(1))..=slot(to) {
                last = i;
                hours.checked += 1;
                if self.slot(i).is_none_or(Slot::is_unknown) {
                    hours.without_data += 1;
                }
                if self.fits(i, seen) {
                    let begins = self.start + i * HOUR;
                    fitting.push(Span::new(begins, begins + HOUR));
                } else {
                    hours.ruled_out += 1;
                }
            }
        }
        Checked { left: intersect(within, &normalise(fitting)), hours }
    }

    /// The days from `from` to `to` (moments), one summary each.
    pub fn days(&self, from: i64, to: i64) -> Vec<Day> {
        let first = from.div_euclid(DAY) * DAY;
        let mut out = Vec::new();
        for midnight in (first..=to).step_by(DAY.unsigned_abs() as usize) {
            let i = (midnight - self.start).div_euclid(HOUR);
            let all = |value: fn(&Slot) -> Option<f64>| self.known(i, i + 23, value).collect::<Vec<_>>();
            let (cloud, rain, snow) = (all(|s| s.cloud), all(|s| s.precipitation), all(|s| s.snowfall));
            let (depth, temperature) = (all(|s| s.snow_depth), all(|s| s.temperature));
            let sum = |list: &[f64]| (!list.is_empty()).then(|| tenth(list.iter().sum()));
            #[allow(clippy::cast_precision_loss)] // at most 24
            let mean = (!cloud.is_empty()).then(|| (cloud.iter().sum::<f64>() / cloud.len() as f64).round());
            out.push(Day {
                date: day(midnight),
                cloud_mean_pct: mean,
                precipitation_mm: sum(&rain),
                snowfall_cm: sum(&snow),
                snow_depth_cm: depth.iter().copied().reduce(f64::max).map(|m| tenth(m * 100.0)),
                temperature_min_c: temperature.iter().copied().reduce(f64::min),
                temperature_max_c: temperature.iter().copied().reduce(f64::max),
            });
        }
        out
    }
}

fn tenth(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

// The limits, in the archive's units. They are in docs/13 §6.6.
/// Low and middle clouds, in percent of the sky.
const CLEAR_MOST: f64 = 40.0;
const PARTLY_LEAST: f64 = 10.0;
const PARTLY_MOST: f64 = 95.0;
const OVERCAST_LEAST: f64 = 70.0;
/// Above this, low and middle clouds leave no gap for a shadow.
const SUN_OUT_MOST: f64 = 90.0;
/// Models drizzle: less than this in an hour can look dry.
const DRY_HOUR_MM: f64 = 0.5;
/// The least that counts as rain (mm) or snow (cm) in an hour.
const FALLING_LEAST: f64 = 0.1;
/// In the four hours up to the picture.
const DRY_GROUND_MM: f64 = 1.0;
/// In the hours around and the six before.
const WET_GROUND_MM: f64 = 0.2;
const SNOW_LEAST_M: f64 = 0.01;
/// The archive tends to overstate lying snow; up to this a street can be clear.
const PATCHY_SNOW_M: f64 = 0.1;

/// How the hours looked at came out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hours {
    pub checked: i64,
    pub ruled_out: i64,
    /// Kept, because the archive says nothing about them.
    pub without_data: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub left: Vec<Span>,
    pub hours: Hours,
}

/// A day's weather (UTC).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    pub date: String,
    pub cloud_mean_pct: Option<f64>,
    pub precipitation_mm: Option<f64>,
    pub snowfall_cm: Option<f64>,
    pub snow_depth_cm: Option<f64>,
    pub temperature_min_c: Option<f64>,
    pub temperature_max_c: Option<f64>,
}

// ---------- the request ----------

/// The query for the days from `from` to `to`. The place goes out rounded to a hundredth of a degree
/// (about 1 km): the grid is far coarser, and the source needn't learn the exact spot.
fn request(lat: f64, lon: f64, from: i64, to: i64) -> Vec<(String, String)> {
    let names: Vec<&str> = VARIABLES.iter().map(|(name, _)| *name).collect();
    [
        ("latitude", format!("{lat:.2}")),
        ("longitude", format!("{lon:.2}")),
        ("start_date", day(from)),
        ("end_date", day(to)),
        ("hourly", names.join(",")),
        ("timeformat", "unixtime".to_owned()),
    ]
    .map(|(k, v)| (k.to_owned(), v))
    .to_vec()
}

fn refusal(status: u16, retry_after: Option<Duration>, body: &[u8]) -> AdapterError {
    let reason = serde_json::from_slice::<Value>(body).ok();
    let reason = reason.as_ref().and_then(|v| v.get("reason")).and_then(Value::as_str).unwrap_or_default();
    let mut message = format!("Open-Meteo: HTTP {status}");
    if !reason.is_empty() {
        message = format!("{message}: {}", reason.chars().take(300).collect::<String>());
    }
    match status {
        429 => AdapterError::rate_limited(message, retry_after),
        400..=499 => AdapterError::parse_error(message),
        _ => AdapterError::source_unavailable(message),
    }
}

/// The hourly weather of the days from `from` to `to`, with the day before (for what fell earlier) and
/// the day after (for the last hour's sum) as far as the archive has them. The answer is captured as it
/// came; returns it read, and its hash. The days asked about must be between [`ARCHIVE_START`] and now.
pub async fn fetch(
    ctx: &dyn RunContext,
    (lat, lon): (f64, f64),
    from: i64,
    to: i64,
) -> Result<(Hourly, String), AdapterError> {
    let endpoint = config_text(ctx, "endpoint");
    check_public_url(endpoint)?;
    if ctx.cancelled().is_set() {
        return Err(cancelled());
    }
    let today = OffsetDateTime::now_utc().unix_timestamp();
    let query = request(lat, lon, (from - DAY).max(ARCHIVE_START), (to + DAY).min(today));
    let max_bytes = usize::try_from(config_int(ctx, "max_bytes")?).unwrap_or(usize::MAX);
    let asked: Map<String, Value> = query.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let work = async {
        let failed = |e| HttpError::Request(e).into_adapter_error("Open-Meteo");
        let mut resp = ctx
            .http()?
            .get(endpoint)
            .query(query)
            .follow_redirects(false)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.into_adapter_error("Open-Meteo"))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        let url = resp.url().to_string();
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(failed)? {
            body.extend_from_slice(&chunk);
            if body.len() > max_bytes {
                return Err(unreadable(&format!("the answer is bigger than {max_bytes} bytes")));
            }
        }
        if status == 200 { Ok((url, body)) } else { Err(refusal(status, retry_after, &body)) }
    };
    let (url, body) = tokio::select! {
        answer = work => answer?,
        () = ctx.cancelled().wait() => return Err(cancelled()),
    };
    let hourly = Hourly::parse(&body)?;
    let mut transform = asked;
    transform.insert("op".to_owned(), json!("open_meteo_archive"));
    transform.insert("attribution".to_owned(), json!(ATTRIBUTION));
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        origin: Some("api".to_owned()),
        source_url: Some(url),
        original_name: Some(format!("weather_{}_{}.json", day(from), day(to))),
        transform: Some(transform),
        ..CaptureOptions::default()
    };
    let sha256 = ctx.capture(body.into(), options).await?.sha256.to_string();
    Ok((hourly, sha256))
}

fn config_text<'a>(ctx: &'a dyn RunContext, key: &str) -> &'a str {
    ctx.config().get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

/// A config value as a whole number (an environment override arrives as text).
pub fn config_int(ctx: &dyn RunContext, key: &str) -> Result<i64, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_i64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .filter(|n| *n > 0)
        .ok_or_else(|| AdapterError::not_configured(format!("{key} is not a whole number above 0")))
}
