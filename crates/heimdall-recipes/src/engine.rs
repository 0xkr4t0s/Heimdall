//! [`Recipes`]: starts a recipe, moves it along and takes the operator's answer (ADR-0039).
//!
//! Every change happens in one transaction that holds the job's row lock: the worker's (the one that
//! ends the job's last run) or the answer's. Lock order as everywhere (03 §4): the job, its runs,
//! then the audit log.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::adapter::InputError;
use heimdall_adapter_sdk::{RegisteredAdapter, Registry};
use heimdall_core::canonical::canonical_json;
use heimdall_core::config::GeointSettings;
use heimdall_geoint::GeointRoutes;
use heimdall_geoint::service::{GeointError, NewInvestigation, create_investigation};
use heimdall_geoint_types::Budget;
use heimdall_http::{FieldError, LocPart};
use heimdall_jobs::Enqueuer;
use heimdall_jobs::adapter_state::{AdapterState, adapter_state};
use heimdall_jobs::error::{JobError, Result};
use heimdall_jobs::events::{add_event, publish_all};
use heimdall_jobs::models::{self, Job};
use heimdall_jobs::recipe::{Advanced, Phase, RecipeHook, RecipeState, Step, StepStatus};
use heimdall_jobs::service::{
    JobRequest, MAX_RUNS, RunRefusal, StagedJob, finalize_job, input_loc, insert_job, launch_job, make_run,
    open_case,
};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::types::Json;
use sqlx::{Connection, PgConnection};

use crate::recipe::{Earlier, Found, Plan, Recipe, Seen, Want, WantInput, matches};
use crate::{domain_pivot, new_video};

const OPERATOR: &str = "operator";
const SYSTEM: &str = "system";
/// Notes a step keeps; what doesn't fit is counted.
const MAX_NOTES: usize = 10;
/// The most results of earlier jobs a recipe is given.
const MAX_EARLIER: i64 = 50;

/// What a recipe is started with.
#[derive(Debug, Clone, Default)]
pub struct Start {
    pub case_id: String,
    pub recipe: String,
    pub input: Map<String, Value>,
    /// `operator` unless another actor starts it.
    pub actor: Option<String>,
    /// Makes the job one of that geolocation investigation's (13 §4), which hears when it ends.
    pub investigation_id: Option<String>,
}

/// The operator's answer to a waiting recipe.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    /// Images of the case: some of the question's options, or others (a crop of one).
    pub chosen: Vec<String>,
    /// Changes to the recipe's input, only of its adjustable fields.
    pub input: Map<String, Value>,
}

/// The recipes on this process's adapters.
#[derive(Clone)]
pub struct Recipes {
    registry: Arc<Registry>,
    /// The budget of an investigation a recipe opens.
    budget: Budget,
}

/// The recipe's tools as they are now: adapters by name with their state.
pub(crate) type Tools<'a> = Vec<(&'a RegisteredAdapter, AdapterState)>;

/// What a step's wants came to.
#[derive(Default)]
struct Made {
    runs: Vec<models::AdapterRun>,
    notes: Vec<String>,
    /// The first input an adapter refused, for the start's 422.
    refused: Option<(String, Vec<InputError>)>,
}

impl Made {
    fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }
}

impl Recipes {
    pub fn new(registry: Arc<Registry>, geoint: &GeointSettings) -> Self {
        Self { registry, budget: GeointRoutes::budget_of(geoint) }
    }

    /// The recipe's installed tools, in name order, each with its state.
    pub(crate) async fn tools(
        &self,
        conn: &mut PgConnection,
        recipe: &'static dyn Recipe,
    ) -> Result<Tools<'_>, sqlx::Error> {
        let mut out = Vec::new();
        for reg in self.registry.iter() {
            if recipe.tools().iter().any(|pattern| matches(pattern, reg.name())) {
                out.push((reg, adapter_state(&mut *conn, reg).await?));
            }
        }
        Ok(out)
    }

    /// Why a start would find no tool for the first step, or None when it would find one.
    pub(crate) fn can_start(recipe: &'static dyn Recipe, tools: &Tools<'_>) -> Option<String> {
        let first = recipe.first_tools();
        let on = |pattern: &str| tools.iter().any(|(reg, s)| s.enabled && matches(pattern, reg.name()));
        if first.iter().any(|pattern| on(pattern)) {
            return None;
        }
        let mut why: Vec<String> = Vec::new();
        for pattern in first.iter().filter(|p| !p.ends_with('*')) {
            for note in Self::off(pattern, tools) {
                if !why.contains(&note) {
                    why.push(note);
                }
            }
        }
        Some(why.join("; "))
    }

    /// Every recipe with its steps, its tools and their state, the input it takes, and why it can't
    /// start when it can't (docs/07 §3).
    pub async fn listing(&self, conn: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
        let mut out = Vec::new();
        for recipe in crate::RECIPES {
            let tools = self.tools(&mut *conn, recipe).await?;
            let off = Self::can_start(recipe, &tools);
            out.push(json!({
                "name": recipe.name(),
                "title": recipe.title(),
                "summary": recipe.summary(),
                "steps": recipe.steps().iter().map(|(key, title)| json!({"key": key, "title": title})).collect::<Vec<_>>(),
                "tools": tools.iter().map(|(reg, s)| json!({
                    "adapter": reg.name(),
                    "title": reg.adapter.meta().title,
                    "enabled": s.enabled,
                })).collect::<Vec<_>>(),
                "input_schema": recipe.input_schema(),
                "enabled": off.is_none(),
                "off_reason": off,
            }));
        }
        Ok(out)
    }

    /// Whether a tool of the first step takes this (checked) input, on or off: what the recipe is
    /// offered for.
    pub(crate) fn accepts(
        recipe: &'static dyn Recipe,
        tools: &Tools<'_>,
        input: &Map<String, Value>,
    ) -> bool {
        let steps = blank(recipe);
        let seen = Seen { input, steps: &steps, results: &[], earlier: &[], tools: &[], room: MAX_RUNS };
        let Some(Plan::Run { wants, .. }) = steps.first().map(|s| recipe.plan(&s.key, &seen)) else {
            return true;
        };
        wants.iter().any(|want| {
            tools.iter().filter(|(reg, _)| matches(want.tools, reg.name())).any(|(reg, _)| {
                fields(reg, &want.input)
                    .is_some_and(|f| reg.adapter.validate_input(&Value::Object(f)).is_ok())
            })
        })
    }

    /// Why no tool of the pattern can run.
    fn off(pattern: &str, tools: &Tools<'_>) -> Vec<String> {
        let installed: Vec<_> = tools.iter().filter(|(reg, _)| matches(pattern, reg.name())).collect();
        if installed.is_empty() {
            return vec![missing(pattern)];
        }
        installed
            .into_iter()
            .filter(|(_, state)| !state.enabled)
            .map(|(reg, state)| is_off(reg, state))
            .collect()
    }

    /// Writes the recipe's job and its first runs in the caller's transaction, which must be rolled
    /// back on a refusal. Start it with [`launch_job`] after the commit.
    pub async fn stage(&self, conn: &mut PgConnection, start: &Start) -> Result<StagedJob> {
        let recipe = crate::recipe(&start.recipe)
            .ok_or_else(|| JobError::refused(404, format!("there is no recipe {}", start.recipe)))?;
        let input = recipe.check(&start.input).map_err(|errors| rejected(recipe, &errors))?;
        let case = open_case(&mut *conn, &start.case_id).await?;
        let state = RecipeState { phase: Phase::Running, input, steps: blank(recipe), question: None };
        let request = JobRequest {
            case_id: start.case_id.clone(),
            recipe: Some(recipe.name().to_owned()),
            investigation_id: start.investigation_id.clone(),
            ..JobRequest::default()
        };
        let mut job =
            insert_job(&mut *conn, &request, Value::Object(start.input.clone()), Some(state)).await?;
        let walked = self.walk(&mut *conn, recipe, &mut job, case.noisy_actions).await?;
        if walked.advanced.runs.is_empty() {
            // Nothing can run, so there is nothing to show but the reason.
            if let Some((_, errors)) = &walked.refused {
                return Err(rejected(recipe, errors));
            }
            let why = job.recipe_state.as_ref().map(|s| s.steps[0].notes.join("; ")).unwrap_or_default();
            return Err(JobError::refused(409, format!("{} can't start: {why}", recipe.title())));
        }
        models::save_job(&mut *conn, &job).await?;
        let runs = walked.advanced.runs;
        let mut adapters: Vec<&str> = Vec::new();
        for run in &runs {
            if !adapters.contains(&run.adapter.as_str()) {
                adapters.push(&run.adapter);
            }
        }
        let mut details = Map::new();
        details.insert("recipe".into(), json!(recipe.name()));
        details.insert("adapters".into(), json!(adapters));
        details.insert("input".into(), job.input.clone());
        details.insert("runs".into(), json!(runs.len()));
        if let Some(inv) = &start.investigation_id {
            details.insert("investigation_id".into(), json!(inv));
        }
        audit::append(
            &mut *conn,
            Entry::new(start.actor.as_deref().unwrap_or(OPERATOR), "job.create")
                .case(&job.case_id)
                .subject("job", &job.id)
                .details(details),
        )
        .await?;
        let event = add_event(&mut *conn, &job.id, None, "job_status", json!({"status": "queued"})).await?;
        Ok(StagedJob { job, runs, event })
    }

    /// Starts a recipe: [`Recipes::stage`] in a transaction of its own, then its runs.
    pub async fn start(
        &self,
        db: &Database,
        redis: &ConnectionManager,
        enqueuer: &dyn Enqueuer,
        start: &Start,
    ) -> Result<Job> {
        let mut tx = db.begin().await?;
        let staged = self.stage(&mut tx, start).await?;
        tx.commit().await?;
        launch_job(redis, enqueuer, &staged).await?;
        Ok(staged.job)
    }

    /// Takes the answer a waiting recipe asked for and goes on. The job is locked, so of two answers
    /// sent at once the second is refused. Returns the job as it is after.
    pub async fn answer(
        &self,
        db: &Database,
        redis: &ConnectionManager,
        enqueuer: &dyn Enqueuer,
        job_id: &str,
        answer: &Answer,
    ) -> Result<Job> {
        let mut tx = db.begin().await?;
        let mut job = models::lock_job(&mut tx, job_id)
            .await?
            .ok_or_else(|| JobError::refused(404, "job not found"))?;
        let (recipe, mut state) = recipe_of(&job)?;
        let question = match (&state.phase, state.question.take()) {
            (Phase::Waiting, Some(question)) => question,
            _ => return Err(JobError::refused(409, "the recipe is not waiting for an answer")),
        };
        let case = open_case(&mut tx, &job.case_id).await?;

        let chosen = crate::recipe::unique(answer.chosen.iter().cloned());
        let at = |field: &str| vec![LocPart::from(field)];
        if chosen.len() < question.min || chosen.len() > question.max {
            let msg = format!("choose between {} and {}, not {}", question.min, question.max, chosen.len());
            return Err(JobError::with_errors(
                422,
                "the answer doesn't fit",
                vec![FieldError { loc: at("chosen"), msg }],
            ));
        }
        let others: Vec<String> =
            chosen.iter().filter(|c| !question.options.iter().any(|o| o.value == **c)).cloned().collect();
        let images: Vec<String> = sqlx::query_scalar!(
            "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND mime LIKE 'image/%' \
             AND deleted_at IS NULL",
            job.case_id,
            &others,
        )
        .fetch_all(&mut *tx)
        .await?;
        if let Some(unknown) = others.iter().find(|c| !images.contains(c)) {
            let msg = format!("{unknown} is not an image of this case");
            return Err(JobError::with_errors(
                422,
                "the answer doesn't fit",
                vec![FieldError { loc: at("chosen"), msg }],
            ));
        }
        if let Some(field) = answer.input.keys().find(|k| !recipe.adjustable().contains(&k.as_str())) {
            let msg = "this can't be changed once the recipe has started".to_owned();
            let loc = vec![LocPart::from("input"), LocPart::from(field.as_str())];
            return Err(JobError::with_errors(422, "the answer doesn't fit", vec![FieldError { loc, msg }]));
        }
        let mut input = state.input.clone();
        input.extend(answer.input.clone());
        state.input = recipe.check(&input).map_err(|errors| rejected(recipe, &errors))?;

        if let Some(step) = state.steps.iter_mut().find(|s| s.key == question.step) {
            step.status = StepStatus::Done;
            step.chosen.clone_from(&chosen);
        }
        state.phase = Phase::Running;
        job.recipe_state = Some(Json(state));
        let mut details = Map::new();
        details.insert("step".into(), json!(question.step));
        details.insert("chosen".into(), json!(chosen));
        if !answer.input.is_empty() {
            details.insert("input".into(), Value::Object(answer.input.clone()));
        }
        audit::append(
            &mut tx,
            Entry::new(OPERATOR, "recipe.answer").case(&job.case_id).subject("job", &job.id).details(details),
        )
        .await?;
        let mut advanced = self.walk(&mut tx, recipe, &mut job, case.noisy_actions).await?.advanced;
        models::save_job(&mut tx, &job).await?;
        advanced.events.extend(finalize_job(&mut tx, &mut job).await?);
        tx.commit().await?;
        publish_all(redis, &advanced.events).await?;
        for run in &advanced.runs {
            enqueuer.enqueue(&run.id, &run.queue, 1, 0.0).await?;
        }
        Ok(job)
    }

    /// Works through the steps from the first pending one until one of them has runs to wait for or
    /// a question to ask, or none is left. Updates `job.recipe_state`; the caller saves the job.
    async fn walk(
        &self,
        conn: &mut PgConnection,
        recipe: &'static dyn Recipe,
        job: &mut Job,
        noisy_actions: bool,
    ) -> Result<Walked> {
        let Some(Json(mut state)) = job.recipe_state.take() else {
            return Err(JobError::Internal(format!("job {} has no recipe state", job.id)));
        };
        let mut walked = Walked::default();
        let tools = self.tools(&mut *conn, recipe).await?;
        let names = usable(&tools);
        let results = results_of(&mut *conn, &job.id, recipe.reads()).await?;
        let earlier = match recipe.earlier() {
            Some(what) => earlier_of(&mut *conn, recipe, job, &state.input, what).await?,
            None => Vec::new(),
        };
        // Inputs the job has run already: a step never repeats one.
        let mut asked: Vec<(String, String)> = models::runs_of(&mut *conn, &job.id)
            .await?
            .iter()
            .map(|r| (r.adapter.clone(), canonical_json(&r.input)))
            .collect();
        for i in 0..state.steps.len() {
            if state.steps[i].status != StepStatus::Pending {
                continue;
            }
            let room = MAX_RUNS.saturating_sub(asked.len());
            let key = state.steps[i].key.clone();
            let seen = Seen {
                input: &state.input,
                steps: &state.steps,
                results: &results,
                earlier: &earlier,
                tools: &names,
                room,
            };
            let plan = recipe.plan(&key, &seen);
            let step = &mut state.steps[i];
            match plan {
                Plan::Skip(why) => {
                    step.status = StepStatus::Skipped;
                    step.notes.push(why);
                }
                Plan::Choose(chosen) => {
                    step.status = StepStatus::Done;
                    step.chosen = chosen;
                }
                Plan::Ask(question) => {
                    step.status = StepStatus::Waiting;
                    let payload = json!({
                        "step": step.key,
                        "title": step.title,
                        "prompt": question.prompt,
                        "options": question.options.len(),
                    });
                    let event = add_event(&mut *conn, &job.id, None, "waiting_for_input", payload).await?;
                    walked.advanced.events.push((event, None));
                    state.phase = Phase::Waiting;
                    state.question = Some(question);
                    job.recipe_state = Some(Json(state));
                    return Ok(walked);
                }
                Plan::Investigate(sha256) => {
                    let new = NewInvestigation {
                        subject_sha256: sha256,
                        subject_kind: None,
                        title: String::new(),
                        mode: "autopilot".to_owned(),
                        budget: None,
                    };
                    let mut savepoint = conn.begin().await?;
                    match create_investigation(&mut savepoint, &job.case_id, &new, &self.budget).await {
                        Ok(investigation) => {
                            savepoint.commit().await?;
                            step.status = StepStatus::Done;
                            step.investigation_id = Some(investigation.id);
                        }
                        Err(GeointError::Refused { detail, .. }) => {
                            savepoint.rollback().await?;
                            step.status = StepStatus::Failed;
                            step.notes.push(detail);
                        }
                        Err(e) => return Err(JobError::Internal(e.to_string())),
                    }
                }
                Plan::Run { wants, note } => {
                    step.notes.extend(note);
                    let made =
                        self.make(&mut *conn, &job.id, &wants, &tools, noisy_actions, &mut asked).await?;
                    if walked.refused.is_none() {
                        walked.refused = made.refused;
                    }
                    let more = made.notes.len().saturating_sub(MAX_NOTES);
                    step.notes.extend(made.notes.into_iter().take(MAX_NOTES));
                    if more > 0 {
                        step.notes.push(format!("and {more} more"));
                    }
                    if made.runs.is_empty() {
                        step.status = StepStatus::Skipped;
                        continue;
                    }
                    step.status = StepStatus::Running;
                    step.runs = made.runs.iter().map(|r| r.id.clone()).collect();
                    let first = i == 0;
                    if !first {
                        let mut details = Map::new();
                        details.insert("step".into(), json!(step.key));
                        details.insert("runs".into(), json!(made.runs.len()));
                        audit::append(
                            &mut *conn,
                            Entry::new(SYSTEM, "recipe.step")
                                .case(&job.case_id)
                                .subject("job", &job.id)
                                .details(details),
                        )
                        .await?;
                        for run in &made.runs {
                            let queued = json!({"status": "queued"});
                            let event =
                                add_event(&mut *conn, &job.id, Some(&run.id), "run_status", queued).await?;
                            walked.advanced.events.push((event, Some(run.adapter.clone())));
                        }
                    }
                    walked.advanced.runs = made.runs;
                    job.recipe_state = Some(Json(state));
                    return Ok(walked);
                }
            }
        }
        state.phase = Phase::Done;
        job.recipe_state = Some(Json(state));
        Ok(walked)
    }

    /// Inserts the runs the wants come to, as far as the tools, the case and the job's room allow.
    async fn make(
        &self,
        conn: &mut PgConnection,
        job_id: &str,
        wants: &[Want],
        tools: &Tools<'_>,
        noisy_actions: bool,
        asked: &mut Vec<(String, String)>,
    ) -> Result<Made> {
        let mut made = Made::default();
        let mut no_room = 0usize;
        // Worth saying only when the step comes to nothing: a recipe names tools yet to be built.
        let mut not_there: Vec<String> = Vec::new();
        for want in wants {
            let fitting: Vec<_> = tools
                .iter()
                .filter(|(reg, _)| matches(want.tools, reg.name()))
                .filter(|(reg, _)| want.only.as_ref().is_none_or(|only| only.iter().any(|o| o == reg.name())))
                .collect();
            if fitting.is_empty() {
                let note = missing(want.tools);
                if !not_there.contains(&note) {
                    not_there.push(note);
                }
            }
            for (reg, state) in fitting {
                let title = &reg.adapter.meta().title;
                if !state.enabled {
                    made.note(is_off(reg, state));
                    continue;
                }
                let Some(input) = fields(reg, &want.input) else {
                    made.note(format!("{title} doesn't say how it takes this"));
                    continue;
                };
                let input = Value::Object(input);
                // Compared as the run would store it, with the adapter's defaults.
                let stored = match reg.adapter.validate_input(&input) {
                    Ok(valid) => reg.adapter.dump_input(&valid).unwrap_or_else(|| input.clone()),
                    Err(errors) => {
                        let first = errors.first().map(ToString::to_string).unwrap_or_default();
                        made.note(format!("{title} refused its input: {first}"));
                        made.refused.get_or_insert((reg.name().to_owned(), errors));
                        continue;
                    }
                };
                let key = (reg.name().to_owned(), canonical_json(&stored));
                if asked.contains(&key) {
                    continue;
                }
                if asked.len() >= MAX_RUNS {
                    no_room += 1;
                    continue;
                }
                match make_run(&mut *conn, &self.registry, reg, state, job_id, noisy_actions, input).await? {
                    Ok(run) => {
                        asked.push(key);
                        made.runs.push(run);
                    }
                    Err(RunRefusal::Noisy) => {
                        made.note(format!("{title} was left out: noisy actions are off for this case"));
                    }
                    Err(RunRefusal::NoBrowser(name)) => {
                        made.note(format!("{title} was left out: there is no browser adapter {name}"));
                    }
                    Err(RunRefusal::Input(errors)) => {
                        let first = errors.first().map(ToString::to_string).unwrap_or_default();
                        made.note(format!("{title} refused its input: {first}"));
                    }
                }
            }
        }
        if no_room > 0 {
            made.note(format!("{no_room} runs left out: a job holds at most {MAX_RUNS}"));
        }
        if made.runs.is_empty() {
            not_there.into_iter().for_each(|note| made.note(note));
        }
        if made.runs.is_empty() && made.notes.is_empty() {
            made.note("everything it would ask was asked already".to_owned());
        }
        Ok(made)
    }
}

#[async_trait]
impl RecipeHook for Recipes {
    async fn next(&self, conn: &mut PgConnection, job: &mut Job) -> Result<Advanced> {
        let (recipe, mut state) = recipe_of(job)?;
        let by_id: HashMap<String, String> =
            models::runs_of(&mut *conn, &job.id).await?.into_iter().map(|r| (r.id, r.status)).collect();
        for step in state.steps.iter_mut().filter(|s| s.status == StepStatus::Running) {
            let ok = step.runs.iter().any(|id| by_id.get(id).is_some_and(|s| s == "succeeded"));
            step.status = if ok { StepStatus::Done } else { StepStatus::Failed };
        }
        // The case may have been archived, or its noisy actions switched off, since the last step.
        let case = match open_case(&mut *conn, &job.case_id).await {
            Ok(case) => case,
            Err(JobError::Refused { detail, .. }) => {
                if let Some(step) = state.steps.iter_mut().find(|s| s.status == StepStatus::Pending) {
                    step.notes.push(detail);
                }
                state.close(Phase::Done, StepStatus::Skipped);
                job.recipe_state = Some(Json(state));
                return Ok(Advanced::default());
            }
            Err(e) => return Err(e),
        };
        job.recipe_state = Some(Json(state));
        Ok(self.walk(conn, recipe, job, case.noisy_actions).await?.advanced)
    }
}

#[derive(Default)]
struct Walked {
    advanced: Advanced,
    refused: Option<(String, Vec<InputError>)>,
}

/// The recipe a job runs, and its state.
fn recipe_of(job: &Job) -> Result<(&'static dyn Recipe, RecipeState)> {
    let state =
        job.recipe_state.as_ref().ok_or_else(|| JobError::refused(409, "this job is not a recipe"))?;
    let name = job.recipe.as_deref().unwrap_or_default();
    let recipe = crate::recipe(name)
        .ok_or_else(|| JobError::Internal(format!("job {} runs {name}, which is no recipe", job.id)))?;
    Ok((recipe, state.0.clone()))
}

/// The recipe's steps, none begun.
fn blank(recipe: &'static dyn Recipe) -> Vec<Step> {
    recipe
        .steps()
        .iter()
        .map(|(key, title)| Step {
            key: (*key).to_owned(),
            title: (*title).to_owned(),
            status: StepStatus::Pending,
            runs: Vec::new(),
            notes: Vec::new(),
            chosen: Vec::new(),
            investigation_id: None,
        })
        .collect()
}

fn is_off(reg: &RegisteredAdapter, state: &AdapterState) -> String {
    format!("{} is off ({})", reg.adapter.meta().title, state.reason.as_deref().unwrap_or("turned off"))
}

/// A note for the operator, so a group of tools goes by what it does, not by its pattern.
fn missing(pattern: &str) -> String {
    let what = match pattern {
        domain_pivot::PASSIVE_DNS => "passive DNS",
        domain_pivot::ADDRESSES => "IP address lookup",
        new_video::ENGINES => "reverse image search",
        name => return format!("{name} is not installed"),
    };
    format!("no {what} tool is installed")
}

fn usable(tools: &Tools<'_>) -> Vec<String> {
    tools.iter().filter(|(_, state)| state.enabled).map(|(reg, _)| reg.name().to_owned()).collect()
}

/// The input as the adapter takes it, or None when its manifest names no field for the value.
fn fields(reg: &RegisteredAdapter, input: &WantInput) -> Option<Map<String, Value>> {
    match input {
        WantInput::Fields(map) => Some(map.clone()),
        WantInput::Pivot { kind, value } => {
            let field = reg.adapter.meta().pivot.get(*kind)?;
            let mut map = Map::new();
            map.insert(field.clone(), Value::String(value.clone()));
            Some(map)
        }
    }
}

fn rejected(recipe: &'static dyn Recipe, errors: &[InputError]) -> JobError {
    let none = Map::new();
    let errors =
        errors.iter().map(|e| FieldError { loc: input_loc(&e.loc, &none, 0), msg: e.msg.clone() }).collect();
    JobError::with_errors(422, format!("input rejected by {}", recipe.title()), errors)
}

/// The job's results of these kinds, oldest first.
async fn results_of(
    conn: &mut PgConnection,
    job_id: &str,
    kinds: &[&str],
) -> Result<Vec<Found>, sqlx::Error> {
    let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let rows = sqlx::query!(
        "SELECT r.kind, r.payload FROM jobs.run_result r JOIN jobs.adapter_run a ON a.id = r.run_id \
         WHERE a.job_id = $1 AND r.kind = ANY($2::varchar[]) ORDER BY r.id",
        job_id,
        &kinds,
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| Found { kind: r.kind, payload: r.payload }).collect())
}

/// The results of the recipe's earlier jobs in the case whose input was the same in those fields, the
/// newest first.
async fn earlier_of(
    conn: &mut PgConnection,
    recipe: &'static dyn Recipe,
    job: &Job,
    input: &Map<String, Value>,
    what: Earlier,
) -> Result<Vec<Value>, sqlx::Error> {
    let same: Map<String, Value> =
        what.same.iter().filter_map(|f| Some(((*f).to_owned(), input.get(*f)?.clone()))).collect();
    // `=` per field: `@>` would take a list for equal to the same one in another order.
    sqlx::query_scalar!(
        "SELECT r.payload FROM jobs.job j JOIN jobs.adapter_run a ON a.job_id = j.id \
         JOIN jobs.run_result r ON r.run_id = a.id \
         WHERE j.case_id = $1 AND j.recipe = $2 AND j.id <> $3 AND r.kind = $4 \
           AND NOT EXISTS (SELECT 1 FROM jsonb_each($5::jsonb) f \
                           WHERE j.recipe_state->'input'->f.key IS DISTINCT FROM f.value) \
         ORDER BY r.id DESC LIMIT $6",
        job.case_id,
        recipe.name(),
        job.id,
        what.kind,
        Value::Object(same),
        MAX_EARLIER,
    )
    .fetch_all(conn)
    .await
}
