//! `POST /geoint/investigations/{investigation_id}/chronolocate` (GEO-025, card W1.3): starts the run
//! that works out when the media of a confirmed location was taken.
//!
//! The adapter `geo_chronolocate` reads nothing of the case itself. This route gathers its input: the
//! media's time claims from the timeline (docs/03 §7), the sun and weather clues the operator
//! accepted, and the place as the graph has it. What the agent only proposed stays out, because the
//! outcome is written to the graph (AI-001).
//!
//! It lives here and not in a domain crate because it needs the timeline and the jobs, which are in
//! one layer (docs/02 §5.1).

use std::collections::HashSet;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use heimdall_adapters::geo_chronolocate::{ChronolocateInput, SeenWeather, Shadow, TimeClaim, Trust};
use heimdall_adapters::geo_weather::span::Span;
use heimdall_adapters::geo_weather::weather::Seen;
use heimdall_geoint::service::{GeointError, read_state};
use heimdall_geoint_types::{ClueView, Constraint, GeointState};
use heimdall_graph::routes::output;
use heimdall_http::{FieldError, PathParams, Problem, RawBody};
use heimdall_jobs::error::JobError;
use heimdall_jobs::service::{self, JobRequest};
use heimdall_timeline::{Claim, Kind, MediaTimeline, claim, media_timeline};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::state::AppState;

const ADAPTER: &str = "geo_chronolocate";

/// The route, without `/api`; the caller puts it behind the operator check.
pub fn router() -> Router<AppState> {
    Router::new().route("/geoint/investigations/{investigation_id}/chronolocate", post(chronolocate))
}

/// This route's part of the API's OpenAPI document.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/chronolocation.json")).unwrap_or(Value::Null)
}

enum Fail {
    Problem(Problem),
    Job(JobError),
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<JobError> for Fail {
    fn from(e: JobError) -> Self {
        Self::Job(e)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self::Job(e.into())
    }
}

impl From<GeointError> for Fail {
    fn from(e: GeointError) -> Self {
        match e {
            GeointError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => Self::Job(JobError::Internal(other.to_string())),
        }
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Job(e) => e.into_response(),
        }
    }
}

/// The weather in the picture as the request gives it, if it does: `{"seen": {...}}`.
fn read_seen(raw: &RawBody) -> Result<Option<Seen>, Problem> {
    let refused =
        |loc: &[&str], msg: String| Problem::invalid(vec![FieldError::new(loc.iter().copied(), msg)]);
    let object = match raw {
        RawBody::Missing | RawBody::Json(Value::Null) => return Ok(None),
        RawBody::Json(Value::Object(object)) => object,
        _ => return Err(refused(&["body"], heimdall_http::body::NOT_AN_OBJECT.to_owned())),
    };
    if let Some(key) = object.keys().find(|key| *key != "seen") {
        return Err(refused(&["body", key], "Extra inputs are not permitted".to_owned()));
    }
    match object.get("seen") {
        None | Some(Value::Null) => Ok(None),
        Some(seen) => serde_json::from_value::<Seen>(seen.clone())
            .map(|seen| (!seen.is_empty()).then_some(seen))
            .map_err(|e| refused(&["body", "seen"], e.to_string())),
    }
}

/// Starts the run (recipe `chronolocate`) for the investigation's confirmed location. 409 before a
/// location is confirmed.
async fn chronolocate(
    State(state): State<AppState>,
    path: PathParams,
    raw: RawBody,
) -> Result<Response, Fail> {
    let seen = read_seen(&raw)?;
    let id = path.get("investigation_id").unwrap_or_default();
    // One snapshot, so that no claim cites something the other queries missed.
    let mut tx = state.db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let (case_id, input) = gather(&mut tx, id, seen).await?;
    tx.commit().await?;

    let input = match serde_json::to_value(&input) {
        Ok(Value::Object(input)) => input,
        _ => return Err(JobError::Internal("the input could not be written".to_owned()).into()),
    };
    let request = JobRequest {
        case_id,
        adapters: vec![ADAPTER.to_owned()],
        input,
        recipe: Some("chronolocate".to_owned()),
        ..JobRequest::default()
    };
    let job =
        service::create_job(&state.db, &state.redis, state.enqueuer.as_ref(), &state.registry, &request)
            .await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id})))
}

/// The case and the job input.
async fn gather(
    conn: &mut PgConnection,
    investigation_id: &str,
    seen: Option<Seen>,
) -> Result<(String, ChronolocateInput), Fail> {
    let found = read_state(conn, investigation_id, None, 0).await?;
    if found.investigation.goal.is_some() {
        return Err(Problem::new(
            409,
            "the investigation has no picture whose shadows and weather tell the time",
        )
        .into());
    }
    let case_id = found.investigation.case_id.clone();
    let place = place(conn, &found).await?;
    let subject = &found.investigation.subject_sha256;
    let timeline = media_timeline(conn, &case_id, subject).await?;
    let claims = timeline.iter().flat_map(|t: &MediaTimeline| &t.claims).filter_map(time_claim).collect();

    let accepted: Vec<&ClueView> = found.clues.iter().filter(|c| c.status == "accepted").collect();
    let live = live_evidence(conn, &case_id, &accepted, subject).await?;
    if !live.contains(subject) {
        return Err(Problem::new(409, "the investigation's picture was deleted").into());
    }
    let evidence = |clue: &ClueView| Some(evidence_of(clue, subject)).filter(|sha| live.contains(sha));
    let shadows = accepted
        .iter()
        .flat_map(|clue| {
            clue.constraints.iter().filter_map(|constraint| {
                let constraint = serde_json::from_value(Value::Object(constraint.clone())).ok()?;
                let Constraint::Sun(sun) = constraint else { return None };
                Some(Shadow {
                    clue_id: clue.id.clone(),
                    source: clue.summary.clone(),
                    sun,
                    evidence_sha256: evidence(clue),
                })
            })
        })
        .collect();
    let weather = match seen {
        Some(seen) => Some(SeenWeather { seen, clue_ids: Vec::new(), evidence_sha256: None }),
        None => weather_of(&accepted, evidence),
    };
    let input = ChronolocateInput {
        investigation_id: found.investigation.id,
        subject_id: place.subject,
        subject_sha256: subject.clone(),
        latitude: place.latitude,
        longitude: place.longitude,
        accuracy_m: place.accuracy_m,
        claims,
        shadows,
        weather,
    };
    Ok((case_id, input))
}

/// The confirmed location, as its `HdGeolocation` has it.
struct Place {
    subject: String,
    latitude: f64,
    longitude: f64,
    accuracy_m: Option<f64>,
}

async fn place(conn: &mut PgConnection, found: &GeointState) -> Result<Place, Fail> {
    let refused = |detail: &str| Problem::new(409, detail);
    // Two can be confirmed; both are one entity, and the newest values hold.
    let confirmed = found.candidates.iter().filter(|c| c.status == "confirmed");
    let entity = confirmed.filter_map(|c| c.entity_id.as_deref()).next_back();
    let entity = entity.ok_or_else(|| refused("confirm a location first"))?;
    let rows = sqlx::query!(
        "SELECT DISTINCT ON (prop) prop, value FROM graph.statement
         WHERE entity_id = $1 AND prop IN ('subject', 'latitude', 'longitude', 'accuracyM')
           AND origin = 'operator' AND retracted_at IS NULL
         ORDER BY prop, last_seen DESC, id DESC",
        entity
    )
    .fetch_all(conn)
    .await?;
    let value = |prop: &str| rows.iter().find(|r| r.prop == prop).map(|r| r.value.clone());
    let number = |prop: &str| value(prop).and_then(|v| v.parse::<f64>().ok());
    match (value("subject"), number("latitude"), number("longitude")) {
        (Some(subject), Some(latitude), Some(longitude)) => {
            Ok(Place { subject, latitude, longitude, accuracy_m: number("accuracyM") })
        }
        _ => Err(refused("the confirmed location is no longer in the graph").into()),
    }
}

/// What the adapter gets of a claim of the timeline; `None` for one it must not build on.
fn time_claim(claim: &Claim) -> Option<TimeClaim> {
    match claim.kind {
        // The run checks the sun itself, for the clues the operator accepted.
        Kind::SunWindow => return None,
        // A clue nobody accepted yet.
        Kind::SceneClue if claim.trust == claim::Trust::Low => return None,
        _ => {}
    }
    // The file's own date is what the run is there to check, so it is compared, not used. A claim
    // whose evidence was deleted can no longer show what it rests on.
    let limits =
        claim.allows.as_ref().filter(|_| claim.kind != Kind::FileMetadata && !claim.evidence_deleted);
    let seconds = |spans: &[heimdall_timeline::Span]| {
        let unix = |t: time::OffsetDateTime| t.unix_timestamp();
        spans.iter().map(|s| Span { from: s.start.map(unix), to: s.end.map(unix) }).collect()
    };
    let kind = serde_json::to_value(claim.kind).ok()?;
    Some(TimeClaim {
        id: claim.id.clone(),
        kind: kind.as_str()?.to_owned(),
        source: claim.source.clone(),
        reason: claim.reason.clone(),
        stated: claim.stated.clone(),
        url: claim.url.clone(),
        trust: match claim.trust {
            claim::Trust::High => Trust::High,
            claim::Trust::Medium => Trust::Medium,
            claim::Trust::Low => Trust::Low,
        },
        limits: limits.is_some(),
        windows: seconds(limits.unwrap_or(&claim.windows)),
        evidence_sha256: claim.evidence_sha256.clone(),
    })
}

/// The picture a clue was read in: its own, else the frame, else the subject.
fn evidence_of(clue: &ClueView, subject: &str) -> String {
    clue.evidence_sha256.as_deref().or(clue.frame_sha256.as_deref()).unwrap_or(subject).to_owned()
}

/// Which of the subject and the pictures the clues were read in are still there.
async fn live_evidence(
    conn: &mut PgConnection,
    case_id: &str,
    clues: &[&ClueView],
    subject: &str,
) -> Result<HashSet<String>, sqlx::Error> {
    let mut cited: Vec<String> = clues.iter().map(|c| evidence_of(c, subject)).collect();
    cited.push(subject.to_owned());
    let live = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND deleted_at IS NULL",
        case_id,
        &cited
    )
    .fetch_all(conn)
    .await?;
    Ok(live.into_iter().collect())
}

/// The weather accepted `weather_season` clues give in `sky`, `precipitation` and `ground`, the words
/// `geo_weather` knows (13 §6.7). Anything else in such a clue is for people to read.
fn weather_of(accepted: &[&ClueView], evidence: impl Fn(&ClueView) -> Option<String>) -> Option<SeenWeather> {
    let mut all = Map::new();
    let mut clue_ids = Vec::new();
    let mut evidence_sha256 = None;
    for clue in accepted.iter().filter(|c| c.clue_type == "weather_season") {
        let mut used = false;
        for key in ["sky", "precipitation", "ground"] {
            let Some(value) = clue.value.get(key).filter(|_| !all.contains_key(key)) else { continue };
            let one = Map::from_iter([(key.to_owned(), value.clone())]);
            if serde_json::from_value::<Seen>(Value::Object(one)).is_ok_and(|seen| !seen.is_empty()) {
                all.insert(key.to_owned(), value.clone());
                used = true;
            }
        }
        if used {
            clue_ids.push(clue.id.clone());
            evidence_sha256 = evidence_sha256.or_else(|| evidence(clue));
        }
    }
    let seen: Seen = serde_json::from_value(Value::Object(all)).ok()?;
    (!seen.is_empty()).then_some(SeenWeather { seen, clue_ids, evidence_sha256 })
}
