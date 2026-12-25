//! Adapters, recipes and jobs.
//!
//! A run from here is an ordinary job: it is made by the code that makes the operator's
//! (`heimdall_jobs::service::stage_job`, `heimdall_recipes::Recipes::stage`), so the case's
//! noisy-actions switch, an adapter that is off, an archived case and each source's rate all hold.
//! Its actor is the token's.

use std::time::Duration;

use heimdall_adapter_sdk::{AdapterKind, RegisteredAdapter};
use heimdall_graph::routes::output::pydantic_time;
use heimdall_jobs::adapter_state::adapter_state;
use heimdall_jobs::events::publish_all;
use heimdall_jobs::models::{self, Job, is_terminal_job};
use heimdall_jobs::recipe::{Phase, RecipeState};
use heimdall_jobs::routes::job_out;
use heimdall_jobs::service::{JobRequest, launch_job, stage_cancel, stage_job};
use heimdall_jobs::signals;
use heimdall_recipes::Start;
use heimdall_store::Database;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;
use tokio::time::{Instant, sleep};

use super::reads::{fitting, open_to_models};
use super::{After, Done, Failed, MAX_ANSWER, Outcome, clip};
use crate::McpState;
use crate::access::{ACTOR_PREFIX, Client};

/// The longest one call waits for a job. Clients give up on a call after about a minute.
const MAX_WAIT_S: u64 = 25;
const POLL: Duration = Duration::from_millis(500);

const NO_JOB: &str = "there is no such job, or its case's AI policy keeps it from hosted models";

/// The arguments of a tool that takes none.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nothing {}

/// The job, when hosted models may see its case.
async fn job_for_models(conn: &mut PgConnection, job_id: &str) -> Outcome<Job> {
    let job = models::get_job(&mut *conn, job_id).await?.ok_or_else(|| Failed::refused(NO_JOB))?;
    match open_to_models(conn, &job.case_id).await {
        Ok(_) => Ok(job),
        Err(Failed::Refused(_)) => Err(Failed::refused(NO_JOB)),
        Err(broken) => Err(broken),
    }
}

/// What the assistant should tell the operator, when the job waits for them.
fn waits_for(job: &Job, statuses: &[&str]) -> Option<&'static str> {
    if is_terminal_job(&job.status) {
        None
    } else if job.recipe_state.as_ref().is_some_and(|r| r.phase == Phase::Waiting) {
        Some("the recipe waits for the operator to choose, on the job's page in Heimdall")
    } else if statuses.contains(&"needs_human") {
        Some("a run waits for the operator (a CAPTCHA or a sign-in), on the job's page in Heimdall")
    } else {
        None
    }
}

async fn job_json(conn: &mut PgConnection, job: &Job) -> Outcome<Value> {
    let runs = models::runs_of(conn, &job.id).await?;
    let mut out = job_out(job, &runs);
    let statuses: Vec<&str> = runs.iter().map(|r| r.status.as_str()).collect();
    out["waits_for"] = json!(waits_for(job, &statuses));
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJobs {
    case_id: String,
    cursor: Option<String>,
    limit: Option<u32>,
}

pub async fn list_jobs(conn: &mut PgConnection, asked: ListJobs) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let limit = asked.limit.unwrap_or(20).clamp(1, 50) as usize;
    let jobs = sqlx::query_as!(
        Job,
        r#"SELECT id, case_id, investigation_id, recipe, input, status, cancel_requested, created_at, started_at,
                  finished_at, recipe_state AS "recipe_state: Json<RecipeState>"
           FROM jobs.job WHERE case_id = $1 AND ($2::varchar IS NULL OR id < $2) ORDER BY id DESC LIMIT $3"#,
        case.id,
        asked.cursor.filter(|c| !c.is_empty()),
        limit as i64 + 1,
    )
    .fetch_all(&mut *conn)
    .await?;
    let more = jobs.len() > limit;
    let mut items = Vec::new();
    for job in jobs.iter().take(limit) {
        let runs = models::runs_of(&mut *conn, &job.id).await?;
        let mut adapters: Vec<&str> = runs.iter().map(|r| r.adapter.as_str()).collect();
        adapters.dedup();
        items.push(json!({
            "id": job.id,
            "recipe": job.recipe,
            "adapters": adapters,
            "input": job.input,
            "status": job.status,
            "runs": runs.len(),
            "runs_failed": runs.iter().filter(|r| r.status == "failed").count(),
            "created_at": pydantic_time(job.created_at),
            "finished_at": job.finished_at.map(pydantic_time),
        }));
    }
    let (items, cut) = fitting(items);
    let next = (more || cut).then(|| items.last().map(|j| j["id"].clone())).flatten();
    Ok(Done::json(&json!({"jobs": items, "next_cursor": next})).of_case(&case.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetJob {
    job_id: String,
    wait_s: Option<u32>,
}

/// Waits until the job has ended, needs the operator, or the time is up. A job that models may not
/// see isn't waited for, so the time taken tells nothing.
pub async fn wait(db: &Database, asked: &GetJob) -> Outcome<()> {
    let until = Instant::now() + Duration::from_secs(u64::from(asked.wait_s.unwrap_or(0)).min(MAX_WAIT_S));
    while Instant::now() < until {
        {
            let mut conn = db.acquire().await?;
            let job = match job_for_models(&mut conn, &asked.job_id).await {
                Ok(job) => job,
                // The call itself says why.
                Err(Failed::Refused(_)) => return Ok(()),
                Err(broken) => return Err(broken),
            };
            let runs = models::runs_of(&mut conn, &job.id).await?;
            let statuses: Vec<&str> = runs.iter().map(|r| r.status.as_str()).collect();
            if is_terminal_job(&job.status) || waits_for(&job, &statuses).is_some() {
                return Ok(());
            }
        }
        sleep(POLL.min(until.saturating_duration_since(Instant::now()))).await;
    }
    Ok(())
}

pub async fn get_job(conn: &mut PgConnection, asked: GetJob) -> Outcome<Done> {
    let job = job_for_models(conn, &asked.job_id).await?;
    let out = job_json(conn, &job).await?;
    Ok(Done::json(&out).of_case(&job.case_id).on("job", &job.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetResults {
    job_id: String,
    kind: Option<String>,
    after: Option<String>,
    limit: Option<u32>,
}

pub async fn get_job_results(conn: &mut PgConnection, asked: GetResults) -> Outcome<Done> {
    let job = job_for_models(conn, &asked.job_id).await?;
    let limit = asked.limit.unwrap_or(25).clamp(1, 100) as usize;
    let rows = sqlx::query!(
        "SELECT r.id, r.kind, r.payload, r.created_at, a.adapter FROM jobs.run_result r \
         JOIN jobs.adapter_run a ON a.id = r.run_id \
         WHERE a.job_id = $1 AND ($2::varchar IS NULL OR r.kind = $2) AND ($3::varchar IS NULL OR r.id > $3) \
         ORDER BY r.id LIMIT $4",
        job.id,
        asked.kind,
        asked.after.filter(|a| !a.is_empty()),
        limit as i64 + 1,
    )
    .fetch_all(conn)
    .await?;
    let more = rows.len() > limit;
    let items = rows
        .into_iter()
        .take(limit)
        .map(|r| {
            let mut item = json!({
                "id": r.id,
                "adapter": r.adapter,
                "kind": r.kind,
                "created_at": pydantic_time(r.created_at),
            });
            let text = r.payload.to_string();
            if text.chars().count() > MAX_ANSWER / 2 {
                item["payload_cut"] = json!(clip(&text, MAX_ANSWER / 2));
            } else {
                item["payload"] = r.payload;
            }
            item
        })
        .collect();
    let (items, cut) = fitting(items);
    let next = (more || cut).then(|| items.last().map(|r| r["id"].clone())).flatten();
    let out = json!({"job_status": job.status, "results": items, "next_after": next});
    Ok(Done::json(&out).of_case(&job.case_id).on("job", &job.id))
}

/// Downloads a speech model of 1.5 GB, which the operator is asked about in Heimdall (AI-019).
const DOWNLOADS: &str = "media_transcribe_language";

/// Whether an assistant may run it. An `ai` adapter would spend the operator's AI budget on a second
/// model's answer, and starting one is the operator's to do, as is a large download.
fn runnable(reg: &RegisteredAdapter) -> bool {
    reg.adapter.meta().kind != AdapterKind::Ai && reg.name() != DOWNLOADS
}

async fn adapter_json(conn: &mut PgConnection, reg: &RegisteredAdapter) -> Outcome<Value> {
    let state = adapter_state(conn, reg).await?;
    let meta = reg.adapter.meta();
    Ok(json!({
        "name": reg.name(),
        "title": meta.title,
        "kind": meta.kind.as_str(),
        "starts_from": meta.inputs,
        "finds": meta.outputs,
        "enabled": state.enabled,
        "off_reason": state.reason,
    }))
}

pub async fn list_adapters(state: &McpState, conn: &mut PgConnection) -> Outcome<Done> {
    let mut out = Vec::new();
    for reg in state.registry.iter().filter(|reg| runnable(reg)) {
        out.push(adapter_json(&mut *conn, reg).await?);
    }
    Ok(Done::json(&json!({"adapters": out})))
}

fn find<'a>(state: &'a McpState, name: &str) -> Outcome<&'a RegisteredAdapter> {
    let reg = state
        .registry
        .get(name)
        .ok_or_else(|| Failed::refused(format!("there is no adapter {name}; see list_adapters")))?;
    if reg.name() == DOWNLOADS {
        return Err(Failed::refused(format!(
            "{name} can download a large speech model, which the operator starts in Heimdall; media_transcribe \
             uses the model once it is there"
        )));
    }
    if !runnable(reg) {
        return Err(Failed::refused(format!(
            "{name} asks an AI model, which the operator starts in Heimdall; it can't be run from here"
        )));
    }
    Ok(reg)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAdapter {
    adapter: String,
}

pub async fn get_adapter(state: &McpState, conn: &mut PgConnection, asked: GetAdapter) -> Outcome<Done> {
    let reg = find(state, &asked.adapter)?;
    let mut out = adapter_json(conn, reg).await?;
    out["input_schema"] = reg.adapter.input_schema();
    Ok(Done::json(&out))
}

/// Whether one of the recipe's tools is an adapter an assistant may not run. An unknown name is left
/// to `Recipes::stage`, which refuses it.
fn asks_a_model(state: &McpState, recipe: &str) -> bool {
    let tools = heimdall_recipes::recipe(recipe).map_or(&[][..], |r| r.tools());
    state.registry.iter().filter(|reg| !runnable(reg)).any(|reg| {
        tools.iter().any(|tool| match tool.strip_suffix('*') {
            Some(prefix) => reg.name().starts_with(prefix),
            None => reg.name() == *tool,
        })
    })
}

pub async fn list_recipes(state: &McpState, conn: &mut PgConnection) -> Outcome<Done> {
    let mut recipes = state.recipes.listing(conn).await?;
    recipes.retain(|r| !r["name"].as_str().is_some_and(|name| asks_a_model(state, name)));
    Ok(Done::json(&json!({"recipes": recipes})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunAdapter {
    case_id: String,
    adapter: String,
    input: Map<String, Value>,
}

pub async fn run_adapter(
    state: &McpState,
    conn: &mut PgConnection,
    client: &Client,
    asked: RunAdapter,
) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let reg = find(state, &asked.adapter)?;
    let request = JobRequest {
        case_id: case.id.clone(),
        adapters: vec![reg.name().to_owned()],
        input: asked.input,
        actor: Some(client.actor()),
        ..JobRequest::default()
    };
    let staged = stage_job(conn, &state.registry, &request).await?;
    let out = job_out(&staged.job, &staged.runs);
    Ok(Done::json(&out).of_case(&case.id).on("job", &staged.job.id).then(After::Launch(Box::new(staged))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRecipe {
    case_id: String,
    recipe: String,
    input: Map<String, Value>,
}

pub async fn run_recipe(
    state: &McpState,
    conn: &mut PgConnection,
    client: &Client,
    asked: RunRecipe,
) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    if asks_a_model(state, &asked.recipe) {
        return Err(Failed::refused(format!(
            "{} asks an AI model, which the operator starts in Heimdall; it can't be run from here",
            asked.recipe
        )));
    }
    let start = Start {
        case_id: case.id.clone(),
        recipe: asked.recipe,
        input: asked.input,
        actor: Some(client.actor()),
        investigation_id: None,
    };
    let staged = state.recipes.stage(conn, &start).await?;
    let out = job_out(&staged.job, &staged.runs);
    Ok(Done::json(&out).of_case(&case.id).on("job", &staged.job.id).then(After::Launch(Box::new(staged))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelJob {
    job_id: String,
}

pub async fn cancel_job(conn: &mut PgConnection, client: &Client, asked: CancelJob) -> Outcome<Done> {
    let job = job_for_models(conn, &asked.job_id).await?;
    let ours = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM core.audit_log WHERE case_id = $1 AND action = 'job.create'
             AND subject_id = $2 AND starts_with(actor, $3)) AS "ours!""#,
        job.case_id,
        job.id,
        ACTOR_PREFIX,
    )
    .fetch_one(&mut *conn)
    .await?;
    if !ours {
        return Err(Failed::refused("the operator started that job, so only they can cancel it"));
    }
    // The steps and the lock order of `heimdall_jobs::service::cancel_job`, whose actor is the
    // operator: the job, its runs, then the audit log.
    let mut job = models::lock_job(&mut *conn, &job.id).await?.ok_or_else(|| Failed::refused(NO_JOB))?;
    if is_terminal_job(&job.status) {
        return Err(Failed::refused(format!("the job has already ended: {}", job.status)));
    }
    let mut runs = models::lock_runs_of(&mut *conn, &job.id).await?;
    let events = stage_cancel(conn, &mut job, &mut runs, &client.actor(), None).await?;
    let out = job_out(&job, &runs);
    let (job_id, case_id) = (job.id, job.case_id);
    Ok(Done::json(&out).of_case(&case_id).on("job", &job_id).then(After::Cancelled { job_id, events }))
}

/// Tells the workers, once the transaction is in.
pub async fn finish(state: &McpState, after: &After) -> heimdall_jobs::Result<()> {
    match after {
        After::Launch(staged) => launch_job(&state.redis, state.enqueuer.as_ref(), staged).await,
        After::Cancelled { job_id, events } => {
            signals::request_cancel(&state.redis, job_id).await?;
            publish_all(&state.redis, events).await
        }
    }
}
