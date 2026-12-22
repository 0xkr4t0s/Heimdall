//! `api/routes/jobs.py`: create, capture, list, read, cancel, resume, results and the event stream.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use futures::channel::mpsc;
use futures::{SinkExt, StreamExt};
use heimdall_adapter_sdk::events::channel;
use heimdall_graph::routes::output::{self, pydantic_time};
use heimdall_http::problem::LocPart;
use heimdall_http::sse::{self, KEEP_ALIVE, KEEP_ALIVE_AFTER};
use heimdall_http::{FieldError, IntRule, PathParams, Problem, QueryParams, RawBody, StrRule, Validator};
use serde_json::{Map, Value, json};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::{Answer, Fail, JobsState};
use crate::events::{Wire, wire};
use crate::models::{self, AdapterRun, Job, RunEvent, is_terminal_job};
use crate::recipe::RecipeState;
use crate::service::{self, JobRequest};

fn opt_time(at: Option<OffsetDateTime>) -> Value {
    at.map_or(Value::Null, |t| Value::String(pydantic_time(t)))
}

/// `RunOut`.
pub(super) fn run_out(run: &AdapterRun) -> Value {
    json!({
        "id": run.id,
        "adapter": run.adapter,
        "adapter_version": run.adapter_version,
        "tool_version": run.tool_version,
        "input": run.input,
        "status": run.status,
        "error_class": run.error_class,
        "error_message": run.error_message,
        "egress_route": run.egress_route,
        "queue": run.queue,
        "attempts": run.attempts,
        "started_at": opt_time(run.started_at),
        "finished_at": opt_time(run.finished_at),
    })
}

/// `JobOut`. Only a server-side recipe's job has `recipe_run` (ADR-0039).
pub fn job_out(job: &Job, runs: &[AdapterRun]) -> Value {
    let mut out = json!({
        "id": job.id,
        "case_id": job.case_id,
        "recipe": job.recipe,
        "investigation_id": job.investigation_id,
        "input": job.input,
        "status": job.status,
        "created_at": pydantic_time(job.created_at),
        "started_at": opt_time(job.started_at),
        "finished_at": opt_time(job.finished_at),
        "runs": runs.iter().map(run_out).collect::<Vec<_>>(),
    });
    if let Some(recipe) = &job.recipe_state {
        out["recipe_run"] = recipe.brief();
    }
    out
}

fn path_value(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

const LIST_TOO_SHORT: &str = "List should have at least 1 item after validation, not 0";

fn list_length(len: usize, max: usize) -> Option<String> {
    if len == 0 {
        Some(LIST_TOO_SHORT.to_owned())
    } else if len > max {
        Some(format!("List should have at most {max} items after validation, not {len}"))
    } else {
        None
    }
}

/// `JobIn`: adapters, input, each, recipe.
type JobIn = (Vec<String>, Map<String, Value>, Option<Vec<Map<String, Value>>>, Option<String>);

/// `JobIn`, checked as pydantic checks it: every field's errors at once.
fn read_job_in(raw: &RawBody) -> Result<JobIn, Problem> {
    let body = || LocPart::from("body");
    let mut errors: Vec<FieldError> = Vec::new();
    let object = match raw {
        RawBody::Missing | RawBody::Json(Value::Null) => {
            return Err(Problem::invalid(vec![FieldError::new([body()], "Field required")]));
        }
        RawBody::Json(Value::Object(o)) => o,
        _ => {
            return Err(Problem::invalid(vec![FieldError::new(
                [body()],
                heimdall_http::body::NOT_AN_OBJECT,
            )]));
        }
    };
    let mut adapters = Vec::new();
    match object.get("adapters") {
        None => errors.push(FieldError::new([body(), "adapters".into()], "Field required")),
        Some(Value::Array(items)) => {
            let before = errors.len();
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::String(s) => adapters.push(s.clone()),
                    _ => errors.push(FieldError {
                        loc: vec![body(), "adapters".into(), LocPart::Index(i as u64)],
                        msg: "Input should be a valid string".to_owned(),
                    }),
                }
            }
            if errors.len() == before
                && let Some(msg) = list_length(items.len(), 50)
            {
                errors.push(FieldError::new([body(), "adapters".into()], msg));
            }
        }
        Some(_) => errors.push(FieldError::new([body(), "adapters".into()], "Input should be a valid list")),
    }
    let input = match object.get("input") {
        None => {
            errors.push(FieldError::new([body(), "input".into()], "Field required"));
            Map::new()
        }
        Some(Value::Object(o)) => o.clone(),
        Some(_) => {
            errors.push(FieldError::new([body(), "input".into()], "Input should be a valid dictionary"));
            Map::new()
        }
    };
    let mut each = None;
    match object.get("each") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            let before = errors.len();
            let mut list = Vec::new();
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::Object(o) => list.push(o.clone()),
                    _ => errors.push(FieldError {
                        loc: vec![body(), "each".into(), LocPart::Index(i as u64)],
                        msg: "Input should be a valid dictionary".to_owned(),
                    }),
                }
            }
            if errors.len() == before
                && let Some(msg) = list_length(items.len(), 50)
            {
                errors.push(FieldError::new([body(), "each".into()], msg));
            }
            each = Some(list);
        }
        Some(_) => errors.push(FieldError::new([body(), "each".into()], "Input should be a valid list")),
    }
    let recipe = match object.get("recipe") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(FieldError::new([body(), "recipe".into()], "Input should be a valid string"));
            None
        }
    };
    if !errors.is_empty() {
        return Err(Problem::invalid(errors));
    }
    Ok((adapters, input, each, recipe))
}

async fn start_job(state: &JobsState, req: JobRequest) -> Answer {
    let job =
        service::create_job(&state.db, &state.redis, state.enqueuer.as_ref(), &state.registry, &req).await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id})))
}

/// Starts a job (CORE-003). Progress arrives over `GET /api/jobs/{job_id}/events`.
pub(super) async fn create_job(State(state): State<JobsState>, path: PathParams, raw: RawBody) -> Answer {
    let case_id = path_value(&path, "case_id");
    let (adapters, input, each, recipe) = read_job_in(&raw)?;
    start_job(&state, JobRequest { case_id, adapters, input, each, recipe, ..JobRequest::default() }).await
}

/// Captures a web page as an evidence bundle (EVD-003), optionally archived (EVD-004): the
/// `page_capture` recipe.
pub(super) async fn create_capture(State(state): State<JobsState>, path: PathParams, raw: RawBody) -> Answer {
    let case_id = path_value(&path, "case_id");
    let body = || LocPart::from("body");
    let object = match &raw {
        RawBody::Missing | RawBody::Json(Value::Null) => {
            return Err(Problem::invalid(vec![FieldError::new([body()], "Field required")]).into());
        }
        RawBody::Json(Value::Object(o)) => o.clone(),
        _ => {
            return Err(Problem::invalid(vec![FieldError::new(
                [body()],
                heimdall_http::body::NOT_AN_OBJECT,
            )])
            .into());
        }
    };
    let mut errors = Vec::new();
    let url = match object.get("url") {
        None => {
            errors.push(FieldError::new([body(), "url".into()], "Field required"));
            None
        }
        Some(v) => match heimdall_fusion::hits::http_url(v, "url") {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(FieldError::new([body(), "url".into()], e.message));
                None
            }
        },
    };
    let archive = match object.get("archive") {
        None => false,
        Some(v) => match heimdall_http::body::lax::bool(v.clone()) {
            Ok(b) => b,
            Err(e) => {
                errors.push(FieldError::new([body(), "archive".into()], e.to_string()));
                false
            }
        },
    };
    if !errors.is_empty() {
        return Err(Problem::invalid(errors).into());
    }
    let mut input = Map::new();
    input.insert("url".into(), json!(url));
    input.insert("archive".into(), json!(archive));
    let req = JobRequest {
        case_id,
        adapters: vec!["capture_page".to_owned()],
        input,
        recipe: Some("page_capture".to_owned()),
        ..JobRequest::default()
    };
    start_job(&state, req).await
}

pub(super) async fn list_jobs(
    State(state): State<JobsState>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let case_id = path_value(&path, "case_id");
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
    let cursor = v.opt_string(query.param("cursor"), StrRule::any());
    v.finish()?;
    let mut conn = state.db.acquire().await?;
    let take = limit + 1;
    let mut jobs = sqlx::query_as!(
        Job,
        r#"SELECT id, case_id, investigation_id, recipe, input, status, cancel_requested, created_at, started_at,
                  finished_at, recipe_state AS "recipe_state: Json<RecipeState>"
           FROM jobs.job WHERE case_id = $1 AND ($2::varchar IS NULL OR $2 = '' OR id < $2)
           ORDER BY id DESC LIMIT $3"#,
        case_id,
        cursor,
        take,
    )
    .fetch_all(&mut *conn)
    .await?;
    let more = jobs.len() > usize::try_from(limit).unwrap_or(0);
    jobs.truncate(usize::try_from(limit).unwrap_or(0));
    let mut items = Vec::new();
    for job in &jobs {
        let runs = models::runs_of(&mut conn, &job.id).await?;
        items.push(job_out(job, &runs));
    }
    let next = if more { jobs.last().map(|j| Value::String(j.id.clone())) } else { None };
    Ok(output::json(StatusCode::OK, &json!({"items": items, "next_cursor": next.unwrap_or(Value::Null)})))
}

pub(super) async fn get_job(State(state): State<JobsState>, path: PathParams) -> Answer {
    let job_id = path_value(&path, "job_id");
    let mut conn = state.db.acquire().await?;
    let job = models::get_job(&mut conn, &job_id).await?.ok_or_else(|| Problem::new(404, "job not found"))?;
    let runs = models::runs_of(&mut conn, &job_id).await?;
    Ok(output::json(StatusCode::OK, &job_out(&job, &runs)))
}

pub(super) async fn cancel_job(State(state): State<JobsState>, path: PathParams) -> Answer {
    let job_id = path_value(&path, "job_id");
    let cancelled = service::cancel_job(&state.db, &state.redis, &job_id).await?;
    if let Some(inv) = &cancelled.investigation_id
        && is_terminal_job(&cancelled.status)
    {
        // No run was in flight, so no worker will see this job end: tell its investigation (ADR-0033).
        state.agent.advance(inv).await.map_err(|e| Fail::Internal(e.to_string()))?;
    }
    let mut conn = state.db.acquire().await?;
    let job = models::get_job(&mut conn, &job_id)
        .await?
        .ok_or_else(|| Fail::Internal(format!("job {job_id} vanished after its cancel")))?;
    let runs = models::runs_of(&mut conn, &job_id).await?;
    Ok(output::json(StatusCode::OK, &job_out(&job, &runs)))
}

/// Continues a run that is waiting for the operator after a browser challenge (UI-003).
pub(super) async fn resume_run(State(state): State<JobsState>, path: PathParams) -> Answer {
    let run_id = path_value(&path, "run_id");
    service::resume_run(&state.db, &state.redis, &run_id).await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"run_id": run_id, "status": "resuming"})))
}

pub(super) async fn job_results(
    State(state): State<JobsState>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let job_id = path_value(&path, "job_id");
    let mut v = Validator::new();
    let kind = v.opt_string(query.param("kind"), StrRule::any()).filter(|k| !k.is_empty());
    v.finish()?;
    let mut conn = state.db.acquire().await?;
    let rows = sqlx::query!(
        "SELECT r.id, r.run_id, r.kind, r.payload, r.created_at FROM jobs.run_result r \
         JOIN jobs.adapter_run a ON a.id = r.run_id \
         WHERE a.job_id = $1 AND ($2::varchar IS NULL OR r.kind = $2) ORDER BY r.id",
        job_id,
        kind,
    )
    .fetch_all(&mut *conn)
    .await?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "run_id": r.run_id,
                "kind": r.kind,
                "payload": r.payload,
                "created_at": pydantic_time(r.created_at),
            })
        })
        .collect();
    Ok(output::json(StatusCode::OK, &out))
}

/// Replays stored events after `Last-Event-ID` (or `?after=`), then streams live ones until the
/// job finishes (07 §4).
pub(super) async fn job_events(
    State(state): State<JobsState>,
    path: PathParams,
    query: QueryParams,
    headers: HeaderMap,
) -> Answer {
    let job_id = path_value(&path, "job_id");
    let mut v = Validator::new();
    let start = sse::resume_after(&mut v, &query, &headers);
    v.finish()?;
    let adapters: Vec<(String, String)> = {
        let mut conn = state.db.acquire().await?;
        if models::get_job(&mut conn, &job_id).await?.is_none() {
            return Err(Problem::new(404, "job not found").into());
        }
        sqlx::query!("SELECT id, adapter FROM jobs.adapter_run WHERE job_id = $1", job_id)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| (r.id, r.adapter))
            .collect()
    };
    // Subscribe before the replay, so nothing falls in the gap.
    let mut pubsub = state.pubsub.get_async_pubsub().await?;
    pubsub.subscribe(channel(&job_id)).await?;
    let (mut tx, rx) = mpsc::channel::<String>(16);
    let db = state.db.clone();
    tokio::spawn(async move {
        let adapter_of = |run_id: Option<&str>| {
            run_id.and_then(|r| adapters.iter().find(|(id, _)| id == r)).map(|(_, a)| a.clone())
        };
        let mut last = start;
        let replay = async {
            let mut conn = db.acquire().await?;
            let rows = sqlx::query_as!(
                RunEvent,
                r#"SELECT id, job_id, run_id, ts, type AS event_type, payload FROM jobs.run_event
                   WHERE job_id = $1 AND id > $2 ORDER BY id"#,
                job_id,
                last,
            )
            .fetch_all(&mut *conn)
            .await?;
            let status = sqlx::query_scalar!("SELECT status FROM jobs.job WHERE id = $1", job_id)
                .fetch_optional(&mut *conn)
                .await?;
            Ok::<_, sqlx::Error>((rows, status))
        };
        let (rows, status) = match replay.await {
            Ok(found) => found,
            Err(e) => {
                tracing::error!(module = "jobs.routes", error = %e, "jobs.events_replay_failed");
                return;
            }
        };
        for ev in &rows {
            let data = wire(ev, adapter_of(ev.run_id.as_deref()).as_deref());
            if tx.send(sse::event(ev.id, "run_event", &data)).await.is_err() {
                return;
            }
            last = ev.id;
        }
        let mut finished = status.as_deref().is_some_and(is_terminal_job);
        let mut messages = pubsub.on_message();
        while !finished {
            let next = tokio::time::timeout(KEEP_ALIVE_AFTER, messages.next()).await;
            let msg = match next {
                Err(_) => {
                    if tx.send(KEEP_ALIVE.to_owned()).await.is_err() {
                        return;
                    }
                    continue;
                }
                Ok(None) => return,
                Ok(Some(msg)) => msg,
            };
            let Ok(text) = msg.get_payload::<String>() else { continue };
            let Ok(data) = serde_json::from_str::<Wire>(&text) else { continue };
            let id = data.id;
            if id <= last {
                continue;
            }
            last = id;
            if tx.send(sse::event(id, "run_event", &data)).await.is_err() {
                return;
            }
            finished = data.event_type == "job_status"
                && data.payload.pointer("/status").and_then(Value::as_str).is_some_and(is_terminal_job);
        }
    });
    Ok(sse::response(rx))
}
