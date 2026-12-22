//! The recipe routes (docs/07 §2, §3). [`router`] is mounted by `heimdall-api` under `/api`, behind
//! its operator sign-in layer, security headers and fallbacks. Errors are problem details.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_graph::GraphError;
use heimdall_graph::queries::get_entity;
use heimdall_graph::routes::output;
use heimdall_http::body::Json;
use heimdall_http::{PathParams, Problem};
use heimdall_jobs::agent::AgentHook;
use heimdall_jobs::error::{JobError, internal_error};
use heimdall_jobs::models::{self, Job, is_terminal_job};
use heimdall_jobs::pivots::pivot_values;
use heimdall_jobs::{Enqueuer, JobsState};
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::RECIPES;
use crate::engine::{Answer, Recipes, Start};

/// What the routes need.
#[derive(Clone)]
pub struct RecipesState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    pub enqueuer: Arc<dyn Enqueuer>,
    pub recipes: Arc<Recipes>,
    /// Told when an answer ends an investigation's job (ADR-0033).
    pub agent: Arc<dyn AgentHook>,
}

impl RecipesState {
    /// On what the job routes use.
    pub fn new(jobs: &JobsState) -> Self {
        Self {
            db: jobs.db.clone(),
            redis: jobs.redis.clone(),
            enqueuer: jobs.enqueuer.clone(),
            recipes: Arc::new(Recipes::new(jobs.registry.clone(), &jobs.settings.geoint)),
            agent: jobs.agent.clone(),
        }
    }
}

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: RecipesState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/recipes", get(list_recipes))
        .route("/cases/{case_id}/recipes", post(start_recipe))
        .route("/entities/{entity_id}/recipes", get(list_entity_recipes))
        .route("/jobs/{job_id}/recipe", get(get_recipe_run))
        .route("/jobs/{job_id}/recipe/answer", post(answer_recipe))
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas), which `heimdall-api` merges.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// A route's failure: a problem, or a plain 500.
enum Fail {
    Problem(Problem),
    Internal(String),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<JobError> for Fail {
    fn from(error: JobError) -> Self {
        match error.problem() {
            Some(problem) => Self::Problem(problem),
            None => Self::Internal(error.to_string()),
        }
    }
}

impl From<GraphError> for Fail {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(problem) => problem.into_response(),
            Self::Internal(error) => {
                tracing::error!(module = "recipes", %error, "recipes.route_failed");
                internal_error()
            }
        }
    }
}

type Answered = Result<Response, Fail>;

fn param(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

/// Every recipe with its steps, its input form and whether it can start now.
async fn list_recipes(State(state): State<RecipesState>) -> Answered {
    let mut conn = state.db.acquire().await?;
    let mut out = Vec::new();
    for recipe in RECIPES {
        let tools = state.recipes.tools(&mut conn, recipe).await?;
        let off = Recipes::can_start(recipe, &tools);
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
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct RecipeIn {
    recipe: String,
    #[serde(default)]
    input: Map<String, Value>,
}

/// Starts a recipe as one job (CORE-013).
async fn start_recipe(
    State(state): State<RecipesState>,
    path: PathParams,
    Json(body): Json<RecipeIn>,
) -> Answered {
    let start = Start {
        case_id: param(&path, "case_id"),
        recipe: body.recipe,
        input: body.input,
        ..Start::default()
    };
    let job = state.recipes.start(&state.db, &state.redis, state.enqueuer.as_ref(), &start).await?;
    Ok(output::json(StatusCode::ACCEPTED, &json!({"job_id": job.id})))
}

/// Recipes that can start from this entity or one of its values, each with the input that starts
/// it, as `GET /entities/{entity_id}/pivots` lists single tools (GRAPH-007).
async fn list_entity_recipes(State(state): State<RecipesState>, path: PathParams) -> Answered {
    let mut conn = state.db.acquire().await?;
    let entity = get_entity(&mut conn, &param(&path, "entity_id")).await?;
    let values = pivot_values(&mut conn, &entity, None).await?;
    let mut out = Vec::new();
    for recipe in RECIPES {
        let tools = state.recipes.tools(&mut conn, recipe).await?;
        let off = Recipes::can_start(recipe, &tools);
        for value in &values {
            let Some((_, field)) = recipe.starts_from().iter().find(|(kind, _)| *kind == value.kind) else {
                continue;
            };
            let mut input = Map::new();
            input.insert((*field).to_owned(), Value::String(value.value.clone()));
            let Ok(checked) = recipe.check(&input) else { continue };
            if !Recipes::accepts(recipe, &tools, &checked) {
                continue;
            }
            out.push(json!({
                "recipe": recipe.name(),
                "title": recipe.title(),
                "summary": recipe.summary(),
                "kind": value.kind,
                "value": value.value,
                "input": input,
                "enabled": off.is_none(),
                "off_reason": off,
            }));
        }
    }
    Ok(output::json(StatusCode::OK, &out))
}

fn run_view(job: &Job) -> Result<Value, Fail> {
    let state = job.recipe_state.as_ref().ok_or_else(|| Problem::new(404, "this job is not a recipe"))?;
    Ok(json!({
        "job_id": job.id,
        "recipe": job.recipe,
        "job_status": job.status,
        "phase": state.phase,
        "input": state.input,
        "steps": state.steps,
        "question": state.question,
    }))
}

/// Where a recipe's job is: its steps, and what it asks with every option.
async fn get_recipe_run(State(state): State<RecipesState>, path: PathParams) -> Answered {
    let mut conn = state.db.acquire().await?;
    let job = models::get_job(&mut conn, &param(&path, "job_id"))
        .await?
        .ok_or_else(|| Problem::new(404, "job not found"))?;
    Ok(output::json(StatusCode::OK, &run_view(&job)?))
}

#[derive(Deserialize)]
struct RecipeAnswerIn {
    chosen: Vec<String>,
    #[serde(default)]
    input: Map<String, Value>,
}

/// Answers a waiting recipe; its next step starts at once.
async fn answer_recipe(
    State(state): State<RecipesState>,
    path: PathParams,
    Json(body): Json<RecipeAnswerIn>,
) -> Answered {
    let answer = Answer { chosen: body.chosen, input: body.input };
    let job_id = param(&path, "job_id");
    let job =
        state.recipes.answer(&state.db, &state.redis, state.enqueuer.as_ref(), &job_id, &answer).await?;
    if let Some(investigation) = &job.investigation_id
        && is_terminal_job(&job.status)
    {
        // No run was left to end the job, so no worker will tell its investigation (ADR-0033).
        state.agent.advance(investigation).await.map_err(|e| Fail::Internal(e.to_string()))?;
    }
    Ok(output::json(StatusCode::ACCEPTED, &run_view(&job)?))
}
