//! The screening routes (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind
//! its operator sign-in layer; it needs only the database from the state.

use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_graph::GraphError;
use heimdall_graph::routes::output;
use heimdall_http::{FloatRule, PathParams, Problem, QueryParams, Validator};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use crate::SanctionsError;
use crate::score::DEFAULT_MIN_SCORE;
use crate::screen::{Dataset, Match, Subject, datasets, screen_case, screen_entity};

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/entities/{entity_id}/sanctions", get(entity_sanctions))
        .route("/cases/{case_id}/sanctions", get(case_sanctions))
}

/// These routes' part of the API's OpenAPI document (paths and schemas), which `heimdall-api` merges.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// Why a route failed.
pub(crate) enum Fail {
    Problem(Problem),
    Internal(SanctionsError),
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<SanctionsError> for Fail {
    fn from(error: SanctionsError) -> Self {
        match error {
            SanctionsError::Graph(GraphError::Refused { status, detail }) => {
                Self::Problem(Problem::new(status, detail))
            }
            other => Self::Internal(other),
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(problem) => problem.into_response(),
            Self::Internal(error) => {
                tracing::error!(module = "sanctions", %error, "sanctions.route_failed");
                heimdall_evidence::file_response::internal_error()
            }
        }
    }
}

pub(crate) type Answer = Result<Response, Fail>;

pub(crate) fn min_score(query: &QueryParams, default: f64) -> Result<f64, Problem> {
    let mut v = Validator::new();
    let score = v.float(query.param("min_score"), FloatRule::with_default(default).ge(0.5).le(1.0));
    v.finish()?;
    Ok(score)
}

/// One snapshot, so that a match is never of another version than the one named beside it.
pub(crate) async fn snapshot(db: &Database) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    Ok(tx)
}

#[derive(Serialize)]
struct EntitySanctions {
    entity_id: String,
    /// False for something that is neither a person nor an organisation.
    screened: bool,
    datasets: Vec<Dataset>,
    matches: Vec<Match>,
    total: usize,
    cut_short: bool,
}

/// One person or organisation of a case against the loaded collections.
async fn entity_sanctions(State(db): State<Database>, path: PathParams, query: QueryParams) -> Answer {
    let min_score = min_score(&query, DEFAULT_MIN_SCORE)?;
    let entity_id = path.get("entity_id").unwrap_or_default();
    let mut tx = snapshot(&db).await?;
    let datasets = datasets(&mut tx).await?;
    let found = screen_entity(&mut tx, entity_id, min_score).await?;
    tx.commit().await?;
    let out = match found {
        Some(found) => EntitySanctions {
            entity_id: found.entity.id,
            screened: true,
            datasets,
            matches: found.screening.matches,
            total: found.screening.total,
            cut_short: found.screening.cut_short,
        },
        None => EntitySanctions {
            entity_id: entity_id.to_owned(),
            screened: false,
            datasets,
            matches: Vec::new(),
            total: 0,
            cut_short: false,
        },
    };
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Serialize)]
struct ScreenedEntity {
    entity: Subject,
    matches: Vec<Match>,
    total: usize,
    cut_short: bool,
}

#[derive(Serialize)]
struct CaseSanctions {
    case_id: String,
    datasets: Vec<Dataset>,
    items: Vec<ScreenedEntity>,
    screened: usize,
    total: usize,
}

/// The people and organisations of a case that may be on a loaded list.
async fn case_sanctions(State(db): State<Database>, path: PathParams, query: QueryParams) -> Answer {
    let min_score = min_score(&query, DEFAULT_MIN_SCORE)?;
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    let mut tx = snapshot(&db).await?;
    let datasets = datasets(&mut tx).await?;
    let found = screen_case(&mut tx, &case_id, min_score, !datasets.is_empty()).await?;
    tx.commit().await?;
    let found = found.ok_or_else(|| Problem::new(404, "case not found"))?;
    let items = found
        .items
        .into_iter()
        .map(|s| ScreenedEntity {
            entity: s.entity,
            matches: s.screening.matches,
            total: s.screening.total,
            cut_short: s.screening.cut_short,
        })
        .collect();
    Ok(output::json(
        StatusCode::OK,
        &CaseSanctions { case_id, datasets, items, screened: found.screened, total: found.total },
    ))
}
