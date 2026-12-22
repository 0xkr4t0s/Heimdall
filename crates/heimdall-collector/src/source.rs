//! The three ADS-B services (11-data-sources, Flights): what each is asked and how often. They run the
//! same software and answer alike; the paths and the limits differ.
//!
//! They are entries of a table and not adapter crates, because no job runs them (ADR-0053). The rules
//! for adapters hold all the same: requests leave through `heimdall-egress`, and every one takes a
//! token from the source's bucket in Redis first.

use std::time::Duration;

use heimdall_core::config::{CollectorSettings, FlightSource};
use heimdall_core::{AdapterError, Secret};
use heimdall_egress::{DEFAULT_USER_AGENT, RateLimit};
use reqwest::Client;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT};
use time::OffsetDateTime;

use crate::adsb::{Sighting, parse};
use crate::area::Circle;
use crate::store::IdType;

const TIMEOUT: Duration = Duration::from_secs(20);
/// All aircraft within 250 nautical miles of a busy place are about 1 MB.
const MAX_BYTES: usize = 20_000_000;
/// Aircraft asked for by name in one request. The services take 1,000; the URL stays short this way.
pub const MAX_IDENTIFIERS: usize = 100;

/// What a service is asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Query {
    /// Every aircraft in a circle.
    Circle(Circle),
    /// Aircraft by one kind of identifier, at most [`MAX_IDENTIFIERS`].
    Aircraft(IdType, Vec<String>),
}

/// A service and where it is reached.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub source: FlightSource,
    pub base_url: String,
}

/// The page that says who is behind the data, for the credit adsb.fi and adsb.lol ask for.
pub fn home_page(source: FlightSource) -> &'static str {
    match source {
        FlightSource::AdsbLol => "https://www.adsb.lol",
        FlightSource::AirplanesLive => "https://airplanes.live",
        FlightSource::AdsbFi => "https://adsb.fi",
    }
}

/// The key a source is sent, when the operator has set one.
pub fn api_key(source: FlightSource, settings: &CollectorSettings) -> Option<&Secret> {
    match source {
        FlightSource::AdsbLol => settings.adsblol_api_key.as_ref(),
        FlightSource::AirplanesLive => settings.airplaneslive_api_key.as_ref(),
        FlightSource::AdsbFi => None,
    }
    .filter(|key| !key.is_empty())
}

/// Why a source can't be asked at all with these settings, if so.
pub fn not_usable(source: FlightSource, settings: &CollectorSettings) -> Option<AdapterError> {
    let missing = source == FlightSource::AirplanesLive && api_key(source, settings).is_none();
    missing.then(|| {
        AdapterError::not_configured(format!(
            "{}: needs an API key (HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY)",
            source.as_str()
        ))
    })
}

/// A source's rate limit, shared by whatever asks it (NFR-005).
pub fn rate_limit(source: FlightSource, settings: &CollectorSettings) -> RateLimit {
    match source {
        FlightSource::AdsbLol => daily(settings.adsblol_requests_per_day),
        FlightSource::AirplanesLive => daily(settings.airplaneslive_requests_per_day),
        // One a second. A little less, because two requests can arrive closer together than they left.
        FlightSource::AdsbFi => RateLimit::new(1.0, 1.1),
    }
}

/// A quota for a day. The burst comes out of it, so no 24 hours hold more than the quota.
fn daily(quota: u32) -> RateLimit {
    let burst = (quota / 25).max(1);
    RateLimit { rate: f64::from(quota - burst), per_seconds: 86_400.0, burst }
}

/// How long a 429 asks us to wait. adsb.lol says it in `Retry-After` or, when the day's quota is
/// spent, only as the seconds until the quota starts again.
fn wait_asked(headers: &HeaderMap) -> Option<Duration> {
    let seconds = |name| headers.get(name)?.to_str().ok()?.trim().parse().ok();
    seconds(RETRY_AFTER.as_str()).or_else(|| seconds("x-ratelimit-reset")).map(Duration::from_secs)
}

impl Endpoint {
    pub fn public(source: FlightSource) -> Self {
        let base_url = match source {
            FlightSource::AdsbLol => "https://api.adsb.lol",
            FlightSource::AirplanesLive => "https://api.airplanes.live",
            FlightSource::AdsbFi => "https://opendata.adsb.fi/api",
        };
        Self { source, base_url: base_url.to_owned() }
    }

    pub fn url(&self, query: &Query) -> String {
        let path = match query {
            Query::Circle(Circle { lat, lon, radius_nm }) => match self.source {
                // Its `/v2/lat/...` answers in another format and is deprecated.
                FlightSource::AdsbFi => format!("v3/lat/{lat:.4}/lon/{lon:.4}/dist/{radius_nm}"),
                _ => format!("v2/point/{lat:.4}/{lon:.4}/{radius_nm}"),
            },
            Query::Aircraft(id_type, identifiers) => {
                let by = match (id_type, self.source) {
                    (IdType::Icao24, FlightSource::AdsbFi) => "icao",
                    (IdType::Icao24, _) => "hex",
                    (IdType::Registration, FlightSource::AdsbFi) => "registration",
                    (IdType::Registration, _) => "reg",
                    (IdType::Callsign, _) => "callsign",
                };
                format!("v2/{by}/{}", identifiers.join(","))
            }
        };
        format!("{}/{path}", self.base_url)
    }

    /// Asks the service. The caller has taken a token of [`rate_limit`] and found the [`api_key`].
    pub async fn ask(
        &self,
        client: &Client,
        api_key: Option<&Secret>,
        query: &Query,
    ) -> Result<Vec<Sighting>, AdapterError> {
        let name = self.source.as_str();
        let mut request = client
            .get(self.url(query))
            .timeout(TIMEOUT)
            .header(USER_AGENT, DEFAULT_USER_AGENT)
            .header(ACCEPT, "application/json");
        if let Some(key) = api_key {
            let mut key = HeaderValue::from_str(key.expose())
                .map_err(|_| AdapterError::not_configured(format!("{name}: the API key is not usable")))?;
            key.set_sensitive(true);
            request = request.header("x-api-key", key);
        }
        // reqwest's own text can hold the URL, and with it the aircraft watched.
        let failed = |e: reqwest::Error| {
            if e.is_timeout() {
                AdapterError::timeout(format!("{name}: no answer in {} s", TIMEOUT.as_secs()))
            } else {
                AdapterError::source_unavailable(format!("{name}: the connection failed"))
            }
        };
        let mut response = request.send().await.map_err(failed)?;
        let status = response.status().as_u16();
        let message = format!("{name}: HTTP {status}");
        match status {
            200 => {}
            429 => return Err(AdapterError::rate_limited(message, wait_asked(response.headers()))),
            401 | 403 => return Err(AdapterError::blocked(message)),
            _ => return Err(AdapterError::source_unavailable(message)),
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BYTES {
                return Err(AdapterError::parse_error(format!(
                    "{name}: answer bigger than {MAX_BYTES} bytes"
                )));
            }
        }
        parse(name, &body, OffsetDateTime::now_utc())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo001_each_source_is_asked_its_own_way() {
        let circle = Query::Circle(Circle { lat: 52.0, lon: -4.123456, radius_nm: 40 });
        let hex = Query::Aircraft(IdType::Icao24, vec!["4ca87c".to_owned(), "3c66b0".to_owned()]);
        let registration = Query::Aircraft(IdType::Registration, vec!["G-KELS".to_owned()]);
        let urls = |source| [&circle, &hex, &registration].map(|q| Endpoint::public(source).url(q));
        assert_eq!(
            urls(FlightSource::AdsbLol),
            [
                "https://api.adsb.lol/v2/point/52.0000/-4.1235/40",
                "https://api.adsb.lol/v2/hex/4ca87c,3c66b0",
                "https://api.adsb.lol/v2/reg/G-KELS"
            ]
        );
        assert_eq!(
            urls(FlightSource::AdsbFi),
            [
                "https://opendata.adsb.fi/api/v3/lat/52.0000/lon/-4.1235/dist/40",
                "https://opendata.adsb.fi/api/v2/icao/4ca87c,3c66b0",
                "https://opendata.adsb.fi/api/v2/registration/G-KELS"
            ]
        );
        assert_eq!(
            urls(FlightSource::AirplanesLive)[0],
            "https://api.airplanes.live/v2/point/52.0000/-4.1235/40"
        );
    }

    #[test]
    fn nfr005_no_day_holds_more_requests_than_the_quota() {
        for quota in [2, 500, 1000, 360_000] {
            let settings = CollectorSettings {
                adsblol_requests_per_day: quota,
                airplaneslive_requests_per_day: quota,
                ..CollectorSettings::default()
            };
            for source in [FlightSource::AdsbLol, FlightSource::AirplanesLive] {
                let limit = rate_limit(source, &settings);
                let in_a_day = f64::from(limit.burst) + limit.tokens_per_second() * 86_400.0;
                assert!((in_a_day - f64::from(quota)).abs() < 1e-6, "{source:?} {quota}: {in_a_day}");
            }
        }
        assert!(rate_limit(FlightSource::AdsbFi, &CollectorSettings::default()).tokens_per_second() < 1.0);
    }

    #[test]
    fn nfr005_a_spent_quota_says_when_it_starts_again() {
        let headers = |pairs: &[(&'static str, &'static str)]| {
            pairs.iter().map(|(k, v)| ((*k).parse().unwrap(), HeaderValue::from_static(v))).collect()
        };
        let seconds = |pairs| wait_asked(&headers(pairs)).map(|wait| wait.as_secs());
        assert_eq!(seconds(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "61438")]), Some(61_438));
        assert_eq!(seconds(&[("x-ratelimit-reset", "61438"), ("retry-after", "30")]), Some(30));
        assert_eq!(seconds(&[("retry-after", "Wed, 23 Dec 2026 00:00:00 GMT")]), None);
        assert_eq!(seconds(&[]), None);
    }
}
