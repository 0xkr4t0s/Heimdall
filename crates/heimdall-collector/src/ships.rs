//! Ship tracking: one lasting connection to an aiscast server (Open Waters AIS), subscribed to the
//! active areas and watched vessels, opened again with growing pauses when it ends (GEO-002).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use heimdall_core::config::Settings;
use heimdall_core::timeutil::utcnow;
use heimdall_core::{AdapterError, ErrorClass, Secret};
use heimdall_egress::tungstenite::Message;
use heimdall_egress::{
    DEFAULT_USER_AGENT, ROUTE_CHECK_TIMEOUT, RateLimit, RateLimiter, WebSocket, connect_websocket,
    ensure_route_up, route_for,
};
use heimdall_graph::routes::output::opt_time;
use heimdall_store::Database;
use redis::AsyncCommands;
use redis::aio::ConnectionLike;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::Serialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};

use crate::ais::{Credit, Frame, Limits, Report, read};
use crate::area::Area;
use crate::fleet::{self, Heard, Watched};
use crate::flights::backoff;
use crate::process::CollectorError;
use crate::thin::{Known, Last};

/// Where the state of the connection is kept for `GET /geo/collector`.
pub const SHIPS_STATUS_KEY: &str = "collector:ships";
const STATUS_TTL_S: u64 = 86_400;
/// The name of the network, and of its bucket in Redis.
pub const NETWORK: &str = "openwaters";
/// Its page with the sources and their licences.
const HOME_PAGE: &str = "https://openwaters.io/ais/";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the greeting and each message of ours may take.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// The server's messages are about a kilobyte.
const MAX_MESSAGE: usize = 1 << 20;
/// Positions kept in memory while the database doesn't take them: an hour of the fastest feed is less.
const MAX_WAITING: usize = 100_000;

/// The network allows 10 connections a minute from an address without a token.
fn rate_limit() -> RateLimit {
    RateLimit { rate: 6.0, per_seconds: 60.0, burst: 3 }
}

/// The pauses of the connection. Tests have shorter ones.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How often the areas and watches are read again.
    pub targets: Duration,
    /// How often what was heard is stored.
    pub store: Duration,
    /// Without a sign of life for this long the connection is given up. The server pings every 30 s.
    pub silence: Duration,
    /// The pause after a first failure, doubled with each one in a row up to five minutes.
    pub rest: Duration,
    /// A connection that lasted this long was a good one: the next failure is a first one again.
    pub settled: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            targets: Duration::from_secs(10),
            store: Duration::from_secs(5),
            silence: Duration::from_secs(90),
            rest: Duration::from_secs(5),
            settled: Duration::from_secs(60),
        }
    }
}

/// How the connection is doing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShipStatus {
    pub name: &'static str,
    /// Its home page, to credit it with.
    pub url: &'static str,
    pub connected: bool,
    /// When the last ship was heard.
    #[serde(serialize_with = "opt_time")]
    pub last_message: Option<OffsetDateTime>,
    /// The last failure, kept until a connection stands.
    pub error_class: Option<&'static str>,
    pub error: Option<String>,
    /// It isn't tried before this.
    #[serde(serialize_with = "opt_time")]
    pub resting_until: Option<OffsetDateTime>,
    /// Ids of the active areas that are more than the server allows this connection.
    pub areas_left_out: Vec<String>,
    /// MMSIs of the watched vessels that are.
    pub vessels_left_out: Vec<String>,
}

/// What of the areas and vessels is subscribed to.
#[derive(Debug, Clone, Default, PartialEq)]
struct Plan {
    /// South, west, north, east.
    boxes: Vec<[f64; 4]>,
    mmsis: Vec<i32>,
    areas_left_out: Vec<String>,
    vessels_left_out: Vec<String>,
}

impl Plan {
    /// The oldest areas and watches that fit in what the server allows. One too many would have it
    /// refuse them all.
    fn new(watched: &Watched, limits: &Limits) -> Self {
        let inside =
            |a: &[f64; 4], b: &[f64; 4]| a[0] >= b[0] && a[1] >= b[1] && a[2] <= b[2] && a[3] <= b[3];
        let mut plan = Self::default();
        let mut used = 0.0;
        for (id, area) in &watched.areas {
            let [west, south, east, north] = area.bounds();
            let wanted = [south, west, north, east];
            if plan.boxes.iter().any(|b| inside(&wanted, b)) {
                continue;
            }
            let size = (north - south) * (east - west);
            let allowed = limits.area.is_none_or(|most| most > 0.0 && used + size <= most)
                && (limits.within.is_empty() || limits.within.iter().any(|b| inside(&wanted, b)));
            if allowed {
                used += size;
                plan.boxes.push(wanted);
            } else {
                plan.areas_left_out.push(id.clone());
            }
        }
        let most = limits.mmsis.unwrap_or(usize::MAX).min(watched.mmsis.len());
        let (named, left_out) = watched.mmsis.split_at(most);
        plan.mmsis = named.to_vec();
        plan.vessels_left_out = left_out.iter().map(i32::to_string).collect();
        plan
    }

    /// The message that subscribes to it, and has the server first repeat what it heard lately.
    /// `None` when nothing is left: an empty subscription would ask for every ship there is.
    fn message(&self) -> Option<Value> {
        if self.boxes.is_empty() && self.mmsis.is_empty() {
            return None;
        }
        let mut message = json!({"type": "subscribe", "snapshot": true});
        if !self.boxes.is_empty() {
            message["bbox"] = json!(self.boxes);
        }
        if !self.mmsis.is_empty() {
            message["mmsi"] = json!(self.mmsis);
        }
        Some(message)
    }
}

/// Whether the report is about a watched vessel or one in an area. The boxes are wider than the areas.
fn wanted(areas: &[(String, Area)], mmsis: &HashSet<i32>, report: &Report) -> bool {
    let in_area = |(lat, lon)| areas.iter().any(|(_, area)| area.contains(lat, lon));
    mmsis.contains(&report.mmsi) || report.place.is_some_and(in_area)
}

/// The ship tracker of the collector process. `C` is the Redis connection.
pub struct Ships<C> {
    db: Database,
    redis: C,
    settings: Arc<Settings>,
    pace: Pace,
    status: ShipStatus,
    known: Option<Known<i32>>,
    /// Heard and not stored yet.
    heard: Heard,
    /// Credits stored already.
    credited: HashMap<String, Credit>,
    failures: u32,
}

impl<C: ConnectionLike + Clone + Send + Sync> Ships<C> {
    pub fn new(db: Database, redis: C, settings: Arc<Settings>) -> Self {
        Self::with_pace(db, redis, settings, Pace::default())
    }

    /// The same with other pauses (tests).
    pub fn with_pace(db: Database, redis: C, settings: Arc<Settings>, pace: Pace) -> Self {
        let status = ShipStatus {
            name: NETWORK,
            url: HOME_PAGE,
            connected: false,
            last_message: None,
            error_class: None,
            error: None,
            resting_until: None,
            areas_left_out: Vec::new(),
            vessels_left_out: Vec::new(),
        };
        Self {
            db,
            redis,
            settings,
            pace,
            status,
            known: None,
            heard: Heard::default(),
            credited: HashMap::new(),
            failures: 0,
        }
    }

    /// Tracks ships until it is dropped. Returns at once when no server is set.
    pub async fn run(&mut self) {
        if self.settings.collector.ais_url.is_empty() {
            return;
        }
        // What an earlier process left there holds no more.
        self.tell().await;
        loop {
            let started = Instant::now();
            let ended = self.connection().await;
            let was_connected = std::mem::take(&mut self.status.connected);
            // What came in before it broke.
            self.store().await;
            let pause = match ended {
                Ok(()) => self.pace.targets,
                Err(error) => {
                    if was_connected && started.elapsed() >= self.pace.settled {
                        self.failures = 0;
                    }
                    self.failed(&error)
                }
            };
            self.tell().await;
            sleep(pause).await;
        }
    }

    /// Takes note of a failure and says how long to rest.
    fn failed(&mut self, error: &CollectorError) -> Duration {
        self.failures += 1;
        // Our own database and Redis are no fault of the server's, but the pause is the same.
        let theirs = match error {
            CollectorError::Egress(error) => error.clone(),
            other => AdapterError::source_unavailable(format!("not connected: {}", own_fault(other))),
        };
        let rest = backoff(self.pace.rest, &theirs, self.failures, rand::random());
        self.status.error_class = Some(theirs.error_class());
        self.status.error = Some(theirs.message.clone());
        self.status.resting_until = Some(utcnow() + rest);
        tracing::warn!(
            module = "collector",
            source = NETWORK,
            error_class = theirs.error_class(),
            %error,
            rest_s = rest.as_secs(),
            "collector.ships_disconnected"
        );
        rest
    }

    /// Writes the state for the API. One that can't be written now is written the next time.
    async fn tell(&mut self) {
        let status = serde_json::to_string(&self.status).unwrap_or_default();
        if let Err(error) = self.redis.set_ex::<_, _, ()>(SHIPS_STATUS_KEY, status, STATUS_TTL_S).await {
            tracing::warn!(module = "collector", %error, "collector.ships_status_failed");
        }
    }

    async fn watched(&self) -> Result<Watched, CollectorError> {
        Ok(fleet::watched(&mut *self.db.acquire().await?).await?)
    }

    /// One connection, from opening it to its end. `Ok` when nothing is watched (any more): nobody is
    /// asked then.
    async fn connection(&mut self) -> Result<(), CollectorError> {
        let mut watched = self.watched().await?;
        if watched.is_empty() {
            self.rested();
            return Ok(());
        }
        if self.known.is_none() {
            let last = fleet::last_positions(&mut *self.db.acquire().await?).await?;
            self.known = Some(Known::new(last));
        }
        let mut socket = self.open().await?;
        // The server says first what it allows.
        let greeting = timeout(ANSWER_TIMEOUT, next_frame(&mut socket)).await;
        let mut limits = match greeting.map_err(|_| AdapterError::timeout("no greeting"))?? {
            Some(Frame::Welcome(limits)) => limits,
            Some(Frame::Error(text)) => return Err(self.refusal(&text).into()),
            _ => return Err(AdapterError::parse_error("the first message is no greeting").into()),
        };
        let mut mmsis = self.subscribe(&mut socket, &watched, &limits).await?;
        self.connected();
        self.tell().await;

        let mut targets = interval(self.pace.targets);
        let mut store = interval(self.pace.store);
        for ticks in [&mut targets, &mut store] {
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticks.reset();
        }
        let mut last_sign = Instant::now();
        loop {
            tokio::select! {
                frame = next_frame(&mut socket) => {
                    last_sign = Instant::now();
                    match frame? {
                        Some(Frame::Report(report)) if wanted(&watched.areas, &mmsis, &report) => {
                            self.hear(*report);
                        }
                        Some(Frame::Welcome(now)) if now != limits => {
                            limits = now;
                            mmsis = self.subscribe(&mut socket, &watched, &limits).await?;
                        }
                        // It stays open with the subscription it had, or with none: start over.
                        Some(Frame::Error(text)) => return Err(self.refusal(&text).into()),
                        _ => {}
                    }
                }
                _ = store.tick() => {
                    self.store().await;
                    self.tell().await;
                }
                _ = targets.tick() => {
                    let now = match self.watched().await {
                        Ok(now) => now,
                        // No reason to stop listening.
                        Err(error) => {
                            tracing::warn!(module = "collector", %error, "collector.ships_targets_unread");
                            continue;
                        }
                    };
                    if now.is_empty() {
                        // The server sees the end either way.
                        let _ = timeout(ANSWER_TIMEOUT, socket.close(None)).await;
                        self.rested();
                        return Ok(());
                    }
                    if now != watched {
                        watched = now;
                        mmsis = self.subscribe(&mut socket, &watched, &limits).await?;
                    }
                }
                () = tokio::time::sleep_until(last_sign + self.pace.silence) => {
                    let message = format!("nothing heard for {} s", self.pace.silence.as_secs());
                    return Err(AdapterError::timeout(message).into());
                }
            }
        }
    }

    /// Opens the connection on the collector's route. Fails closed: over a route that is down nobody
    /// is asked.
    async fn open(&mut self) -> Result<WebSocket, CollectorError> {
        let collector = &self.settings.collector;
        let route = route_for(&self.settings, &collector.route)?;
        ensure_route_up(&route, ROUTE_CHECK_TIMEOUT).await?;
        RateLimiter::new(self.redis.clone(), NETWORK, rate_limit()).acquire().await?;
        let mut headers = HeaderMap::from_iter([(USER_AGENT, HeaderValue::from_static(DEFAULT_USER_AGENT))]);
        if let Some(key) = self.key() {
            let mut key = HeaderValue::from_str(&format!("Bearer {}", key.expose()))
                .map_err(|_| AdapterError::not_configured("the token is not usable"))?;
            key.set_sensitive(true);
            headers.insert(AUTHORIZATION, key);
        }
        Ok(connect_websocket(&route, &collector.ais_url, headers, CONNECT_TIMEOUT, MAX_MESSAGE).await?)
    }

    fn key(&self) -> Option<&Secret> {
        self.settings.collector.ais_api_key.as_ref().filter(|key| !key.is_empty())
    }

    /// Subscribes to what the server allows of `watched`, and returns the vessels in it.
    async fn subscribe(
        &mut self,
        socket: &mut WebSocket,
        watched: &Watched,
        limits: &Limits,
    ) -> Result<HashSet<i32>, CollectorError> {
        let plan = Plan::new(watched, limits);
        let message = plan.message();
        let named = plan.mmsis.iter().copied().collect();
        if !(plan.areas_left_out.is_empty() && plan.vessels_left_out.is_empty()) {
            tracing::warn!(
                module = "collector",
                areas = plan.areas_left_out.len(),
                vessels = plan.vessels_left_out.len(),
                "collector.ships_left_out"
            );
        }
        self.status.areas_left_out = plan.areas_left_out;
        self.status.vessels_left_out = plan.vessels_left_out;
        let message = message.ok_or_else(|| {
            AdapterError::not_configured(
                "every area is bigger than the server allows this connection; draw smaller ones",
            )
        })?;
        timeout(ANSWER_TIMEOUT, socket.send(Message::text(message.to_string())))
            .await
            .map_err(|_| AdapterError::timeout("the subscription wasn't taken"))?
            .map_err(|_| AdapterError::source_unavailable("the connection broke"))?;
        Ok(named)
    }

    /// What the server refused, without the token should it repeat it.
    fn refusal(&self, text: &str) -> AdapterError {
        let text = self.key().map_or_else(|| text.to_owned(), |key| text.replace(key.expose(), "[token]"));
        let class = if text.contains("token") { ErrorClass::Blocked } else { ErrorClass::SourceUnavailable };
        AdapterError::new(class, format!("refused: {text}"))
    }

    fn connected(&mut self) {
        tracing::info!(module = "collector", source = NETWORK, "collector.ships_connected");
        self.status.connected = true;
        self.status.error_class = None;
        self.status.error = None;
        self.status.resting_until = None;
    }

    /// Nothing is watched: whatever was wrong is no matter now.
    fn rested(&mut self) {
        self.failures = 0;
        self.status.error_class = None;
        self.status.error = None;
        self.status.resting_until = None;
        self.status.areas_left_out.clear();
        self.status.vessels_left_out.clear();
    }

    fn hear(&mut self, report: Report) {
        let Report { mmsi, ts, sighting, particulars, credit, .. } = report;
        self.status.last_message = self.status.last_message.max(Some(ts));
        let known = self.known.get_or_insert_default();
        let sighting = sighting.filter(|s| known.is_new_ship(s));
        if sighting.is_none() && particulars.is_none() {
            return;
        }
        self.heard.vessel(mmsi, ts, particulars);
        if let Some(sighting) = sighting {
            known.stored([<(i32, Last)>::from(&sighting)]);
            if self.credited.get(&credit.source_kind) != Some(&credit) {
                self.heard.credits.insert(credit.source_kind.clone(), credit);
            }
            self.heard.sightings.push(sighting);
        }
    }

    /// Stores what was heard. When the database doesn't take it, it is kept for the next time.
    async fn store(&mut self) {
        if self.heard.is_empty() {
            return;
        }
        let excess = self.heard.sightings.len().saturating_sub(MAX_WAITING);
        if excess > 0 {
            tracing::warn!(module = "collector", lost = excess, "collector.ships_lost");
            self.heard.sightings.drain(..excess);
        }
        if let Err(error) = self.save().await {
            tracing::warn!(module = "collector", %error, "collector.ships_not_stored");
            return;
        }
        let stored = std::mem::take(&mut self.heard);
        self.credited.extend(stored.credits);
        if let Some(known) = &mut self.known {
            known.forget(utcnow());
        }
    }

    async fn save(&self) -> Result<(), CollectorError> {
        let mut tx = self.db.begin().await?;
        fleet::save(&mut tx, &self.heard, self.settings.collector.sample_s).await?;
        Ok(tx.commit().await?)
    }
}

/// What to tell the operator of an error that isn't the server's.
fn own_fault(error: &CollectorError) -> &'static str {
    match error {
        CollectorError::Database(_) | CollectorError::Audit(_) => "the database doesn't answer",
        CollectorError::Limit(_) => "no connection was free under the rate limit",
        CollectorError::Redis(_) | CollectorError::Egress(_) => "Redis doesn't answer",
    }
}

/// The next frame. `None` for a sign of life that says nothing, such as a ping, which is answered with
/// the next read.
async fn next_frame(socket: &mut WebSocket) -> Result<Option<Frame>, AdapterError> {
    match socket.next().await {
        Some(Ok(Message::Text(text))) => {
            read(&text).map(Some).ok_or_else(|| AdapterError::parse_error("a message is no JSON object"))
        }
        Some(Ok(Message::Binary(_))) => Err(AdapterError::parse_error("a message is no text")),
        Some(Ok(Message::Close(why))) => {
            let why: String =
                why.map_or_else(String::new, |w| w.reason.chars().filter(|c| !c.is_control()).collect());
            let why = if why.is_empty() { String::new() } else { format!(": {why}") };
            Err(AdapterError::source_unavailable(format!("the server closed the connection{why}")))
        }
        Some(Ok(_)) => Ok(None),
        Some(Err(_)) | None => Err(AdapterError::source_unavailable("the connection broke")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(west: f64, south: f64, side: f64) -> Area {
        let (east, north) = (west + side, south + side);
        let ring = [[west, south], [east, south], [east, north], [west, north], [west, south]];
        Area::from_geojson(&json!({"type": "Polygon", "coordinates": [ring]})).unwrap()
    }

    fn watched(areas: &[Area], mmsis: &[i32]) -> Watched {
        let areas = areas.iter().enumerate().map(|(i, a)| (format!("a{i}"), a.clone())).collect();
        Watched { areas, mmsis: mmsis.to_vec() }
    }

    #[test]
    fn geo002_a_subscription_stays_within_what_the_server_allows() {
        let all = watched(
            &[area(0.0, 50.0, 3.0), area(1.0, 51.0, 1.0), area(10.0, 50.0, 3.0), area(20.0, 50.0, 1.0)],
            &[211_000_001, 211_000_002, 211_000_003],
        );
        let limits = Limits { area: Some(10.0), mmsis: Some(2), within: vec![] };
        let plan = Plan::new(&all, &limits);
        // The second lies in the first; the third is too much on top of it, the fourth isn't.
        assert_eq!(plan.boxes, [[50.0, 0.0, 53.0, 3.0], [50.0, 20.0, 51.0, 21.0]]);
        assert_eq!(
            (plan.areas_left_out, plan.mmsis),
            (vec!["a2".to_owned()], vec![211_000_001, 211_000_002])
        );
        assert_eq!(plan.vessels_left_out, ["211000003"]);

        let plan = Plan::new(&all, &Limits::default());
        assert_eq!((plan.boxes.len(), plan.mmsis.len()), (3, 3));
        assert_eq!(
            Plan::new(&watched(&[], &[211_000_001]), &Limits::default()).message().unwrap(),
            json!({"type": "subscribe", "snapshot": true, "mmsi": [211_000_001]})
        );
        let within = Limits { within: vec![[50.0, 0.0, 53.0, 3.0]], ..Limits::default() };
        assert_eq!(Plan::new(&all, &within).areas_left_out, ["a2", "a3"]);
    }

    #[test]
    fn geo002_nothing_allowed_never_becomes_everything() {
        let limits = Limits { area: Some(-1.0), ..Limits::default() };
        assert_eq!(Plan::new(&watched(&[area(0.0, 50.0, 1.0)], &[]), &limits).message(), None);
        let limits = Limits { area: Some(100.0), ..Limits::default() };
        let wide = Plan::new(&watched(&[area(0.0, 50.0, 0.5)], &[]), &Limits { area: Some(0.1), ..limits });
        assert_eq!(wide.message(), None);
    }
}
