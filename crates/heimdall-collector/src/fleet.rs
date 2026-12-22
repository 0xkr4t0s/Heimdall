//! The vessels of the `geo` schema (03 §2, migration 0020): what they are, their position series and
//! who to credit for it. Laid out as the aircraft's in [`crate::store`].

use std::collections::BTreeMap;

use heimdall_graph::routes::output::time as as_time;
use serde::Serialize;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::ais::{Credit, Particulars, ShipSighting};
use crate::area::Area;
use crate::store::{self, Bbox, bucket};
use crate::thin::Last;

/// What the collector listens for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Watched {
    /// By id, oldest first.
    pub areas: Vec<(String, Area)>,
    /// Watched the longest first.
    pub mmsis: Vec<i32>,
}

impl Watched {
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty() && self.mmsis.is_empty()
    }
}

/// The active areas and vessels, without those of archived cases. A vessel watched in two cases is
/// there once.
pub async fn watched(conn: &mut PgConnection) -> Result<Watched, sqlx::Error> {
    let areas = store::active_areas(&mut *conn).await?;
    let names = sqlx::query_scalar!(
        r#"SELECT w.identifier
           FROM geo.watch w LEFT JOIN core."case" c ON c.id = w.case_id
           WHERE w.active AND w.kind = 'vessel' AND (c.id IS NULL OR c.status <> 'archived')
           GROUP BY w.identifier ORDER BY min(w.id)"#
    )
    .fetch_all(conn)
    .await?;
    Ok(Watched { areas, mmsis: names.iter().filter_map(|n| n.parse().ok()).collect() })
}

/// The newest stored position of each vessel heard in the last two hours, for a collector that starts.
pub async fn last_positions(conn: &mut PgConnection) -> Result<Vec<(i32, Last)>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT DISTINCT ON (mmsi) mmsi, ts, lat, lon
         FROM geo.vessel_position WHERE ts > now() - interval '2 hours'
         ORDER BY mmsi, ts DESC"
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.mmsi, Last { ts: r.ts, lat: r.lat, lon: r.lon, on_ground: false }))
        .collect())
}

/// What was heard since it was last stored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub sightings: Vec<ShipSighting>,
    /// What each vessel said it is, with the times it was first and last heard.
    pub vessels: BTreeMap<i32, (Particulars, OffsetDateTime, OffsetDateTime)>,
    /// By kind of source.
    pub credits: BTreeMap<String, Credit>,
}

impl Heard {
    pub fn is_empty(&self) -> bool {
        self.vessels.is_empty()
    }

    /// Notes that the vessel was heard at `ts`, and what it said it is.
    pub fn vessel(&mut self, mmsi: i32, ts: OffsetDateTime, said: Option<Particulars>) {
        let (particulars, first, last) =
            self.vessels.entry(mmsi).or_insert_with(|| (Particulars::default(), ts, ts));
        (*first, *last) = ((*first).min(ts), (*last).max(ts));
        if let Some(said) = said {
            particulars.update(said);
        }
    }
}

/// Stores what was heard: each position, the sample if it is the first of its interval, and what the
/// vessels are.
pub async fn save(conn: &mut PgConnection, heard: &Heard, sample_s: u32) -> Result<(), sqlx::Error> {
    fn column<T>(seen: &[ShipSighting], value: impl Fn(&ShipSighting) -> T) -> Vec<T> {
        seen.iter().map(value).collect()
    }
    let seen = &heard.sightings;
    if !seen.is_empty() {
        // In order of time, so the first of an interval is its sample.
        sqlx::query!(
            "WITH seen AS (
                 SELECT * FROM unnest($1::int4[], $2::timestamptz[], $3::timestamptz[], $4::float8[], $5::float8[],
                                      $6::float4[], $7::float4[], $8::int2[], $9::int2[], $10::text[], $11::text[])
                     AS s (mmsi, ts, bucket, lat, lon, sog_kt, cog_deg, heading_deg, nav_status, method, source)
             ), sampled AS (
                 INSERT INTO geo.vessel_sample (bucket, ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg,
                                                nav_status, method, source)
                 SELECT bucket, ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status, method, source
                 FROM seen ORDER BY mmsi, ts
                 ON CONFLICT DO NOTHING
             )
             INSERT INTO geo.vessel_position (ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status,
                                              method, source)
             SELECT ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status, method, source
             FROM seen ORDER BY mmsi, ts
             ON CONFLICT DO NOTHING",
            &column(seen, |s| s.mmsi),
            &column(seen, |s| s.ts),
            &column(seen, |s| bucket(s.ts, sample_s)),
            &column(seen, |s| s.lat),
            &column(seen, |s| s.lon),
            &column(seen, |s| s.sog_kt) as &[Option<f32>],
            &column(seen, |s| s.cog_deg) as &[Option<f32>],
            &column(seen, |s| s.heading_deg) as &[Option<i16>],
            &column(seen, |s| s.nav_status) as &[Option<i16>],
            &column(seen, |s| s.method.to_owned()),
            &column(seen, |s| s.source.clone())
        )
        .execute(&mut *conn)
        .await?;
    }
    save_vessels(&mut *conn, heard).await?;
    for credit in heard.credits.values() {
        sqlx::query!(
            "INSERT INTO geo.ais_credit AS c (source_kind, license, attribution) VALUES ($1, $2, $3)
             ON CONFLICT (source_kind) DO UPDATE SET license = EXCLUDED.license, attribution = EXCLUDED.attribution
             WHERE (c.license, c.attribution) <> (EXCLUDED.license, EXCLUDED.attribution)",
            credit.source_kind,
            credit.license,
            credit.attribution
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn save_vessels(conn: &mut PgConnection, heard: &Heard) -> Result<(), sqlx::Error> {
    type Row<'a> = (&'a i32, &'a (Particulars, OffsetDateTime, OffsetDateTime));
    fn column<T>(heard: &Heard, value: impl Fn(Row<'_>) -> T) -> Vec<T> {
        heard.vessels.iter().map(value).collect()
    }
    // In the order of `mmsi`, so two writers can't lock each other out. A vessel that was only heard
    // again is left alone for a minute: a row rewritten every few seconds costs more than the positions.
    sqlx::query!(
        "INSERT INTO geo.vessel AS v (mmsi, name, callsign, imo, ship_type, length_m, beam_m, draught_m,
                                      destination, eta, first_seen, last_seen)
         SELECT mmsi, name, callsign, imo, ship_type, length_m, beam_m, draught_m, destination, eta, first_seen,
                last_seen
         FROM unnest($1::int4[], $2::text[], $3::text[], $4::int4[], $5::int2[], $6::int2[], $7::int2[],
                     $8::float4[], $9::text[], $10::text[], $11::timestamptz[], $12::timestamptz[])
             AS s (mmsi, name, callsign, imo, ship_type, length_m, beam_m, draught_m, destination, eta, first_seen,
                   last_seen)
         ORDER BY mmsi
         ON CONFLICT (mmsi) DO UPDATE SET
             name = COALESCE(EXCLUDED.name, v.name),
             callsign = COALESCE(EXCLUDED.callsign, v.callsign),
             imo = COALESCE(EXCLUDED.imo, v.imo),
             ship_type = COALESCE(EXCLUDED.ship_type, v.ship_type),
             length_m = COALESCE(EXCLUDED.length_m, v.length_m),
             beam_m = COALESCE(EXCLUDED.beam_m, v.beam_m),
             last_seen = GREATEST(EXCLUDED.last_seen, v.last_seen)
         WHERE EXCLUDED.last_seen > v.last_seen + interval '1 minute'
             OR (COALESCE(EXCLUDED.name, v.name), COALESCE(EXCLUDED.callsign, v.callsign),
                 COALESCE(EXCLUDED.imo, v.imo), COALESCE(EXCLUDED.ship_type, v.ship_type),
                 COALESCE(EXCLUDED.length_m, v.length_m), COALESCE(EXCLUDED.beam_m, v.beam_m))
                IS DISTINCT FROM (v.name, v.callsign, v.imo, v.ship_type, v.length_m, v.beam_m)",
        &column(heard, |(mmsi, _)| *mmsi),
        &column(heard, |(_, v)| v.0.name.clone()) as &[Option<String>],
        &column(heard, |(_, v)| v.0.callsign.clone()) as &[Option<String>],
        &column(heard, |(_, v)| v.0.imo) as &[Option<i32>],
        &column(heard, |(_, v)| v.0.ship_type) as &[Option<i16>],
        &column(heard, |(_, v)| v.0.length_m) as &[Option<i16>],
        &column(heard, |(_, v)| v.0.beam_m) as &[Option<i16>],
        &column(heard, |(_, v)| v.0.voyage.as_ref()?.draught_m) as &[Option<f32>],
        &column(heard, |(_, v)| v.0.voyage.as_ref()?.destination.clone()) as &[Option<String>],
        &column(heard, |(_, v)| v.0.voyage.as_ref()?.eta.clone()) as &[Option<String>],
        &column(heard, |(_, v)| v.1),
        &column(heard, |(_, v)| v.2)
    )
    .execute(&mut *conn)
    .await?;
    // A voyage is replaced as a whole, so the last port doesn't stay on a ship that cleared it.
    let voyages: Vec<_> =
        heard.vessels.iter().filter_map(|(mmsi, v)| Some((*mmsi, v.0.voyage.clone()?))).collect();
    if voyages.is_empty() {
        return Ok(());
    }
    let (mmsi, voyages): (Vec<i32>, Vec<_>) = voyages.into_iter().unzip();
    let draught_m: Vec<Option<f32>> = voyages.iter().map(|v| v.draught_m).collect();
    let destination: Vec<Option<String>> = voyages.iter().map(|v| v.destination.clone()).collect();
    let eta: Vec<Option<String>> = voyages.iter().map(|v| v.eta.clone()).collect();
    sqlx::query!(
        "UPDATE geo.vessel v SET draught_m = s.draught_m, destination = s.destination, eta = s.eta
         FROM unnest($1::int4[], $2::float4[], $3::text[], $4::text[]) AS s (mmsi, draught_m, destination, eta)
         WHERE v.mmsi = s.mmsi
             AND (v.draught_m, v.destination, v.eta) IS DISTINCT FROM (s.draught_m, s.destination, s.eta)",
        &mmsi,
        &draught_m as &[Option<f32>],
        &destination as &[Option<String>],
        &eta as &[Option<String>]
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// What a vessel last said it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Vessel {
    pub mmsi: i32,
    pub name: Option<String>,
    pub callsign: Option<String>,
    pub imo: Option<i32>,
    pub ship_type: Option<i16>,
    pub length_m: Option<i16>,
    pub beam_m: Option<i16>,
    pub draught_m: Option<f32>,
    pub destination: Option<String>,
    pub eta: Option<String>,
    #[serde(serialize_with = "as_time")]
    pub first_seen: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub last_seen: OffsetDateTime,
}

/// The vessels with these MMSIs that were heard, by MMSI.
pub async fn vessels(conn: &mut PgConnection, mmsis: &[i32]) -> Result<Vec<Vessel>, sqlx::Error> {
    if mmsis.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as!(
        Vessel,
        "SELECT mmsi, name, callsign, imo, ship_type, length_m, beam_m, draught_m, destination, eta, first_seen,
                last_seen
         FROM geo.vessel WHERE mmsi = ANY($1) ORDER BY mmsi",
        mmsis
    )
    .fetch_all(conn)
    .await
}

/// One point of a vessel's track.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VesselPoint {
    #[serde(serialize_with = "as_time")]
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub sog_kt: Option<f32>,
    pub cog_deg: Option<f32>,
    pub heading_deg: Option<i16>,
    pub nav_status: Option<i16>,
    pub method: String,
    pub source: String,
}

/// Where a vessel was from `from` to `to`, oldest first, at most `limit` points: thinned to the samples
/// when there are more, then cut to the newest.
pub async fn track(
    conn: &mut PgConnection,
    mmsi: i32,
    from: OffsetDateTime,
    to: OffsetDateTime,
    limit: i64,
) -> Result<store::Track<VesselPoint>, sqlx::Error> {
    let positions = read_track(&mut *conn, mmsi, from, to, false, limit + 1).await?;
    let over = i64::try_from(positions.len()).is_ok_and(|n| n > limit);
    let samples = if over { Some(read_track(conn, mmsi, from, to, true, limit + 1).await?) } else { None };
    Ok(store::Track::cut(positions, samples, limit))
}

/// Newest first. A sample is the same row as its position, so the union holds it once.
async fn read_track(
    conn: &mut PgConnection,
    mmsi: i32,
    from: OffsetDateTime,
    to: OffsetDateTime,
    samples_only: bool,
    limit: i64,
) -> Result<Vec<VesselPoint>, sqlx::Error> {
    sqlx::query_as!(
        VesselPoint,
        r#"SELECT ts AS "ts!", lat AS "lat!", lon AS "lon!", sog_kt, cog_deg, heading_deg, nav_status,
                  method AS "method!", source AS "source!"
           FROM (
               SELECT ts, lat, lon, sog_kt, cog_deg, heading_deg, nav_status, method, source
               FROM geo.vessel_position
               WHERE mmsi = $1 AND ts BETWEEN $2 AND $3 AND NOT $4
               UNION
               SELECT ts, lat, lon, sog_kt, cog_deg, heading_deg, nav_status, method, source
               FROM geo.vessel_sample
               WHERE mmsi = $1 AND ts BETWEEN $2 AND $3
                   AND bucket BETWEEN $2::timestamptz - interval '1 day' AND $3
           ) p
           ORDER BY ts DESC LIMIT $5"#,
        mmsi,
        from,
        to,
        samples_only,
        limit
    )
    .fetch_all(conn)
    .await
}

/// Where a vessel was at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlacedVessel {
    pub mmsi: i32,
    pub name: Option<String>,
    pub ship_type: Option<i16>,
    pub length_m: Option<i16>,
    #[serde(flatten)]
    pub point: VesselPoint,
}

/// The last position of each vessel in the box in the `within` before `at`, by MMSI. `samples` asks the
/// samples, for a time whose positions are gone.
pub async fn placed_at(
    conn: &mut PgConnection,
    [west, south, east, north]: Bbox,
    at: OffsetDateTime,
    within: Duration,
    samples: bool,
    limit: i64,
) -> Result<Vec<PlacedVessel>, sqlx::Error> {
    // The last position first, then the box: a vessel that left it isn't there any more.
    let rows = sqlx::query!(
        r#"SELECT p.mmsi AS "mmsi!", v.name AS "name?", v.ship_type AS "ship_type?", v.length_m AS "length_m?",
                  p.ts AS "ts!", p.lat AS "lat!", p.lon AS "lon!", p.sog_kt, p.cog_deg, p.heading_deg,
                  p.nav_status, p.method AS "method!", p.source AS "source!"
           FROM (
               SELECT DISTINCT ON (mmsi) * FROM (
                   SELECT ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status, method, source
                   FROM geo.vessel_position WHERE ts > $1 AND ts <= $2 AND NOT $3
                   UNION ALL
                   SELECT ts, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status, method, source
                   FROM geo.vessel_sample
                   WHERE ts > $1 AND ts <= $2 AND $3
                       AND bucket BETWEEN $1::timestamptz - interval '1 day' AND $2
               ) every
               ORDER BY mmsi, ts DESC
           ) p LEFT JOIN geo.vessel v ON v.mmsi = p.mmsi
           WHERE p.lat BETWEEN $5 AND $7 AND p.lon BETWEEN $4 AND $6
           ORDER BY p.mmsi LIMIT $8"#,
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
    let placed = rows.into_iter().map(|r| PlacedVessel {
        mmsi: r.mmsi,
        name: r.name,
        ship_type: r.ship_type,
        length_m: r.length_m,
        point: VesselPoint {
            ts: r.ts,
            lat: r.lat,
            lon: r.lon,
            sog_kt: r.sog_kt,
            cog_deg: r.cog_deg,
            heading_deg: r.heading_deg,
            nav_status: r.nav_status,
            method: r.method,
            source: r.source,
        },
    });
    Ok(placed.collect())
}

/// The credits of everything stored, each once.
pub async fn credits(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT DISTINCT attribution FROM geo.ais_credit WHERE attribution <> '' ORDER BY 1")
        .fetch_all(conn)
        .await
}
