//! Job orchestration on the API side: create, cancel, resume, finalise (02 §6.1;
//! CORE-003/004/005). Port of `jobs/service.py`.

use heimdall_adapter_sdk::adapter::{InputError, LocPart as InputLoc};
use heimdall_adapter_sdk::pystr::repr;
use heimdall_adapter_sdk::{AdapterKind, RegisteredAdapter, Registry};
use heimdall_core::canonical::canonical_json;
use heimdall_http::{FieldError, LocPart};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;

use crate::adapter_state::{AdapterState, adapter_state};
use crate::error::{JobError, Result};
use crate::events::{add_event, publish, publish_all};
use crate::models::{self, AdapterRun, Job, RunEvent, is_terminal_job, new_id, now};
use crate::queue::Enqueuer;
use crate::recipe::RecipeState;
use crate::signals;
use crate::status::job_status;

/// Adapters times items in one job.
pub const MAX_RUNS: usize = 100;

/// Events staged in a transaction, published after it commits: the event and its run's adapter.
pub type Staged = Vec<(RunEvent, Option<String>)>;

/// A job written in the caller's transaction; [`launch_job`] starts it once that has committed.
#[derive(Debug, Clone)]
pub struct StagedJob {
    pub job: Job,
    pub runs: Vec<AdapterRun>,
    pub event: RunEvent,
}

/// What a job is made of.
#[derive(Debug, Clone, Default)]
pub struct JobRequest {
    pub case_id: String,
    pub adapters: Vec<String>,
    pub input: Map<String, Value>,
    pub each: Option<Vec<Map<String, Value>>>,
    pub recipe: Option<String>,
    /// `operator` unless another actor starts it.
    pub actor: Option<String>,
    /// Makes it a round or a tool call of that geolocation investigation (13 §4).
    pub investigation_id: Option<String>,
}

/// The case columns a job needs.
struct CaseRow {
    status: String,
    noisy_actions: bool,
}

/// A case that takes new runs.
#[derive(Debug, Clone, Copy)]
pub struct OpenCase {
    /// Whether runs others can see are allowed (06 §4).
    pub noisy_actions: bool,
}

/// The case, or the refusal of a job on it: 404 when there is none, 409 when it is archived.
pub async fn open_case(conn: &mut PgConnection, case_id: &str) -> Result<OpenCase> {
    let case =
        sqlx::query_as!(CaseRow, r#"SELECT status, noisy_actions FROM core."case" WHERE id = $1"#, case_id)
            .fetch_optional(conn)
            .await?
            .ok_or_else(|| JobError::refused(404, "case not found"))?;
    if case.status != "open" {
        return Err(JobError::refused(409, "case is archived; reopen it to run jobs"));
    }
    Ok(OpenCase { noisy_actions: case.noisy_actions })
}

fn refused_at(status: u16, detail: impl Into<String>, loc: Vec<LocPart>, msg: impl Into<String>) -> JobError {
    JobError::with_errors(status, detail, vec![FieldError { loc, msg: msg.into() }])
}

/// Inserts the job itself, queued and without runs.
pub async fn insert_job(
    conn: &mut PgConnection,
    req: &JobRequest,
    input: Value,
    recipe_state: Option<RecipeState>,
) -> Result<Job> {
    let mut job = Job {
        id: new_id(),
        case_id: req.case_id.clone(),
        investigation_id: req.investigation_id.clone(),
        recipe: req.recipe.clone(),
        input,
        status: "queued".to_owned(),
        cancel_requested: false,
        created_at: now(),
        started_at: None,
        finished_at: None,
        recipe_state: recipe_state.map(Json),
    };
    // The database's clock, as the reference's server default: the first event's `ts` is the same.
    job.created_at = sqlx::query_scalar!(
        "INSERT INTO jobs.job (id, case_id, recipe, input, status, cancel_requested, created_at, investigation_id, \
         recipe_state) VALUES ($1, $2, $3, $4, $5, false, now(), $6, $7) RETURNING created_at",
        job.id,
        job.case_id,
        job.recipe,
        job.input,
        job.status,
        job.investigation_id,
        job.recipe_state.as_ref() as Option<&Json<RecipeState>>,
    )
    .fetch_one(conn)
    .await?;
    Ok(job)
}

/// Why an adapter that is on can't run an input.
#[derive(Debug, Clone, PartialEq)]
pub enum RunRefusal {
    Input(Vec<InputError>),
    /// Others would see it, and the case doesn't allow that.
    Noisy,
    /// It borrows the browser of an adapter that has none.
    NoBrowser(String),
}

/// Checks `input` and inserts the run of `reg` on it, queued. A refusal writes nothing. The caller
/// has checked that the adapter is on (`state`).
pub async fn make_run(
    conn: &mut PgConnection,
    registry: &Registry,
    reg: &RegisteredAdapter,
    state: &AdapterState,
    job_id: &str,
    noisy_actions: bool,
    input: Value,
) -> Result<std::result::Result<AdapterRun, RunRefusal>> {
    let validated = match reg.adapter.validate_input(&input) {
        Ok(validated) => validated,
        Err(errors) => return Ok(Err(RunRefusal::Input(errors))),
    };
    if reg.adapter.noisy(&validated) && !noisy_actions {
        return Ok(Err(RunRefusal::Noisy));
    }
    let mut route = state.egress_route.clone();
    if let Some(borrowed) = reg.adapter.browser_of(&validated) {
        let target = registry.get(&borrowed).filter(|t| t.adapter.meta().kind == AdapterKind::Browser);
        let Some(target) = target else { return Ok(Err(RunRefusal::NoBrowser(borrowed))) };
        route = adapter_state(&mut *conn, target).await?.egress_route; // its exit, its profile
    }
    let input = reg.adapter.dump_input(&validated).unwrap_or(input);
    let meta = reg.adapter.meta();
    let run = AdapterRun::queued(
        job_id,
        reg.name(),
        &meta.version,
        &reg.config_hash,
        input,
        meta.queue_name(),
        Some(route),
    );
    models::insert_run(&mut *conn, &run).await?;
    Ok(Ok(run))
}

/// One run per adapter, or with `each`, one run per adapter per item, each item's fields laid over
/// `input` (e.g. every chosen frame by every engine for a reverse video search, MV-001).
pub async fn stage_job(conn: &mut PgConnection, registry: &Registry, req: &JobRequest) -> Result<StagedJob> {
    if req.adapters.is_empty() {
        return Err(JobError::refused(422, "choose at least one adapter"));
    }
    let items: Vec<Map<String, Value>> = match &req.each {
        Some(each) if !each.is_empty() => dedupe_items(each),
        _ => vec![Map::new()],
    };
    let has_each = matches!(&req.each, Some(each) if !each.is_empty());
    let mut names: Vec<&str> = Vec::new();
    for name in &req.adapters {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    if names.len() * items.len() > MAX_RUNS {
        return Err(JobError::refused(
            422,
            format!("a job runs at most {MAX_RUNS} adapter runs, not {}", names.len() * items.len()),
        ));
    }
    let case = open_case(&mut *conn, &req.case_id).await?;
    let mut job_input = req.input.clone();
    if has_each {
        job_input.insert("each".into(), Value::Array(items.iter().cloned().map(Value::Object).collect()));
    }
    let job_input = Value::Object(job_input);
    let job = insert_job(&mut *conn, req, job_input.clone(), None).await?;

    let mut runs = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let Some(reg) = registry.get(name) else {
            return Err(refused_at(
                422,
                "unknown adapter",
                vec![LocPart::from("adapters"), LocPart::Index(i as u64)],
                format!("no adapter {}", repr(name)),
            ));
        };
        let state = adapter_state(&mut *conn, reg).await?;
        if !state.enabled {
            return Err(refused_at(
                409,
                "adapter is off",
                vec![LocPart::from("adapters"), LocPart::Index(i as u64)],
                format!("{name}: {}", state.reason.as_deref().unwrap_or("")),
            ));
        }
        for (j, item) in items.iter().enumerate() {
            let mut merged = req.input.clone();
            for (k, v) in item {
                merged.insert(k.clone(), v.clone());
            }
            let merged = Value::Object(merged);
            let made =
                make_run(&mut *conn, registry, reg, &state, &job.id, case.noisy_actions, merged).await?;
            let run = made.map_err(|refusal| match refusal {
                RunRefusal::Input(errors) => JobError::with_errors(
                    422,
                    format!("input rejected by {name}"),
                    errors
                        .iter()
                        .map(|e| FieldError { loc: input_loc(&e.loc, item, j), msg: e.msg.clone() })
                        .collect(),
                ),
                RunRefusal::Noisy => refused_at(
                    409,
                    "noisy actions are off for this case",
                    vec![LocPart::from("input")],
                    format!("{name}: this input is visible to third parties (06 §4)"),
                ),
                RunRefusal::NoBrowser(borrowed) => refused_at(
                    422,
                    format!("input rejected by {name}"),
                    vec![LocPart::from("input")],
                    format!("no browser adapter {}", repr(&borrowed)),
                ),
            })?;
            runs.push(run);
        }
    }
    let mut details = Map::new();
    details.insert("recipe".into(), req.recipe.clone().map_or(Value::Null, Value::String));
    details.insert("adapters".into(), json!(names));
    details.insert("input".into(), job_input);
    details.insert("runs".into(), json!(runs.len()));
    if let Some(inv) = &req.investigation_id {
        details.insert("investigation_id".into(), Value::String(inv.clone()));
    }
    let actor = req.actor.clone().unwrap_or_else(|| "operator".to_owned());
    audit::append(
        &mut *conn,
        Entry::new(actor, "job.create").case(&req.case_id).subject("job", &job.id).details(details),
    )
    .await?;
    let event = add_event(&mut *conn, &job.id, None, "job_status", json!({"status": "queued"})).await?;
    Ok(StagedJob { job, runs, event })
}

/// `list({canonical_json(i): i for i in each}.values())`: the first position of each distinct
/// item, holding the last of its duplicates.
fn dedupe_items(each: &[Map<String, Value>]) -> Vec<Map<String, Value>> {
    let mut keys: Vec<String> = Vec::new();
    let mut out: Vec<Map<String, Value>> = Vec::new();
    for item in each {
        let key = canonical_json(&Value::Object(item.clone()));
        if let Some(pos) = keys.iter().position(|k| *k == key) {
            out[pos] = item.clone();
        } else {
            keys.push(key);
            out.push(item.clone());
        }
    }
    out
}

/// Points an error at the `each` item that supplied the field, else at `input`.
pub fn input_loc(loc: &[InputLoc], item: &Map<String, Value>, index: usize) -> Vec<LocPart> {
    let from_item = matches!(loc.first(), Some(InputLoc::Field(name)) if item.contains_key(name));
    let mut out = if from_item {
        vec![LocPart::from("each"), LocPart::Index(index as u64)]
    } else {
        vec![LocPart::from("input")]
    };
    out.extend(loc.iter().map(|part| match part {
        InputLoc::Field(name) => LocPart::from(name.as_str()),
        InputLoc::Index(i) => LocPart::Index(*i as u64),
    }));
    out
}

/// The input errors as the reference's `exc.errors()` locations read, for messages.
pub fn input_errors(errors: &[InputError]) -> Vec<FieldError> {
    errors.iter().map(|e| FieldError { loc: input_loc(&e.loc, &Map::new(), 0), msg: e.msg.clone() }).collect()
}

/// After the staging transaction has committed: announce the job and make its runs claimable.
pub async fn launch_job(
    redis: &ConnectionManager,
    enqueuer: &dyn Enqueuer,
    staged: &StagedJob,
) -> Result<()> {
    publish(redis, &staged.event, None).await?;
    for run in &staged.runs {
        enqueuer.enqueue(&run.id, &run.queue, 1, 0.0).await?;
    }
    Ok(())
}

pub async fn create_job(
    db: &Database,
    redis: &ConnectionManager,
    enqueuer: &dyn Enqueuer,
    registry: &Registry,
    req: &JobRequest,
) -> Result<Job> {
    let mut tx = db.begin().await?;
    let staged = stage_job(&mut tx, registry, req).await?;
    tx.commit().await?;
    launch_job(redis, enqueuer, &staged).await?;
    Ok(staged.job)
}

/// Recomputes the job status from its runs (CORE-004) and, for a recipe, from its steps (ADR-0039).
/// Returns the events to publish after the commit; `job` is updated and saved.
pub async fn finalize_job(conn: &mut PgConnection, job: &mut Job) -> Result<Staged> {
    let statuses: Vec<String> =
        sqlx::query_scalar!("SELECT status FROM jobs.adapter_run WHERE job_id = $1", job.id)
            .fetch_all(&mut *conn)
            .await?;
    let mut status = job_status(&statuses, job.cancel_requested);
    if let Some(recipe) = &mut job.recipe_state {
        status = recipe.job_status(status, job.cancel_requested, job.started_at.is_some());
    }
    if status == job.status {
        return Ok(Vec::new());
    }
    job.status = status.to_owned();
    if status == "running" && job.started_at.is_none() {
        job.started_at = Some(now());
    }
    if is_terminal_job(status) {
        job.finished_at = Some(now());
    }
    models::save_job(&mut *conn, job).await?;
    if is_terminal_job(status) {
        audit::append(
            &mut *conn,
            Entry::new("system", "job.finish")
                .case(&job.case_id)
                .subject("job", &job.id)
                .detail("status", status),
        )
        .await?;
    }
    let event = add_event(&mut *conn, &job.id, None, "job_status", json!({"status": status})).await?;
    Ok(vec![(event, None)])
}

/// Cancels a job that isn't finished, in the caller's transaction (its runs locked): queued runs
/// end now, running ones when their worker sees the signal. Returns the events to publish after
/// the commit; the caller then also calls [`signals::request_cancel`].
pub async fn stage_cancel(
    conn: &mut PgConnection,
    job: &mut Job,
    runs: &mut [AdapterRun],
    actor: &str,
    details: Option<Map<String, Value>>,
) -> Result<Staged> {
    let mut events = Vec::new();
    job.cancel_requested = true;
    models::save_job(&mut *conn, job).await?;
    let at = now();
    for run in runs.iter_mut() {
        if run.status == "queued" {
            run.status = "cancelled".to_owned();
            run.finished_at = Some(at);
            models::save_run(&mut *conn, run).await?;
            let ev =
                add_event(&mut *conn, &job.id, Some(&run.id), "run_status", json!({"status": "cancelled"}))
                    .await?;
            events.push((ev, Some(run.adapter.clone())));
        }
    }
    audit::append(
        &mut *conn,
        Entry::new(actor, "job.cancel")
            .case(&job.case_id)
            .subject("job", &job.id)
            .details(details.unwrap_or_default()),
    )
    .await?;
    events.extend(finalize_job(&mut *conn, job).await?);
    Ok(events)
}

pub async fn cancel_job(db: &Database, redis: &ConnectionManager, job_id: &str) -> Result<Job> {
    let mut tx = db.begin().await?;
    // Lock order: the job, then its runs, then (in stage_cancel) the audit log. The runner takes
    // them the same way, so a cancel can't deadlock with a run that is ending.
    let mut job =
        models::lock_job(&mut tx, job_id).await?.ok_or_else(|| JobError::refused(404, "job not found"))?;
    if is_terminal_job(&job.status) {
        return Err(JobError::refused(409, format!("job already {}", job.status)));
    }
    let mut runs = models::lock_runs_of(&mut tx, job_id).await?;
    let events = stage_cancel(&mut tx, &mut job, &mut runs, "operator", None).await?;
    tx.commit().await?;
    signals::request_cancel(redis, job_id).await?; // running runs see this within a second
    publish_all(redis, &events).await?;
    Ok(job)
}

pub async fn resume_run(db: &Database, redis: &ConnectionManager, run_id: &str) -> Result<AdapterRun> {
    let mut tx = db.begin().await?;
    let run =
        models::get_run(&mut tx, run_id).await?.ok_or_else(|| JobError::refused(404, "run not found"))?;
    if run.status != "needs_human" {
        return Err(JobError::refused(409, format!("run is {}, not waiting for you", run.status)));
    }
    let job = models::get_job(&mut tx, &run.job_id)
        .await?
        .ok_or_else(|| JobError::Internal(format!("run {run_id} has no job")))?;
    audit::append(&mut tx, Entry::new("operator", "run.resume").case(&job.case_id).subject("run", run_id))
        .await?;
    tx.commit().await?;
    signals::request_resume(redis, run_id).await?;
    Ok(run)
}
