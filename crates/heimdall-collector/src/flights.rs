//! Flight tracking: rounds over the active areas and watched aircraft, each answered by the first
//! source that can (GEO-001).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use heimdall_core::config::{CollectorSettings, FlightSource, Settings};
use heimdall_core::timeutil::utcnow;
use heimdall_core::{AdapterError, ErrorClass};
use heimdall_egress::{ROUTE_CHECK_TIMEOUT, RateLimiter, build_sdk_http_client, ensure_route_up, route_for};
use heimdall_graph::routes::output::opt_time;
use heimdall_store::Database;
use redis::AsyncCommands;
use redis::aio::ConnectionLike;
use reqwest::Client;
use serde::Serialize;
use time::OffsetDateTime;
use tokio::time::Instant;

use crate::adsb::Sighting;
use crate::process::CollectorError;
use crate::source::{Endpoint, MAX_IDENTIFIERS, Query, api_key, home_page, not_usable, rate_limit};
use crate::store::{self, IdType, Targets};
use crate::thin::Known;

/// Where the state of the sources is kept for `GET /geo/collector`.
pub const STATUS_KEY: &str = "collector:flights";
const STATUS_TTL_S: u64 = 86_400;

/// A question waits this long for a source that is only out of tokens.
const MAX_WAIT: Duration = Duration::from_secs(10);
/// A source that failed is left alone for this long, doubled with each failure in a row.
const REST: Duration = Duration::from_secs(30);
const MAX_REST: Duration = Duration::from_secs(300);
/// One that turned us away (HTTP 401 or 403) is asked again after this long.
const BLOCKED_REST: Duration = Duration::from_secs(3600);
/// The longest wait a source asks for that is followed.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(86_400);
/// The proxy and the client are set up for this long at most, so a stuck connection can't last.
const CLIENT_LIFE: Duration = Duration::from_secs(600);

/// How a source is doing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceStatus {
    pub name: &'static str,
    /// Its home page, to credit it with.
    pub url: &'static str,
    #[serde(serialize_with = "opt_time")]
    pub last_ok: Option<OffsetDateTime>,
    /// The last failure, kept until an answer comes.
    pub error_class: Option<&'static str>,
    pub error: Option<String>,
    /// It isn't asked before this.
    #[serde(serialize_with = "opt_time")]
    pub resting_until: Option<OffsetDateTime>,
}

struct Source {
    endpoint: Endpoint,
    status: SourceStatus,
    /// Without what it needs from the settings it is never asked, and its status says so.
    usable: bool,
    failures: u32,
    rest_until: Option<Instant>,
}

/// How long a source rests after its `failures`th failure in a row. `jitter` is from 0 to 1.
pub fn rest_after(error: &AdapterError, failures: u32, jitter: f64) -> Duration {
    backoff(REST, error, failures, jitter)
}

/// The same, with a first rest of `first`.
pub(crate) fn backoff(first: Duration, error: &AdapterError, failures: u32, jitter: f64) -> Duration {
    let backoff = first.saturating_mul(1 << failures.saturating_sub(1).min(10)).min(MAX_REST);
    let rest = match error.class {
        ErrorClass::Blocked => BLOCKED_REST,
        ErrorClass::RateLimited => error.retry_after.unwrap_or_default().min(MAX_RETRY_AFTER).max(backoff),
        _ => backoff,
    };
    rest + rest.min(MAX_REST).mul_f64(jitter / 4.0)
}

/// What one round did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Round {
    /// Questions asked, one per area and one per hundred aircraft of a kind of identifier.
    pub questions: usize,
    pub answered: usize,
    /// Positions stored.
    pub stored: usize,
}

/// The flight tracker of the collector process. `C` is the Redis connection.
pub struct Flights<C> {
    db: Database,
    redis: C,
    settings: Arc<Settings>,
    sources: Vec<Source>,
    client: Option<(Client, Instant)>,
    known: Option<Known<String>>,
}

impl<C: ConnectionLike + Clone + Send + Sync> Flights<C> {
    pub fn new(db: Database, redis: C, settings: Arc<Settings>) -> Self {
        let endpoints = settings.collector.flight_sources.iter().copied().map(Endpoint::public).collect();
        Self::with_endpoints(db, redis, settings, endpoints)
    }

    /// The same with the sources somewhere else (tests).
    pub fn with_endpoints(db: Database, redis: C, settings: Arc<Settings>, endpoints: Vec<Endpoint>) -> Self {
        let sources = endpoints.into_iter().map(|endpoint| {
            let fault = not_usable(endpoint.source, &settings.collector);
            Source {
                usable: fault.is_none(),
                status: SourceStatus {
                    name: endpoint.source.as_str(),
                    url: home_page(endpoint.source),
                    last_ok: None,
                    error_class: fault.as_ref().map(AdapterError::error_class),
                    error: fault.map(|fault| fault.message),
                    resting_until: None,
                },
                endpoint,
                failures: 0,
                rest_until: None,
            }
        });
        let sources = sources.collect();
        Self { db, redis, settings, sources, client: None, known: None }
    }

    fn config(&self) -> &CollectorSettings {
        &self.settings.collector
    }

    /// How the sources are doing, in the order they are tried.
    pub fn status(&self) -> Vec<SourceStatus> {
        self.sources.iter().map(|s| s.status.clone()).collect()
    }

    /// Asks about everything watched once and stores what is new. Nothing is asked when nothing is
    /// watched. A question no source answers is left for the next round.
    pub async fn round(&mut self) -> Result<Round, CollectorError> {
        let targets = store::targets(&mut *self.db.acquire().await?).await?;
        let mut round = Round::default();
        if !targets.is_empty() && !self.sources.is_empty() {
            if self.known.is_none() {
                self.known = Some(Known::new(store::last_positions(&mut *self.db.acquire().await?).await?));
            }
            let client = self.client().await?;
            for (query, areas) in questions(&targets) {
                round.questions += 1;
                let Some((source, mut seen)) = self.ask(&client, &query).await? else { continue };
                round.answered += 1;
                if let Some(area) = areas {
                    // The circle is wider than the area.
                    seen.retain(|s| area.contains(s.lat, s.lon));
                }
                round.stored += self.store(source, seen).await?;
            }
        }
        let status = serde_json::to_string(&self.status()).unwrap_or_default();
        let _: () = self.redis.set_ex(STATUS_KEY, status, STATUS_TTL_S).await?;
        Ok(round)
    }

    async fn store(&mut self, source: FlightSource, seen: Vec<Sighting>) -> Result<usize, CollectorError> {
        let known = self.known.get_or_insert_default();
        // One position per aircraft, the newest: an answer that lists one twice must not fail the batch.
        let mut new: BTreeMap<String, Sighting> = BTreeMap::new();
        for s in seen.into_iter().filter(|s| known.is_new(s)) {
            if new.get(&s.icao24).is_none_or(|other| other.ts < s.ts) {
                new.insert(s.icao24.clone(), s);
            }
        }
        let new: Vec<Sighting> = new.into_values().collect();
        if new.is_empty() {
            return Ok(0);
        }
        let mut tx = self.db.begin().await?;
        store::save(&mut tx, source.as_str(), &new, self.settings.collector.sample_s).await?;
        tx.commit().await?;
        known.stored(new.iter().map(Into::into));
        known.forget(utcnow());
        Ok(new.len())
    }

    /// The client on the collector's route. Fails closed: a route that is down asks nobody.
    async fn client(&mut self) -> Result<Client, CollectorError> {
        let route = route_for(&self.settings, &self.config().route)?;
        ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
        if let Some((client, since)) = &self.client
            && since.elapsed() < CLIENT_LIFE
        {
            return Ok(client.clone());
        }
        // No redirects: none of the services needs one, and one would take the key along.
        let client = build_sdk_http_client(&route, Duration::from_secs(20))?;
        self.client = Some((client.clone(), Instant::now()));
        Ok(client)
    }

    /// The first source that answers. A source without a token, or resting after a failure, is passed
    /// over; when all of them only lack tokens, this waits a moment for one. `None` when none answered.
    async fn ask(
        &mut self,
        client: &Client,
        query: &Query,
    ) -> Result<Option<(FlightSource, Vec<Sighting>)>, CollectorError> {
        let collector = &self.settings.collector;
        let deadline = Instant::now() + MAX_WAIT;
        loop {
            let mut wait: Option<Duration> = None;
            for source in &mut self.sources {
                if !source.usable || source.rest_until.is_some_and(|until| Instant::now() < until) {
                    continue;
                }
                let name = source.endpoint.source;
                let limit = rate_limit(name, collector);
                let next = RateLimiter::new(self.redis.clone(), name.as_str(), limit).try_acquire().await?;
                if !next.is_zero() {
                    wait = Some(wait.map_or(next, |w| w.min(next)));
                    continue;
                }
                match source.endpoint.ask(client, api_key(name, collector), query).await {
                    Ok(seen) => {
                        source.succeeded();
                        return Ok(Some((name, seen)));
                    }
                    Err(error) => source.failed(&error),
                }
            }
            match wait {
                Some(wait) if Instant::now() + wait <= deadline => tokio::time::sleep(wait).await,
                _ => return Ok(None),
            }
        }
    }
}

impl Source {
    fn succeeded(&mut self) {
        if self.failures > 0 {
            tracing::info!(module = "collector", source = self.status.name, "collector.source_back");
        }
        self.failures = 0;
        self.rest_until = None;
        self.status.last_ok = Some(utcnow());
        self.status.error_class = None;
        self.status.error = None;
        self.status.resting_until = None;
    }

    fn failed(&mut self, error: &AdapterError) {
        self.failures += 1;
        let rest = rest_after(error, self.failures, rand::random());
        self.rest_until = Some(Instant::now() + rest);
        self.status.error_class = Some(error.error_class());
        self.status.error = Some(error.message.clone());
        self.status.resting_until = Some(utcnow() + rest);
        tracing::warn!(
            module = "collector",
            source = self.status.name,
            error_class = error.error_class(),
            error = %error,
            rest_s = rest.as_secs(),
            "collector.source_failed"
        );
    }
}

/// What to ask about the targets: each area on its own, watched aircraft by kind of identifier.
fn questions(targets: &Targets) -> Vec<(Query, Option<&crate::Area>)> {
    let mut questions: Vec<_> =
        targets.areas.iter().map(|area| (Query::Circle(area.circle()), Some(area))).collect();
    for id_type in IdType::ALL {
        let named: Vec<String> =
            targets.watched.iter().filter(|(t, _)| *t == id_type).map(|(_, id)| id.clone()).collect();
        questions
            .extend(named.chunks(MAX_IDENTIFIERS).map(|ids| (Query::Aircraft(id_type, ids.to_vec()), None)));
    }
    questions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo001_a_failing_source_rests_longer_each_time() {
        let down = AdapterError::source_unavailable("x");
        let rests = |failures| rest_after(&down, failures, 0.0).as_secs();
        assert_eq!([1, 2, 3, 4, 5, 40].map(rests), [30, 60, 120, 240, 300, 300]);
        assert_eq!(rest_after(&down, 1, 1.0).as_secs_f64(), 37.5);
        assert_eq!(rest_after(&AdapterError::blocked("x"), 1, 0.0), BLOCKED_REST);
        let limited = |s| AdapterError::rate_limited("x", Some(Duration::from_secs(s)));
        assert_eq!(rest_after(&limited(7200), 1, 0.0).as_secs(), 7200);
        assert_eq!(rest_after(&limited(0), 1, 0.0), REST);
        assert_eq!(rest_after(&limited(u64::MAX), 1, 0.0), MAX_RETRY_AFTER);
    }

    #[test]
    fn geo001_watched_aircraft_share_requests() {
        let watched = (0..150).map(|i| (IdType::Icao24, format!("{i:06x}")));
        let watched = watched.chain([(IdType::Callsign, "DLH7YA".to_owned())]).collect();
        let targets = Targets { areas: vec![], watched };
        let sizes: Vec<_> = questions(&targets)
            .iter()
            .map(|(q, _)| match q {
                Query::Aircraft(t, ids) => (*t, ids.len()),
                Query::Circle(_) => unreachable!(),
            })
            .collect();
        assert_eq!(sizes, [(IdType::Icao24, 100), (IdType::Icao24, 50), (IdType::Callsign, 1)]);
    }
}
