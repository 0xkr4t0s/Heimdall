//! The minute tick over the areas with alerts: it reads the positions that came in, keeps who is in each
//! area, and raises one alert per area for everything that happened there since the last tick.

use std::collections::{BTreeMap, HashMap, HashSet};

use heimdall_collector::Area;
use heimdall_collector::flights::STATUS_KEY as FLIGHTS_STATUS_KEY;
use heimdall_collector::process::HEARTBEAT_KEY;
use heimdall_collector::ships::SHIPS_STATUS_KEY;
use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::input::datetime;
use heimdall_graph::routes::output::pydantic_time;
use heimdall_store::Database;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use super::presence::{Event, Fix, How, Kind, LANDING_FT, Path, Presence, Watched, What};
use crate::Result;
use crate::alerts::{AlertKind, NewAlert, raise};

/// How far back each tick reads again: a position is stored some time after it was sent.
const LATE: Duration = Duration::minutes(10);
/// What came in while no worker ran is made up for, up to this.
const CATCH_UP: Duration = Duration::hours(6);
/// Longer than this without a look, and nobody knows whether the collector was listening.
const GAP: Duration = Duration::minutes(10);
/// The flight services have answered within this, or aircraft aren't being heard.
const ANSWERED_WITHIN: Duration = Duration::minutes(5);
/// How far back the last place outside is looked for.
const BEFORE: Duration = Duration::DAY;
/// How often an area is looked at for loitering: it reads the whole time that counts.
const LOITER_EVERY: Duration = Duration::minutes(5);
/// The most events an alert names; its counts cover all of them.
const MAX_EVENTS: usize = 50;
/// The AIS states of a ship at rest: at anchor, moored, aground.
const AT_REST: [i16; 3] = [1, 5, 6];

/// Looks after the alerts on areas (GEO-007).
pub struct Areas<'a> {
    pub db: &'a Database,
    pub redis: &'a ConnectionManager,
}

/// Whether the collector hears anything at the moment.
#[derive(Debug, Clone, Default)]
struct Hearing {
    aircraft: bool,
    vessels: bool,
    /// Areas that are more than the ship network allows.
    without_vessels: HashSet<String>,
    vessels_left_out: HashSet<String>,
}

/// An area with its alerts.
struct Row {
    aoi_id: String,
    case_id: Option<String>,
    name: String,
    area: Area,
    shape: String,
    aircraft: bool,
    vessels: bool,
    any: bool,
    enter: bool,
    leave: bool,
    dark_min: Option<i32>,
    loiter_min: Option<i32>,
    severity: AlertSeverity,
    since: OffsetDateTime,
    checked_at: Option<OffsetDateTime>,
    loiter_checked_at: Option<OffsetDateTime>,
    aircraft_since: Option<OffsetDateTime>,
    vessels_since: Option<OffsetDateTime>,
}

impl Row {
    fn looks_at(&self, kind: Kind) -> bool {
        match kind {
            Kind::Aircraft => self.aircraft,
            Kind::Vessel => self.vessels,
        }
    }

    fn dark(&self) -> Option<Duration> {
        self.dark_min.map(|m| Duration::minutes(m.into()))
    }

    /// Whether the operator wants to hear of it.
    fn wants(&self, kind: Kind, what: What, watched: bool) -> bool {
        self.looks_at(kind)
            && match what {
                What::Loiter => self.loiter_min.is_some(),
                What::Enter => self.enter && (self.any || watched),
                What::Leave => self.leave && (self.any || watched),
                What::Dark | What::Back => self.dark_min.is_some() && (self.any || watched),
            }
    }
}

/// A watched aircraft or ship.
#[derive(Default)]
struct Follow {
    /// The operator's own name for it.
    label: String,
    /// Watched in the area's case, or outside any.
    here: bool,
}

/// An event as the alert has it.
#[derive(Debug, Serialize)]
struct Told {
    what: What,
    how: Option<How>,
    kind: Kind,
    id: String,
    name: String,
    ts: String,
    lat: f64,
    lon: f64,
    speed_kt: Option<f32>,
    silent_s: Option<i64>,
}

type Id = (Kind, String);

impl Areas<'_> {
    /// Looks at every active area with alerts and returns how many alerts it raised. An area that fails
    /// doesn't stop the others.
    pub async fn tick(&self, now: OffsetDateTime) -> Result<usize> {
        // As the collector chooses its areas: those of an archived case rest.
        let ids = sqlx::query_scalar!(
            r#"SELECT w.aoi_id FROM monitors.area_alert w JOIN geo.aoi a ON a.id = w.aoi_id
                 LEFT JOIN core."case" c ON c.id = a.case_id
               WHERE a.active AND (c.id IS NULL OR c.status <> 'archived') ORDER BY w.aoi_id"#
        )
        .fetch_all(self.db.pool())
        .await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let hearing = self.hearing(now).await?;
        let mut raised = 0;
        for id in ids {
            match self.look(&id, &hearing, now).await {
                Ok(told) => raised += usize::from(told),
                Err(error) => {
                    tracing::error!(module = "monitors", aoi_id = %id, %error, "area_alert.failed");
                }
            }
        }
        Ok(raised)
    }

    /// What the collector says of itself. Its heartbeat runs out when it stops.
    async fn hearing(&self, now: OffsetDateTime) -> Result<Hearing> {
        let (heartbeat, flights, ships): (Option<String>, Option<String>, Option<String>) =
            self.redis.clone().mget(&[HEARTBEAT_KEY, FLIGHTS_STATUS_KEY, SHIPS_STATUS_KEY]).await?;
        if heartbeat.is_none() {
            return Ok(Hearing::default());
        }
        let read = |text: Option<String>| text.and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let (flights, ships) = (read(flights).unwrap_or_default(), read(ships).unwrap_or_default());
        let answered = flights.as_array().into_iter().flatten();
        let answered = answered.filter_map(|s| datetime(s["last_ok"].as_str()?).ok()).max();
        let names = |list: &Value| {
            list.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
        };
        Ok(Hearing {
            aircraft: answered.is_some_and(|at| now - at < ANSWERED_WITHIN),
            vessels: ships["connected"] == true,
            without_vessels: names(&ships["areas_left_out"]),
            vessels_left_out: names(&ships["vessels_left_out"]),
        })
    }

    async fn look(&self, id: &str, hearing: &Hearing, now: OffsetDateTime) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        // Another worker has it, or it was deleted.
        let Some(row) = lock(&mut tx, id, now).await? else { return Ok(false) };
        let continued = row.checked_at.is_some_and(|at| now - at <= GAP);
        let hears = |kind| match kind {
            Kind::Aircraft => hearing.aircraft,
            Kind::Vessel => hearing.vessels && !hearing.without_vessels.contains(id),
        };
        let from = row.checked_at.unwrap_or(now).max(now - CATCH_UP) - LATE;
        let mut known = presences(&mut tx, id).await?;
        let follows = follows(&mut tx, row.case_id.as_deref()).await?;
        let mut events: Vec<(Id, Event)> = Vec::new();
        let mut since = HashMap::new();
        let mut touched: HashSet<Id> = HashSet::new();
        let mut gone: Vec<Id> = Vec::new();
        for kind in Kind::ALL {
            let before = match kind {
                Kind::Aircraft => row.aircraft_since,
                Kind::Vessel => row.vessels_since,
            };
            let heard_since = before.filter(|_| continued && hears(kind)).unwrap_or(now);
            since.insert(kind, heard_since);
            let watched = Watched { area: &row.area, kind, since: row.since, heard_since };
            let inside: Vec<&str> =
                known.iter().filter(|((k, _), _)| *k == kind).map(|((_, id), _)| id.as_str()).collect();
            let fixes = fixes(&mut tx, kind, &row.area, &inside, from).await?;
            let new: Vec<(&str, OffsetDateTime)> = fixes
                .iter()
                .filter(|(id, f)| {
                    !known.contains_key(&(kind, (*id).clone()))
                        && f.iter().any(|f| row.area.contains(f.lat, f.lon))
                })
                .filter_map(|(id, f)| {
                    let first = f.iter().find(|f| row.area.contains(f.lat, f.lon))?;
                    Some((id.as_str(), first.ts))
                })
                .collect();
            let came_from = places_before(&mut tx, kind, &new).await?;
            for (id, fixes) in fixes {
                let key = (kind, id);
                let mut presence = known.remove(&key);
                let mut found = Vec::new();
                for fix in fixes {
                    watched.step(&mut presence, came_from.get(&key.1).copied(), fix, &mut found);
                }
                events.extend(found.into_iter().map(|e| (key.clone(), e)));
                if let Some(presence) = presence {
                    touched.insert(key.clone());
                    known.insert(key, presence);
                }
            }
            for (key, presence) in known.iter_mut().filter(|((k, _), _)| *k == kind) {
                let mut found = Vec::new();
                let was = presence.clone();
                let followed = follows.contains_key(key)
                    && !(kind == Kind::Vessel && hearing.vessels_left_out.contains(&key.1));
                let keep = watched.silence(presence, followed, row.dark(), now, &mut found);
                // One that left is remembered until its last position isn't read again.
                if !keep || (!presence.inside && presence.last.ts < now - LATE) {
                    gone.push(key.clone());
                } else if *presence != was {
                    touched.insert(key.clone());
                }
                events.extend(found.into_iter().map(|e| (key.clone(), e)));
            }
        }
        let loiter_due = row.loiter_checked_at.is_none_or(|at| now - at >= LOITER_EVERY);
        if let Some(minutes) = row.loiter_min.filter(|_| loiter_due) {
            let window = Duration::minutes(minutes.into());
            for kind in Kind::ALL.into_iter().filter(|k| row.looks_at(*k)) {
                let stayed = |p: &Presence| {
                    p.inside
                        && !p.loitering
                        && p.last.ts > now - kind.settling()
                        && p.entered_at.is_none_or(|at| at <= now - window)
                };
                let ids: Vec<&str> = known
                    .iter()
                    .filter(|((k, _), p)| *k == kind && stayed(p))
                    .map(|((_, id), _)| id.as_str())
                    .collect();
                for id in loitering(&mut tx, kind, &ids, now, window).await? {
                    let key = (kind, id);
                    if let Some(p) = known.get_mut(&key) {
                        p.loitering = true;
                        events.push((
                            key.clone(),
                            Event { what: What::Loiter, how: None, fix: p.last, silent: None },
                        ));
                        touched.insert(key);
                    }
                }
            }
        }
        remember(&mut tx, id, &known, &touched, &gone).await?;
        sqlx::query!(
            "UPDATE monitors.area_alert SET shape = $2, since = $3, checked_at = $4, aircraft_since = $5,
                 vessels_since = $6, loiter_checked_at = CASE WHEN $7 THEN $4 ELSE loiter_checked_at END
             WHERE aoi_id = $1",
            id,
            row.shape,
            row.since,
            now,
            since[&Kind::Aircraft],
            since[&Kind::Vessel],
            loiter_due
        )
        .execute(&mut *tx)
        .await?;
        let here = |key: &Id| follows.get(key).is_some_and(|f| f.here);
        events.retain(|(key, event)| row.wants(key.0, event.what, here(key)));
        let told = !events.is_empty();
        if told {
            events.sort_by(|(a, x), (b, y)| (x.fix.ts, a, x.what).cmp(&(y.fix.ts, b, y.what)));
            tell(&mut tx, &row, &follows, events).await?;
        }
        tx.commit().await?;
        Ok(told)
    }
}

/// The area, locked. A changed shape starts over: who is in it now is not known yet.
async fn lock(conn: &mut PgConnection, id: &str, now: OffsetDateTime) -> Result<Option<Row>> {
    let row = sqlx::query!(
        r#"SELECT w.*, a.case_id, a.name, md5(ST_AsBinary(a.geom)) AS "now_shape!", ST_AsGeoJSON(a.geom)::jsonb AS "geometry!"
           FROM monitors.area_alert w JOIN geo.aoi a ON a.id = w.aoi_id
           WHERE w.aoi_id = $1 FOR UPDATE OF w SKIP LOCKED"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let area = match Area::from_geojson(&r.geometry) {
        Ok(area) => area,
        Err(error) => {
            tracing::warn!(module = "monitors", aoi_id = id, error, "area_alert.area_unusable");
            return Ok(None);
        }
    };
    let same = r.shape.as_deref() == Some(r.now_shape.as_str());
    if !same {
        sqlx::query!("DELETE FROM monitors.area_mover WHERE aoi_id = $1", id).execute(conn).await?;
    }
    Ok(Some(Row {
        aoi_id: r.aoi_id,
        case_id: r.case_id,
        name: r.name,
        area,
        shape: r.now_shape,
        aircraft: r.aircraft,
        vessels: r.vessels,
        any: r.who == "any",
        enter: r.enter,
        leave: r.leave,
        dark_min: r.dark_min,
        loiter_min: r.loiter_min,
        severity: crate::engine::severity(&r.severity),
        since: r.since.filter(|_| same).unwrap_or(now),
        checked_at: r.checked_at.filter(|_| same),
        loiter_checked_at: r.loiter_checked_at.filter(|_| same),
        aircraft_since: r.aircraft_since.filter(|_| same),
        vessels_since: r.vessels_since.filter(|_| same),
    }))
}

async fn presences(conn: &mut PgConnection, aoi_id: &str) -> Result<BTreeMap<Id, Presence>, sqlx::Error> {
    let rows =
        sqlx::query!("SELECT * FROM monitors.area_mover WHERE aoi_id = $1", aoi_id).fetch_all(conn).await?;
    let read = rows.into_iter().map(|r| {
        let kind = if r.kind == Kind::Aircraft.as_str() { Kind::Aircraft } else { Kind::Vessel };
        let last = Fix {
            ts: r.ts,
            lat: r.lat,
            lon: r.lon,
            speed_kt: r.speed_kt,
            course_deg: r.course_deg,
            landed: r.landed,
        };
        let presence = Presence {
            inside: r.inside,
            entered_at: r.entered_at,
            last,
            dark: r.dark,
            loitering: r.loitering,
        };
        ((kind, r.mover_id), presence)
    });
    Ok(read.collect())
}

/// The watched aircraft and ships that were heard at some time, without those of archived cases. An
/// aircraft watched by registration or callsign is the one that last used it.
async fn follows(conn: &mut PgConnection, case_id: Option<&str>) -> Result<HashMap<Id, Follow>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT w.kind, coalesce(a.icao24, w.identifier) AS "id!", w.label,
                  ($1::varchar IS NULL OR w.case_id IS NULL OR w.case_id = $1) AS "here!"
           FROM geo.watch w LEFT JOIN core."case" c ON c.id = w.case_id
             LEFT JOIN geo.aircraft a ON w.kind = 'aircraft'
               AND ((w.id_type = 'icao24' AND a.icao24 = w.identifier)
                 OR (w.id_type = 'registration' AND a.registration = w.identifier)
                 OR (w.id_type = 'callsign' AND a.callsign = w.identifier))
           WHERE w.active AND (c.id IS NULL OR c.status <> 'archived')
             AND (w.kind = 'vessel' OR a.icao24 IS NOT NULL)
           ORDER BY w.id"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    let mut follows: HashMap<Id, Follow> = HashMap::new();
    for r in rows {
        let kind = if r.kind == Kind::Aircraft.as_str() { Kind::Aircraft } else { Kind::Vessel };
        let follow = follows.entry((kind, r.id)).or_default();
        if r.here {
            follow.here = true;
            if follow.label.is_empty() {
                follow.label = r.label;
            }
        }
    }
    Ok(follows)
}

/// The positions since `from` of what is known here and of everything in the box around the area, by
/// aircraft or ship, each in order of time.
async fn fixes(
    conn: &mut PgConnection,
    kind: Kind,
    area: &Area,
    known: &[&str],
    from: OffsetDateTime,
) -> Result<BTreeMap<String, Vec<Fix>>, sqlx::Error> {
    let [west, south, east, north] = area.bounds();
    let mut fixes: BTreeMap<String, Vec<Fix>> = BTreeMap::new();
    match kind {
        Kind::Aircraft => {
            let ids: Vec<String> = known.iter().map(|id| (*id).to_owned()).collect();
            let rows = sqlx::query!(
                "SELECT icao24, ts, lat, lon, gs_kt, track_deg, on_ground, alt_baro_ft FROM geo.aircraft_position
                 WHERE ts > $1 AND ((lat BETWEEN $3 AND $5 AND lon BETWEEN $2 AND $4) OR icao24 = ANY($6))
                 ORDER BY ts",
                from,
                west,
                south,
                east,
                north,
                &ids
            )
            .fetch_all(conn)
            .await?;
            for r in rows {
                fixes.entry(r.icao24).or_default().push(Fix {
                    ts: r.ts,
                    lat: r.lat,
                    lon: r.lon,
                    speed_kt: r.gs_kt,
                    course_deg: r.track_deg,
                    landed: r.on_ground || r.alt_baro_ft.is_some_and(|ft| ft < LANDING_FT),
                });
            }
        }
        Kind::Vessel => {
            let rows = sqlx::query!(
                "SELECT mmsi, ts, lat, lon, sog_kt, cog_deg FROM geo.vessel_position
                 WHERE ts > $1 AND ((lat BETWEEN $3 AND $5 AND lon BETWEEN $2 AND $4) OR mmsi = ANY($6))
                 ORDER BY ts",
                from,
                west,
                south,
                east,
                north,
                &mmsis(known)
            )
            .fetch_all(conn)
            .await?;
            for r in rows {
                fixes.entry(r.mmsi.to_string()).or_default().push(Fix {
                    ts: r.ts,
                    lat: r.lat,
                    lon: r.lon,
                    speed_kt: r.sog_kt,
                    course_deg: r.cog_deg,
                    landed: false,
                });
            }
        }
    }
    Ok(fixes)
}

fn mmsis(ids: &[&str]) -> Vec<i32> {
    ids.iter().filter_map(|id| id.parse().ok()).collect()
}

/// Where each was last stored before the time given with it.
async fn places_before(
    conn: &mut PgConnection,
    kind: Kind,
    new: &[(&str, OffsetDateTime)],
) -> Result<HashMap<String, (f64, f64)>, sqlx::Error> {
    if new.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = new.iter().map(|(id, _)| (*id).to_owned()).collect();
    let times: Vec<OffsetDateTime> = new.iter().map(|(_, ts)| *ts).collect();
    let since = times.iter().min().copied().unwrap_or(OffsetDateTime::UNIX_EPOCH) - BEFORE;
    let places = match kind {
        Kind::Aircraft => sqlx::query!(
            r#"SELECT n.id AS "id!", p.lat, p.lon FROM unnest($1::text[], $2::timestamptz[]) AS n (id, ts)
                 CROSS JOIN LATERAL (SELECT lat, lon FROM geo.aircraft_position p
                                     WHERE p.icao24 = n.id AND p.ts < n.ts AND p.ts > $3
                                     ORDER BY p.ts DESC LIMIT 1) p"#,
            &ids,
            &times,
            since
        )
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|r| (r.id, (r.lat, r.lon)))
        .collect(),
        Kind::Vessel => sqlx::query!(
            r#"SELECT n.id AS "id!", p.lat, p.lon FROM unnest($1::text[], $2::timestamptz[]) AS n (id, ts)
                 CROSS JOIN LATERAL (SELECT lat, lon FROM geo.vessel_position p
                                     WHERE p.mmsi = n.id::int4 AND p.ts < n.ts AND p.ts > $3
                                     ORDER BY p.ts DESC LIMIT 1) p"#,
            &ids,
            &times,
            since
        )
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|r| (r.id, (r.lat, r.lon)))
        .collect(),
    };
    Ok(places)
}

/// Which of these loitered for the last `window`.
async fn loitering(
    conn: &mut PgConnection,
    kind: Kind,
    ids: &[&str],
    now: OffsetDateTime,
    window: Duration,
) -> Result<Vec<String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut paths: BTreeMap<String, Path> = BTreeMap::new();
    let mut go = |id: String, ts, lat, lon, rests: bool| {
        let path =
            paths.entry(id).and_modify(|p| p.go(ts, lat, lon)).or_insert_with(|| Path::new(ts, lat, lon));
        path.rested |= rests;
    };
    match kind {
        Kind::Aircraft => {
            let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
            let rows = sqlx::query!(
                "SELECT icao24, ts, lat, lon, on_ground FROM geo.aircraft_position
                 WHERE icao24 = ANY($1) AND ts > $2 AND ts <= $3 ORDER BY ts",
                &ids,
                now - window,
                now
            )
            .fetch_all(conn)
            .await?;
            rows.into_iter().for_each(|r| go(r.icao24, r.ts, r.lat, r.lon, r.on_ground));
        }
        Kind::Vessel => {
            let rows = sqlx::query!(
                "SELECT mmsi, ts, lat, lon, nav_status FROM geo.vessel_position
                 WHERE mmsi = ANY($1) AND ts > $2 AND ts <= $3 ORDER BY ts",
                &mmsis(ids),
                now - window,
                now
            )
            .fetch_all(conn)
            .await?;
            rows.into_iter().for_each(|r| {
                let rests = r.nav_status.is_some_and(|s| AT_REST.contains(&s));
                go(r.mmsi.to_string(), r.ts, r.lat, r.lon, rests);
            });
        }
    }
    Ok(paths.into_iter().filter(|(_, path)| path.loiters(kind, window)).map(|(id, _)| id).collect())
}

/// Writes what changed.
async fn remember(
    conn: &mut PgConnection,
    aoi_id: &str,
    known: &BTreeMap<Id, Presence>,
    touched: &HashSet<Id>,
    gone: &[Id],
) -> Result<(), sqlx::Error> {
    fn column<T>(rows: &[(&Id, &Presence)], value: impl Fn(&Id, &Presence) -> T) -> Vec<T> {
        rows.iter().map(|(id, p)| value(id, p)).collect()
    }
    if !gone.is_empty() {
        let (kinds, ids): (Vec<String>, Vec<String>) =
            gone.iter().map(|(kind, id)| (kind.as_str().to_owned(), id.clone())).unzip();
        sqlx::query!(
            "DELETE FROM monitors.area_mover m USING unnest($2::text[], $3::text[]) AS g (kind, id)
             WHERE m.aoi_id = $1 AND m.kind = g.kind AND m.mover_id = g.id",
            aoi_id,
            &kinds,
            &ids
        )
        .execute(&mut *conn)
        .await?;
    }
    let left: HashSet<&Id> = gone.iter().collect();
    let rows: Vec<(&Id, &Presence)> =
        known.iter().filter(|(id, _)| touched.contains(*id) && !left.contains(id)).collect();
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query!(
        "INSERT INTO monitors.area_mover (aoi_id, kind, mover_id, inside, entered_at, ts, lat, lon, speed_kt,
                                          course_deg, landed, dark, loitering)
         SELECT $1, * FROM unnest($2::text[], $3::text[], $4::bool[], $5::timestamptz[], $6::timestamptz[],
                                  $7::float8[], $8::float8[], $9::float4[], $10::float4[], $11::bool[],
                                  $12::bool[], $13::bool[])
         ON CONFLICT (aoi_id, kind, mover_id) DO UPDATE SET inside = EXCLUDED.inside,
             entered_at = EXCLUDED.entered_at, ts = EXCLUDED.ts, lat = EXCLUDED.lat, lon = EXCLUDED.lon,
             speed_kt = EXCLUDED.speed_kt, course_deg = EXCLUDED.course_deg, landed = EXCLUDED.landed,
             dark = EXCLUDED.dark, loitering = EXCLUDED.loitering",
        aoi_id,
        &column(&rows, |id, _| id.0.as_str().to_owned()),
        &column(&rows, |id, _| id.1.clone()),
        &column(&rows, |_, p| p.inside),
        &column(&rows, |_, p| p.entered_at) as &[Option<OffsetDateTime>],
        &column(&rows, |_, p| p.last.ts),
        &column(&rows, |_, p| p.last.lat),
        &column(&rows, |_, p| p.last.lon),
        &column(&rows, |_, p| p.last.speed_kt) as &[Option<f32>],
        &column(&rows, |_, p| p.last.course_deg) as &[Option<f32>],
        &column(&rows, |_, p| p.last.landed),
        &column(&rows, |_, p| p.dark),
        &column(&rows, |_, p| p.loitering)
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// What each is called: the operator's name for it, or what it says of itself.
async fn names(
    conn: &mut PgConnection,
    follows: &HashMap<Id, Follow>,
    ids: &[Id],
) -> Result<HashMap<Id, String>, sqlx::Error> {
    let of =
        |kind| ids.iter().filter(move |(k, _)| *k == kind).map(|(_, id)| id.as_str()).collect::<Vec<_>>();
    let aircraft: Vec<String> = of(Kind::Aircraft).into_iter().map(str::to_owned).collect();
    let mut names: HashMap<Id, String> = sqlx::query!(
        "SELECT icao24, callsign, registration FROM geo.aircraft WHERE icao24 = ANY($1)",
        &aircraft
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter_map(|r| Some(((Kind::Aircraft, r.icao24), r.callsign.or(r.registration)?)))
    .collect();
    let vessels = sqlx::query!(
        r#"SELECT mmsi, name AS "name!" FROM geo.vessel WHERE mmsi = ANY($1) AND name <> ''"#,
        &mmsis(&of(Kind::Vessel))
    )
    .fetch_all(conn)
    .await?;
    names.extend(vessels.into_iter().map(|r| ((Kind::Vessel, r.mmsi.to_string()), r.name)));
    for id in ids {
        if let Some(follow) = follows.get(id).filter(|f| !f.label.is_empty()) {
            names.insert(id.clone(), follow.label.clone());
        }
    }
    Ok(names)
}

async fn tell(
    conn: &mut PgConnection,
    row: &Row,
    follows: &HashMap<Id, Follow>,
    events: Vec<(Id, Event)>,
) -> Result<()> {
    let mut counts: BTreeMap<What, usize> = BTreeMap::new();
    for (_, event) in &events {
        *counts.entry(event.what).or_default() += 1;
    }
    let all = events.len();
    let named: Vec<(Id, Event)> = events.into_iter().take(MAX_EVENTS).collect();
    let ids: Vec<Id> = named.iter().map(|(id, _)| id.clone()).collect();
    let mut names = names(&mut *conn, follows, &ids).await?;
    let told: Vec<Told> = named
        .into_iter()
        .map(|(key, event)| Told {
            name: names.remove(&key).unwrap_or_else(|| match key.0 {
                Kind::Aircraft => format!("Aircraft {}", key.1),
                Kind::Vessel => format!("Ship {}", key.1),
            }),
            what: event.what,
            how: event.how,
            kind: key.0,
            id: key.1,
            ts: pydantic_time(event.fix.ts),
            lat: event.fix.lat,
            lon: event.fix.lon,
            speed_kt: event.fix.speed_kt,
            silent_s: event.silent.map(Duration::whole_seconds),
        })
        .collect();
    let title = match told.as_slice() {
        [one] if all == 1 => format!("{}: {} {}", row.name, one.name, in_words(one)),
        _ => format!("{}: {}", row.name, counted(&counts)),
    };
    raise(
        conn,
        NewAlert {
            kind: AlertKind::Area,
            severity: row.severity,
            title,
            payload: json!({"area": row.name, "area_id": row.aoi_id, "counts": counts, "events": told}),
            monitor_id: None,
            case_id: row.case_id.as_deref(),
            dedupe_key: None,
        },
    )
    .await?;
    Ok(())
}

fn in_words(told: &Told) -> &'static str {
    match (told.what, told.how) {
        (What::Enter, Some(How::Appeared)) => "was first heard inside",
        (What::Enter, _) => "entered",
        (What::Leave, _) => "left",
        (What::Dark, _) => "went dark",
        (What::Back, _) => "is heard again",
        (What::Loiter, _) => "is loitering",
    }
}

/// "3 entered, 1 went dark".
fn counted(counts: &BTreeMap<What, usize>) -> String {
    let words = counts.iter().map(|(what, n)| match what {
        What::Enter => format!("{n} entered"),
        What::Leave => format!("{n} left"),
        What::Dark => format!("{n} went dark"),
        What::Back => format!("{n} heard again"),
        What::Loiter => format!("{n} loitering"),
    });
    words.collect::<Vec<_>>().join(", ")
}
