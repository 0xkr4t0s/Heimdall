//! The routes over areas, watches and collected positions (07 §2). `heimdall-api` mounts [`router`]
//! under `/api`, behind the operator's sign-in.

use ::time::{Duration, OffsetDateTime};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use heimdall_core::config::Settings;
use heimdall_core::timeutil::utcnow;
use heimdall_graph::routes::input::datetime;
use heimdall_graph::routes::output::{self, opt_time, time};
use heimdall_http::body::RawBody;
use heimdall_http::params::{Param, literal_message};
use heimdall_http::problem::no_content;
use heimdall_http::{PathParams, Problem, QueryParams, StrRule, Validator};
use heimdall_store::Database;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adsb::is_icao24;
use crate::ais::is_vessel;
use crate::area::Area;
use crate::fleet::{self, PlacedVessel, Vessel, VesselPoint};
use crate::flights::STATUS_KEY;
use crate::process::{CollectorError, HEARTBEAT_KEY};
use crate::ships::SHIPS_STATUS_KEY;
use crate::store::{self, Aircraft, Aoi, Bbox, IdType, Placed, Point, SeriesBytes, Subject, Watch};
use crate::thin::PARKED_EVERY;

/// Points of one track. A flight of ten hours, asked every 30 seconds, has 1,200.
const MAX_POINTS: i64 = 20_000;
/// Aircraft, or vessels, on the map at one moment.
const MAX_PLACED: i64 = 5_000;
/// An aircraft is shown for this long after its last position.
const SHOWN_FOR: Duration = Duration::minutes(5);
/// A vessel at rest reports every three minutes and is stored every ten.
const VESSEL_SHOWN_FOR: Duration = PARKED_EVERY.saturating_add(Duration::minutes(5));
/// The longest track asked for at once.
const MAX_WINDOW: Duration = Duration::days(366);
/// A source hasn't answered for this long while something is watched: the data is stale.
const STALE_AFTER: Duration = Duration::minutes(5);

/// What the routes need.
#[derive(Clone)]
pub struct CollectorState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    pub settings: std::sync::Arc<Settings>,
}

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: CollectorState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/aois", get(list_aois).post(create_aoi))
        .route("/aois/{aoi_id}", patch(update_aoi).delete(delete_aoi))
        .route("/watches", get(list_watches).post(create_watch))
        .route("/watches/{watch_id}", patch(update_watch).delete(delete_watch))
        .route("/geo/tracks", get(get_track))
        .route("/geo/positions", get(get_positions))
        .route("/geo/vessel-tracks", get(get_vessel_track))
        .route("/geo/vessel-positions", get(get_vessel_positions))
        .route("/geo/collector", get(get_collector))
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas), which `heimdall-api` merges.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// Why a route failed.
enum Fail {
    Problem(Problem),
    Internal(CollectorError),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl<E: Into<CollectorError>> From<E> for Fail {
    fn from(error: E) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(problem) => problem.into_response(),
            Self::Internal(error) => {
                tracing::error!(module = "collector", %error, "collector.route_failed");
                heimdall_evidence::file_response::internal_error()
            }
        }
    }
}

type Answer = Result<Response, Fail>;

fn param(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

/// What a body that was refused has been answered with already.
fn unread() -> Fail {
    Problem::invalid(Vec::new()).into()
}

async fn check_case(db: &Database, case_id: Option<&str>) -> Result<(), Fail> {
    match case_id {
        Some(id) if !store::case_exists(&mut *db.acquire().await?, id).await? => {
            Err(Problem::new(404, "case not found").into())
        }
        _ => Ok(()),
    }
}

#[derive(Serialize)]
struct ItemsOut<T> {
    items: Vec<T>,
}

async fn list_aois(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let items = store::aois(&mut *state.db.acquire().await?, query.get("case_id"), None).await?;
    Ok(output::json(StatusCode::OK, &ItemsOut { items }))
}

#[derive(Deserialize)]
struct AoiIn {
    name: String,
    geometry: Value,
    #[serde(default)]
    case_id: Option<String>,
    #[serde(default = "yes")]
    active: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct AoiPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    geometry: Option<Value>,
    #[serde(default)]
    active: Option<bool>,
}

fn check_name(v: &mut Validator, name: &str) {
    v.check(&["body", "name"], StrRule::any().min_length(1).max_length(200).check(name.trim()));
    if name.contains(char::is_control) {
        v.check::<()>(&["body", "name"], Err("a name has no control characters".to_owned()));
    }
}

fn check_area(v: &mut Validator, geometry: &Value) -> Option<Area> {
    v.check(&["body", "geometry"], Area::from_geojson(geometry))
}

/// Refuses a polygon whose sides cross: what is inside it would be anyone's guess.
async fn check_shape(state: &CollectorState, area: &Area) -> Result<(), Fail> {
    if let Some(reason) = store::shape_fault(&mut *state.db.acquire().await?, area).await? {
        let mut v = Validator::new();
        v.check::<()>(&["body", "geometry"], Err(format!("the area's sides cross or touch: {reason}")));
        v.finish()?;
    }
    Ok(())
}

async fn show_aoi(state: &CollectorState, id: &str, status: StatusCode) -> Answer {
    let found: Option<Aoi> = store::aois(&mut *state.db.acquire().await?, None, Some(id)).await?.pop();
    let aoi = found.ok_or_else(|| Problem::new(404, "area not found"))?;
    Ok(output::json(status, &aoi))
}

async fn create_aoi(State(state): State<CollectorState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<AoiIn>(&raw);
    let area = input.as_ref().and_then(|input| {
        check_name(&mut v, &input.name);
        check_area(&mut v, &input.geometry)
    });
    v.finish()?;
    let (Some(input), Some(area)) = (input, area) else { return Err(unread()) };
    check_case(&state.db, input.case_id.as_deref()).await?;
    check_shape(&state, &area).await?;
    let mut tx = state.db.begin().await?;
    let id =
        store::create_aoi(&mut tx, input.case_id.as_deref(), input.name.trim(), &area, input.active).await?;
    tx.commit().await?;
    show_aoi(&state, &id, StatusCode::CREATED).await
}

async fn update_aoi(State(state): State<CollectorState>, path: PathParams, raw: RawBody) -> Answer {
    let id = param(&path, "aoi_id");
    let mut v = Validator::new();
    let input = v.body::<AoiPatch>(&raw);
    let mut area = None;
    if let Some(input) = &input {
        if let Some(name) = &input.name {
            check_name(&mut v, name);
        }
        area = input.geometry.as_ref().and_then(|geometry| check_area(&mut v, geometry));
    }
    v.finish()?;
    let Some(input) = input else { return Err(unread()) };
    if let Some(area) = &area {
        check_shape(&state, area).await?;
    }
    let mut tx = state.db.begin().await?;
    let name = input.name.as_deref().map(str::trim);
    if !store::update_aoi(&mut tx, &id, name, area.as_ref(), input.active).await? {
        return Err(Problem::new(404, "area not found").into());
    }
    tx.commit().await?;
    show_aoi(&state, &id, StatusCode::OK).await
}

async fn delete_aoi(State(state): State<CollectorState>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    if !store::delete_aoi(&mut tx, &param(&path, "aoi_id")).await? {
        return Err(Problem::new(404, "area not found").into());
    }
    tx.commit().await?;
    Ok(no_content())
}

/// An identifier as the sources spell it, or what is wrong with it.
fn identifier(id_type: IdType, text: &str) -> Result<String, String> {
    let text = text.trim();
    let made_of = |text: &str, max: usize, more: &str| {
        (1..=max).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || more.contains(char::from(b)))
    };
    match id_type {
        IdType::Icao24 => {
            let id = text.to_ascii_lowercase();
            if is_icao24(&id) {
                Ok(id)
            } else {
                Err("an ICAO address has six hex digits, like 4ca87c".to_owned())
            }
        }
        IdType::Registration => {
            let id = text.to_ascii_uppercase();
            let fault = "a registration has up to 12 letters, digits and hyphens, like G-KELS";
            if made_of(&id, 12, "-") { Ok(id) } else { Err(fault.to_owned()) }
        }
        IdType::Callsign => {
            let id = text.to_ascii_uppercase();
            let fault = "a callsign has up to 8 letters and digits, like DLH7YA";
            if made_of(&id, 8, "") { Ok(id) } else { Err(fault.to_owned()) }
        }
    }
}

fn mmsi(text: &str) -> Result<i32, String> {
    let digits = text.trim();
    let number = digits.parse().ok().filter(|n| digits.len() == 9 && is_vessel(i64::from(*n)));
    number.ok_or_else(|| "a ship's MMSI has nine digits and starts with 2 to 9, like 244123456".to_owned())
}

/// The identifier of a watch, as the sources spell it.
fn watched(subject: Subject, text: &str) -> Result<String, String> {
    match subject {
        Subject::Aircraft(id_type) => identifier(id_type, text),
        Subject::Vessel => mmsi(text).map(|mmsi| mmsi.to_string()),
    }
}

async fn list_watches(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let items = store::watches(&mut *state.db.acquire().await?, query.get("case_id"), None).await?;
    Ok(output::json(StatusCode::OK, &ItemsOut { items }))
}

#[derive(Deserialize)]
struct WatchIn {
    id_type: String,
    identifier: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    case_id: Option<String>,
    #[serde(default = "yes")]
    active: bool,
}

#[derive(Deserialize)]
struct WatchPatch {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    active: Option<bool>,
}

fn check_label(v: &mut Validator, label: &str) {
    v.check(&["body", "label"], StrRule::any().max_length(200).check(label.trim()));
    if label.contains(char::is_control) {
        v.check::<()>(&["body", "label"], Err("a label has no control characters".to_owned()));
    }
}

async fn show_watch(state: &CollectorState, id: &str, status: StatusCode) -> Answer {
    let found: Option<Watch> = store::watches(&mut *state.db.acquire().await?, None, Some(id)).await?.pop();
    let watch = found.ok_or_else(|| Problem::new(404, "watch not found"))?;
    Ok(output::json(status, &watch))
}

async fn create_watch(State(state): State<CollectorState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<WatchIn>(&raw);
    let named = input.as_ref().and_then(|input| {
        check_label(&mut v, &input.label);
        let subject = Subject::from_name(&input.id_type).ok_or_else(|| literal_message(&Subject::NAMES));
        let subject = v.check(&["body", "id_type"], subject)?;
        Some((subject, v.check(&["body", "identifier"], watched(subject, &input.identifier))?))
    });
    v.finish()?;
    let (Some(input), Some((subject, identifier))) = (input, named) else { return Err(unread()) };
    check_case(&state.db, input.case_id.as_deref()).await?;
    let mut tx = state.db.begin().await?;
    let case_id = input.case_id.as_deref();
    let created =
        store::create_watch(&mut tx, case_id, subject, &identifier, input.label.trim(), input.active).await?;
    tx.commit().await?;
    let id = created
        .ok_or_else(|| Problem::new(409, format!("this {} is already watched here", subject.kind())))?;
    show_watch(&state, &id, StatusCode::CREATED).await
}

async fn update_watch(State(state): State<CollectorState>, path: PathParams, raw: RawBody) -> Answer {
    let id = param(&path, "watch_id");
    let mut v = Validator::new();
    let input = v.body::<WatchPatch>(&raw);
    if let Some(label) = input.as_ref().and_then(|input| input.label.as_ref()) {
        check_label(&mut v, label);
    }
    v.finish()?;
    let Some(input) = input else { return Err(unread()) };
    let mut tx = state.db.begin().await?;
    let label = input.label.as_deref().map(str::trim);
    if !store::update_watch(&mut tx, &id, label, input.active).await? {
        return Err(Problem::new(404, "watch not found").into());
    }
    tx.commit().await?;
    show_watch(&state, &id, StatusCode::OK).await
}

async fn delete_watch(State(state): State<CollectorState>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    if !store::delete_watch(&mut tx, &param(&path, "watch_id")).await? {
        return Err(Problem::new(404, "watch not found").into());
    }
    tx.commit().await?;
    Ok(no_content())
}

/// An optional time of the query.
fn time_param(v: &mut Validator, p: Param<'_>) -> Option<OffsetDateTime> {
    let (loc, raw) = ([p.source, p.name], p.raw?);
    v.check(&loc, datetime(raw))
}

/// The window of a track: the last 24 hours unless told otherwise.
fn window(v: &mut Validator, query: &QueryParams) -> (OffsetDateTime, OffsetDateTime) {
    let to = time_param(v, query.param("to")).unwrap_or_else(utcnow);
    let from = time_param(v, query.param("from")).unwrap_or(to - Duration::DAY);
    if from > to || to - from > MAX_WINDOW {
        v.check::<()>(
            &["query", "from"],
            Err("the window has to be up to 366 days, from first to last".to_owned()),
        );
    }
    (from, to)
}

#[derive(Serialize)]
struct TrackOut {
    kind: &'static str,
    id: String,
    #[serde(serialize_with = "time")]
    from: OffsetDateTime,
    #[serde(serialize_with = "time")]
    to: OffsetDateTime,
    /// What the sources say it is; none when it was never seen.
    aircraft: Option<Aircraft>,
    points: Vec<Point>,
    sampled: bool,
    truncated: bool,
}

/// Where an aircraft was, the last 24 hours unless told otherwise (GEO-001).
async fn get_track(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let mut v = Validator::new();
    v.choice(query.param("kind"), &["aircraft"], Some("aircraft"));
    let id = v.string(query.param("id"), StrRule::required());
    let id = if v.is_ok() { v.check(&["query", "id"], identifier(IdType::Icao24, &id)) } else { None };
    let (from, to) = window(&mut v, &query);
    v.finish()?;
    let Some(id) = id else { return Err(unread()) };
    let mut conn = state.db.acquire().await?;
    let aircraft = store::aircraft(&mut conn, &id).await?;
    let store::Track { points, sampled, truncated } =
        store::track(&mut conn, &id, from, to, MAX_POINTS).await?;
    let track = TrackOut { kind: "aircraft", id, from, to, aircraft, points, sampled, truncated };
    Ok(output::json(StatusCode::OK, &track))
}

#[derive(Serialize)]
struct VesselTrackOut {
    mmsi: i32,
    #[serde(serialize_with = "time")]
    from: OffsetDateTime,
    #[serde(serialize_with = "time")]
    to: OffsetDateTime,
    /// What it last said it is; none when it was never heard.
    vessel: Option<Vessel>,
    points: Vec<VesselPoint>,
    sampled: bool,
    truncated: bool,
}

/// Where a vessel was, the last 24 hours unless told otherwise (GEO-002).
async fn get_vessel_track(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let mut v = Validator::new();
    let id = v.string(query.param("mmsi"), StrRule::required());
    let id = if v.is_ok() { v.check(&["query", "mmsi"], mmsi(&id)) } else { None };
    let (from, to) = window(&mut v, &query);
    v.finish()?;
    let Some(mmsi) = id else { return Err(unread()) };
    let mut conn = state.db.acquire().await?;
    let vessel = fleet::vessels(&mut conn, &[mmsi]).await?.pop();
    let store::Track { points, sampled, truncated } =
        fleet::track(&mut conn, mmsi, from, to, MAX_POINTS).await?;
    let track = VesselTrackOut { mmsi, from, to, vessel, points, sampled, truncated };
    Ok(output::json(StatusCode::OK, &track))
}

/// `west,south,east,north` in degrees.
fn bbox(text: &str) -> Result<Bbox, String> {
    let bad =
        || "a box is west,south,east,north in degrees, west before east and south before north".to_owned();
    let numbers: Vec<f64> =
        text.split(',').map(|n| n.trim().parse()).collect::<Result<_, _>>().map_err(|_| bad())?;
    let bbox: Bbox = numbers.try_into().map_err(|_| bad())?;
    let [west, south, east, north] = bbox;
    let ordered =
        (-180.0..=east).contains(&west) && east <= 180.0 && (-90.0..=north).contains(&south) && north <= 90.0;
    if ordered { Ok(bbox) } else { Err(bad()) }
}

#[derive(Serialize)]
struct PositionsOut<T> {
    #[serde(serialize_with = "time")]
    at: OffsetDateTime,
    items: Vec<T>,
    /// Taken from the samples, because the positions of that time are gone.
    sampled: bool,
    truncated: bool,
}

/// A box at one moment, as asked for.
struct Moment {
    area: Bbox,
    at: OffsetDateTime,
    /// The positions of that time are gone, so the samples are asked.
    sampled: bool,
    /// How long before `at` a position may be.
    within: Duration,
}

impl Moment {
    /// `shown_for` is how long something is shown after its last position.
    fn read(state: &CollectorState, query: &QueryParams, shown_for: Duration) -> Result<Self, Fail> {
        let mut v = Validator::new();
        let area = v.string(query.param("bbox"), StrRule::required());
        let area = if v.is_ok() { v.check(&["query", "bbox"], bbox(&area)) } else { None };
        let now = utcnow();
        let at = time_param(&mut v, query.param("at")).unwrap_or(now);
        v.finish()?;
        let Some(area) = area else { return Err(unread()) };
        let collector = &state.settings.collector;
        let sampled = now - at > Duration::days(i64::from(collector.retention_days));
        let two_samples = Duration::seconds(2 * i64::from(collector.sample_s));
        Ok(Self { area, at, sampled, within: if sampled { two_samples } else { shown_for } })
    }

    /// `items` are up to one more than fit.
    fn answer<T: Serialize>(&self, mut items: Vec<T>) -> Response {
        let truncated = i64::try_from(items.len()).is_ok_and(|n| n > MAX_PLACED);
        if truncated {
            items.pop();
        }
        let Self { at, sampled, .. } = *self;
        output::json(StatusCode::OK, &PositionsOut { at, items, sampled, truncated })
    }
}

/// The aircraft in a box at one moment, now unless told otherwise (GEO-001).
async fn get_positions(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let moment = Moment::read(&state, &query, SHOWN_FOR)?;
    let Moment { area, at, sampled, within } = moment;
    let mut conn = state.db.acquire().await?;
    let items: Vec<Placed> = store::placed_at(&mut conn, area, at, within, sampled, MAX_PLACED + 1).await?;
    Ok(moment.answer(items))
}

/// The vessels in a box at one moment, now unless told otherwise (GEO-002).
async fn get_vessel_positions(State(state): State<CollectorState>, query: QueryParams) -> Answer {
    let moment = Moment::read(&state, &query, VESSEL_SHOWN_FOR)?;
    let Moment { area, at, sampled, within } = moment;
    let mut conn = state.db.acquire().await?;
    // A vessel at rest has no sample in every interval.
    let within = within.max(VESSEL_SHOWN_FOR);
    let items: Vec<PlacedVessel> =
        fleet::placed_at(&mut conn, area, at, within, sampled, MAX_PLACED + 1).await?;
    Ok(moment.answer(items))
}

#[derive(Serialize)]
struct SettingsOut {
    poll_s: u32,
    sources: Vec<&'static str>,
    retention_days: u32,
    sample_s: u32,
}

#[derive(Serialize)]
struct ShipsOut {
    /// A server is set.
    enabled: bool,
    /// The collector runs and its connection stands.
    connected: bool,
    /// Something is watched and the connection doesn't stand.
    stale: bool,
    active_watches: usize,
    /// How the connection is doing, as the collector last wrote it; none before its first try.
    source: Option<Value>,
    /// The credits to show with the vessels' positions.
    credits: Vec<String>,
}

#[derive(Serialize)]
struct CollectorOut {
    /// The process has written its heartbeat in the last two minutes.
    running: bool,
    #[serde(serialize_with = "opt_time")]
    heartbeat: Option<OffsetDateTime>,
    active_areas: usize,
    active_watches: usize,
    /// Something is watched and no source has answered for five minutes.
    stale: bool,
    #[serde(serialize_with = "opt_time")]
    last_answer: Option<OffsetDateTime>,
    /// How each source is doing, as the collector last wrote it; empty before its first round.
    sources: Vec<Value>,
    ships: ShipsOut,
    settings: SettingsOut,
    storage: SeriesBytes,
}

/// How the collector is doing: running, which sources answer, how much is stored.
async fn get_collector(State(state): State<CollectorState>) -> Answer {
    let mut redis = state.redis.clone();
    let (heartbeat, status, ships): (Option<String>, Option<String>, Option<String>) =
        redis.mget(&[HEARTBEAT_KEY, STATUS_KEY, SHIPS_STATUS_KEY]).await?;
    let heartbeat = heartbeat.and_then(|h| h.parse::<f64>().ok());
    #[allow(clippy::cast_possible_truncation)] // whole seconds of our own clock
    let heartbeat = heartbeat.and_then(|h| OffsetDateTime::from_unix_timestamp(h as i64).ok());
    let sources: Vec<Value> = status.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let last_answer = sources.iter().filter_map(|s| datetime(s["last_ok"].as_str()?).ok()).max();
    let mut conn = state.db.acquire().await?;
    let targets = store::targets(&mut conn).await?;
    let storage = store::series_bytes(&mut conn).await?;
    let collector = &state.settings.collector;
    let source: Option<Value> = ships.and_then(|s| serde_json::from_str(&s).ok());
    let vessels = fleet::watched(&mut conn).await?;
    let enabled = !collector.ais_url.is_empty();
    let connected = enabled && heartbeat.is_some() && source.as_ref().is_some_and(|s| s["connected"] == true);
    let ships = ShipsOut {
        enabled,
        connected,
        stale: enabled && !connected && !vessels.is_empty(),
        active_watches: vessels.mmsis.len(),
        source,
        credits: fleet::credits(&mut conn).await?,
    };
    let stale = !targets.is_empty() && last_answer.is_none_or(|at| utcnow() - at > STALE_AFTER);
    let out = CollectorOut {
        running: heartbeat.is_some(),
        heartbeat,
        active_areas: targets.areas.len(),
        active_watches: targets.watched.len(),
        stale,
        last_answer,
        sources,
        ships,
        settings: SettingsOut {
            poll_s: collector.poll_s,
            sources: collector.flight_sources.iter().map(|s| s.as_str()).collect(),
            retention_days: collector.retention_days,
            sample_s: collector.sample_s,
        },
        storage,
    };
    Ok(output::json(StatusCode::OK, &out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo001_identifiers_are_spelled_as_the_sources_do() {
        assert_eq!(identifier(IdType::Icao24, " 4CA87C ").unwrap(), "4ca87c");
        assert_eq!(identifier(IdType::Registration, "g-kels").unwrap(), "G-KELS");
        assert_eq!(identifier(IdType::Callsign, "dlh7ya").unwrap(), "DLH7YA");
        // A comma or a slash would change what the source is asked.
        for (id_type, bad) in [
            (IdType::Icao24, "4ca87"),
            (IdType::Registration, "G-KELS,D-AIUP"),
            (IdType::Registration, ""),
            (IdType::Callsign, "../x"),
            (IdType::Callsign, "ABCDEFGHI"),
        ] {
            assert!(identifier(id_type, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn geo002_an_mmsi_is_a_ships() {
        assert_eq!(mmsi(" 244123456 "), Ok(244_123_456));
        for bad in ["", "24412345", "2441234567", "002442000", "111244001", "+24412345", "24412345a"] {
            assert!(mmsi(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn geo001_a_box_is_in_order() {
        assert_eq!(bbox("4, 51,6,53").unwrap(), [4.0, 51.0, 6.0, 53.0]);
        for bad in ["", "1,2,3", "1,2,3,4,5", "6,51,4,53", "4,53,6,51", "NaN,1,2,3", "-181,0,0,1", "0,0,1,91"]
        {
            assert!(bbox(bad).is_err(), "{bad}");
        }
    }
}
