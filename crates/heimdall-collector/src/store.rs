//! The `geo` schema (03 §2): areas, watches and the aircraft position series; the vessels' are in
//! [`crate::fleet`]. Everything that asks about positions reads both series, so an answer doesn't
//! change when old positions are dropped, beyond getting coarser.

use heimdall_core::ids::new_id;
use heimdall_graph::routes::output::time as as_time;
use heimdall_store::audit::{self, AuditError, Entry};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::adsb::Sighting;
use crate::area::Area;
use crate::fleet::{self, Vessel};
use crate::thin::Last;

/// How a watched aircraft is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdType {
    Icao24,
    Registration,
    Callsign,
}

impl IdType {
    pub const ALL: [Self; 3] = [Self::Icao24, Self::Registration, Self::Callsign];
    pub const NAMES: [&'static str; 3] = ["icao24", "registration", "callsign"];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Icao24 => "icao24",
            Self::Registration => "registration",
            Self::Callsign => "callsign",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// What a watch follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Aircraft(IdType),
    /// A ship, by its MMSI.
    Vessel,
}

impl Subject {
    pub const NAMES: [&'static str; 4] = ["icao24", "registration", "callsign", "mmsi"];

    /// The table's `id_type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aircraft(id_type) => id_type.as_str(),
            Self::Vessel => "mmsi",
        }
    }

    /// The table's `kind`.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Aircraft(_) => "aircraft",
            Self::Vessel => "vessel",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        if name == "mmsi" { Some(Self::Vessel) } else { IdType::from_name(name).map(Self::Aircraft) }
    }
}

/// What the collector asks the ADS-B services about.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Targets {
    pub areas: Vec<Area>,
    pub watched: Vec<(IdType, String)>,
}

impl Targets {
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty() && self.watched.is_empty()
    }
}

/// The active areas and aircraft, without those of archived cases. An aircraft watched in two cases
/// is there once.
pub async fn targets(conn: &mut PgConnection) -> Result<Targets, sqlx::Error> {
    let areas = active_areas(&mut *conn).await?.into_iter().map(|(_, area)| area).collect();
    let watched = sqlx::query!(
        r#"SELECT DISTINCT w.id_type, w.identifier
           FROM geo.watch w LEFT JOIN core."case" c ON c.id = w.case_id
           WHERE w.active AND w.kind = 'aircraft' AND (c.id IS NULL OR c.status <> 'archived')
           ORDER BY w.id_type, w.identifier"#
    )
    .fetch_all(conn)
    .await?;
    let watched =
        watched.into_iter().filter_map(|w| Some((IdType::from_name(&w.id_type)?, w.identifier))).collect();
    Ok(Targets { areas, watched })
}

/// The active areas with their ids, oldest first, without those of archived cases.
pub async fn active_areas(conn: &mut PgConnection) -> Result<Vec<(String, Area)>, sqlx::Error> {
    let shapes = sqlx::query!(
        r#"SELECT a.id, ST_AsGeoJSON(a.geom)::jsonb AS "geometry!"
           FROM geo.aoi a LEFT JOIN core."case" c ON c.id = a.case_id
           WHERE a.active AND (c.id IS NULL OR c.status <> 'archived')
           ORDER BY a.id"#
    )
    .fetch_all(conn)
    .await?;
    let mut areas = Vec::with_capacity(shapes.len());
    for shape in shapes {
        match Area::from_geojson(&shape.geometry) {
            Ok(area) => areas.push((shape.id, area)),
            Err(error) => {
                tracing::warn!(module = "collector", aoi_id = shape.id, error, "collector.area_unusable");
            }
        }
    }
    Ok(areas)
}

/// The newest stored position of each aircraft seen in the last two hours, for a collector that starts.
pub async fn last_positions(conn: &mut PgConnection) -> Result<Vec<(String, Last)>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT DISTINCT ON (icao24) icao24, ts, lat, lon, on_ground
         FROM geo.aircraft_position WHERE ts > now() - interval '2 hours'
         ORDER BY icao24, ts DESC"
    )
    .fetch_all(conn)
    .await?;
    let last = |lat, lon, ts, on_ground| Last { ts, lat, lon, on_ground };
    Ok(rows.into_iter().map(|r| (r.icao24, last(r.lat, r.lon, r.ts, r.on_ground))).collect())
}

/// The start of the sampling interval `ts` is in.
pub fn bucket(ts: OffsetDateTime, sample_s: u32) -> OffsetDateTime {
    let into = ts.unix_timestamp().rem_euclid(i64::from(sample_s));
    ts - Duration::seconds(into) - Duration::nanoseconds(i64::from(ts.nanosecond()))
}

/// Stores sightings: the position, the sample if it is the first of its interval, and what the
/// aircraft is. `seen` has each aircraft once, in the order of `icao24`, so two writers can't lock
/// each other out.
pub async fn save(
    conn: &mut PgConnection,
    source: &str,
    seen: &[Sighting],
    sample_s: u32,
) -> Result<(), sqlx::Error> {
    fn column<T>(seen: &[Sighting], value: impl Fn(&Sighting) -> T) -> Vec<T> {
        seen.iter().map(value).collect()
    }
    let icao24 = column(seen, |s| s.icao24.clone());
    let ts = column(seen, |s| s.ts);
    let callsign = column(seen, |s| s.callsign.clone());
    sqlx::query!(
        "WITH seen AS (
             SELECT * FROM unnest($1::text[], $2::timestamptz[], $3::timestamptz[], $4::float8[], $5::float8[],
                                  $6::int4[], $7::float4[], $8::float4[], $9::bool[], $10::text[], $11::text[],
                                  $12::text[])
                 AS s (icao24, ts, bucket, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, callsign, squawk,
                       method)
         ), sampled AS (
             INSERT INTO geo.aircraft_sample (bucket, ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground,
                                              icao24, callsign, squawk, method, source)
             SELECT bucket, ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24, callsign, squawk,
                    method, $13 FROM seen
             ON CONFLICT DO NOTHING
         )
         INSERT INTO geo.aircraft_position (ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24,
                                            callsign, squawk, method, source)
         SELECT ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24, callsign, squawk, method, $13
         FROM seen
         ON CONFLICT DO NOTHING",
        &icao24,
        &ts,
        &column(seen, |s| bucket(s.ts, sample_s)),
        &column(seen, |s| s.lat),
        &column(seen, |s| s.lon),
        &column(seen, |s| s.alt_baro_ft) as &[Option<i32>],
        &column(seen, |s| s.gs_kt) as &[Option<f32>],
        &column(seen, |s| s.track_deg) as &[Option<f32>],
        &column(seen, |s| s.on_ground),
        &callsign as &[Option<String>],
        &column(seen, |s| s.squawk.clone()) as &[Option<String>],
        &column(seen, |s| s.method.clone()) as &[Option<String>],
        source
    )
    .execute(&mut *conn)
    .await?;
    // An aircraft that only moved on by a few seconds is left alone: a row rewritten in every round
    // costs more than the positions.
    sqlx::query!(
        "INSERT INTO geo.aircraft AS a (icao24, registration, type_code, military, callsign, first_seen, last_seen)
         SELECT icao24, registration, type_code, military, callsign, ts, ts
         FROM unnest($1::text[], $2::text[], $3::text[], $4::bool[], $5::text[], $6::timestamptz[])
             AS s (icao24, registration, type_code, military, callsign, ts)
         ORDER BY icao24
         ON CONFLICT (icao24) DO UPDATE SET
             registration = COALESCE(EXCLUDED.registration, a.registration),
             type_code = COALESCE(EXCLUDED.type_code, a.type_code),
             military = EXCLUDED.military OR a.military,
             callsign = COALESCE(EXCLUDED.callsign, a.callsign),
             last_seen = GREATEST(EXCLUDED.last_seen, a.last_seen)
         WHERE EXCLUDED.last_seen > a.last_seen + interval '1 minute'
             OR COALESCE(EXCLUDED.registration, a.registration) IS DISTINCT FROM a.registration
             OR COALESCE(EXCLUDED.type_code, a.type_code) IS DISTINCT FROM a.type_code
             OR COALESCE(EXCLUDED.callsign, a.callsign) IS DISTINCT FROM a.callsign
             OR (EXCLUDED.military AND NOT a.military)",
        &icao24,
        &column(seen, |s| s.registration.clone()) as &[Option<String>],
        &column(seen, |s| s.type_code.clone()) as &[Option<String>],
        &column(seen, |s| s.military),
        &callsign as &[Option<String>],
        &ts
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Drops the positions of aircraft and vessels older than `cutoff`; the samples stay. Returns how many
/// chunks went, or rows where the series are plain tables.
pub async fn drop_positions_before(
    conn: &mut PgConnection,
    cutoff: OffsetDateTime,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT geo.drop_positions_before($1) AS "gone!""#, cutoff).fetch_one(conn).await
}

/// Compresses one chunk that ended before `cutoff`. Returns whether there was one.
pub async fn compress_next_chunk(
    conn: &mut PgConnection,
    cutoff: OffsetDateTime,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT geo.compress_next_chunk($1) AS "more!""#, cutoff).fetch_one(conn).await
}

/// Bytes on disk of each series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SeriesBytes {
    pub positions_bytes: i64,
    pub samples_bytes: i64,
    pub vessel_positions_bytes: i64,
    pub vessel_samples_bytes: i64,
}

pub async fn series_bytes(conn: &mut PgConnection) -> Result<SeriesBytes, sqlx::Error> {
    sqlx::query_as!(
        SeriesBytes,
        r#"SELECT geo.series_bytes('aircraft_position') AS "positions_bytes!",
                  geo.series_bytes('aircraft_sample') AS "samples_bytes!",
                  geo.series_bytes('vessel_position') AS "vessel_positions_bytes!",
                  geo.series_bytes('vessel_sample') AS "vessel_samples_bytes!""#
    )
    .fetch_one(conn)
    .await
}

/// What the sources say an aircraft is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Aircraft {
    pub icao24: String,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub military: bool,
    /// The last one it used.
    pub callsign: Option<String>,
    #[serde(serialize_with = "as_time")]
    pub first_seen: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub last_seen: OffsetDateTime,
}

pub async fn aircraft(conn: &mut PgConnection, icao24: &str) -> Result<Option<Aircraft>, sqlx::Error> {
    sqlx::query_as!(
        Aircraft,
        "SELECT icao24, registration, type_code, military, callsign, first_seen, last_seen
         FROM geo.aircraft WHERE icao24 = $1",
        icao24
    )
    .fetch_optional(conn)
    .await
}

/// One point of a track.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    #[serde(serialize_with = "as_time")]
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub alt_baro_ft: Option<i32>,
    pub gs_kt: Option<f32>,
    pub track_deg: Option<f32>,
    pub on_ground: bool,
    pub callsign: Option<String>,
    pub squawk: Option<String>,
    pub method: Option<String>,
    pub source: String,
}

/// An aircraft's or a vessel's track.
#[derive(Debug, Clone, PartialEq)]
pub struct Track<P = Point> {
    pub points: Vec<P>,
    /// The window holds more positions than asked for, so these are one per sampling interval.
    pub sampled: bool,
    /// It holds more samples than that, too: the newest are here.
    pub truncated: bool,
}

impl<P> Track<P> {
    /// Turns what was read, newest first and up to one more than `limit`, into a track. `samples` are
    /// there when the positions were too many.
    pub(crate) fn cut(positions: Vec<P>, samples: Option<Vec<P>>, limit: i64) -> Self {
        let sampled = samples.is_some();
        let mut points = samples.unwrap_or(positions);
        let truncated = i64::try_from(points.len()).is_ok_and(|n| n > limit);
        if truncated {
            points.pop();
        }
        points.reverse();
        Self { points, sampled, truncated }
    }
}

/// Where an aircraft was from `from` to `to`, oldest first, at most `limit` points.
pub async fn track(
    conn: &mut PgConnection,
    icao24: &str,
    from: OffsetDateTime,
    to: OffsetDateTime,
    limit: i64,
) -> Result<Track, sqlx::Error> {
    let positions = read_track(&mut *conn, icao24, from, to, false, limit + 1).await?;
    let over = i64::try_from(positions.len()).is_ok_and(|n| n > limit);
    let samples = if over { Some(read_track(conn, icao24, from, to, true, limit + 1).await?) } else { None };
    Ok(Track::cut(positions, samples, limit))
}

/// Newest first. A sample is the same row as its position, so the union holds it once.
async fn read_track(
    conn: &mut PgConnection,
    icao24: &str,
    from: OffsetDateTime,
    to: OffsetDateTime,
    samples_only: bool,
    limit: i64,
) -> Result<Vec<Point>, sqlx::Error> {
    sqlx::query_as!(
        Point,
        r#"SELECT ts AS "ts!", lat AS "lat!", lon AS "lon!", alt_baro_ft, gs_kt, track_deg,
                  on_ground AS "on_ground!", callsign, squawk, method, source AS "source!"
           FROM (
               SELECT ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, callsign, squawk, method, source
               FROM geo.aircraft_position
               WHERE icao24 = $1 AND ts BETWEEN $2 AND $3 AND NOT $4
               UNION
               SELECT ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, callsign, squawk, method, source
               FROM geo.aircraft_sample
               WHERE icao24 = $1 AND ts BETWEEN $2 AND $3
                   AND bucket BETWEEN $2::timestamptz - interval '1 day' AND $3
           ) p
           ORDER BY ts DESC LIMIT $5"#,
        icao24,
        from,
        to,
        samples_only,
        limit
    )
    .fetch_all(conn)
    .await
}

/// Where an aircraft was at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Placed {
    pub icao24: String,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub military: bool,
    #[serde(flatten)]
    pub point: Point,
}

/// West, south, east, north.
pub type Bbox = [f64; 4];

/// The last position of each aircraft in the box in the `within` before `at`, by address.
/// `samples` asks the samples, for a time whose positions are gone.
pub async fn placed_at(
    conn: &mut PgConnection,
    [west, south, east, north]: Bbox,
    at: OffsetDateTime,
    within: Duration,
    samples: bool,
    limit: i64,
) -> Result<Vec<Placed>, sqlx::Error> {
    // The last position first, then the box: an aircraft that left it isn't there any more.
    let rows = sqlx::query!(
        r#"SELECT p.icao24 AS "icao24!", a.registration AS "registration?", a.type_code AS "type_code?",
                  COALESCE(a.military, false) AS "military!", p.ts AS "ts!", p.lat AS "lat!", p.lon AS "lon!",
                  p.alt_baro_ft, p.gs_kt, p.track_deg, p.on_ground AS "on_ground!", p.callsign, p.squawk,
                  p.method, p.source AS "source!"
           FROM (
               SELECT DISTINCT ON (icao24) * FROM (
                   SELECT ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24, callsign, squawk,
                          method, source
                   FROM geo.aircraft_position WHERE ts > $1 AND ts <= $2 AND NOT $3
                   UNION ALL
                   SELECT ts, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24, callsign, squawk,
                          method, source
                   FROM geo.aircraft_sample
                   WHERE ts > $1 AND ts <= $2 AND $3
                       AND bucket BETWEEN $1::timestamptz - interval '1 day' AND $2
               ) every
               ORDER BY icao24, ts DESC
           ) p LEFT JOIN geo.aircraft a ON a.icao24 = p.icao24
           WHERE p.lat BETWEEN $5 AND $7 AND p.lon BETWEEN $4 AND $6
           ORDER BY p.icao24 LIMIT $8"#,
        at - within,
        at,
        samples,
        west,
        south,
        east,
        north,
        limit
    )
    .fetch_all(conn)
    .await?;
    let placed = rows.into_iter().map(|r| Placed {
        icao24: r.icao24,
        registration: r.registration,
        type_code: r.type_code,
        military: r.military,
        point: Point {
            ts: r.ts,
            lat: r.lat,
            lon: r.lon,
            alt_baro_ft: r.alt_baro_ft,
            gs_kt: r.gs_kt,
            track_deg: r.track_deg,
            on_ground: r.on_ground,
            callsign: r.callsign,
            squawk: r.squawk,
            method: r.method,
            source: r.source,
        },
    });
    Ok(placed.collect())
}

/// Whether there is such a case.
pub async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM core."case" WHERE id = $1) AS "found!""#, case_id)
        .fetch_one(conn)
        .await
}

/// An area of interest.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Aoi {
    pub id: String,
    pub case_id: Option<String>,
    pub name: String,
    pub geometry: Value,
    pub active: bool,
    #[serde(serialize_with = "as_time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub updated_at: OffsetDateTime,
}

/// The areas, oldest first: all of them, those of `case_id`, or the one with `id`.
pub async fn aois(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    id: Option<&str>,
) -> Result<Vec<Aoi>, sqlx::Error> {
    sqlx::query_as!(
        Aoi,
        r#"SELECT id, case_id, name, ST_AsGeoJSON(geom)::jsonb AS "geometry!", active, created_at, updated_at
           FROM geo.aoi
           WHERE ($1::text IS NULL OR case_id = $1) AND ($2::text IS NULL OR id = $2)
           ORDER BY id"#,
        case_id,
        id
    )
    .fetch_all(conn)
    .await
}

/// Whether the polygon's sides cross or touch, and where. `None` when it is a proper one.
pub async fn shape_fault(conn: &mut PgConnection, area: &Area) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT CASE WHEN ST_IsValid(g) THEN NULL ELSE ST_IsValidReason(g) END
           FROM ST_GeomFromGeoJSON($1::text) g"#,
        area.to_geojson().to_string()
    )
    .fetch_one(conn)
    .await
}

fn entry(action: &str, case_id: Option<&str>, subject: &str, id: &str) -> Entry {
    let entry = Entry::new("operator", action).subject(subject, id);
    match case_id {
        Some(case_id) => entry.case(case_id),
        None => entry,
    }
}

pub async fn create_aoi(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    name: &str,
    area: &Area,
    active: bool,
) -> Result<String, AuditError> {
    let id = new_id();
    let geometry = area.to_geojson();
    sqlx::query!(
        "INSERT INTO geo.aoi (id, case_id, name, geom, active)
         VALUES ($1, $2, $3, ST_GeomFromGeoJSON($4::text), $5)",
        id,
        case_id,
        name,
        geometry.to_string(),
        active
    )
    .execute(&mut *conn)
    .await?;
    let entry = entry("aoi.create", case_id, "aoi", &id).detail("name", name).detail("geometry", geometry);
    audit::append(conn, entry.detail("active", active)).await?;
    Ok(id)
}

/// Changes what is given. `false` when there is no such area.
pub async fn update_aoi(
    conn: &mut PgConnection,
    id: &str,
    name: Option<&str>,
    area: Option<&Area>,
    active: Option<bool>,
) -> Result<bool, AuditError> {
    let geometry = area.map(Area::to_geojson);
    let row = sqlx::query!(
        "UPDATE geo.aoi SET name = COALESCE($2, name), active = COALESCE($3, active),
             geom = COALESCE(ST_GeomFromGeoJSON($4::text), geom), updated_at = now()
         WHERE id = $1 RETURNING case_id",
        id,
        name,
        active,
        geometry.as_ref().map(Value::to_string)
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else { return Ok(false) };
    let mut entry = entry("aoi.update", row.case_id.as_deref(), "aoi", id);
    for (key, value) in
        [("name", name.map(Value::from)), ("active", active.map(Value::from)), ("geometry", geometry)]
    {
        if let Some(value) = value {
            entry = entry.detail(key, value);
        }
    }
    audit::append(conn, entry).await?;
    Ok(true)
}

/// Deletes the area. The positions collected in it stay.
pub async fn delete_aoi(conn: &mut PgConnection, id: &str) -> Result<bool, AuditError> {
    let row = sqlx::query!("DELETE FROM geo.aoi WHERE id = $1 RETURNING case_id, name", id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else { return Ok(false) };
    audit::append(conn, entry("aoi.delete", row.case_id.as_deref(), "aoi", id).detail("name", row.name))
        .await?;
    Ok(true)
}

/// A watched aircraft or vessel, with what was last seen under its identifier.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Watch {
    pub id: String,
    pub case_id: Option<String>,
    pub kind: String,
    pub id_type: String,
    pub identifier: String,
    pub label: String,
    pub active: bool,
    #[serde(serialize_with = "as_time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub updated_at: OffsetDateTime,
    /// The aircraft seen last under this identifier.
    pub aircraft: Option<Aircraft>,
    /// The vessel with this MMSI, once heard.
    pub vessel: Option<Vessel>,
}

/// The watches, oldest first: all of them, those of `case_id`, or the one with `id`.
pub async fn watches(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    id: Option<&str>,
) -> Result<Vec<Watch>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT w.id, w.case_id, w.kind, w.id_type, w.identifier, w.label, w.active, w.created_at, w.updated_at,
                  a.icao24 AS "icao24?", a.registration, a.type_code, a.military AS "military?", a.callsign,
                  a.first_seen AS "first_seen?", a.last_seen AS "last_seen?"
           FROM geo.watch w LEFT JOIN LATERAL (
               SELECT * FROM geo.aircraft a
               WHERE (w.id_type = 'icao24' AND a.icao24 = w.identifier)
                   OR (w.id_type = 'registration' AND a.registration = w.identifier)
                   OR (w.id_type = 'callsign' AND a.callsign = w.identifier)
               ORDER BY a.last_seen DESC LIMIT 1
           ) a ON true
           WHERE ($1::text IS NULL OR w.case_id = $1) AND ($2::text IS NULL OR w.id = $2)
           ORDER BY w.id"#,
        case_id,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mmsi = |identifier: &str| identifier.parse::<i32>().ok();
    let ships: Vec<i32> =
        rows.iter().filter(|r| r.kind == "vessel").filter_map(|r| mmsi(&r.identifier)).collect();
    let ships = fleet::vessels(conn, &ships).await?;
    let watch = rows.into_iter().map(|r| {
        let vessel = (r.kind == "vessel")
            .then(|| ships.iter().find(|v| mmsi(&r.identifier) == Some(v.mmsi)).cloned())
            .flatten();
        let aircraft = match (r.icao24, r.first_seen, r.last_seen) {
            (Some(icao24), Some(first_seen), Some(last_seen)) => Some(Aircraft {
                icao24,
                registration: r.registration,
                type_code: r.type_code,
                military: r.military.unwrap_or_default(),
                callsign: r.callsign,
                first_seen,
                last_seen,
            }),
            _ => None,
        };
        Watch {
            id: r.id,
            case_id: r.case_id,
            kind: r.kind,
            id_type: r.id_type,
            identifier: r.identifier,
            label: r.label,
            active: r.active,
            created_at: r.created_at,
            updated_at: r.updated_at,
            aircraft,
            vessel,
        }
    });
    Ok(watch.collect())
}

/// Starts to watch an aircraft or a vessel. `None` when the case watches it already.
pub async fn create_watch(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    subject: Subject,
    identifier: &str,
    label: &str,
    active: bool,
) -> Result<Option<String>, AuditError> {
    let id = new_id();
    let done = sqlx::query!(
        "INSERT INTO geo.watch (id, case_id, kind, id_type, identifier, label, active)
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
        id,
        case_id,
        subject.kind(),
        subject.as_str(),
        identifier,
        label,
        active
    )
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(None);
    }
    let entry = entry("watch.create", case_id, "watch", &id)
        .detail("id_type", subject.as_str())
        .detail("identifier", identifier)
        .detail("active", active);
    audit::append(conn, entry).await?;
    Ok(Some(id))
}

/// Changes what is given. `false` when there is no such watch.
pub async fn update_watch(
    conn: &mut PgConnection,
    id: &str,
    label: Option<&str>,
    active: Option<bool>,
) -> Result<bool, AuditError> {
    let row = sqlx::query!(
        "UPDATE geo.watch SET label = COALESCE($2, label), active = COALESCE($3, active), updated_at = now()
         WHERE id = $1 RETURNING case_id",
        id,
        label,
        active
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else { return Ok(false) };
    let mut entry = entry("watch.update", row.case_id.as_deref(), "watch", id);
    if let Some(label) = label {
        entry = entry.detail("label", label);
    }
    if let Some(active) = active {
        entry = entry.detail("active", active);
    }
    audit::append(conn, entry).await?;
    Ok(true)
}

/// Stops watching. The positions collected stay.
pub async fn delete_watch(conn: &mut PgConnection, id: &str) -> Result<bool, AuditError> {
    let row = sqlx::query!("DELETE FROM geo.watch WHERE id = $1 RETURNING case_id, id_type, identifier", id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else { return Ok(false) };
    let entry = entry("watch.delete", row.case_id.as_deref(), "watch", id)
        .detail("id_type", row.id_type)
        .detail("identifier", row.identifier);
    audit::append(conn, entry).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn nfr010_a_sampling_interval_starts_on_the_clock() {
        assert_eq!(bucket(datetime!(2026-12-20 12:04:59.999 UTC), 300), datetime!(2026-12-20 12:00 UTC));
        assert_eq!(bucket(datetime!(2026-12-20 12:05 UTC), 300), datetime!(2026-12-20 12:05 UTC));
        assert_eq!(bucket(datetime!(2026-12-20 23:59:30.5 UTC), 86_400), datetime!(2026-12-20 0:00 UTC));
    }
}
