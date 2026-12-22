//! What Heimdall already holds: the collector's positions, the images and videos of the cases, and what
//! earlier runs found, of whatever case.

use std::collections::HashMap;

use heimdall_collector::near::{Series, tracks};
use heimdall_graph::GraphError;
use heimdall_jobs::error::{JobError, Result};
use heimdall_timeline::located_media;
use serde_json::Value;
use sqlx::{Connection, PgConnection};
use time::{Duration, OffsetDateTime};

use crate::answer::{Answer, Source, State};
use crate::ask::SOURCES;
use crate::hit::{self, Case, FilePlace, Hit, Origin, Read};
use crate::movers::{self, Movers};
use crate::question::{Question, Window};

/// Positions read of one series. A busy harbour or airport has some 100,000 a day.
const MAX_POSITIONS: usize = 500_000;
/// Earlier results read of one kind. Each aircraft brings up to 200 positions, so fewer of them.
const MAX_RESULTS: i64 = 20_000;
const MAX_ARCHIVED: i64 = 4_000;
/// How long one of the reads may take before that source counts as failed.
const READ_TIMEOUT: &str = "20s";
/// How far outside the place positions are read, for how something came and went.
const AIRCRAFT_MARGIN_M: f64 = 30_000.0;
const SHIP_MARGIN_M: f64 = 2_000.0;

/// What an adapter found, with where it is from.
#[derive(Debug, Clone)]
pub struct Row {
    pub result_id: String,
    pub run_id: String,
    pub job_id: String,
    pub kind: String,
    pub payload: Value,
    case_id: String,
    case_title: String,
    /// The answer it was read from is still in the case.
    has_evidence: bool,
}

/// The kind of result each outside source gives.
fn kind_of(source: &str) -> &'static str {
    match source {
        "geo_adsb_archive" => "AircraftSeen",
        "geo_gfw" => "ShipActivity",
        "geo_gdelt" => "ConflictEvent",
        "geo_firms" => "FireDetection",
        _ => "SentinelScene",
    }
}

/// The results of a job.
pub async fn of_job(conn: &mut PgConnection, job_id: &str) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT r.id AS result_id, r.run_id, run.job_id, r.kind, r.payload, j.case_id,
                  c.title AS case_title, i.sha256 IS NOT NULL AS "has_evidence!"
           FROM jobs.adapter_run run
           JOIN jobs.run_result r ON r.run_id = run.id
           JOIN jobs.job j ON j.id = run.job_id
           JOIN core."case" c ON c.id = j.case_id
           LEFT JOIN evidence.item i ON i.case_id = j.case_id AND i.sha256 = r.payload->>'evidence_sha256'
               AND i.deleted_at IS NULL
           WHERE run.job_id = $1
           ORDER BY r.created_at DESC, r.id DESC"#,
        job_id,
    )
    .fetch_all(conn)
    .await
}

/// The results of one kind that can be of the window, newest first. Their times are text in one form, so a
/// day either side of the window is enough to compare them by.
async fn earlier(
    conn: &mut PgConnection,
    kind: &str,
    window: &Window,
    cases: Option<&[String]>,
    most: i64,
) -> Result<Vec<Row>, sqlx::Error> {
    let day = |at: OffsetDateTime| at.date().to_string();
    sqlx::query_as!(
        Row,
        r#"SELECT r.id AS result_id, r.run_id, run.job_id, r.kind, r.payload, j.case_id,
                  c.title AS case_title, i.sha256 IS NOT NULL AS "has_evidence!"
           FROM jobs.run_result r
           JOIN jobs.adapter_run run ON run.id = r.run_id
           JOIN jobs.job j ON j.id = run.job_id
           JOIN core."case" c ON c.id = j.case_id
           LEFT JOIN evidence.item i ON i.case_id = j.case_id AND i.sha256 = r.payload->>'evidence_sha256'
               AND i.deleted_at IS NULL
           WHERE r.kind = $1 AND ($2::text[] IS NULL OR j.case_id = ANY($2))
               AND left(coalesce(r.payload->>'seen_at', r.payload->>'date', r.payload->>'acquired_at',
                                 r.payload->>'first_seen', r.payload->>'start'), 10) COLLATE "C" <= $4
               AND left(coalesce(r.payload->>'seen_at', r.payload->>'date', r.payload->>'acquired_at',
                                 r.payload->>'last_seen', r.payload->>'end', '9999'), 10) COLLATE "C" >= $3
           ORDER BY r.created_at DESC, r.id DESC
           LIMIT $5"#,
        kind,
        cases,
        day(window.from - Duration::DAY),
        day(window.to + Duration::DAY),
        most,
    )
    .fetch_all(conn)
    .await
}

/// What rows say about a place and a window.
#[derive(Debug, Default)]
pub struct Rows {
    pub hits: Vec<Hit>,
    pub too_vague: usize,
}

/// Reads results; `own` when they answer this very question. Tracks go to `movers` as well.
pub fn read(rows: &[&Row], q: &Question, own: bool, movers: &mut Movers) -> Rows {
    let mut out = Rows::default();
    for row in rows {
        let read = if row.kind == "AircraftSeen" {
            Read::of(archived(row, q, movers))
        } else {
            hit::result(&row.kind, &row.payload, q, own)
        };
        match read {
            Read::Hit(mut hit) => {
                hit.origin = Origin {
                    case: Some(Case { id: row.case_id.clone(), title: row.case_title.clone() }),
                    job_id: Some(row.job_id.clone()),
                    run_id: Some(row.run_id.clone()),
                    result_id: Some(row.result_id.clone()),
                    entity_id: None,
                    evidence_sha256: row.payload["evidence_sha256"]
                        .as_str()
                        .filter(|_| row.has_evidence)
                        .map(str::to_owned),
                };
                out.hits.push(*hit);
            }
            Read::Vague => out.too_vague += 1,
            Read::Elsewhere => {}
        }
    }
    out
}

fn archived(row: &Row, q: &Question, movers: &mut Movers) -> Option<Hit> {
    let (mut track, within_s) = hit::archive_track(&row.payload)?;
    track.fixes.retain(|f| (q.window.from..=q.window.to).contains(&f.ts));
    let positions = row.payload["positions"].as_u64().unwrap_or_default();
    if positions > row.payload["points"].as_array().map_or(0, Vec::len) as u64 {
        movers.thinned();
    }
    let pass = q.place.pass(&track);
    let mut hit = pass.and_then(|pass| hit::mover(&track, &pass, Some(within_s)));
    if let (Some(hit), Value::Object(details)) = (&mut hit, hit::details(&row.payload)) {
        // One run lists an aircraft once; another run may have another part of its day.
        hit.id = format!("{}:{}", hit.id, row.payload["first_seen"].as_str().unwrap_or_default());
        for (key, value) in details {
            hit.details[key] = value;
        }
    }
    movers.add(track);
    hit
}

/// Whether the collector has an active area that touches the place.
async fn collected(conn: &mut PgConnection, q: &Question) -> Result<bool, sqlx::Error> {
    for [w, s, e, n] in q.place.boxes(0.0) {
        let touched = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM geo.aoi
                   WHERE active AND ST_Intersects(geom, ST_MakeEnvelope($1, $2, $3, $4, 4326))) AS "touched!""#,
            w,
            s,
            e,
            n,
        )
        .fetch_one(&mut *conn)
        .await?;
        if touched {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn series(
    conn: &mut PgConnection,
    q: &Question,
    series: Series,
    movers: &mut Movers,
) -> Result<(Source, Vec<Hit>)> {
    let (mut source, margin_m, what) = match series {
        Series::Aircraft => {
            (Source::new("aircraft", "Aircraft Heimdall followed"), AIRCRAFT_MARGIN_M, "aircraft")
        }
        Series::Ships => (Source::new("ships", "Ships Heimdall followed"), SHIP_MARGIN_M, "ships"),
    };
    let boxes = q.place.boxes(margin_m);
    let read = tracks(&mut *conn, series, &boxes, q.window.from, q.window.to, MAX_POSITIONS).await?;
    let place = q.place.clone();
    let looked = tokio::task::spawn_blocking(move || {
        let hits: Vec<Hit> =
            read.tracks.iter().filter_map(|track| hit::mover(track, &place.pass(track)?, None)).collect();
        (hits, read)
    });
    let (hits, read) = looked.await.map_err(|e| JobError::Internal(e.to_string()))?;
    let mut notes = Vec::new();
    if let Some(at) = read.cut_at {
        source.state = State::Incomplete;
        let at = heimdall_graph::routes::output::pydantic_time(at);
        notes.push(format!("only read up to {at}: ask for a shorter window or a smaller place"));
        movers.cut_at = read.cut_at.into_iter().chain(movers.cut_at).min();
    }
    if read.sampled_until.is_some() {
        notes.push("older positions are kept only every few minutes".to_owned());
    }
    if !collected(conn, q).await? {
        if hits.is_empty() && source.state == State::Empty {
            source.state = State::NotCovered;
            notes.push(format!(
                "Heimdall follows {what} only in your areas, and none of them reaches this place"
            ));
        } else {
            notes.push(format!(
                "none of your areas reaches this place, so these are only the {what} you watch"
            ));
        }
    }
    source.message = (!notes.is_empty()).then(|| notes.join("; "));
    for track in read.tracks {
        movers.add(track);
    }
    let hits = source.take(hits);
    Ok((source, hits))
}

/// The images and videos of the cases that were made there and then, or may have been.
async fn media(
    conn: &mut PgConnection,
    q: &Question,
    cases: Option<&[String]>,
) -> Result<(Source, Vec<Hit>)> {
    // Cases with a confirmed location, and those with a file that says where it was made.
    let files = sqlx::query!(
        r#"SELECT r.id, r.run_id, run.job_id, j.case_id, r.payload->>'media_sha256' AS "sha256!",
                  (r.payload->'gps'->>'latitude')::float8 AS "lat!",
                  (r.payload->'gps'->>'longitude')::float8 AS "lon!"
           FROM jobs.run_result r
           JOIN jobs.adapter_run run ON run.id = r.run_id
           JOIN jobs.job j ON j.id = run.job_id
           WHERE r.kind = 'MediaMetadata' AND ($1::text[] IS NULL OR j.case_id = ANY($1))
               AND jsonb_typeof(r.payload->'gps'->'latitude') = 'number'
               AND jsonb_typeof(r.payload->'gps'->'longitude') = 'number'
               AND r.payload->>'media_sha256' IS NOT NULL
           ORDER BY r.created_at, r.id"#,
        cases,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut wanted: HashMap<String, HashMap<String, FilePlace>> = HashMap::new();
    for f in files {
        let place = FilePlace {
            sha256: f.sha256.clone(),
            lat: f.lat,
            lon: f.lon,
            run_id: f.run_id,
            job_id: f.job_id,
            result_id: f.id,
        };
        if hit::file_in(&place, q) {
            wanted.entry(f.case_id).or_default().insert(f.sha256, place); // the newest
        }
    }
    let located = sqlx::query!(
        r#"SELECT DISTINCT case_id FROM graph.entity
           WHERE schema = 'HdGeolocation' AND merged_into IS NULL
               AND ($1::text[] IS NULL OR case_id = ANY($1))"#,
        cases,
    )
    .fetch_all(&mut *conn)
    .await?;
    for case in located {
        wanted.entry(case.case_id).or_default();
    }
    let ids: Vec<String> = wanted.keys().cloned().collect();
    let titles = sqlx::query!(r#"SELECT id, title FROM core."case" WHERE id = ANY($1) ORDER BY id"#, &ids)
        .fetch_all(&mut *conn)
        .await?;
    let mut hits = Vec::new();
    for case in titles {
        let Some(files) = wanted.get(&case.id) else { continue };
        let also: Vec<String> = files.keys().cloned().collect();
        let items = located_media(&mut *conn, &case.id, &also).await.map_err(graph)?;
        for item in items {
            let file = files.get(&item.media.sha256);
            if let Some(mut hit) = hit::media(&item.media, &item.locations, file, q) {
                hit.id = format!("{}:{}", hit.id, case.id); // the same file can be in two cases
                hit.origin.case = Some(Case { id: case.id.clone(), title: case.title.clone() });
                hits.push(hit);
            }
        }
    }
    let mut source = Source::new("media", "Images and videos of your cases");
    let hits = source.take(hits);
    Ok((source, hits))
}

fn graph(error: GraphError) -> JobError {
    match error {
        GraphError::Database(error) => error.into(),
        other => JobError::Internal(other.to_string()),
    }
}

/// What earlier runs of an outside source found, whatever they were asked.
async fn of_source(
    conn: &mut PgConnection,
    q: &Question,
    (name, title): (&str, &str),
    cases: Option<&[String]>,
    movers: &mut Movers,
) -> Result<(Source, Vec<Hit>)> {
    let most = if name == "geo_adsb_archive" { MAX_ARCHIVED } else { MAX_RESULTS };
    let rows = earlier(conn, kind_of(name), &q.window, cases, most).await?;
    let mut source = Source::new(name, title);
    source.message = Some("from earlier searches only".to_owned());
    if i64::try_from(rows.len()).is_ok_and(|n| n >= most) {
        source = source.with(State::Incomplete, "earlier searches found more than was read".to_owned());
    }
    let read = read(&rows.iter().collect::<Vec<_>>(), q, false, movers);
    source.too_vague = read.too_vague;
    let hits = source.take(read.hits);
    Ok((source, hits))
}

/// Why a read failed, for the operator; an error that isn't about this one read ends the answer.
fn failure(error: JobError) -> Result<String> {
    match &error {
        JobError::Database(e)
            if e.as_database_error().and_then(|e| e.code()).is_some_and(|code| code == "57014") =>
        {
            Ok("the database took too long: ask for a shorter window or a smaller place".to_owned())
        }
        JobError::Database(sqlx::Error::Database(_) | sqlx::Error::ColumnDecode { .. }) => {
            tracing::error!(module = "nearby", %error, "nearby.read_failed");
            Ok("it could not be read; the log says why".to_owned())
        }
        _ => Err(error),
    }
}

/// Everything Heimdall holds about the place and the window, of `cases` or of all of them, without asking
/// anybody. Positions the collector stored belong to no case and are always in it.
///
/// Reads in the caller's transaction (which should be one snapshot), each source in a savepoint, so that
/// one that fails is named and the others still answer.
pub async fn held(
    conn: &mut PgConnection,
    q: &Question,
    cases: Option<&[String]>,
    now: OffsetDateTime,
) -> Result<Answer> {
    let mut answer = Answer {
        question: q.dump(),
        sources: Vec::new(),
        hits: Vec::new(),
        meetings: Vec::new(),
        meetings_note: None,
        job: None,
        computed_at: now,
    };
    let mut movers = Movers::default();
    let own = [
        ("aircraft", "Aircraft Heimdall followed"),
        ("ships", "Ships Heimdall followed"),
        ("media", "Images and videos of your cases"),
    ];
    for (name, title) in own.into_iter().chain(SOURCES) {
        let mut part = conn.begin().await?;
        sqlx::query_scalar!("SELECT set_config('statement_timeout', $1, true)", READ_TIMEOUT)
            .fetch_one(&mut *part)
            .await?;
        let read = match name {
            "aircraft" => series(&mut part, q, Series::Aircraft, &mut movers).await,
            "ships" => series(&mut part, q, Series::Ships, &mut movers).await,
            "media" => media(&mut part, q, cases).await,
            _ => of_source(&mut part, q, (name, title), cases, &mut movers).await,
        };
        // Nothing was written; going back also takes the time limit back.
        part.rollback().await?;
        match read {
            Ok((source, hits)) => {
                answer.sources.push(source);
                answer.hits.extend(hits);
            }
            Err(error) => {
                answer.sources.push(Source::new(name, title).with(State::Failed, failure(error)?));
            }
        }
    }
    movers::describe(&mut *conn, &mut answer.hits).await?;
    movers.meet(&mut *conn, q, &mut answer).await?;
    Ok(answer.sorted())
}
