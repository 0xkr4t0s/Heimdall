//! The outside sources: what each is asked, one job with a run per source, and what the runs found.

use heimdall_adapter_sdk::Registry;
use heimdall_jobs::adapter_state::adapter_state;
use heimdall_jobs::events::add_event;
use heimdall_jobs::models::{self, AdapterRun, Job};
use heimdall_jobs::service::{JobRequest, RunRefusal, StagedJob, insert_job, make_run, open_case};
use heimdall_jobs::{JobError, error::Result};
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::format_description::BorrowedFormatItem;
use time::macros::{date, datetime, format_description};
use time::{Date, Duration, OffsetDateTime};

use crate::answer::{Answer, JobOut, NotAsked, Source, State};
use crate::hit::NAMED_PLACE_M;
use crate::place::Place;
use crate::question::{Question, Raw};
use crate::{held, movers};

/// The name jobs of this kind carry.
pub const RECIPE: &str = "nearby";

/// The outside sources, by adapter, in the order they are shown.
pub const SOURCES: [(&str, &str); 5] = [
    ("geo_adsb_archive", "Aircraft (adsb.lol archive)"),
    ("geo_gfw", "Ships (Global Fishing Watch)"),
    ("geo_gdelt", "Conflict events in the news (GDELT)"),
    ("geo_firms", "Fires seen by satellite (NASA FIRMS)"),
    ("geo_cdse", "Satellite scenes (Copernicus)"),
];

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");
/// The archive has a position every ten seconds, so one just outside says how a pass went on.
const AIRCRAFT_MARGIN_M: f64 = 2_500.0;

/// What a source is asked, one input per run, or why it can't be asked.
pub fn inputs(source: &str, q: &Question, now: OffsetDateTime) -> std::result::Result<Vec<Value>, String> {
    let (from, to) = (q.window.from, q.window.to);
    let day = |day: Date| day.format(DATE).unwrap_or_default();
    // A box over the 180th meridian is two, and one run takes one box.
    let boxed = |margin_m: f64, rest: Value| -> Vec<Value> {
        let with = |bbox| {
            let mut input = rest.clone();
            input["bbox"] = json!(bbox);
            input
        };
        q.place.boxes(margin_m).into_iter().map(with).collect()
    };
    let window = json!({"from": rfc(from), "to": rfc(to), "max_results": 1000});
    match source {
        "geo_adsb_archive" => {
            if from < datetime!(2023-02-16 00:00 UTC) {
                return Err("the archive starts on 16 February 2023".to_owned());
            }
            if to - from > Duration::DAY {
                return Err("it answers for at most 24 hours; ask for a shorter window".to_owned());
            }
            Ok(match &q.place {
                Place::Around { lat, lon, radius_m } => {
                    let mut input = window;
                    (input["lat"], input["lon"]) = (json!(lat), json!(lon));
                    input["radius_m"] = json!(radius_m + AIRCRAFT_MARGIN_M);
                    vec![input]
                }
                Place::Area(_) => boxed(AIRCRAFT_MARGIN_M, window),
            })
        }
        "geo_gfw" => {
            if from < datetime!(2012-01-01 00:00 UTC) {
                return Err("it starts on 1 January 2012".to_owned());
            }
            Ok(match &q.place {
                Place::Around { .. } => boxed(0.0, window),
                Place::Area(area) => {
                    let mut input = window;
                    input["polygon"] = json!(area);
                    vec![input]
                }
            })
        }
        "geo_firms" => {
            let mut input = window;
            match &q.place {
                Place::Around { lat, lon, radius_m } => {
                    input["point"] = json!({"lat": lat, "lon": lon});
                    input["radius_km"] = json!(radius_m / 1000.0);
                }
                Place::Area(area) => input["polygon"] = json!(area),
            }
            Ok(vec![input])
        }
        "geo_gdelt" => {
            if from.date() < date!(2013 - 04 - 01) {
                return Err("its daily files start on 1 April 2013".to_owned());
            }
            // The news of the day after is also about this one.
            let last = (to.date() + Duration::DAY).min(now.date()).max(from.date());
            Ok(boxed(
                NAMED_PLACE_M,
                json!({"date_from": day(from.date()), "date_to": day(last), "events": "all",
                       "exact_places": true, "max_results": 1000}),
            ))
        }
        "geo_cdse" => Ok(boxed(
            0.0,
            json!({"mode": "search", "satellite": "both", "date_from": day((from - crate::hit::STRIP).date()),
                   "date_to": day(to.date()), "max_cloud": 100, "max_results": 200}),
        )),
        _ => Err("Heimdall has no such source".to_owned()),
    }
}

fn rfc(at: OffsetDateTime) -> String {
    heimdall_graph::routes::output::pydantic_time(at)
}

/// Writes the job and a run for each of the outside sources (or those of `only`) that can answer, in the
/// caller's transaction, which must be rolled back on a refusal. Start it with
/// [`heimdall_jobs::service::launch_job`] after the commit.
pub async fn stage(
    conn: &mut PgConnection,
    registry: &Registry,
    case_id: &str,
    q: &Question,
    only: Option<&[String]>,
    now: OffsetDateTime,
) -> Result<StagedJob> {
    let case = open_case(&mut *conn, case_id).await?;
    let request =
        JobRequest { case_id: case_id.to_owned(), recipe: Some(RECIPE.to_owned()), ..JobRequest::default() };
    let mut job =
        insert_job(&mut *conn, &request, json!({"question": q.dump(), "not_asked": []}), None).await?;
    let mut runs = Vec::new();
    let mut not_asked = Vec::new();
    for (source, _) in SOURCES {
        let mut skip = |reason: String| not_asked.push(NotAsked { source: source.to_owned(), reason });
        if only.is_some_and(|only| !only.iter().any(|name| name == source)) {
            skip("not chosen".to_owned());
            continue;
        }
        let Some(reg) = registry.get(source) else {
            skip("this Heimdall doesn't have it".to_owned());
            continue;
        };
        let state = adapter_state(&mut *conn, reg).await?;
        if !state.enabled {
            skip(state.reason.unwrap_or_else(|| "turned off".to_owned()));
            continue;
        }
        let inputs = match inputs(source, q, now) {
            Ok(inputs) => inputs,
            Err(reason) => {
                skip(reason);
                continue;
            }
        };
        for input in inputs {
            match make_run(&mut *conn, registry, reg, &state, &job.id, case.noisy_actions, input).await? {
                Ok(run) => runs.push(run),
                Err(RunRefusal::Input(errors)) => {
                    skip(errors.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("; "));
                }
                Err(RunRefusal::Noisy) => {
                    skip("others would see it, and this case doesn't allow that".to_owned())
                }
                Err(RunRefusal::NoBrowser(name)) => skip(format!("it needs the browser of {name}")),
            }
        }
    }
    if runs.is_empty() {
        let title = |name: &str| SOURCES.iter().find(|(s, _)| *s == name).map_or("", |(_, title)| title);
        let why: Vec<String> =
            not_asked.iter().map(|n| format!("{}: {}", title(&n.source), n.reason)).collect();
        return Err(JobError::refused(409, format!("no source can be asked. {}", why.join(". "))));
    }
    job.input["not_asked"] = json!(not_asked);
    sqlx::query!("UPDATE jobs.job SET input = $2 WHERE id = $1", job.id, job.input)
        .execute(&mut *conn)
        .await?;
    let adapters: Vec<&str> =
        SOURCES.iter().map(|(s, _)| *s).filter(|s| runs.iter().any(|r| r.adapter == *s)).collect();
    let mut details = Map::new();
    details.insert("recipe".into(), json!(RECIPE));
    details.insert("adapters".into(), json!(adapters));
    details.insert("input".into(), job.input.clone());
    details.insert("runs".into(), json!(runs.len()));
    audit::append(
        &mut *conn,
        Entry::new("operator", "job.create").case(case_id).subject("job", &job.id).details(details),
    )
    .await?;
    let event = add_event(&mut *conn, &job.id, None, "job_status", json!({"status": "queued"})).await?;
    Ok(StagedJob { job, runs, event })
}

/// How a run did, before its hits are counted.
fn source_of(run: &AdapterRun, summary: Option<String>, results: usize) -> Source {
    let title = SOURCES.iter().find(|(s, _)| *s == run.adapter).map_or(run.adapter.as_str(), |(_, t)| t);
    // Of a list that is full nobody knows what is missing.
    let asked = run.input.get("max_results").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
    let (state, message) = match run.status.as_str() {
        "succeeded" if asked.is_some_and(|most| results >= most) => (State::Incomplete, summary),
        "succeeded" => (State::Empty, summary),
        "failed" => (State::Failed, run.error_message.clone().or_else(|| run.error_class.clone())),
        "cancelled" => (State::NotAsked, Some("cancelled".to_owned())),
        "needs_human" => (State::Running, Some("it waits for you in Jobs".to_owned())),
        _ => (State::Running, None),
    };
    let mut source = Source::new(&run.adapter, title).with(state, message);
    source.run_id = Some(run.id.clone());
    source
}

/// What the job's runs found so far; None when there is no such job of this kind.
pub async fn found(conn: &mut PgConnection, job_id: &str, now: OffsetDateTime) -> Result<Option<Answer>> {
    // Any job can carry the name; only ours has a question.
    let ours = |job: &Job| job.recipe.as_deref() == Some(RECIPE) && job.input.get("question").is_some();
    let Some(job) = models::get_job(&mut *conn, job_id).await?.filter(ours) else {
        return Ok(None);
    };
    let (q, not_asked) = read_input(&job)?;
    let runs = models::runs_of(&mut *conn, job_id).await?;
    let summaries = sqlx::query!(
        r#"SELECT DISTINCT ON (run_id) run_id AS "run_id!", payload->>'summary' AS summary FROM jobs.run_event
           WHERE job_id = $1 AND run_id IS NOT NULL AND type = 'run_status' AND payload ? 'summary'
           ORDER BY run_id, id DESC"#,
        job_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let rows = held::of_job(&mut *conn, job_id).await?;
    let mut answer = Answer {
        question: q.dump(),
        sources: Vec::new(),
        hits: Vec::new(),
        meetings: Vec::new(),
        meetings_note: None,
        job: Some(JobOut { id: job.id, case_id: job.case_id, status: job.status }),
        computed_at: now,
    };
    let mut tracks = movers::Movers::default();
    for run in &runs {
        let own: Vec<&held::Row> = rows.iter().filter(|row| row.run_id == run.id).collect();
        let summary = summaries.iter().find(|s| s.run_id == run.id).and_then(|s| s.summary.clone());
        let mut source = source_of(run, summary, own.len());
        let read = held::read(&own, &q, true, &mut tracks);
        source.too_vague = read.too_vague;
        answer.hits.extend(source.take(read.hits));
        // Its own words count what it was asked for with a margin, or for whole days.
        if source.hits == 0 && !own.is_empty() {
            let said = source.message.take().unwrap_or_default();
            source.message = Some(format!("{said}; none of it was in the place in the window"));
        }
        answer.sources.push(source);
    }
    for NotAsked { source, reason } in not_asked {
        let title = SOURCES.iter().find(|(s, _)| *s == source).map_or(source.as_str(), |(_, t)| t);
        answer.sources.push(Source::new(&source, title).with(State::NotAsked, reason));
    }
    movers::describe(&mut *conn, &mut answer.hits).await?;
    tracks.meet(&mut *conn, &q, &mut answer).await?;
    Ok(Some(answer.sorted()))
}

fn read_input(job: &Job) -> Result<(Question, Vec<NotAsked>)> {
    let bad =
        |what: String| JobError::Internal(format!("the question of job {} can't be read: {what}", job.id));
    let raw: Raw = serde_json::from_value(job.input["question"].clone()).map_err(|e| bad(e.to_string()))?;
    // Its window ended by the time it was asked.
    let q = Question::read(raw, job.created_at + Duration::MINUTE).map_err(|f| bad(format!("{f:?}")))?;
    let not_asked = serde_json::from_value(job.input["not_asked"].clone()).map_err(|e| bad(e.to_string()))?;
    Ok((q, not_asked))
}
