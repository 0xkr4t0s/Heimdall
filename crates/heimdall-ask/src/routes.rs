//! The routes (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind its operator
//! sign-in layer. They store what is asked and show what came of it; the `ai` worker does the rest.

use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_graph::routes::output;
use heimdall_http::body::Json;
use heimdall_http::problem::no_content;
use heimdall_http::{PathParams, Problem, QueryParams};
use heimdall_store::Database;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use crate::store::{self, AskError};

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/questions", get(list_questions).post(ask_question))
        .route("/questions/{question_id}", get(get_question).delete(delete_question))
        .route("/questions/{question_id}/steps/{seq}", post(change_step))
        .route("/questions/{question_id}/follow-up", post(follow_up))
        .route("/questions/{question_id}/stop", post(stop_question))
}

/// These routes' part of the API's OpenAPI document.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

struct Fail(AskError);

impl<E: Into<AskError>> From<E> for Fail {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self.0 {
            AskError::NotFound => Problem::new(404, self.0.to_string()).into_response(),
            AskError::Refused(why) => Problem::new(409, why).into_response(),
            AskError::Invalid(errors) => Problem::invalid(errors).into_response(),
            error => {
                tracing::error!(module = "ask", %error, "ask.route_failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
            }
        }
    }
}

type Answer = Result<Response, Fail>;

fn param<'a>(path: &'a PathParams, name: &str) -> &'a str {
    path.get(name).unwrap_or_default()
}

fn made(id: &str) -> Response {
    output::json(StatusCode::CREATED, &json!({"id": id}))
}

async fn list_questions(State(db): State<Database>, query: QueryParams) -> Answer {
    let items = store::list(&mut *db.acquire().await?, query.get("case_id")).await?;
    Ok(output::json(StatusCode::OK, &json!({"items": items})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskIn {
    question: String,
    #[serde(default)]
    case_ids: Option<Vec<String>>,
}

async fn ask_question(State(db): State<Database>, Json(body): Json<AskIn>) -> Answer {
    let mut tx = db.begin().await?;
    let id = store::ask(&mut tx, &body.question, body.case_ids).await?;
    tx.commit().await?;
    Ok(made(&id))
}

async fn get_question(State(db): State<Database>, path: PathParams) -> Answer {
    let shown = store::show(&mut *db.acquire().await?, param(&path, "question_id")).await?;
    Ok(output::json(StatusCode::OK, &shown))
}

async fn delete_question(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = db.begin().await?;
    store::delete(&mut tx, param(&path, "question_id")).await?;
    tx.commit().await?;
    Ok(no_content())
}

/// Ends the transaction that made a question out of another. A refusal is rolled back before it is
/// answered: a dropped transaction ends some time later, and until then the lock on the question it
/// read makes a worker pass that question over.
async fn finish(tx: Transaction<'static, Postgres>, made_id: Result<String, AskError>) -> Answer {
    match made_id {
        Ok(id) => {
            tx.commit().await?;
            Ok(made(&id))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e.into())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepIn {
    /// What to run instead; none to run the same again.
    #[serde(default)]
    input: Option<Value>,
}

async fn change_step(State(db): State<Database>, path: PathParams, Json(body): Json<StepIn>) -> Answer {
    let seq = param(&path, "seq").parse().map_err(|_| AskError::NotFound)?;
    let mut tx = db.begin().await?;
    let made = store::change_step(&mut tx, param(&path, "question_id"), seq, body.input.as_ref()).await;
    finish(tx, made).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowUpIn {
    question: String,
}

async fn follow_up(State(db): State<Database>, path: PathParams, Json(body): Json<FollowUpIn>) -> Answer {
    let mut tx = db.begin().await?;
    let made = store::follow_up(&mut tx, param(&path, "question_id"), &body.question).await;
    finish(tx, made).await
}

async fn stop_question(State(db): State<Database>, path: PathParams) -> Answer {
    store::stop(&mut *db.acquire().await?, param(&path, "question_id")).await?;
    Ok(no_content())
}
